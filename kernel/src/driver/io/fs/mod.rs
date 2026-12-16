use alloc::{string::String, sync::Arc, vec::Vec};

use crate::arch::linux::types::OpenFlags;

pub mod ext2;
pub mod vfs;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum InodeType {
    FIFO = 0x1000,
    CharDevice = 0x2000,
    Directory = 0x4000,
    BlockDevice = 0x6000,
    File = 0x8000,
    SymbolicLink = 0xA000,
    UnixSocket = 0xC000,
}

#[repr(C)]
#[derive(Clone)]
pub struct Inode {
    pub path: String,
    pub inode_type: InodeType,
    pub size: usize,
    pub data: Vec<u8>,
    pub cursor: usize,
    pub flags: OpenFlags,
    pub fd: i64,
    pub fs: Arc<dyn FileSystem>,
}

impl Inode {
    pub fn new(
        path: String,
        data: Vec<u8>,
        flags: OpenFlags,
        inode_type: InodeType,
        fs: Arc<dyn FileSystem>,
    ) -> Inode {
        Inode {
            path,
            data: data.clone(),
            cursor: 0,
            flags,
            fd: -1,
            size: data.len(),
            inode_type,
            fs,
        }
    }

    pub fn is_dir(&self) -> bool {
        matches!(self.inode_type, InodeType::Directory)
    }

    pub fn writable(&self) -> bool {
        matches!(self.inode_type, InodeType::File) && self.flags.bits() & 0x3 == 1
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DirEnt {
    pub d_ino: u64,
    pub d_off: i64,
    pub d_reclen: u16,
    pub d_type: u8,
}

#[allow(dead_code)]
pub struct Entry {
    is_dir: bool,
    name: String,
    pub size: u64,
}

#[derive(Debug)]
pub enum FSError {
    NotFound,
    PermissionDenied,
    IOError,
    InvalidPath,
}

pub fn normalize_path(mut path: String, working_directory: String) -> String {
    if path.starts_with("./") {
        path = path.replacen("./", &working_directory, 1);
    }

    if path.starts_with("../") {
        path = path.replacen(
            "../",
            &working_directory
                .rsplit_once("/")
                .map(|(b, _)| b)
                .unwrap_or(&working_directory),
            1,
        );
    }

    return path;
}

pub trait FileSystem {
    fn read_path(&self, path: &str) -> Result<(InodeType, Vec<u8>), FSError>;
    fn write_file(&self, path: &str, data: &[u8]) -> Result<usize, FSError>;
    fn list_directory(&self, path: &str) -> Result<Vec<u8>, FSError>;
    fn create_directory(&self, path: &str) -> Result<(), FSError>;
    fn stat(&self, path: &str) -> Result<Vec<u8>, FSError>;
    fn exists(&self, path: &str) -> bool;
}
