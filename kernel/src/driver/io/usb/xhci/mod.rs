use core::{hint::spin_loop, sync::atomic::Ordering};

use alloc::{sync::Arc, vec::Vec};
use spin::mutex::Mutex;

use crate::{
    arch::arch::{HHDM_OFFSET, PageTable},
    boot_log,
    driver::io::{
        pci::{PCIBar, PCIDevice, enable_memory_and_bus_master},
        usb::xhci::{
            context::{
                EP_STATE_MASK, EP_STATE_RUNNING, EP_TYPE_BULK_IN, EP_TYPE_BULK_OUT, EpCtx,
                InputControlCtx, SlotCtx, set_slot_device_context,
            },
            device::XHCIDevice,
            event::{CompletionCode, XHCIEvent},
            regs::{XHCIPortRegs, XHCIRegs},
            ring::{Ring, wait_for_transfer_event},
            trb::{
                TRB, TRB_DIRECTION_IN, TRB_IOC, address_device_command_trb,
                configure_endpoint_command_trb, data_trb, enable_slot_command_trb, setup_trb,
                status_trb,
            },
        },
    },
    util::wait_until,
};

#[cfg(target_arch = "aarch64")]
use crate::arch::aarch64::paging::{
    alloc_dma_frame, allocate_contagious_frames, dealloc_dma_frame, map_mmio,
};

#[cfg(target_arch = "x86_64")]
use crate::arch::x86_64::paging::{
    alloc_dma_frame, allocate_contagious_frames, dealloc_dma_frame, map_mmio,
};

pub mod context;
pub mod device;
pub mod event;
pub mod regs;
pub mod ring;
pub mod trb;

pub struct XHCIController {
    pub bar0: PCIBar,
    pub pci_device: PCIDevice,
    pub regs: XHCIRegs,
    pub max_slots: u8,
    pub max_ports: u8,
    pub command_ring: Ring,
    pub event_ring: Arc<Mutex<Ring>>,
    pub dcbaa_phys: u64,
    pub dcbaa_virt: u64,
    pub devices: Vec<XHCIDevice>,
    pub stride: u8,
}

