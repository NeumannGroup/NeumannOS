use crate::config::TIMER_FREQUENCY_HZ;
use crate::driver::io::fs::InodeType;
use crate::driver::io::fs::ext2::{
    DT_BLK, DT_CHR, DT_DIR, DT_FIFO, DT_LNK, DT_REG, DT_SOCK, DT_UNKNOWN,
};
use crate::driver::io::{
    block::BlockDevice,
    fs::{
        DirEnt, FSError, FileSystem,
        ext2::{
            BlockGroupDescriptor, Ext2Inode, Ext2InodeType, Ext2Superblock,
            read_raw_bytes_from_disk, read_u8_from_offset, read_u16_from_offset,
            read_u32_from_offset, write_raw_bytes_to_disk,
        },
    },
};
use crate::driver::timer::TIMER;
use alloc::vec;
use alloc::{sync::Arc, vec::Vec};
use core::f64::math::ceil;

pub struct Ext2FileSystem {
    superblock: Ext2Superblock,
    block_offset: u64,
    block_group_count: u64,
    block_size: u32,
    inode_size: u32,
    zeroed_block: Vec<u8>,
    device: Arc<dyn BlockDevice>,
}

impl Ext2FileSystem {
    pub fn new(sector: u64, block_device: Arc<dyn BlockDevice>) -> Result<Self, FSError> {
        let block_offset = sector * (block_device.sector_size() as u64);
        let superblock_raw_opt = read_raw_bytes_from_disk(
            block_device.clone(),
            block_offset + 1024,
            size_of::<Ext2Superblock>() as u32,
        );

        let superblock_opt = match superblock_raw_opt {
            Some(mut superblock_raw) => {
                Ext2Superblock::from_byte_array(superblock_raw.as_mut_slice())
            }
            _ => {
                crate::boot_log!(
                    "! ext2 superblock read failed at offset {}",
                    block_offset + 1024
                );
                return Err(FSError::IOError);
            }
        };

        let Some(superblock) = superblock_opt else {
            crate::boot_log!("! ext2 superblock decode failed");
            return Err(FSError::IOError);
        };

        if superblock.s_magic != 0xEF53 {
            crate::boot_log!(
                "skip ext2 magic={:#06x} expected=0xef53",
                superblock.s_magic
            );
            return Err(FSError::IOError);
        }

        let block_size = 1024 << superblock.s_log_block_size;
        let block_group_count =
            ceil((superblock.s_blocks_count as f64) / (superblock.s_blocks_per_group as f64))
                as u64;

        let inode_size = if superblock.s_rev_level == 0 || superblock.s_inode_size == 0 {
            128
        } else {
            superblock.s_inode_size as u32
        };

        crate::boot_log!(
            "ext2 block_bytes={} inode_bytes={} groups={}",
            block_size,
            inode_size,
            block_group_count
        );
        Ok(Ext2FileSystem {
            superblock,
            block_size,
            block_group_count,
            inode_size,
            block_offset,
            device: block_device.clone(),
            zeroed_block: vec![0u8; block_size as usize],
        })
    }

    pub fn get_block_group(&self, block_group_n: u64) -> Option<BlockGroupDescriptor> {
        if block_group_n >= self.block_group_count {
            return None;
        }

        let bgdt_block = if self.block_size == 1024 { 2 } else { 1 };
        let bgdt_offset = self.block_offset + bgdt_block * self.block_size as u64;

        let descriptor_offset =
            bgdt_offset + block_group_n * size_of::<BlockGroupDescriptor>() as u64;

        let mut raw = read_raw_bytes_from_disk(
            self.device.clone(),
            descriptor_offset,
            size_of::<BlockGroupDescriptor>() as u32,
        )?;

        BlockGroupDescriptor::from_byte_array(raw.as_mut_slice())
    }

