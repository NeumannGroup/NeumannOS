use alloc::vec::Vec;
use spin::mutex::Mutex;

use crate::{
    boot_log,
    driver::io::{
        block::{BlockDevice, BlockError},
        usb::{
            mass_storage::scsi::{CommandBlockWrapper, CommandStatusWrapper},
            xhci::{
                device::XHCIDevice,
                ring::wait_for_transfer_event,
                trb::{TRB_IOC, TRB_ISP, normal_trb},
            },
        },
    },
};

#[cfg(target_arch = "aarch64")]
use crate::arch::aarch64::paging::{alloc_dma_frame, dealloc_dma_frame};

#[cfg(target_arch = "x86_64")]
use crate::arch::x86_64::paging::{alloc_dma_frame, dealloc_dma_frame};

pub mod scsi;

pub struct USBMassStorageDevice {
    pub device: Mutex<XHCIDevice>,
    pub sector_size: u32,
    pub capacity_sectors: u64,
    pub tag: Mutex<u32>,
}

impl USBMassStorageDevice {
    pub fn initialize(&mut self) -> bool {
        let mut cdb = [0u8; 16];
        cdb[0] = 0x25;

        let Some((output_phys, output_virt)) = alloc_dma_frame() else {
            boot_log!("USB Mass Storage Error: Could not allocate DMA frame");
            return false;
        };

        let Some(_) = self.bot_command(
            output_phys,
            CommandBlockWrapper {
                signature: 0x43425355,
                tag: 0,
                data_transfer_length: 8,
                flags: 0x80,
                lun: 0,
                cdb_length: 10,
                cdb,
            },
            false,
        ) else {
            dealloc_dma_frame(output_phys);
            return false;
        };

        let last_lba = u32::from_be(unsafe { *(output_virt as *const u32) });
        let block_len = u32::from_be(unsafe { *(output_virt.add(4) as *const u32) });
        self.capacity_sectors = last_lba as u64 + 1;
        self.sector_size = block_len;

        dealloc_dma_frame(output_phys);

        boot_log!(
            "USB READ CAPACITY last_lba={} sector_bytes={}",
            last_lba,
            block_len
        );
        if self.capacity_sectors == 0 || self.sector_size == 0 {
            return false;
        }

        return true;
    }