impl XHCIController {
    pub fn initialize(&mut self, mapper: &mut PageTable) -> bool {
        if self.bar0.is_io {
            boot_log!(
                "Failed to initialize XHCI Controller: BAR0 is I/O\nPCI Device: {:?}",
                self.pci_device
            );
            return false;
        }

        enable_memory_and_bus_master(
            self.pci_device.bus,
            self.pci_device.slot,
            self.pci_device.function,
        );
        map_mmio(self.bar0.base, mapper, self.bar0.size as u64);

        let cap = self.regs.caplength();
        let version = (cap >> 16) & 0xFFFF;
        let major = ((version >> 8) & 0xF) as u8;
        let minor = ((version >> 4) & 0xF) as u8;

        if (major, minor) < (1, 0) {
            boot_log!(
                "Failed to initialize XHCI Controller: Unsupported HC version: {}.{}\nPCI Device: {:?}",
                major,
                minor,
                self.pci_device
            );
            return false;
        }

        boot_log!("XHCI Controller Version: {}.{}", major, minor);

        self.regs.set_dboff();
        self.regs.set_rtsoff();

        // halt controller
        self.regs.set_usbcmd(self.regs.usbcmd() & !1);

        if !wait_until(|| self.regs.usbsts() & 1 == 1, 10_000_000) {
            boot_log!(
                "Failed to initialize XHCI Controller: Controller did not halt in time\nPCI Device: {:?}",
                self.pci_device
            );
            return false;
        };

        // reset controller
        self.regs.set_usbcmd(self.regs.usbcmd() | 0b10);

        if !wait_until(|| (self.regs.usbcmd() >> 1) & 1 == 0, 10_000_000) {
            boot_log!(
                "Failed to initialize XHCI Controller: HCRST did not clear\nPCI Device: {:?}",
                self.pci_device
            );
            return false;
        };

        if !wait_until(|| (self.regs.usbsts() >> 11) & 1 == 0, 10_000_000) {
            boot_log!(
                "Failed to initialize XHCI Controller: CNR did not clear\nPCI Device: {:?}",
                self.pci_device
            );
            return false;
        };

        let pagesize = self.regs.pagesize();

        if pagesize != 4096 {
            boot_log!(
                "Failed to initialize XHCI Controller: Only 4096 pagesize is supported, got: {}\nPCI Device: {:?}",
                pagesize,
                self.pci_device
            );
            return false;
        }

        let hcsparams1 = self.regs.hcsparams1();
        self.max_slots = hcsparams1 as u8;
        self.max_ports = (hcsparams1 >> 24) as u8;

        let hccparams = self.regs.hccparams();
        self.stride = if (hccparams >> 2) & 1 != 0 { 64 } else { 32 };

        let mut frames: [(u64, *mut u8); 4] = [(0, 0 as *mut u8); 4];
        for n in 0..4 {
            if let Some(frame) = alloc_dma_frame() {
                frames[n] = frame;
            } else {
                boot_log!(
                    "Failed to initialize XHCI Controller: Could not allocate DMA frame\nPCI Device: {:?}",
                    self.pci_device
                );
                return false;
            }
        }

        let (command_ring_phys, command_ring_virt) = frames[0];
        let (event_ring_phys, event_ring_virt) = frames[1];
        let (erst_phys, erst_virt) = frames[2];
        let (dcbaa_phys, dcbaa_virt) = frames[3];

        self.command_ring = Ring::new(command_ring_phys, command_ring_virt as u64, 256);
        self.event_ring = Arc::new(Mutex::new(Ring::new_event(
            event_ring_phys,
            event_ring_virt as u64,
            256,
        )));

        unsafe {
            core::ptr::write(erst_virt as *mut u64, event_ring_phys);
            core::ptr::write((erst_virt as u64 + 8) as *mut u64, 256);
        };

        self.dcbaa_phys = dcbaa_phys;
        self.dcbaa_virt = dcbaa_virt as u64;

        if !self.setup_scratchpad_buf() {
            boot_log!("! xHCI scratchpad allocation failed");
            return false;
        }
        self.regs.set_dcbaap(dcbaa_phys);
        self.regs.set_crcr(command_ring_phys | 1);
        self.regs.set_config(self.max_slots as u32);
        self.regs.set_erstsz(1);
        self.regs.set_erstba(erst_phys);
        self.regs.set_erdp(event_ring_phys);

        self.regs.set_usbcmd(self.regs.usbcmd() | 1);

        if !wait_until(|| self.regs.usbsts() & 1 == 0, 100_000) {
            boot_log!(
                "Failed to initialize XHCI Controller: Controller did not start in time\nPCI Device: {:?}",
                self.pci_device
            );
            return false;
        };

        boot_log!(
            "XHCI controller found and reset at bus {} slot {}",
            self.pci_device.bus,
            self.pci_device.slot,
        );

        self.initialize_ports();

        return true;
    }

    pub fn initialize_ports(&mut self) {
        boot_log!("Initializing {} ports", self.max_ports);

        for i in 0..self.max_ports {
            let port = self.regs.port(i);
            port.set_portsc(port.neutral_portsc() | (1 << 9)); // power on
        }

        for _ in 0..100_000_000 {
            spin_loop();
        }

        let regs = self.regs.clone();

        let mf = || regs.read32(regs.rtsoff as u64) & 0x3FFF;

        for i in 0..self.max_ports {
            let port = self.regs.port(i);

            // check if device is connected
            if port.portsc() & 1 == 0 {
                continue;
            } else {
                boot_log!("Port {}: Device is connected", i);
            }

            port.set_portsc(port.neutral_portsc() | (1 << 21));

            port.set_portsc(port.neutral_portsc() | (1 << 4)); // reset

            if !wait_until(|| port.portsc() & (1 << 21) != 0, 1_000_000) {
                boot_log!("Port {}: Reset change did not trigger in time", i);
                continue;
            }

            port.set_portsc(port.neutral_portsc() | (1 << 21));

            if !wait_until(|| (port.portsc() >> 1) & 1 == 1, 1_000_000) {
                boot_log!("Port {}: Port enable did not trigger in time", i);
                continue;
            }

            let start = mf();

            // MF increments per 125 microsecond
            if !wait_until(
                || (mf().wrapping_sub(start) & 0x3FFF) >= (50000 / 125),
                10_000_000,
            ) {
                boot_log!("Port {}: MF stalled", i);
                return;
            }

            if port.portsc() & 0x13 != 0x03 {
                boot_log!("! port {} lost enable PORTSC={:#x}", i, port.portsc());
                continue;
            }

            self.initialize_port(i, port);
        }
    }