    pub fn write_block_group(&self, block_group_n: u64, data: &[u8]) -> bool {
        if block_group_n >= self.block_group_count {
            return false;
        }

        let bgdt_block = if self.block_size == 1024 { 2 } else { 1 };
        let bgdt_offset = self.block_offset + bgdt_block * self.block_size as u64;

        let descriptor_offset =
            bgdt_offset + block_group_n * size_of::<BlockGroupDescriptor>() as u64;

        write_raw_bytes_to_disk(self.device.clone(), descriptor_offset, data)
    }

    pub fn get_block(&self, fs_block: u32) -> Option<Vec<u8>> {
        let byte_offset = self.block_offset + fs_block as u64 * self.block_size as u64;

        read_raw_bytes_from_disk(self.device.clone(), byte_offset, self.block_size)
    }

    pub fn write_block(&self, fs_block: u32, data: &[u8]) -> bool {
        let byte_offset = self.block_offset + fs_block as u64 * self.block_size as u64;

        write_raw_bytes_to_disk(self.device.clone(), byte_offset, data)
    }

    pub fn get_inode(&self, inode_n: u64) -> Option<Ext2Inode> {
        let inode = inode_n - 1;

        let group = inode / self.superblock.s_inodes_per_group as u64;
        let index = inode % self.superblock.s_inodes_per_group as u64;

        let block_group = self.get_block_group(group)?;

        let inode_offset = index * self.inode_size as u64;

        let block = inode_offset / self.block_size as u64;
        let offset = inode_offset % self.block_size as u64;

        let fs_block = block_group.bg_inode_table as u64 + block;

        let byte_offset = self.block_offset + fs_block * self.block_size as u64;

        let mut block_raw =
            read_raw_bytes_from_disk(self.device.clone(), byte_offset, self.block_size)?;

        let inode_bytes =
            &mut block_raw[offset as usize..offset as usize + self.inode_size as usize];

        Ext2Inode::from_byte_array(inode_bytes)
    }

    fn write_inode(&self, inode_n: u64, new_inode: Ext2Inode) -> bool {
        let inode = inode_n - 1;

        let group = inode / self.superblock.s_inodes_per_group as u64;
        let index = inode % self.superblock.s_inodes_per_group as u64;

        let Some(block_group) = self.get_block_group(group) else {
            return false;
        };

        let inode_offset = index * self.inode_size as u64;

        let block = inode_offset / self.block_size as u64;
        let offset = inode_offset % self.block_size as u64;

        let fs_block = block_group.bg_inode_table as u64 + block;

        let byte_offset = self.block_offset + fs_block * self.block_size as u64 + offset;

        return write_raw_bytes_to_disk(
            self.device.clone(),
            byte_offset,
            new_inode.to_byte_array().as_slice(),
        );
    }

    fn collect_indirect_blocks(
        &self,
        block: u32,
        depth: u32,
        max_blocks: usize,
        out: &mut Vec<u32>,
    ) -> Result<(), FSError> {
        if out.len() >= max_blocks {
            return Ok(());
        }

        let entries_per_block = (self.block_size / 4) as usize;

        if block == 0 {
            let per_entry = entries_per_block.pow(depth - 1);
            let count = core::cmp::min(per_entry, max_blocks - out.len());
            out.resize(out.len() + count, 0);
            return Ok(());
        }

        let block_data = self.get_block(block).ok_or_else(|| {
            crate::boot_trace!(
                "! ext2 indirect block={} depth={} read failed",
                block,
                depth
            );
            FSError::IOError
        })?;

        for chunk in block_data.chunks_exact(4) {
            if out.len() >= max_blocks {
                break;
            }
            let child = u32::from_le_bytes(chunk.try_into().map_err(|_| FSError::IOError)?);

            if depth == 1 {
                out.push(child);
            } else {
                self.collect_indirect_blocks(child, depth - 1, max_blocks, out)?;
            }
        }

        Ok(())
    }

