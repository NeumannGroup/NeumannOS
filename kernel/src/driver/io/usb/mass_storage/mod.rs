use alloc::vec::Vec;
use spin::mutex::Mutex;

use crate::{
    boot_log,
    driver::io::{
        block::{BlockDevice, BlockError},
        usb::{
            mass_storage::scsi::{CommandBlockWrapper, CommandStatusWrapper},
            xhci::{
                context::EpCtx,
                device::XHCIDevice,
                ring::{Ring, TransferError, wait_for_transfer_event},
                trb::{TRB, TRB_IOC, TRB_ISP, normal_trb},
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

#[derive(Debug, PartialEq)]
enum Phase {
    Cbw,
    DataIn,
    DataOut,
    Csw,
}

struct Frame {
    phys: u64,
    virt: *mut u8,
    pending: bool,
}

impl Frame {
    fn new() -> Option<Self> {
        let (phys, virt) = alloc_dma_frame()?;

        Some(Self {
            phys,
            virt,
            pending: false,
        })
    }

    fn transfer(
        &mut self,
        dev: &mut XHCIDevice,
        events: &mut Ring,
        len: u32,
        phase: Phase,
    ) -> Option<u32> {
        let (ring, dci, flags) = if matches!(phase, Phase::DataIn | Phase::Csw) {
            (&mut dev.bulk_in, 2 * dev.ep_in + 1, TRB_IOC | TRB_ISP)
        } else {
            (&mut dev.bulk_out, 2 * dev.ep_out, TRB_IOC)
        };

        let ptr = ring.phys + ring.enqueue as u64 * size_of::<TRB>() as u64;

        self.pending = true;

        ring.enqueue(normal_trb(self.phys, len, flags));
        dev.regs.ring_doorbell(dev.slot_id as u16, dci as u32);

        let result = wait_for_transfer_event(events, &dev.regs, dev.slot_id, dci, Some(ptr));

        self.pending = result == Err(TransferError::Timeout);

        if result.is_err() {
            let addr = dev.output_ctx + dci as u64 * dev.stride as u64;
            let ep = unsafe { core::ptr::read_volatile(addr as *const EpCtx) };

            boot_log!(
                "! BOT {:?} port={} trb={:#x} ep state={} mps={} deq={:#x}",
                phase,
                dev.port,
                ptr,
                ep.ep_info & 7,
                ep.ep_info2 >> 16,
                ep.deq_ptr
            );
        }

        let left = result.ok()?;

        if left != 0 && phase != Phase::DataIn {
            boot_log!("! short BOT {:?} residue={}", phase, left);
            return None;
        }

        len.checked_sub(left)
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        if !self.pending {
            dealloc_dma_frame(self.phys);
        }
    }
}

impl USBMassStorageDevice {
    pub fn initialize(&mut self) -> bool {
        let Some(mut data) = Frame::new() else {
            return false;
        };

        let mut cdb = [0; 16];
        cdb[0] = 0x25;

        let capacity = CommandBlockWrapper {
            signature: 0x43425355,
            tag: 0,
            data_transfer_length: 8,
            flags: 0x80,
            lun: 0,
            cdb_length: 10,
            cdb,
        };

        for attempt in 1..=3 {
            match self.bot_command(&mut data, capacity) {
                Some((0, 8)) => {
                    let bytes = unsafe { core::ptr::read_volatile(data.virt.cast::<[u8; 8]>()) };

                    let last = u32::from_be_bytes(bytes[..4].try_into().unwrap());
                    let size = u32::from_be_bytes(bytes[4..].try_into().unwrap());

                    boot_log!("USB READ CAPACITY last_lba={} sector_bytes={}", last, size);

                    if last == u32::MAX || size == 0 || size > 4096 || 4096 % size != 0 {
                        boot_log!("! unsupported USB geometry");
                        return false;
                    }

                    self.capacity_sectors = last as u64 + 1;
                    self.sector_size = size;

                    return true;
                }
                Some((1, _)) => {}
                _ => return false,
            }

            let mut sense = [0; 16];
            sense[0] = 3;
            sense[4] = 18;

            let Some((0, n)) = self.bot_command(
                &mut data,
                CommandBlockWrapper {
                    cdb: sense,
                    cdb_length: 6,
                    data_transfer_length: 18,
                    ..capacity
                },
            ) else {
                return false;
            };

            let b = unsafe { core::slice::from_raw_parts(data.virt, n as usize) };

            let (key, asc, ascq) = match b.first().map(|x| x & 0x7f) {
                Some(0x70 | 0x71) if n >= 14 && b[7] >= 6 => (b[2] & 15, b[12], b[13]),
                Some(0x72 | 0x73) if n >= 8 => (b[1] & 15, b[2], b[3]),
                _ => return false,
            };

            boot_log!("USB sense key={:02x} ASC={:02x}/{:02x}", key, asc, ascq);

            if attempt == 3 || !(key == 6 || (key, asc, ascq) == (2, 4, 1)) {
                return false;
            }

            if key == 2 {
                let regs = self.device.lock().regs;
                let mf = || regs.read32(regs.rtsoff as u64);
                let start = mf();

                if !crate::util::wait_until(
                    || (mf().wrapping_sub(start) & 0x3fff) >= 800,
                    10_000_000,
                ) {
                    return false;
                }
            }

            boot_log!("USB retry READ CAPACITY(10) attempt={}", attempt + 1);
        }

        false
    }

    fn bot_command(&self, data: &mut Frame, mut cbw: CommandBlockWrapper) -> Option<(u8, u32)> {
        let mut dev = self.device.lock();

        if dev.needs_reset {
            return None;
        }

        let mut wrapper = Frame::new()?;

        let mut tag = self.tag.lock();
        cbw.tag = *tag;
        *tag = tag.wrapping_add(1);
        drop(tag);

        let shared = dev.event_ring.clone();
        let mut events = shared.lock();

        dev.needs_reset = true;

        unsafe {
            core::ptr::write_volatile(wrapper.virt.cast::<CommandBlockWrapper>(), cbw);
        }

        wrapper.transfer(
            &mut dev,
            &mut events,
            size_of::<CommandBlockWrapper>() as u32,
            Phase::Cbw,
        )?;

        let input = cbw.flags & 0x80 != 0;
        let len = cbw.data_transfer_length;

        let got = data.transfer(
            &mut dev,
            &mut events,
            len,
            if input { Phase::DataIn } else { Phase::DataOut },
        )?;

        wrapper.transfer(
            &mut dev,
            &mut events,
            size_of::<CommandStatusWrapper>() as u32,
            Phase::Csw,
        )?;

        let csw = unsafe { core::ptr::read_volatile(wrapper.virt.cast::<CommandStatusWrapper>()) };

        if csw.signature != 0x53425355 || csw.tag != cbw.tag || csw.status > 1 || csw.residue > len
        {
            boot_log!(
                "! invalid CSW sig={:08x} tag={} expected={} status={} residue={}",
                { csw.signature },
                { csw.tag },
                { cbw.tag },
                csw.status,
                { csw.residue }
            );

            return None;
        }

        dev.needs_reset = false;

        let valid = got.min(len - csw.residue);

        if csw.status != 0 || valid != len {
            boot_log!(
                "! BOT CDB={:#04x} status={} xHC={} CSW residue={}",
                cbw.cdb[0],
                csw.status,
                len - got,
                { csw.residue }
            );
        }

        Some((csw.status, valid))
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
            frames.push(Frame::new().ok_or(BlockError::SystemError)?);
        }

        let mut result = Ok(());
        for (n, frame) in frames.iter_mut().enumerate() {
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

            if self.bot_command(
                frame,
                CommandBlockWrapper {
                    signature: 0x43425355,
                    tag: 0,
                    data_transfer_length: bytes as u32,
                    flags: 0x80,
                    lun: 0,
                    cdb_length: 10,
                    cdb,
                },
            ) != Some((0, bytes as u32))
            {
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
            for frame in &frames {
                let n = core::cmp::min(4096, total_bytes - copied);
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        frame.virt,
                        buffer.as_mut_ptr().add(copied as usize),
                        n as usize,
                    );
                }
                copied += n;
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
            frames.push(Frame::new().ok_or(BlockError::SystemError)?);
        }

        let mut copied = 0u64;
        for frame in &frames {
            let n = core::cmp::min(4096, total_bytes - copied);
            unsafe {
                core::ptr::copy_nonoverlapping(
                    buffer.as_ptr().add(copied as usize),
                    frame.virt,
                    n as usize,
                );
            }
            copied += n;
        }

        let mut result = Ok(());
        for (n, frame) in frames.iter_mut().enumerate() {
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

            if self.bot_command(
                frame,
                CommandBlockWrapper {
                    signature: 0x43425355,
                    tag: 0,
                    data_transfer_length: bytes as u32,
                    flags: 0x00,
                    lun: 0,
                    cdb_length: 10,
                    cdb,
                },
            ) != Some((0, bytes as u32))
            {
                result = Err(BlockError::WriteError);
                break;
            };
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
