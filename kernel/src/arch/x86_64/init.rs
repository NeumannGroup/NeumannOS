use crate::{
    arch::x86_64::{
        gdt::load_gdt_x86_64,
        heap::init_heap,
        interrupts::{PICS, init_idt_x86_64},
        kmi::{LAPIC_BASE, setup_kmi},
        paging::{FRAME_ALLOCATOR_X86_64, MMIO_VIRT_BASE, initialize_paging_x86_64, map_mmio},
        syscall::init_syscalls,
    },
    config::TIMER_FREQUENCY_HZ,
    driver::{
        io::{
            block::{
                BlockDevice, ahci::discover_ahci, initialize_blockdevice, nvme::discover_nvme,
            },
            fs::vfs::init_vfs,
            pci::discover_devices,
            usb::{
                discover_xhci, mass_storage::USBMassStorageDevice,
                xhci::device::DeviceType as XHCIDeviceType,
            },
        },
        ipc::init_ipc,
    },
    mm::shm::init_shm,
};

use alloc::{sync::Arc, vec::Vec};
use spin::mutex::Mutex;
use x86_64::{
    VirtAddr,
    instructions::{interrupts, interrupts::without_interrupts, port::Port},
    registers::control::{Cr0, Cr0Flags, Cr4, Cr4Flags},
    structures::paging::OffsetPageTable,
};

use limine::request::{HhdmRepsonse, MemmapResponse};

const PIT_DIVISOR: u16 = (1_193_182_u32 / TIMER_FREQUENCY_HZ as u32) as u16;

pub fn memory_management_init(
    hhdm_response: &HhdmRepsonse,
    memory_map_response: &MemmapResponse,
) -> OffsetPageTable<'static> {
    let physical_offset = VirtAddr::new(hhdm_response.offset);
    let mapper = unsafe { initialize_paging_x86_64(physical_offset) };
    let mut frame_allocator = FRAME_ALLOCATOR_X86_64.lock();
    frame_allocator.initialize(memory_map_response.entries());
    drop(frame_allocator);
    mapper
}

pub fn set_pit_interval() {
    without_interrupts(|| {
        let mut command_port: Port<u8> = Port::new(0x43);
        let mut data_port: Port<u8> = Port::new(0x40);

        unsafe {
            command_port.write(0b00_11_011_0);
            data_port.write((PIT_DIVISOR & 0xFF) as u8); // low byte
            data_port.write(((PIT_DIVISOR >> 8) & 0xFF) as u8); // high byte
        }
    });
}