    fn alloc_block(&self) -> Option<u32> {
        for block_group_n in 0..self.block_group_count {
            let Some(mut block_group) = self.get_block_group(block_group_n) else {
                continue;
            };

            let Some(mut block) = self.get_block(block_group.bg_block_bitmap) else {
                continue;
            };

            for (byte_n, byte) in block.iter().enumerate() {
                if *byte == 0xFF {
                    continue;
                }

                for bit in 0..8 {
                    if byte & (1 << bit) == 0 {
                        let fs_block = (block_group_n as u32 * self.superblock.s_blocks_per_group)
                            + byte_n as u32 * 8
                            + bit;

                        if fs_block >= self.superblock.s_blocks_count {
                            return None;
                        }

                        block[byte_n] = byte | (1 << bit);

                        self.write_block(block_group.bg_block_bitmap, &block);

                        block_group.bg_free_blocks_count -= 1;
                        self.write_block_group(block_group_n, &block_group.to_byte_array());
                        // self.superblock.s_free_blocks_count -= 1;

                        self.write_block(fs_block, &self.zeroed_block); // zero the block so it has no garbage data

                        return Some(fs_block);
                    }
                }
            }
        }

        return None;
    }

    fn create_file(&self, _path: &str) -> Result<(), FSError> {
        let _creation_time =
            TIMER.now().elapsed() + TIMER.get_date_at_boot() * TIMER_FREQUENCY_HZ as u64;
        return Err(FSError::NotFound);
    }

    fn traverse_filesystem_tree(&self, path: &str) -> Result<(u64, Ext2Inode), FSError> {
        let path_parts: Vec<&str> = path
            .split("/")
            .filter(|s| !s.is_empty())
            .collect::<Vec<&str>>();

        if path_parts.is_empty() {
            return self
                .get_inode(2)
                .map(|inode| (2, inode))
                .ok_or(FSError::IOError);
        }

        let mut inode;
        let mut inode_n = 2;
        for path_n in 0..path_parts.len() {
            crate::boot_trace!(
                "ext2 lookup directory inode={} name={:?}",
                inode_n,
                path_parts[path_n]
            );
            inode = match self.get_inode(inode_n) {
                Some(inode) => inode,
                None => {
                    crate::boot_trace!("! ext2 cannot read directory inode={}", inode_n);
                    return Err(FSError::IOError);
                }
            };

            match inode.inode_type().unwrap_or(Ext2InodeType::CharDevice) {
                Ext2InodeType::Directory => {
                    let mut dir_found = false;

                    let max_blocks = (inode.i_size as usize)
                        .div_ceil(self.block_size as usize);
                    let mut blocks: Vec<u32> = Vec::with_capacity(max_blocks);

                    for &block in &inode.i_block[..12] {
                        if blocks.len() >= max_blocks {
                            break;
                        }
                        blocks.push(block);
                    }

                    self.collect_indirect_blocks(inode.i_block[12], 1, max_blocks, &mut blocks)?;
                    self.collect_indirect_blocks(inode.i_block[13], 2, max_blocks, &mut blocks)?;
                    self.collect_indirect_blocks(inode.i_block[14], 3, max_blocks, &mut blocks)?;

                    for block in blocks {
                        if block == 0 {
                            continue;
                        }

                        let block_data = match self.get_block(block) {
                            Some(block_data) => block_data,
                            None => {
                                crate::boot_trace!("! ext2 directory block={} read failed", block);
                                return Err(FSError::IOError);
                            }
                        };

                        let mut offset = 0;

                        while offset < block_data.len() {
                            let entry_start = offset;

                            let inode = read_u32_from_offset(block_data.as_slice(), &mut offset)
                                .ok_or(FSError::IOError)?;
                            let rec_len = read_u16_from_offset(block_data.as_slice(), &mut offset)
                                .ok_or(FSError::IOError)?;
                            let name_len = read_u8_from_offset(block_data.as_slice(), &mut offset)
                                .ok_or(FSError::IOError)?;
                            let _file_type =
                                read_u8_from_offset(block_data.as_slice(), &mut offset)
                                    .ok_or(FSError::IOError)?;

                            if inode != 0 {
                                let name_bytes = &block_data[offset..offset + name_len as usize];
                                let name = core::str::from_utf8(name_bytes).unwrap_or("");

                                if name == path_parts[path_n] {
                                    inode_n = inode as u64;
                                    dir_found = true;
                                    break;
                                }
                            }

                            if rec_len == 0 {
                                break;
                            }

                            offset = entry_start + rec_len as usize;
                        }

                        if dir_found {
                            break;
                        }
                    }

                    if !dir_found {
                        crate::boot_trace!(
                            "! ext2 missing {:?} in inode={}",
                            path_parts[path_n],
                            inode_n
                        );
                        return Err(FSError::NotFound);
                    }
                }
                _ => return Err(FSError::InvalidPath),
            };
        }

        return self
            .get_inode(inode_n)
            .map(|inode| (inode_n, inode))
            .ok_or_else(|| {
                crate::boot_trace!("! ext2 cannot read target inode={}", inode_n);
                FSError::IOError
            });
    }

