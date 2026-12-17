use alloc::vec::Vec;
use spin::mutex::Mutex;

use crate::driver::io::{
    block::{BlockDevice, BlockError},
    virtio::{
        queue::{VIRTQ_DESC_F_WRITE, VirtQueue, setup_queue},
        transport::VirtioMmio,
    },
};

#[cfg(target_arch = "aarch64")]
use crate::arch::aarch64::paging::{alloc_dma_frame, dealloc_dma_frame};

#[cfg(target_arch = "x86_64")]
use crate::arch::x86_64::paging::{alloc_dma_frame, dealloc_dma_frame};

const VIRTIO_BLK_T_IN: u32 = 0; // read
const VIRTIO_BLK_T_OUT: u32 = 1; // write

#[repr(C)]
struct VirtioBlkReqHeader {
    type_: u32,
    reserved: u32,
    sector: u64,
}

pub struct VirtioBlockDevice {
    device: spin::Mutex<VirtioMmio>,
    capacity_sectors: u64,
    virtio_queue: spin::Mutex<&'static mut VirtQueue>,
    sector_size: u32,
}

impl VirtioBlockDevice {
    fn request(
        &self,
        type_: u32,
        sector: u64,
        data: &mut [u8],
        write: bool,
    ) -> Result<(), BlockError> {
        let mut device = self.device.lock();
        let mut queue = self.virtio_queue.lock();

        let mut chain = Vec::<(u64, u32, u16)>::new();

        let (hdr_phys, hdr_virt) = alloc_dma_frame().ok_or(BlockError::SystemError)?;
        unsafe {
            core::ptr::write(
                hdr_virt as *mut VirtioBlkReqHeader,
                VirtioBlkReqHeader {
                    type_,
                    sector,
                    reserved: 0,
                },
            );
            core::ptr::write_bytes(hdr_virt.add(16), 0xFF, 1); // status
        }

        let total = data.len();
        let frame_count = (total + 4095) / 4096;

        let mut frames = Vec::with_capacity(frame_count);
        for _ in 0..frame_count {
            let (phys, virt) = alloc_dma_frame().ok_or(BlockError::SystemError)?;
            frames.push((phys, virt));
        }

        if write {
            let mut copied = 0;
            for (_, virt) in &frames {
                let n = core::cmp::min(4096, total - copied);
                unsafe {
                    core::ptr::copy_nonoverlapping(data.as_ptr().add(copied), *virt, n);
                }
                copied += n;
            }
        }

        chain.push((hdr_phys, size_of::<VirtioBlkReqHeader>() as u32, 0));

        let data_flags = if write { 0 } else { VIRTQ_DESC_F_WRITE };
        let mut remainining = total;
        for (phys, _) in &frames {
            let len = core::cmp::min(remainining as u32, 4096);
            chain.push((*phys, len, data_flags));
            remainining -= len as usize;
        }

        chain.push((hdr_phys + 16, 1, VIRTQ_DESC_F_WRITE));

        let head = queue
            .add_chain(chain.as_slice(), true)
            .ok_or(BlockError::SystemError)?;
        queue.notify(&mut device, 0);

        loop {
            if let Some((id, _)) = queue.pop_used() {
                if id == head {
                    break;
                }
            }
            core::hint::spin_loop();
        }

        let status = unsafe { core::ptr::read_volatile(hdr_virt.add(16)) };

        if !write {
            let mut copied = 0;

            for (_, virt) in &frames {
                let n = core::cmp::min(4096, total - copied);
                unsafe {
                    core::ptr::copy_nonoverlapping(*virt, data.as_mut_ptr().add(copied), n);
                }
                copied += n;
            }
        }

        for (phys, _) in &frames {
            dealloc_dma_frame(*phys); // do not the memory leak
        }

        queue.free_chain(head);
        dealloc_dma_frame(hdr_phys);

        if status != 0 {
            return Err(BlockError::ReadError);
        }

        Ok(())
    }
}

impl BlockDevice for VirtioBlockDevice {
    fn read_sectors(&self, sector: u64, count: u32, buffer: &mut [u8]) -> Result<(), BlockError> {
        self.request(
            VIRTIO_BLK_T_IN,
            sector,
            &mut buffer[..count as usize * 512],
            false,
        )
    }
    fn write_sectors(&self, sector: u64, count: u32, buffer: &[u8]) -> Result<(), BlockError> {
        let mut data = buffer[..count as usize * 512].to_vec();
        self.request(VIRTIO_BLK_T_OUT, sector, &mut data, true)
    }
    fn sector_size(&self) -> u32 {
        self.sector_size
    }
    fn capacity_sectors(&self) -> u64 {
        self.capacity_sectors
    }
    fn device_type(&self) -> &str {
        "virtio-block"
    }
}

pub fn setup_block_device(device: VirtioMmio) -> VirtioBlockDevice {
    let capacity_low = device.read_at(0x100);
    let capacity_high = device.read_at(0x104);
    let (queue_phys, queue_virt) = alloc_dma_frame().expect("virtio block queue");
    let queue: &'static mut VirtQueue = unsafe {
        let q = queue_virt as *mut VirtQueue;
        core::ptr::write(q, VirtQueue::new());
        &mut *q
    };
    let mut blockdevice = VirtioBlockDevice {
        device: Mutex::new(device),
        capacity_sectors: (capacity_low as u64) | ((capacity_high as u64) << 32),
        sector_size: 512,
        virtio_queue: Mutex::new(queue),
    };

    setup_queue(&device, 0, blockdevice.virtio_queue.get_mut(), queue_phys);

    return blockdevice;
}

pub fn read_block_device_name(_device: &VirtioMmio) -> &str {
    return "virtio-blk";
}