    pub fn bot_command(
        &self,
        output_phys: u64,
        mut cbw: CommandBlockWrapper,
        write: bool,
    ) -> Option<CommandStatusWrapper> {
        let mut tag = self.tag.lock();
        cbw.tag = tag.clone();
        *tag = tag.wrapping_add(1);
        drop(tag);

        let mut device = self.device.lock();
        let event_ring = device.event_ring.clone();
        let mut frames: [(u64, *mut u8); 2] = [(0, 0 as *mut u8); 2];
        for n in 0..2 {
            if let Some(frame) = alloc_dma_frame() {
                frames[n] = frame;
            } else {
                boot_log!("USB Mass Storage Error: Could not allocate DMA frame");
                return None;
            }
        }

        let (cbw_phys, cbw_virt) = frames[0];
        let (status_phys, status_virt) = frames[1];

        unsafe {
            core::ptr::write_volatile(cbw_virt as *mut CommandBlockWrapper, cbw);
        }

        device.bulk_out.enqueue(normal_trb(
            cbw_phys,
            size_of::<CommandBlockWrapper>() as u32,
            TRB_IOC,
        ));
        device
            .regs
            .ring_doorbell(device.slot_id as u16, 2 * device.ep_out as u32);

        {
            let mut ev = event_ring.lock();
            if wait_for_transfer_event(&mut ev, &device.regs) != Some(0) {
                boot_log!(
                    "! BOT CBW failed slot={} CDB={:#04x} tag={}",
                    device.slot_id,
                    cbw.cdb[0],
                    { cbw.tag }
                );
                dealloc_dma_frame(cbw_phys);
                dealloc_dma_frame(status_phys);
                return None;
            };
        }

        dealloc_dma_frame(cbw_phys);

        if write {
            device
                .bulk_out
                .enqueue(normal_trb(output_phys, cbw.data_transfer_length, TRB_IOC));
            device
                .regs
                .ring_doorbell(device.slot_id as u16, 2 * device.ep_out as u32);
        } else {
            device.bulk_in.enqueue(normal_trb(
                output_phys,
                cbw.data_transfer_length,
                TRB_IOC | TRB_ISP,
            ));
            device
                .regs
                .ring_doorbell(device.slot_id as u16, 2 * device.ep_in as u32 + 1);
        }

        let data_residue = {
            let mut ev = event_ring.lock();
            let Some(left) = wait_for_transfer_event(&mut ev, &device.regs) else {
                boot_log!(
                    "! BOT data failed slot={} CDB={:#04x} tag={}",
                    device.slot_id,
                    cbw.cdb[0],
                    { cbw.tag }
                );
                dealloc_dma_frame(status_phys);
                return None;
            };
            left
        };

        device
            .bulk_in
            .enqueue(normal_trb(status_phys, 13, TRB_IOC | TRB_ISP));
        device
            .regs
            .ring_doorbell(device.slot_id as u16, 2 * device.ep_in as u32 + 1);

        {
            let mut ev = event_ring.lock();
            let completion = wait_for_transfer_event(&mut ev, &device.regs);
            if completion != Some(0) {
                if completion.is_some() {
                    dealloc_dma_frame(status_phys);
                }
                boot_log!(
                    "! BOT CSW failed slot={} CDB={:#04x} tag={}",
                    device.slot_id,
                    cbw.cdb[0],
                    { cbw.tag }
                );
                return None;
            };
        }

        let csw = unsafe { *(status_virt as *const CommandStatusWrapper) };

        dealloc_dma_frame(status_phys);
        if csw.signature != 0x5342_5355 || csw.tag != cbw.tag || csw.status != 0
            || data_residue != 0 || csw.residue != 0
        {
            boot_log!(
                "! BOT CSW status={} xHC={} residue={} sig={:08x} tag={} expected={} CDB={:#04x}",
                csw.status,
                data_residue,
                { csw.residue },
                { csw.signature },
                { csw.tag },
                { cbw.tag },
                cbw.cdb[0]
            );
            return None;
        }

        return Some(csw);
    }
}

impl BlockDevice for USBMassStorageDevice {
    fn device_type(&self) -> &str {
        "usb-mass-storage"
    }
    fn read_sectors(&self, sector: u64, count: u32, buffer: &mut [u8]) -> Result<(), BlockError> {
        let ss = self.sector_size as u64;
        if count == 0 {
            return Ok(());
        }

        let total_bytes = count as u64 * ss;
        if buffer.len() < total_bytes as usize {
            return Err(BlockError::SystemError);
        }

        let chunk_sectors = 4096 / ss;

        let total = count as u64;
        let frame_count = total.div_ceil(chunk_sectors);

        let mut frames = Vec::with_capacity(frame_count as usize);
        for _ in 0..frame_count {
            match alloc_dma_frame() {
                Some(frame) => frames.push(frame),
                None => {
                    for (phys, _) in &frames {
                        dealloc_dma_frame(*phys);
                    }
                    return Err(BlockError::SystemError);
                }
            }
        }

        let mut result = Ok(());
        for (n, (phys, _)) in frames.iter().enumerate() {
            let mut cdb = [0u8; 16];
            cdb[0] = 0x28; // READ

            let start = n as u64 * chunk_sectors;
            let n_sectors = core::cmp::min(chunk_sectors, total - start);
            let bytes = n_sectors * ss;

            let lba = u32::to_be((sector + start) as u32);
            cdb[2] = lba as u8;
            cdb[3] = (lba >> 8) as u8;
            cdb[4] = (lba >> 16) as u8;
            cdb[5] = (lba >> 24) as u8;

            let transfer_length = u16::to_be(n_sectors as u16);
            cdb[7] = transfer_length as u8;
            cdb[8] = (transfer_length >> 8) as u8;

            let Some(_) = self.bot_command(
                *phys,
                CommandBlockWrapper {
                    signature: 0x43425355,
                    tag: 0,
                    data_transfer_length: bytes as u32,
                    flags: 0x80,
                    lun: 0,
                    cdb_length: 10,
                    cdb,
                },
                false,
            ) else {
                for (phys, _) in &frames {
                    dealloc_dma_frame(*phys);
                }

                boot_log!(
                    "! USB READ(10) lba={} sectors={}",
                    sector + start,
                    n_sectors
                );
                result = Err(BlockError::ReadError);
                break;
            };
        }

        if result.is_ok() {
            let mut copied = 0u64;
            for (_, virt) in &frames {
                let n = core::cmp::min(4096, total_bytes - copied);
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        *virt,
                        buffer.as_mut_ptr().add(copied as usize),
                        n as usize,
                    );
                }
                copied += n;
            }

