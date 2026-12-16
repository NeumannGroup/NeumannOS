use crate::driver::io::block::BlockDevice;
use crate::println;
use alloc::vec;
use alloc::{sync::Arc, vec::Vec};

pub mod fs;

pub const DT_UNKNOWN: u8 = 0; // filesystem doesn't support d_type
pub const DT_FIFO: u8 = 1; // named pipe
pub const DT_CHR: u8 = 2; // character device
pub const DT_DIR: u8 = 4; // directory
pub const DT_BLK: u8 = 6; // block device
pub const DT_REG: u8 = 8; // regular file
pub const DT_LNK: u8 = 10; // symbolic link
pub const DT_SOCK: u8 = 12; // socket

#[derive(Debug, Clone, Copy, PartialEq)]
enum Ext2InodeType {
    FIFO = 0x1000,
    CharDevice = 0x2000,
    Directory = 0x4000,
    BlockDevice = 0x6000,
    File = 0x8000,
    SymbolicLink = 0xA000,
    UnixSocket = 0xC000,
}

pub fn read_u32_from_offset(buf: &[u8], off: &mut usize) -> Option<u32> {
    let value = u32::from_le_bytes(buf[*off..*off + 4].try_into().ok()?);
    *off += 4;
    return Some(value);
}

pub fn read_u16_from_offset(buf: &[u8], off: &mut usize) -> Option<u16> {
    let value = u16::from_le_bytes(buf[*off..*off + 2].try_into().ok()?);
    *off += 2;
    return Some(value);
}

pub fn read_u8_from_offset(buf: &[u8], off: &mut usize) -> Option<u8> {
    let value = u8::from_le_bytes(buf[*off..*off + 1].try_into().ok()?);
    *off += 1;
    return Some(value);
}

pub fn read_raw_bytes_from_disk(
    device: Arc<dyn BlockDevice>,
    offset: u64,
    size: u32,
) -> Option<Vec<u8>> {
    let sector_size = device.sector_size() as u64;
    let sector = offset / sector_size;
    let start = (offset % sector_size) as usize;
    let total = start + size as usize;
    let count = total.div_ceil(sector_size as usize) as u32;

    let mut buffer_vec = vec![0u8; count as usize * sector_size as usize];

    match device.read_sectors(sector, count, buffer_vec.as_mut_slice()) {
        Err(error) => {
            crate::boot_log!(
                "! {} LBA={} count={} offset={} {:?}",
                device.device_type(),
                sector,
                count,
                offset,
                error
            );
            None
        }
        _ => Some(buffer_vec[start..start + size as usize].to_vec()),
    }
}

