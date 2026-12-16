use core::str::from_utf8;

use alloc::{
    format,
    string::{String, ToString},
    sync::Arc,
    vec::Vec,
};

use crate::{
    driver::io::{
        block::gpt::find_gpt,
        fs::{DirEnt, FileSystem, ext2::fs::Ext2FileSystem, vfs::VFS_INSTANCE},
    },
    println,
};

pub mod ahci;
pub mod gpt;
pub mod nvme;

pub trait PartitionTable {
    fn partitions(&self) -> Result<Vec<Partition>, BlockError>;
}

pub struct Partition {
    pub name: String,
    pub start: u64,
    pub end: u64,
    pub partition_type_guid: u128,
    pub unique_partition_guid: u128,
}

#[derive(Debug)]
pub enum BlockError {
    IOTimeout,
    ReadError,
    WriteError,
    InvalidSector,
    SystemError,
}

pub trait BlockDevice: Send + Sync {
    fn device_type(&self) -> &str;
    fn read_sectors(&self, sector: u64, count: u32, buffer: &mut [u8]) -> Result<(), BlockError>;
    fn write_sectors(&self, sector: u64, count: u32, buffer: &[u8]) -> Result<(), BlockError>;
    fn sector_size(&self) -> u32;
    fn capacity_sectors(&self) -> u64;
}

pub fn initialize_blockdevice(block_device: Arc<dyn BlockDevice>, block_device_num: usize) {
    let block_device = Arc::clone(&block_device);

    let mut partition_num = 0;

    if let Some(partition_table) = find_gpt(block_device.as_ref()) {
        println!(
            "GPT Partition Table: rev={}, guid={} partition_count={}",
            partition_table.revision,
            partition_table.guid,
            partition_table.partitions.len()
        );
        for partition in partition_table.partitions {
            crate::boot_log!(
                "disk{} GPT name={:?} LBA={}..{}",
                block_device_num,
                partition.name,
                partition.start,
                partition.end
            );
            println!(
                "Partition: name={} start={}, end={} type_guid={} unique_guid={}",
                partition.name,
                partition.start,
                partition.end,
                partition.partition_type_guid,
                partition.unique_partition_guid
            );
            if let Ok(filesystem) = Ext2FileSystem::new(partition.start, Arc::clone(&block_device))
            {
                println!("Ext2 Filesystem found");
                match filesystem.list_directory("/") {
                    Ok(contents) => {
                        let mut names = Vec::new();
                        let ptr = contents.as_ptr();
                        let mut n = 0;
                        unsafe {
                            let header = size_of::<DirEnt>();
                            while n + header <= contents.len() {
                                let mut dirent = core::mem::zeroed::<DirEnt>();
                                core::ptr::copy_nonoverlapping(
                                    ptr.add(n),
                                    &mut dirent as *mut DirEnt as *mut u8,
                                    header,
                                );
                                let reclen = dirent.d_reclen as usize;
                                if reclen < header + 1 || n + reclen > contents.len() {
                                    break;
                                }
                                let name_len = reclen - header - 1;
                                names.push(
                                    from_utf8(core::slice::from_raw_parts(
                                        ptr.add(n + header),
                                        name_len,
                                    ))
                                    .unwrap_or("ERROR"),
                                );
                                n += reclen;
                            }
                        }

                        crate::boot_log!(
                            "ext2 / entries={} init={}",
                            names.len(),
                            names.iter().any(|name| *name == "init")
                        );

                        println!("Contents of /: {:?}", names);
                    }
                    Err(err) => {
                        crate::boot_log!("! ext2 list / failed: {:?}", err)
                    }
                }
                #[allow(static_mut_refs)]
                unsafe {
                    let vfs = VFS_INSTANCE.as_mut().unwrap();
                    let mount = if partition.name == "root" {
                        "/".to_string()
                    } else if partition.name == "boot" {
                        "/boot".to_string()
                    } else {
                        if vfs
                            .filesystems
                            .get(&format!("/mnt/{}", partition.name))
                            .is_some()
                        {
                            format!("/mnt/{}p{}", block_device_num, partition_num)
                        } else {
                            format!("/mnt/{}", partition.name)
                        }
                    };
                    if vfs.filesystems.contains_key(&mount) {
                        crate::boot_log!(
                            "! disk{} replaces previous mount {}",
                            block_device_num,
                            mount
                        );
                    }
                    crate::boot_log!(
                        "mount disk{} {:?} -> {}",
                        block_device_num,
                        partition.name,
                        mount
                    );
                    vfs.mount(Arc::new(filesystem), mount);

                    partition_num += 1;
                }
            } else if partition.name == "boot" || partition.name == "root" {
                crate::boot_log!(
                    "! disk{} {:?} failed ext2 probe, skipping mount",
                    block_device_num,
                    partition.name
                );
            }
        }
    }
}