            for (phys, _) in &frames {
                dealloc_dma_frame(*phys); // do not the memory leak
            }
        }

        result
    }

    fn write_sectors(&self, sector: u64, count: u32, buffer: &[u8]) -> Result<(), BlockError> {
        let ss = self.sector_size as u64;
        if count == 0 {
            return Ok(());
        }

        let total_bytes = count as u64 * ss;
        if buffer.len() < total_bytes as usize {
            return Err(BlockError::SystemError);
        }

        let chunk_sectors = 4096 / ss;

        let total = count as u64;
        let frame_count = total.div_ceil(chunk_sectors);

        let mut frames = Vec::with_capacity(frame_count as usize);
        for _ in 0..frame_count {
            match alloc_dma_frame() {
                Some(frame) => frames.push(frame),
                None => {
                    for (phys, _) in &frames {
                        dealloc_dma_frame(*phys);
                    }
                    return Err(BlockError::SystemError);
                }
            }
        }

        let mut copied = 0u64;
        for (_, virt) in &frames {
            let n = core::cmp::min(4096, total_bytes - copied);
            unsafe {
                core::ptr::copy_nonoverlapping(
                    buffer.as_ptr().add(copied as usize),
                    *virt,
                    n as usize,
                );
            }
            copied += n;
        }

        let mut result = Ok(());
        for (n, (phys, _)) in frames.iter().enumerate() {
            let mut cdb = [0u8; 16];
            cdb[0] = 0x2A; // WRITE

            let start = n as u64 * chunk_sectors;
            let n_sectors = core::cmp::min(chunk_sectors, total - start);
            let bytes = n_sectors * ss;

            let lba = u32::to_be((sector + start) as u32);
            cdb[2] = lba as u8;
            cdb[3] = (lba >> 8) as u8;
            cdb[4] = (lba >> 16) as u8;
            cdb[5] = (lba >> 24) as u8;

            let transfer_length = u16::to_be(n_sectors as u16);
            cdb[7] = transfer_length as u8;
            cdb[8] = (transfer_length >> 8) as u8;

            let Some(_) = self.bot_command(
                *phys,
                CommandBlockWrapper {
                    signature: 0x43425355,
                    tag: 0,
                    data_transfer_length: bytes as u32,
                    flags: 0x00,
                    lun: 0,
                    cdb_length: 10,
                    cdb,
                },
                true,
            ) else {
                result = Err(BlockError::WriteError);
                break;
            };
        }

        for (phys, _) in &frames {
            dealloc_dma_frame(*phys);
        }

        result
    }
    fn sector_size(&self) -> u32 {
        self.sector_size
    }
    fn capacity_sectors(&self) -> u64 {
        self.capacity_sectors
    }
}
