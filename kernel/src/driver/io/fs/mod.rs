use alloc::{string::String, vec::Vec};

pub mod ext2;
pub mod vfs;

#[repr(C)]
#[derive(Clone, Debug)]
pub struct FILE {
    pub path: String,
    pub size: usize,
    pub data: Vec<u8>,
    pub cursor: usize,
    pub writable: bool,
    pub fd: i64,
}

impl FILE {
    pub fn new(path: String, data: Vec<u8>, writable: bool) -> FILE {
        FILE {
            path,
            data: data.clone(),
            cursor: 0,
            writable,
            fd: -1,
            size: data.len(),
        }
    }
}

#[repr(C)]
#[derive(Debug)]
pub struct DirEntry {
    pub name_len: u8,
    pub name: [u8; 255],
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
    fn read_file(&self, path: &str) -> Result<Vec<u8>, FSError>;
    fn write_file(&self, path: &str, data: &[u8]) -> Result<usize, FSError>;
    fn list_directory(&self, path: &str) -> Result<Vec<DirEntry>, FSError>;
    fn create_directory(&self, path: &str) -> Result<(), FSError>;
    fn stat(&self, path: &str) -> Result<Vec<u8>, FSError>;
    fn exists(&self, path: &str) -> bool;
}
