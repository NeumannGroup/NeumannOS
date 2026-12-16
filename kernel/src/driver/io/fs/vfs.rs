use crate::{
    arch::linux::types::{Errno, OpenFlags},
    driver::io::fs::{
        DirEntry,
        FSError::{IOError, InvalidPath, NotFound, PermissionDenied},
        FileSystem, Inode,
    },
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
    inodes: Vec<Inode>,
    next_fd: i64,
    pub filesystems: BTreeMap<String, Arc<dyn FileSystem>>,
}

impl VFS {
    pub fn new() -> VFS {
        let filesystems = BTreeMap::new();
        VFS {
            inodes: Vec::new(),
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

    fn list_directory(&mut self, fd: i64) -> Result<Vec<DirEntry>, Errno> {
        let Some(file) = self.inodes.iter_mut().find(|inode| inode.fd == fd) else {
            return Err(Errno::EINVAL);
        };

        let fs = file.fs.clone();

        match fs.list_directory(&file.path) {
            Ok(directory_list) => Ok(directory_list),
            Err(e) => match e {
                NotFound => Err(Errno::ENOENT),
                PermissionDenied => Err(Errno::EACCES),
                InvalidPath => Err(Errno::EINVAL),
                IOError => Err(Errno::EIO),
            },
        }
    }

    fn open(&mut self, path: &str, flags: OpenFlags) -> Result<i64, Errno> {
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
                return Err(Errno::EINVAL);
            }
        };
        let relative = strip_mount_prefix(path, &mount);
        crate::boot_trace!("VFS mount={} path={}", mount, relative);

        if let Some(file) = self
            .inodes
            .iter_mut()
            .find(|inode| inode.path.as_str() == path)
        {
            file.cursor = 0;
            file.flags = flags;

            return Ok(file.fd);
        }

        let fd = self.next_fd;
        self.next_fd += 1;

        let (inode_type, data) = match fs.read_path(relative) {
            Ok((inode_type, data)) => (inode_type, data),
            Err(err) => {
                crate::boot_trace!("! VFS read_file({:?}) failed: {:?}", relative, err);
                return Err(Errno::EIO);
            }
        };
        crate::boot_trace!("VFS loaded {} bytes fd={}", data.len(), fd);

        let file = Inode {
            path: path.to_string(),
            data: data.to_vec(),
            cursor: 0,
            flags,
            fd,
            inode_type: inode_type,
            size: data.len(),
            fs,
        };

        self.inodes.push(file);

        Ok(fd)
    }

    fn close(&mut self, fd: i64) -> Result<(), Errno> {
        if let Some(file_pos) = self.inodes.iter().position(|inode| inode.fd == fd) {
            self.inodes.remove(file_pos);
            Ok(())
        } else {
            Err(Errno::EINVAL)
        }
    }

    fn lseek(&mut self, fd: i64, offset: i64, whence: i32) -> Result<i64, Errno> {
        let f = match self.inodes.iter_mut().find(|inode| inode.fd == fd) {
            Some(f) => f,
            None => return Err(Errno::EINVAL),
        };

        let new_pos = match whence {
            0 => {
                if offset < 0 {
                    return Err(Errno::EINVAL);
                }
                offset as usize
            }
            1 => {
                let cur = f.cursor as i64;
                let pos = cur.saturating_add(offset);
                if pos < 0 {
                    return Err(Errno::EINVAL);
                }
                pos as usize
            }
            2 => {
                let end = f.size as i64;
                let pos = end.saturating_add(offset);
                if pos < 0 {
                    return Err(Errno::EINVAL);
                }
                pos as usize
            }
            _ => return Err(Errno::EINVAL),
        };

        if new_pos > f.size {
            return Err(Errno::EINVAL);
        }

        f.cursor = new_pos;
        Ok(f.cursor as i64)
    }

    fn read(&mut self, fd: i64, len: usize) -> Result<(*const u8, usize), Errno> {
        if let Some(f) = self.inodes.iter_mut().find(|inode| inode.fd == fd) {
            if f.cursor > f.size {
                return Ok((f.data.as_ptr(), 0));
            }

            let available = f.size - f.cursor;
            let to_read = len.min(available);

            let src = unsafe { f.data.as_ptr().add(f.cursor) };
            f.cursor = f.cursor.saturating_add(to_read);

            Ok((src, to_read))
        } else {
            return Err(Errno::EINVAL);
        }
    }

    fn write(&mut self, fd: i64, data: &[u8]) -> Result<usize, Errno> {
        let path = {
            let file = self
                .inodes
                .iter_mut()
                .find(|f| f.fd == fd)
                .ok_or(Errno::EINVAL)?;
            if file.is_dir() {
                return Err(Errno::EISDIR);
            }
            if !file.writable() {
                return Err(Errno::EACCES);
            }
            file.path.clone()
        };

        let (mount, fs) = self.get_filesystem_with_mount(&path).ok_or(Errno::EINVAL)?;

        let file = self
            .inodes
            .iter_mut()
            .find(|f| f.fd == fd)
            .ok_or(Errno::EINVAL)?;

        file.data.extend_from_slice(data);
        file.size = file.data.len();
        fs.write_file(strip_mount_prefix(&file.path, &mount), &file.data)
            .ok()
            .ok_or(Errno::EIO)?;

        Ok(data.len())
    }
}

pub static mut VFS_INSTANCE: Option<VFS> = None;

pub fn init_vfs() {
    unsafe { VFS_INSTANCE = Some(VFS::new()) }
}

pub fn vfs_open(path: &str, flags: OpenFlags) -> Result<i64, Errno> {
    #[allow(static_mut_refs)]
    unsafe {
        VFS_INSTANCE.as_mut().unwrap().open(path, flags)
    }
}

pub fn vfs_close(fd: i64) -> Result<(), Errno> {
    #[allow(static_mut_refs)]
    unsafe {
        VFS_INSTANCE.as_mut().unwrap().close(fd)
    }
}

pub fn vfs_write(ptr: *const u8, count: usize, fd: i64) -> Result<usize, Errno> {
    if ptr.is_null() {
        return Err(Errno::EINVAL);
    }

    unsafe {
        let slice = core::slice::from_raw_parts(ptr, count);
        #[allow(static_mut_refs)]
        VFS_INSTANCE.as_mut().unwrap().write(fd, slice)
    }
}

pub fn vfs_read(fd: i64, len: usize) -> Result<(*const u8, usize), Errno> {
    #[allow(static_mut_refs)]
    unsafe {
        VFS_INSTANCE.as_mut().unwrap().read(fd, len)
    }
}

pub fn vfs_lseek(fd: i64, offset: i64, whence: i32) -> Result<i64, Errno> {
    #[allow(static_mut_refs)]
    unsafe {
        VFS_INSTANCE.as_mut().unwrap().lseek(fd, offset, whence)
    }
}

#[unsafe(no_mangle)]
pub fn vfs_list_directory(fd: i64) -> Result<Vec<DirEntry>, Errno> {
    #[allow(static_mut_refs)]
    unsafe {
        VFS_INSTANCE.as_mut().unwrap().list_directory(fd)
    }
}
