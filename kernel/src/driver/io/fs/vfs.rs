use crate::{
    driver::io::fs::{DirEntry, FILE, FileSystem},
    println,
};
use alloc::{
    collections::BTreeMap,
    string::{String, ToString},
    sync::Arc,
    vec::Vec,
};

pub fn get_recursive_structure(path: &str) -> Vec<&str> {
    let mut recursive_structure = Vec::new();
    let mut orig = path;
    loop {
        if orig == "" {
            recursive_structure.push("/");
            break;
        }

        recursive_structure.push(orig);
        let Some(deepest_path) = orig.rfind("/") else {
            break;
        };
        orig = &orig[0..deepest_path];
    }

    return recursive_structure;
}

fn strip_mount_prefix<'a>(path: &'a str, mount: &str) -> &'a str {
    if mount == "/" {
        return path;
    }

    match path.strip_prefix(mount) {
        Some(rest) if rest.is_empty() => "/",
        Some(rest) if rest.starts_with('/') => rest,
        _ => path,
    }
}

pub struct VFS {
    files: Vec<FILE>,
    next_fd: i64,
    pub filesystems: BTreeMap<String, Arc<dyn FileSystem>>,
}

impl VFS {
    pub fn new() -> VFS {
        let mut filesystems = BTreeMap::new();
        VFS {
            files: Vec::new(),
            next_fd: 0,
            filesystems,
        }
    }

    pub fn mount(&mut self, fs: Arc<dyn FileSystem>, path: String) {
        self.filesystems.insert(path, fs);
    }

    pub fn get_filesystem(&self, path: &str) -> Option<Arc<dyn FileSystem>> {
        self.get_filesystem_with_mount(path).map(|(_, fs)| fs)
    }

    fn get_filesystem_with_mount(&self, path: &str) -> Option<(String, Arc<dyn FileSystem>)> {
        for mount_path in get_recursive_structure(path) {
            if let Some(filesystem) = self.filesystems.get(mount_path) {
                return Some((mount_path.to_string(), filesystem.clone()));
            }
        }

        return None;
    }

    fn list_directory(&mut self, path: &str) -> Option<Vec<DirEntry>> {
        let (mount, fs) = match self.get_filesystem_with_mount(path) {
            Some(pair) => pair,
            None => return None,
        };

        if let Some(directory_list) = fs.list_directory(strip_mount_prefix(path, &mount)).ok() {
            return Some(directory_list);
        } else {
            return None;
        }
    }

    fn open(&mut self, path: &str, mode: &str) -> i64 {
        crate::boot_trace!(
            "VFS open {} mounted /boot={} /={}",
            path,
            self.filesystems.contains_key("/boot"),
            self.filesystems.contains_key("/")
        );
        let (mount, fs) = match self.get_filesystem_with_mount(path) {
            Some(pair) => pair,
            None => {
                crate::boot_trace!("! VFS no matching mount for {}", path);
                return -1;
            }
        };
        let relative = strip_mount_prefix(path, &mount);
        crate::boot_trace!("VFS mount={} path={}", mount, relative);

        let is_write = mode.contains("w") || mode.contains("a");

        if let Some(file) = self
            .files
            .iter_mut()
            .find(|file| file.path.as_str() == path)
        {
            file.cursor = 0;
            file.writable = is_write;

            return file.fd;
        }

        let fd = self.next_fd;
        self.next_fd += 1;

        let data = match fs.read_file(relative) {
            Ok(data) => data,
            Err(err) => {
                crate::boot_trace!("! VFS read_file({:?}) failed: {:?}", relative, err);
                return -1;
            }
        };
        crate::boot_trace!("VFS loaded {} bytes fd={}", data.len(), fd);

        let file = FILE {
            path: path.to_string(),
            data: data.to_vec(),
            cursor: 0,
            writable: is_write,
            fd,
            size: data.len(),
        };

        self.files.push(file);

        fd
    }