    fn write_direct_blocks(
        &self,
        current_block: &mut u32,
        blocks: &mut [u32],
        data: &[u8],
    ) -> Result<(), FSError> {
        for n in 0..blocks.len() {
            let start = current_block.clone() as usize * self.block_size as usize;

            if start > data.len() {
                break;
            }

            if blocks[n] == 0 {
                blocks[n] = self.alloc_block().ok_or(FSError::IOError)?;
            }

            let end = (start + self.block_size as usize).min(data.len());
            if !self.write_block(blocks[n], &data[start..end]) {
                return Err(FSError::IOError);
            }
            *current_block += 1;
        }

        return Ok(());
    }

    fn write_indirect_blocks(
        &self,
        current_block: &mut u32,
        indirect_block_n: &mut u32,
        data: &[u8],
        depth: u8,
    ) -> Result<(), FSError> {
        if *indirect_block_n == 0 {
            *indirect_block_n = self.alloc_block().ok_or(FSError::IOError)?;
        }

        let Some(indirect_block) = self.get_block(*indirect_block_n) else {
            return Err(FSError::IOError);
        };

        let mut blocks: Vec<u32> = Vec::from_iter(indirect_block.chunks(4).map(|chunks| {
            chunks[0] as u32
                | ((chunks[1] as u32) << 8)
                | ((chunks[2] as u32) << 16)
                | ((chunks[3] as u32) << 24)
        }));

        if depth > 0 {
            let mut block_writes: Vec<(usize, u32)> = Vec::new();
            for (n, block) in blocks.iter().enumerate() {
                let mut actual_block = if *block != 0 {
                    *block
                } else {
                    let allocated_block = self.alloc_block().ok_or(FSError::IOError)?;

                    block_writes.push((n as usize, allocated_block));

                    allocated_block
                };

                self.write_indirect_blocks(current_block, &mut actual_block, data, depth - 1)?;
            }

            for (index, block_to_write) in block_writes {
                blocks[index] = block_to_write;
            }

            self.write_block(*indirect_block_n, unsafe {
                core::slice::from_raw_parts(blocks.as_ptr() as *const u8, blocks.len() * 4)
            })
            .ok_or(FSError::IOError)?;

            return Ok(());
        } else {
            self.write_direct_blocks(current_block, &mut blocks, data)?;
            self.write_block(*indirect_block_n, unsafe {
                core::slice::from_raw_parts(blocks.as_ptr() as *const u8, blocks.len() * 4)
            })
            .ok_or(FSError::IOError)?;
            return Ok(());
        }
    }
}