pub fn write_raw_bytes_to_disk(device: Arc<dyn BlockDevice>, offset: u64, data: &[u8]) -> bool {
    let sector_size = device.sector_size() as u64;
    let start_sector = offset / sector_size;
    let start = (offset % sector_size) as usize;
    let total = start + data.len();
    let count = total.div_ceil(sector_size as usize) as u32;

    let mut buffer_vec = vec![0u8; count as usize * sector_size as usize];

    if device
        .read_sectors(start_sector, count, buffer_vec.as_mut_slice())
        .is_err()
    {
        return false;
    }

    buffer_vec[start..start + data.len()].copy_from_slice(data);

    match device.write_sectors(start_sector, count, &buffer_vec) {
        Ok(()) => true,
        Err(error) => {
            println!("write_sectors failed: {:?}", error);
            false
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone)]
pub struct Ext2Inode {
    i_mode: u16,
    i_uid: u16,
    i_size: u32,
    i_atime: u32,
    i_ctime: u32,
    i_mtime: u32,
    i_dtime: u32,
    i_gid: u16,
    i_links_count: u16,
    i_blocks: u32,
    i_flags: u32,
    i_osd1: u32,
    i_block: [u32; 15],
    i_generation: u32,
    i_file_acl: u32,
    i_dir_acl: u32,
    i_faddr: u32,
    i_osd2: [u8; 12],
}

impl Ext2Inode {
    fn from_byte_array(byte_array: &mut [u8]) -> Option<Self> {
        let mut off = 0;
        Some(Self {
            i_mode: read_u16_from_offset(byte_array, &mut off)?,
            i_uid: read_u16_from_offset(byte_array, &mut off)?,
            i_size: read_u32_from_offset(byte_array, &mut off)?,
            i_atime: read_u32_from_offset(byte_array, &mut off)?,
            i_ctime: read_u32_from_offset(byte_array, &mut off)?,
            i_mtime: read_u32_from_offset(byte_array, &mut off)?,
            i_dtime: read_u32_from_offset(byte_array, &mut off)?,
            i_gid: read_u16_from_offset(byte_array, &mut off)?,
            i_links_count: read_u16_from_offset(byte_array, &mut off)?,
            i_blocks: read_u32_from_offset(byte_array, &mut off)?,
            i_flags: read_u32_from_offset(byte_array, &mut off)?,
            i_osd1: read_u32_from_offset(byte_array, &mut off)?,
            i_block: {
                let mut block_list: [u32; 15] = [0u32; 15];

                for n in 0..15 {
                    block_list[n] = read_u32_from_offset(byte_array, &mut off)?
                }

                block_list
            },
            i_generation: read_u32_from_offset(byte_array, &mut off)?,
            i_file_acl: read_u32_from_offset(byte_array, &mut off)?,
            i_dir_acl: read_u32_from_offset(byte_array, &mut off)?,
            i_faddr: read_u32_from_offset(byte_array, &mut off)?,
            i_osd2: {
                let osd2 = byte_array[off..off + 12].try_into().ok()?;
                osd2
            },
        })
    }

    fn to_byte_array(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(128);

        fn push_u16(out: &mut Vec<u8>, value: u16) {
            out.extend_from_slice(&value.to_le_bytes());
        }

        fn push_u32(out: &mut Vec<u8>, value: u32) {
            out.extend_from_slice(&value.to_le_bytes());
        }

        push_u16(&mut out, self.i_mode);
        push_u16(&mut out, self.i_uid);
        push_u32(&mut out, self.i_size);
        push_u32(&mut out, self.i_atime);
        push_u32(&mut out, self.i_ctime);
        push_u32(&mut out, self.i_mtime);
        push_u32(&mut out, self.i_dtime);
        push_u16(&mut out, self.i_gid);
        push_u16(&mut out, self.i_links_count);
        push_u32(&mut out, self.i_blocks);
        push_u32(&mut out, self.i_flags);
        push_u32(&mut out, self.i_osd1);

        for &block in &self.i_block {
            push_u32(&mut out, block);
        }

        push_u32(&mut out, self.i_generation);
        push_u32(&mut out, self.i_file_acl);
        push_u32(&mut out, self.i_dir_acl);
        push_u32(&mut out, self.i_faddr);
        out.extend_from_slice(&self.i_osd2);

        out
    }

    fn inode_type(&self) -> Option<Ext2InodeType> {
        match self.i_mode & 0xF000 {
            0x1000 => Some(Ext2InodeType::FIFO),
            0x2000 => Some(Ext2InodeType::CharDevice),
            0x4000 => Some(Ext2InodeType::Directory),
            0x6000 => Some(Ext2InodeType::BlockDevice),
            0x8000 => Some(Ext2InodeType::File),
            0xA000 => Some(Ext2InodeType::SymbolicLink),
            0xC000 => Some(Ext2InodeType::UnixSocket),
            _ => None,
        }
    }
}

#[repr(C)]
pub struct BlockGroupDescriptor {
    bg_block_bitmap: u32,
    bg_inode_bitmap: u32,
    bg_inode_table: u32,
    bg_free_blocks_count: u16,
    bg_free_inodes_count: u16,
    bg_used_dirs_count: u16,
    bg_pad: u16,
    bg_reserved: [u8; 12],
}

impl BlockGroupDescriptor {
    fn from_byte_array(byte_array: &mut [u8]) -> Option<Self> {
        let mut off = 0;
        Some(Self {
            bg_block_bitmap: read_u32_from_offset(byte_array, &mut off)?,
            bg_inode_bitmap: read_u32_from_offset(byte_array, &mut off)?,
            bg_inode_table: read_u32_from_offset(byte_array, &mut off)?,
            bg_free_blocks_count: read_u16_from_offset(byte_array, &mut off)?,
            bg_free_inodes_count: read_u16_from_offset(byte_array, &mut off)?,
            bg_used_dirs_count: read_u16_from_offset(byte_array, &mut off)?,
            bg_pad: read_u16_from_offset(byte_array, &mut off)?,
            bg_reserved: {
                let reserved = byte_array[off..off + 12].try_into().ok()?;
                reserved
            },
        })
    }

    fn to_byte_array(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(32);

        fn push_u8(out: &mut Vec<u8>, value: u8) {
            out.extend_from_slice(&value.to_le_bytes());
        }

        fn push_u16(out: &mut Vec<u8>, value: u16) {
            out.extend_from_slice(&value.to_le_bytes());
        }

        fn push_u32(out: &mut Vec<u8>, value: u32) {
            out.extend_from_slice(&value.to_le_bytes());
        }

        push_u32(&mut out, self.bg_block_bitmap);
        push_u32(&mut out, self.bg_inode_bitmap);
        push_u32(&mut out, self.bg_inode_table);

        push_u16(&mut out, self.bg_free_blocks_count);
        push_u16(&mut out, self.bg_free_inodes_count);
        push_u16(&mut out, self.bg_used_dirs_count);
        push_u16(&mut out, self.bg_pad);

        for something in self.bg_reserved {
            push_u8(&mut out, something);
        }

        out
    }
}

#[repr(C)]
struct Ext2Superblock {
    s_inodes_count: u32,
    s_blocks_count: u32,
    s_r_blocks_count: u32,
    s_free_blocks_count: u32,
    s_free_inodes_count: u32,
    s_first_data_block: u32,
    s_log_block_size: u32,
    s_log_frag_size: u32,
    s_blocks_per_group: u32,
    s_frags_per_group: u32,
    s_inodes_per_group: u32,
    s_mtime: u32,
    s_wtime: u32,
    s_mnt_count: u16,
    s_max_mnt_count: u16,
    s_magic: u16,
    s_state: u16,
    s_errors: u16,
    s_minor_rev_level: u16,
    s_lastcheck: u32,
    s_checkinterval: u32,
    s_creator_os: u32,
    s_rev_level: u32,
    s_def_resuid: u16,
    s_def_resgid: u16,
    s_first_ino: u32,
    s_inode_size: u16,
}

impl Ext2Superblock {
    fn from_byte_array(byte_array: &mut [u8]) -> Option<Self> {
        let mut off = 0;
        Some(Self {
            s_inodes_count: read_u32_from_offset(byte_array, &mut off)?,
            s_blocks_count: read_u32_from_offset(byte_array, &mut off)?,
            s_r_blocks_count: read_u32_from_offset(byte_array, &mut off)?,
            s_free_blocks_count: read_u32_from_offset(byte_array, &mut off)?,
            s_free_inodes_count: read_u32_from_offset(byte_array, &mut off)?,
            s_first_data_block: read_u32_from_offset(byte_array, &mut off)?,
            s_log_block_size: read_u32_from_offset(byte_array, &mut off)?,
            s_log_frag_size: read_u32_from_offset(byte_array, &mut off)?,
            s_blocks_per_group: read_u32_from_offset(byte_array, &mut off)?,
            s_frags_per_group: read_u32_from_offset(byte_array, &mut off)?,
            s_inodes_per_group: read_u32_from_offset(byte_array, &mut off)?,
            s_mtime: read_u32_from_offset(byte_array, &mut off)?,
            s_wtime: read_u32_from_offset(byte_array, &mut off)?,
            s_mnt_count: read_u16_from_offset(byte_array, &mut off)?,
            s_max_mnt_count: read_u16_from_offset(byte_array, &mut off)?,
            s_magic: read_u16_from_offset(byte_array, &mut off)?,
            s_state: read_u16_from_offset(byte_array, &mut off)?,
            s_errors: read_u16_from_offset(byte_array, &mut off)?,
            s_minor_rev_level: read_u16_from_offset(byte_array, &mut off)?,
            s_lastcheck: read_u32_from_offset(byte_array, &mut off)?,
            s_checkinterval: read_u32_from_offset(byte_array, &mut off)?,
            s_creator_os: read_u32_from_offset(byte_array, &mut off)?,
            s_rev_level: read_u32_from_offset(byte_array, &mut off)?,
            s_def_resuid: read_u16_from_offset(byte_array, &mut off)?,
            s_def_resgid: read_u16_from_offset(byte_array, &mut off)?,
            s_first_ino: read_u32_from_offset(byte_array, &mut off)?,
            s_inode_size: read_u16_from_offset(byte_array, &mut off)?,
        })
    }
}