    pub fn setup_scratchpad_buf(&self) -> bool {
        let hcs2 = self.regs.hcsparams2();
        let high = (hcs2 >> 21) & 0x1F;
        let low = (hcs2 >> 27) & 0x1F;
        let count = (high << 5) | low;

        if count == 0 {
            return true;
        }

        let Some(addr_array_start) = allocate_contagious_frames(((count as u64 * 8) + 4095) / 4096)
        else {
            return false;
        };

        for n in 0..count {
            let Some((phys, _)) = alloc_dma_frame() else {
                return false;
            };

            unsafe {
                *(((addr_array_start + HHDM_OFFSET.load(Ordering::Relaxed)) as *mut u64)
                    .add(n as usize)) = phys;
            }
        }

        unsafe {
            *(self.dcbaa_virt as *mut u64) = addr_array_start;
        }

        return true;
    }

    pub fn command_transfer(
        &self,
        ep0_transfer_ring: &mut Ring,
        slot_id: u16,
        request_type: u8,
        request: u8,
        value: u16,
        index: u16,
        length: u16,
        data_dir: Option<bool>,
    ) -> Option<u64> {
        if data_dir.is_some() && length > 4096 {
            panic!("buf length is too large for command transfer");
        }

        let mut event_ring = self.event_ring.lock();
        ep0_transfer_ring.enqueue(setup_trb(
            request_type,
            request,
            value,
            index,
            length,
            data_dir,
        ));

        let mut buf_virt_outside = 0u64;

        if data_dir.is_some() {
            let Some((buf_phys, buf_virt)) = alloc_dma_frame() else {
                boot_log!(
                    "! USB slot={} control transfer DMA allocation failed",
                    slot_id
                );
                return None;
            };

            buf_virt_outside = buf_virt as u64;

            ep0_transfer_ring.enqueue(data_trb(buf_phys, length as u32, 0, data_dir));
        };

        let mut status_flags = TRB_IOC;

        if data_dir != Some(true) {
            status_flags |= TRB_DIRECTION_IN;
        }

        ep0_transfer_ring.enqueue(status_trb(status_flags));

        self.regs.ring_doorbell(slot_id, 1);

        if wait_for_transfer_event(&mut event_ring, &self.regs, slot_id as u8, 1, None) == Ok(0) {
            return Some(buf_virt_outside);
        } else {
            return None;
        }
    }

    pub fn general_command<F: FnOnce(u8)>(
        &mut self,
        trb: TRB,
        index: u8,
        error_msg: &str,
        func: F,
    ) -> bool {
        self.command_ring.enqueue(trb);
        self.regs.ring_command_doorbell();

        let mut event_ring = self.event_ring.lock();

        let mut i = 0;
        loop {
            if i >= 10_000_000 {
                break;
            }

            #[allow(unused_variables)]
            if let Some(event) = event_ring.dequeue(&self.regs) {
                match event {
                    XHCIEvent::CommandCompletionEvent {
                        cmd_trb_ptr,
                        completion_code,
                        parameter,
                        slot_id,
                    } => match completion_code {
                        code if code == CompletionCode::Success as u8 => {
                            func(slot_id);
                            return true;
                        }
                        _ => {
                            boot_log!(
                                "Port {} error: {} got completion code: {}",
                                index,
                                error_msg,
                                completion_code
                            );
                            return false;
                        }
                    },
                    _ => continue,
                }
            }

            i += 1;
        }

        boot_log!("! xHCI port {} command timeout: {}", index, error_msg);
        return false;
    }