    fn close(&mut self, fd: i64) -> i32 {
        if let Some(file_pos) = self.files.iter().position(|file| file.fd == fd) {
            self.files.remove(file_pos);
            0
        } else {
            -1
        }
    }

    fn lseek(&mut self, fd: i64, offset: i64, whence: i32) -> i64 {
        let f = match self.files.iter_mut().find(|file| file.fd == fd) {
            Some(f) => f,
            None => return -1,
        };

        let new_pos = match whence {
            0 => {
                if offset < 0 {
                    return -1;
                }
                offset as usize
            }
            1 => {
                let cur = f.cursor as i64;
                let pos = cur.saturating_add(offset);
                if pos < 0 {
                    return -1;
                }
                pos as usize
            }
            2 => {
                let end = f.size as i64;
                let pos = end.saturating_add(offset);
                if pos < 0 {
                    return -1;
                }
                pos as usize
            }
            _ => return -1,
        };

        if new_pos > f.size {
            return -1;
        }

        f.cursor = new_pos;
        f.cursor as i64
    }

    fn read(&mut self, fd: i64, len: usize) -> Option<(*const u8, usize)> {
        if let Some(f) = self.files.iter_mut().find(|file| file.fd == fd) {
            if f.cursor > f.size {
                return Some((f.data.as_ptr(), 0));
            }

            let available = f.size - f.cursor;
            let to_read = len.min(available);

            let src = unsafe { f.data.as_ptr().add(f.cursor) };
            f.cursor = f.cursor.saturating_add(to_read);

            Some((src, to_read))
        } else {
            None
        }
    }

    fn write(&mut self, fd: i64, data: &[u8]) -> Option<usize> {
        let path = {
            let file = self.files.iter_mut().find(|f| f.fd == fd)?;
            if !file.writable {
                return None;
            }
            file.path.clone()
        };

        let (mount, fs) = self.get_filesystem_with_mount(&path)?;

        let file = self.files.iter_mut().find(|f| f.fd == fd)?;
        file.data.extend_from_slice(data);
        file.size = file.data.len();
        fs.write_file(strip_mount_prefix(&file.path, &mount), &file.data);

        Some(data.len())
    }
}

pub static mut VFS_INSTANCE: Option<VFS> = None;

pub fn init_vfs() {
    unsafe { VFS_INSTANCE = Some(VFS::new()) }
}

pub fn vfs_open(path: &str, mode: &str) -> i64 {
    #[allow(static_mut_refs)]
    unsafe {
        VFS_INSTANCE.as_mut().unwrap().open(path, mode)
    }
}

pub fn vfs_close(fd: i64) -> i32 {
    #[allow(static_mut_refs)]
    unsafe {
        VFS_INSTANCE.as_mut().unwrap().close(fd)
    }
}

pub fn vfs_write(ptr: *const u8, size: usize, count: usize, fd: i64) -> Option<usize> {
    if ptr.is_null() {
        return None;
    }

    let len = size.checked_mul(count)?;

    unsafe {
        let slice = core::slice::from_raw_parts(ptr, len);
        #[allow(static_mut_refs)]
        VFS_INSTANCE.as_mut().unwrap().write(fd, slice)
    }
}

pub fn vfs_read(fd: i64, len: usize) -> Option<(*const u8, usize)> {
    #[allow(static_mut_refs)]
    unsafe {
        VFS_INSTANCE.as_mut().unwrap().read(fd, len)
    }
}

pub extern "C" fn vfs_lseek(fd: i64, offset: i64, whence: i32) -> i64 {
    #[allow(static_mut_refs)]
    unsafe {
        VFS_INSTANCE.as_mut().unwrap().lseek(fd, offset, whence)
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn vfs_list_directory(path: &str) -> Option<Vec<DirEntry>> {
    #[allow(static_mut_refs)]
    unsafe {
        VFS_INSTANCE.as_mut().unwrap().list_directory(path)
    }
}