pub fn init_x86_64<'a>(
    hhdm_response: &HhdmRepsonse,
    memory_map_response: &'a MemmapResponse,
) -> OffsetPageTable<'a> {
    load_gdt_x86_64();

    unsafe {
        // setup SSE (SIMD = Single Instruction, Multiple Data)
        let mut cr0 = Cr0::read();
        cr0.remove(Cr0Flags::EMULATE_COPROCESSOR);
        cr0.insert(Cr0Flags::MONITOR_COPROCESSOR);
        Cr0::write(cr0);

        let mut cr4 = Cr4::read();
        cr4.insert(Cr4Flags::OSFXSR);
        cr4.insert(Cr4Flags::OSXMMEXCPT_ENABLE);
        Cr4::write(cr4);
    }

    init_idt_x86_64();

    init_syscalls();

    unsafe {
        let mut pics = PICS.lock();
        pics.initialize();
    }

    setup_kmi();

    set_pit_interval();

    let mut mapper = memory_management_init(hhdm_response, memory_map_response);

    init_heap(&mut mapper)
        .ok()
        .expect("Failed to initalize heap");

    unsafe {
        use x86_64::registers::model_specific::Msr;
        let mut apic_base = Msr::new(0x1B); // IA32_APIC_BASE
        let val = apic_base.read();
        apic_base.write(val | (1 << 11)); // enable APIC with bit 11

        let apic_phys = val & 0x000F_FFFF_FFFF_F000;
        map_mmio(apic_phys, &mut mapper, 0x1000);
        let apic = (MMIO_VIRT_BASE + apic_phys) as *mut u32;

        core::ptr::write_volatile(apic.add(0xF0 / 4), 0x1FF); // enable SVR
        core::ptr::write_volatile(apic.add(0x80 / 4), 0); // enable TPR
        core::ptr::write_volatile(apic.add(0x350 / 4), 0x10700); // mask LINT0

        map_mmio(0xFEC0_0000, &mut mapper, 0x1000);
        let io = (MMIO_VIRT_BASE + 0xFEC0_0000) as *mut u32;

        let route = |pin: u32, vector: u32| {
            core::ptr::write_volatile(io, 0x11 + pin * 2);
            core::ptr::write_volatile(io.add(4), 0);
            core::ptr::write_volatile(io, 0x10 + pin * 2);
            core::ptr::write_volatile(io.add(4), vector);
        };

        route(2, 32); // PIT
        route(1, 33); // keyboard
        route(12, 44); // mouse

        LAPIC_BASE = MMIO_VIRT_BASE + apic_phys;

        PICS.lock().write_masks(0xFF, 0xFF);
    }

    interrupts::enable();

    init_ipc();
    init_shm();
    init_vfs();

    crate::bootlog::start();
    let pci_devices = discover_devices();
    let hosts = pci_devices
        .iter()
        .filter(|d| (d.class, d.subclass, d.prog_if) == (0x0c, 3, 0x30))
        .count();
    crate::boot_log!(
        "PCI devices={} xHCI candidates={}",
        pci_devices.len(),
        hosts
    );

    let ahci_controllers = discover_ahci(pci_devices.clone(), &mut mapper);
    let mut block_devices = Vec::<Arc<dyn BlockDevice>>::new();
    block_devices.extend(
        ahci_controllers
            .iter()
            .flat_map(|c| c.sata_devices.iter())
            .flatten()
            .map(|d| Arc::new(d.clone()) as Arc<dyn BlockDevice>),
    );

    let sata = block_devices.len();
    let nvme_drives = discover_nvme(pci_devices.clone(), &mut mapper);
    block_devices.extend(
        nvme_drives
            .into_iter()
            .map(|d| Arc::new(d) as Arc<dyn BlockDevice>),
    );

    let nvme = block_devices.len() - sata;
    let xhci_controllers = discover_xhci(pci_devices.clone(), &mut mapper);
    let mut candidates = 0;
    block_devices.extend(
        xhci_controllers
            .iter()
            .flat_map(|c| c.devices.iter())
            .filter(|d| matches!(d.device_type, XHCIDeviceType::MassStorage))
            .filter_map(|d| {
                candidates += 1;
                crate::boot_log!("USB slot={} READ CAPACITY(10)", d.slot_id);
                let mut mass_storage_device = USBMassStorageDevice {
                    device: Mutex::new(d.clone()),
                    sector_size: 0,
                    capacity_sectors: 0,
                    tag: Mutex::new(0),
                };

                if !mass_storage_device.initialize() {
                    crate::boot_log!(
                        "! USB slot={} READ CAPACITY failed, skipping disk",
                        d.slot_id
                    );
                    return None;
                };

                Some(Arc::new(mass_storage_device) as Arc<dyn BlockDevice>)
            }),
    );

    let usb = block_devices.len() - sata - nvme;
    crate::bootlog::summary(format_args!(
        "xHCI ready={}/{}   USB disks={}/{}   SATA={}   NVMe={}   total={}",
        xhci_controllers.len(),
        hosts,
        usb,
        candidates,
        sata,
        nvme,
        block_devices.len()
    ));
    if usb == 0 {
        crate::boot_log!(
            "! No usable USB disks ({} mass storage candidates)",
            candidates
        );
    }
    for (block_device_num, block_device) in block_devices.iter().enumerate() {
        crate::boot_log!(
            "disk{} {} sector_bytes={} sectors={}",
            block_device_num,
            block_device.device_type(),
            block_device.sector_size(),
            block_device.capacity_sectors()
        );

        initialize_blockdevice(Arc::clone(&block_device), block_device_num);
    }

    return mapper;
}