impl FileSystem for Ext2FileSystem {
    fn read_path(&self, path: &str) -> Result<(InodeType, Vec<u8>), FSError> {
        let (inode_n, inode) = self.traverse_filesystem_tree(path)?;

        crate::boot_trace!(
            "ext2 inode={} mode={:#o} size={} bytes",
            inode_n,
            inode.i_mode,
            inode.i_size
        );

        let Some(inode_type) = inode.inode_type() else {
            return Err(FSError::IOError);
        };

        if inode_type != Ext2InodeType::File {
            return Ok((
                match inode_type {
                    Ext2InodeType::FIFO => InodeType::FIFO,
                    Ext2InodeType::CharDevice => InodeType::CharDevice,
                    Ext2InodeType::Directory => InodeType::Directory,
                    Ext2InodeType::BlockDevice => InodeType::BlockDevice,
                    Ext2InodeType::File => InodeType::File, // not possible but rust requires it
                    Ext2InodeType::SymbolicLink => InodeType::SymbolicLink,
                    Ext2InodeType::UnixSocket => InodeType::UnixSocket,
                },
                Vec::new(),
            ));
        }

        let file_size = inode.i_size as usize;
        let max_blocks = (file_size + self.block_size as usize - 1) / self.block_size as usize;
        let mut blocks: Vec<u32> = Vec::with_capacity(max_blocks);

        for &block in &inode.i_block[..12] {
            if blocks.len() >= max_blocks {
                break;
            }
            blocks.push(block);
        }

        self.collect_indirect_blocks(inode.i_block[12], 1, max_blocks, &mut blocks)?;
        self.collect_indirect_blocks(inode.i_block[13], 2, max_blocks, &mut blocks)?;
        self.collect_indirect_blocks(inode.i_block[14], 3, max_blocks, &mut blocks)?;

        let mut data = Vec::<u8>::with_capacity(file_size);

        for block in blocks {
            if data.len() >= file_size {
                break;
            }

            if block == 0 {
                data.extend_from_slice(&self.zeroed_block);
                continue;
            }

            let block_data = match self.get_block(block) {
                Some(block_data) => block_data,
                None => {
                    crate::boot_trace!("! ext2 file block={} failed at byte={}", block, data.len());
                    return Err(FSError::IOError);
                }
            };

            data.extend_from_slice(&block_data);
        }

        if data.len() < file_size {
            crate::boot_trace!(
                "! ext2 short file read={} expected={}",
                data.len(),
                file_size
            );
        }
        data.truncate(file_size);

        Ok((InodeType::File, data))
    }

    fn write_file(&self, path: &str, data: &[u8]) -> Result<usize, FSError> {
        let result = self.traverse_filesystem_tree(path);

        match result {
            Ok((inode_n, mut inode)) => {
                if inode.inode_type() != Some(Ext2InodeType::File) {
                    return Err(FSError::PermissionDenied);
                }

                let size = data.len() as u32;
                let modification_time =
                    TIMER.now().elapsed() / TIMER_FREQUENCY_HZ as u64 + TIMER.get_date_at_boot();

                let mut current_block = 0;

                self.write_direct_blocks(&mut current_block, &mut inode.i_block[..12], data)?;

                if data.len() > 12 * self.block_size as usize {
                    self.write_indirect_blocks(
                        &mut current_block,
                        &mut inode.i_block[12],
                        data,
                        1,
                    )?;
                }

                if data.len() > (12 + (self.block_size as usize / 4)) * (self.block_size as usize) {
                    self.write_indirect_blocks(
                        &mut current_block,
                        &mut inode.i_block[13],
                        data,
                        2,
                    )?;
                }

                if data.len()
                    > (12 + (self.block_size as usize / 4) + (self.block_size as usize / 4).pow(2))
                        * (self.block_size as usize)
                {
                    self.write_indirect_blocks(
                        &mut current_block,
                        &mut inode.i_block[14],
                        data,
                        3,
                    )?;
                }

                if !self.write_inode(
                    inode_n,
                    Ext2Inode {
                        i_mode: inode.i_mode,
                        i_uid: inode.i_uid,
                        i_size: size,
                        i_atime: inode.i_atime,
                        i_ctime: inode.i_ctime,
                        i_mtime: modification_time as u32,
                        i_dtime: inode.i_dtime,
                        i_gid: inode.i_gid,
                        i_links_count: inode.i_links_count,
                        i_blocks: size.div_ceil(self.block_size) * (self.block_size / 512),
                        i_flags: inode.i_flags,
                        i_osd1: inode.i_osd1,
                        i_block: inode.i_block,
                        i_generation: inode.i_generation,
                        i_file_acl: inode.i_file_acl,
                        i_dir_acl: inode.i_dir_acl,
                        i_faddr: inode.i_faddr,
                        i_osd2: inode.i_osd2,
                    },
                ) {
                    return Err(FSError::IOError);
                };

                return Ok(data.len());
            }
            Err(FSError::NotFound) => {
                self.create_file(path)?;
                return self.write_file(path, data);
            }
            Err(err) => {
                return Err(err);
            }
        }
    }