    pub fn initialize_port(&mut self, index: u8, port: XHCIPortRegs) {
        // wait for connection
        if !wait_until(|| port.portsc() & 1 == 1, 1_000_000) {
            boot_log!("Port {}: Port did not connect in time", index);
            return;
        }

        let mut enabled_slot_id: u8 = 0;

        if !self.general_command(
            enable_slot_command_trb(),
            index,
            "enabling a slot",
            |slot| enabled_slot_id = slot,
        ) || enabled_slot_id == 0
        {
            boot_log!(
                "Port {} error: Enabling a slot did not get a completion response in time",
                index
            );
            return;
        }

        let Some((input_ctx_phys, input_ctx_virt)) = alloc_dma_frame() else {
            boot_log!("Port {} error: Could not allocate DMA frame", index);
            return;
        };

        let Some((output_ctx_phys, output_ctx_virt)) = alloc_dma_frame() else {
            boot_log!("Port {} error: Could not allocate DMA frame", index);
            return;
        };

        let Some((transfer_ring_phys, transfer_ring_virt)) = alloc_dma_frame() else {
            boot_log!("Port {} error: Could not allocate DMA frame", index);
            return;
        };

        let mut ep0_tranfer_ring = Ring::new(transfer_ring_phys, transfer_ring_virt as u64, 256);

        let device_speed = (port.portsc() >> 10) & 0xF;
        let max_packet_size: u16 = match device_speed {
            1 | 2 => 8,
            3 => 64,
            4 | 5 => 512,
            _ => {
                boot_log!("Port {} error: Unknwon speed ID: {}", index, device_speed);
                return;
            }
        };

        unsafe {
            let input = input_ctx_virt as *mut u8;
            let control = &mut *(input as *mut InputControlCtx);
            let slot = &mut *(input.add(self.stride as usize) as *mut SlotCtx);
            let ep0 = &mut *(input.add(self.stride as usize * 2) as *mut EpCtx);

            control.drop_flags = 0;
            control.add_flags = 0b11;
            slot.dev_info = ((device_speed & 0xF) << 20) | (1 << 27);
            slot.dev_info2 = (index as u32 + 1) << 16;
            *ep0 = EpCtx {
                ep_info: 0,
                ep_info2: (4 << 3) | ((max_packet_size as u32) << 16) | (3 << 1), // control EP type, Error count = 3
                deq_ptr: transfer_ring_phys | 1,
                tx_info: max_packet_size as u32,
                reserved: [0u32; 3],
            };
        }
        set_slot_device_context(self.dcbaa_virt, enabled_slot_id, output_ctx_phys);

        let mut device_addr: u8 = 0;
        if !self.general_command(
            address_device_command_trb(input_ctx_phys, false, enabled_slot_id),
            index,
            "Requesting device address",
            |_| device_addr = unsafe { (*(output_ctx_virt as *const SlotCtx)).dev_state as u8 },
        ) {
            boot_log!("Port {} error: Address Device failed", index);
            return;
        };

        crate::println!("Device Addr: {}", device_addr);

        let base = output_ctx_virt as *const u8;
        unsafe {
            let ep0 = (base.add(self.stride as usize)) as *const EpCtx;
            if (*ep0).ep_info & EP_STATE_MASK != EP_STATE_RUNNING {
                boot_log!("Port {} error: EP0 is not running", index);
                return;
            }
        }

        if device_speed == 1 {
            let Some(buf) = self.command_transfer(
                &mut ep0_tranfer_ring,
                enabled_slot_id as u16,
                0x80,
                0x06,
                0x0100,
                0,
                8,
                Some(true),
            ) else {
                boot_log!(
                    "Port {} error: Read of first 8 descriptor bytes failed",
                    index
                );
                return;
            };

            let mps = unsafe { core::ptr::read_volatile((buf as *const u8).add(7)) };

            dealloc_dma_frame(buf - HHDM_OFFSET.load(Ordering::Relaxed));

            if !matches!(mps, 8 | 16 | 32 | 64) {
                boot_log!("Port {} error: MPS is invalid", index);
                return;
            }

            if mps != 8 {
                unsafe {
                    let ctl = input_ctx_virt.cast::<InputControlCtx>();
                    (*ctl).add_flags = 1 << 1;

                    let ep = input_ctx_virt.add(2 * self.stride as usize).cast::<EpCtx>();

                    (*ep).ep_info2 = ((*ep).ep_info2 & 0xffff) | ((mps as u32) << 16);
                }

                // Evaluate Context command
                let cmd = TRB {
                    dw0: input_ctx_phys as u32,
                    dw1: (input_ctx_phys >> 32) as u32,
                    dw2: 0,
                    dw3: (13 << 10) | ((enabled_slot_id as u32) << 24),
                };

                if !self.general_command(cmd, index, "Evaluate Context EP0", |_| {}) {
                    return;
                }
            }
        }

        // GET_DESCRIPTOR Device (max packet size and num configurations are unused)
        let (_max_packet_size, _num_configurations, vendor_id, product_id) = match self
            .command_transfer(
                &mut ep0_tranfer_ring,
                enabled_slot_id as u16,
                0x80,
                0x06,
                0x0100,
                0,
                18,
                Some(true),
            ) {
            Some(buf_virt) => {
                let resp = unsafe { core::slice::from_raw_parts(buf_virt as *const u8, 18) };
                let vid = u16::from_le_bytes([resp[8], resp[9]]);
                let pid = u16::from_le_bytes([resp[10], resp[11]]);

                boot_log!(
                    "port {} VID:PID={:04x}:{:04x} class={:02x} mps0={}",
                    index,
                    vid,
                    pid,
                    resp[4],
                    resp[7]
                );

                (resp[7], resp[17], vid, pid)
            }
            _ => {
                boot_log!(
                    "Port {} error: GET_DESCRIPTOR Device control transfer failed",
                    index
                );
                return;
            }
        };

        // GET_DESCRIPTOR Config
        let (configuration_desc_length, configuration_value) = match self.command_transfer(
            &mut ep0_tranfer_ring,
            enabled_slot_id as u16,
            0x80,
            0x06,
            0x0200,
            0,
            9,
            Some(true),
        ) {
            Some(buf_virt) => {
                let resp = unsafe { core::slice::from_raw_parts(buf_virt as *const u8, 9) };
                (resp[2] as u32 | ((resp[3] as u32) << 8), resp[5])
            }
            _ => {
                boot_log!(
                    "Port {} error: GET_DESCRIPTOR Config control transfer failed",
                    index
                );
                return;
            }
        };

        let device_config = match self.command_transfer(
            &mut ep0_tranfer_ring,
            enabled_slot_id as u16,
            0x80,
            0x06,
            0x0200,
            0,
            configuration_desc_length as u16,
            Some(true),
        ) {
            Some(buf_virt) => unsafe {
                core::slice::from_raw_parts(
                    buf_virt as *const u8,
                    configuration_desc_length as usize,
                )
            },
            _ => {
                boot_log!(
                    "Port {} error: GET_DESCRIPTOR Config control transfer failed",
                    index
                );
                return;
            }
        };

        let mut n = 0;
        let mut num_endpoints = 0;
        let mut class = 0;
        let mut subclass = 0;
        let mut protocol = 0;
        let mut bulk_in = 0;
        let mut bulk_out = 0;
        let mut bulk_in_packet_size = 0;
        let mut bulk_out_packet_size = 0;
        let mut bulk_in_max_burst = 0;
        let mut bulk_out_max_burst = 0;

        loop {
            if n >= configuration_desc_length {
                break;
            }

            let length = device_config[n as usize];
            let descriptor_type = device_config[(n + 1) as usize];

            if length < 1 {
                break;
            }

            match descriptor_type {
                4 => {
                    // interface descriptor
                    if device_config[(n + 3) as usize] != 0 {
                        boot_log!(
                            "Port {} error: Interface descriptor alternate setting is not 0",
                            index
                        );
                        return;
                    }

                    num_endpoints = device_config[(n + 4) as usize];
                    class = device_config[(n + 5) as usize];
                    subclass = device_config[(n + 6) as usize];
                    protocol = device_config[(n + 7) as usize];
                }

                5 => {
                    if num_endpoints <= 0 {
                        boot_log!(
                            "Port {} Warning: Found more endpoints than device advertises; stopping enumeration",
                            index
                        );
                        return;
                    }

                    let packet_size = u16::from_le_bytes([
                        device_config[n as usize + 4],
                        device_config[n as usize + 5],
                    ]) & 0x7FF;

                    // check if endpoint is BULK
                    if device_config[(n + 3) as usize] & 0b11 == 0b10 {
                        let endpoint_addr = device_config[(n + 2) as usize];
                        let ep_num = endpoint_addr & 0x0f;
                        match (endpoint_addr >> 7) & 1 {
                            1 => {
                                bulk_in = ep_num;
                                bulk_in_packet_size = packet_size;
                                if device_speed >= 4 {
                                    num_endpoints -= 1;
                                    n += length as u32;
                                    bulk_in_max_burst = device_config[(n + 2) as usize];
                                    continue; // skip the extra n +=, already applied
                                } else {
                                    bulk_in_max_burst = 0;
                                }
                            }
                            0 => {
                                bulk_out = ep_num;
                                bulk_out_packet_size = packet_size;
                                if device_speed >= 4 {
                                    num_endpoints -= 1;
                                    n += length as u32;
                                    bulk_out_max_burst = device_config[(n + 2) as usize];
                                    continue; // skip the extra n +=, already applied
                                } else {
                                    bulk_out_max_burst = 0;
                                }
                            }
                            _ => {}
                        };
                    } else {
                        boot_log!("Port {} Warning: Found non-bulk endpoint; ignoring", index);
                    }

                    num_endpoints -= 1;
                }
                _ => {}
            }

            n += length as u32;
        }

        boot_log!(
            "USB port={} {:04x}:{:04x} interface={:02x}/{:02x}/{:02x} in={} out={}",
            index,
            vendor_id,
            product_id,
            class,
            subclass,
            protocol,
            bulk_in,
            bulk_out
        );
        if class == 0x09 {
            boot_log!(
                "! USB hub on port {}: downstream devices are not enumerated",
                index
            );
        }
        if bulk_in == 0 || bulk_out == 0 || bulk_in_packet_size == 0 || bulk_out_packet_size == 0 {
            boot_log!("Port {}: no usable bulk IN/OUT pair", index);
            return;
        }

        if class != 0x08 || subclass != 0x06 || protocol != 0x50 {
            boot_log!(
                "Port {} Warning: Found unsupported device; stopping enumeration",
                index
            );
            return;
        }

        if self
            .command_transfer(
                &mut ep0_tranfer_ring,
                enabled_slot_id as u16,
                0x00,
                0x09,
                configuration_value as u16,
                0,
                0,
                None,
            )
            .is_none()
        {
            boot_log!(
                "Port {} error: SET_CONFIGURATION control transfer failed",
                index
            );
            return;
        };

        let Some((bulk_in_ring_phys, bulk_in_ring_virt)) = alloc_dma_frame() else {
            boot_log!("Port {} error: Could not allocate DMA frame", index);
            return;
        };

        let Some((bulk_out_ring_phys, bulk_out_ring_virt)) = alloc_dma_frame() else {
            boot_log!("Port {} error: Could not allocate DMA frame", index);
            return;
        };

        unsafe {
            let input = input_ctx_virt as *mut u8;
            let control = &mut *(input as *mut InputControlCtx);
            let slot = &mut *(input.add(self.stride as usize) as *mut SlotCtx);
            control.add_flags =
                0b01 | 1 << (2 * (bulk_in as u32) + 1) | (1 << (2 * (bulk_out as u32)));

            *slot = *(output_ctx_virt as *const SlotCtx);
            let last_ctx = core::cmp::max(2 * bulk_in as usize + 1, 2 * bulk_out as usize);
            slot.dev_info = (slot.dev_info & !(0x1F << 27)) | ((last_ctx as u32) << 27);

            let in_dci = 2 * bulk_in as usize + 1;
            let out_dci = 2 * bulk_out as usize;

            let ep_ctx_in = input.add((in_dci + 1) * self.stride as usize) as *mut EpCtx;
            let ep_ctx_out = input.add((out_dci + 1) * self.stride as usize) as *mut EpCtx;

            *ep_ctx_in = EpCtx {
                ep_info: 0,
                ep_info2: EP_TYPE_BULK_IN
                    | ((bulk_in_packet_size as u32) << 16)
                    | ((bulk_in_max_burst as u32) << 8)
                    | (3 << 1), // bulk in EP type, Error count = 3
                deq_ptr: bulk_in_ring_phys | 1,
                tx_info: bulk_in_packet_size as u32,
                reserved: [0u32; 3],
            };

            *ep_ctx_out = EpCtx {
                ep_info: 0,
                ep_info2: EP_TYPE_BULK_OUT
                    | ((bulk_out_packet_size as u32) << 16)
                    | ((bulk_out_max_burst as u32) << 8)
                    | (3 << 1), // bulk in EP type, Error count = 3
                deq_ptr: bulk_out_ring_phys | 1,
                tx_info: bulk_out_packet_size as u32,
                reserved: [0u32; 3],
            };
        }

        if !self.general_command(
            configure_endpoint_command_trb(input_ctx_phys, false, enabled_slot_id),
            index,
            "Configuring endpoint",
            |_| {},
        ) {
            boot_log!("Port {} error: Configure Endpoint failed", index);
            return;
        };

        let base = output_ctx_virt as *const u8;
        unsafe {
            let ep_in =
                (base.add(self.stride as usize * (2 * bulk_in as usize + 1))) as *const EpCtx;
            let ep_out = (base.add(self.stride as usize * (2 * bulk_out as usize))) as *const EpCtx;

            if (*ep_in).ep_info & EP_STATE_MASK != EP_STATE_RUNNING
                || (*ep_out).ep_info & EP_STATE_MASK != EP_STATE_RUNNING
            {
                boot_log!("Port {} error: EP IN or EP OUT is not running", index);
                return;
            }
        }

        let mut device = XHCIDevice {
            regs: self.regs.clone(),
            slot_id: enabled_slot_id,
            port: index,
            output_ctx: output_ctx_virt as u64,
            stride: self.stride,
            needs_reset: false,
            ep_in: bulk_in,
            ep_out: bulk_out,
            bulk_in: Ring::new(bulk_in_ring_phys, bulk_in_ring_virt as u64, 256),
            bulk_out: Ring::new(bulk_out_ring_phys, bulk_out_ring_virt as u64, 256),
            event_ring: Arc::clone(&self.event_ring),
            device_type: device::DeviceType::MassStorage,
        };

        device.initialize();

        self.devices.push(device);

        boot_log!(
            "USB port {} {} {:04x}:{:04x} slot={} addr={} ready",
            index,
            match device_speed {
                1 => "Full Speed (12 Mbps)",
                2 => "Low Speed (1.5 Mbps)",
                3 => "High Speed (480 Mbps)",
                4 => "SuperSpeed (5Gbps)",
                _ => "Unknown",
            },
            vendor_id,
            product_id,
            enabled_slot_id,
            device_addr
        )
    }
}