    fn list_directory(&self, path: &str) -> Result<Vec<u8>, FSError> {
        let (_, final_directory_inode) = self.traverse_filesystem_tree(path)?;

        if final_directory_inode.inode_type() != Some(Ext2InodeType::Directory) {
            return Err(FSError::PermissionDenied);
        }

        let mut entries = Vec::<u8>::new();
        let max_blocks = (final_directory_inode.i_size as usize)
            .div_ceil(self.block_size as usize);
        let mut blocks: Vec<u32> = Vec::with_capacity(max_blocks);

        for &block in &final_directory_inode.i_block[..12] {
            if blocks.len() >= max_blocks {
                break;
            }
            blocks.push(block);
        }

        self.collect_indirect_blocks(final_directory_inode.i_block[12], 1, max_blocks, &mut blocks)?;
        self.collect_indirect_blocks(final_directory_inode.i_block[13], 2, max_blocks, &mut blocks)?;
        self.collect_indirect_blocks(final_directory_inode.i_block[14], 3, max_blocks, &mut blocks)?;

        for block in blocks {
            if block == 0 {
                continue;
            }

            let block_data = match self.get_block(block) {
                Some(block_data) => block_data,
                None => return Err(FSError::IOError),
            };

            let mut offset = 0;

            while offset < block_data.len() {
                let entry_start = offset;

                let inode = read_u32_from_offset(block_data.as_slice(), &mut offset)
                    .ok_or(FSError::IOError)?;
                let rec_len = read_u16_from_offset(block_data.as_slice(), &mut offset)
                    .ok_or(FSError::IOError)?;
                let name_len = read_u8_from_offset(block_data.as_slice(), &mut offset)
                    .ok_or(FSError::IOError)?;
                let file_type = read_u8_from_offset(block_data.as_slice(), &mut offset)
                    .ok_or(FSError::IOError)?;

                if inode != 0 {
                    let name_bytes = &block_data[offset..offset + name_len as usize];

                    let dirent_bytes = unsafe {
                        core::slice::from_raw_parts(
                            &DirEnt {
                                d_ino: inode as u64,
                                d_reclen: size_of::<DirEnt>() as u16 + name_bytes.len() as u16 + 1,
                                d_off: size_of::<DirEnt>() as i64 + name_bytes.len() as i64 + 1,
                                d_type: match file_type {
                                    0 => DT_UNKNOWN,
                                    1 => DT_REG,
                                    2 => DT_DIR,
                                    3 => DT_CHR,
                                    4 => DT_BLK,
                                    5 => DT_FIFO,
                                    6 => DT_SOCK,
                                    7 => DT_LNK,
                                    _ => DT_UNKNOWN,
                                },
                            } as *const DirEnt as *const u8,
                            size_of::<DirEnt>(),
                        )
                    };

                    entries.extend_from_slice(dirent_bytes);
                    entries.extend_from_slice(name_bytes);
                    entries.push(0);
                }

                if rec_len == 0 {
                    break;
                }

                offset = entry_start + rec_len as usize;
            }
        }

        Ok(entries)
    }

    fn create_directory(&self, _path: &str) -> Result<(), FSError> {
        Err(FSError::PermissionDenied)
    }

    fn stat(&self, _path: &str) -> Result<Vec<u8>, FSError> {
        Err(FSError::PermissionDenied)
    }

    fn exists(&self, path: &str) -> bool {
        match self.traverse_filesystem_tree(path) {
            Ok(_) => true,
            Err(_) => false,
        }
    }
}
