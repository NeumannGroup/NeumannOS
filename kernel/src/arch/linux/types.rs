use bitflags::bitflags;

#[allow(non_camel_case_types)]
#[repr(isize)]
pub enum Errno {
    EPERM = 1,
    ENOENT = 2,
    ESRCH = 3,
    EINTR = 4,
    EIO = 5,
    ENXIO = 6,
    E2BIG = 7,
    ENOEXEC = 8,
    EBADF = 9,
    ECHILD = 10,
    EAGAIN = 11,
    ENOMEM = 12,
    EACCES = 13,
    EFAULT = 14,
    EBUSY = 16,
    EEXIST = 17,
    EXDEV = 18,
    ENODEV = 19,
    ENOTDIR = 20,
    EISDIR = 21,
    EINVAL = 22,
    ENFILE = 23,
    EMFILE = 24,
    ENOTTY = 25,
    ETXTBSY = 26,
    EFBIG = 27,
    ENOSPC = 28,
    ESPIPE = 29,
    EROFS = 30,
    EMLINK = 31,
    EPIPE = 32,
    EDOM = 33,
    ERANGE = 34,
    EDEADLK = 35,
    ENAMETOOLONG = 36,
    ENOSYS = 38,
    ENOTEMPTY = 39,
    ELOOP = 40,
    EBADMSG = 74,
    EOVERFLOW = 75,
    EILSEQ = 84,
    EOPNOTSUPP = 95,
    ESTALE = 116,
    ECANCELED = 125,
    EOWNERDEAD = 130,
    ENOTRECOVERABLE = 131,
}

bitflags! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct OpenFlags: u32 {
        const O_WRONLY   = 0x1;
        const O_RDWR     = 0x2;
        const O_CREAT    = 0x40;
        const O_EXCL     = 0x80;
        const O_TRUNC    = 0x200;
        const O_APPEND   = 0x400;
        const O_NONBLOCK = 0x800;
        const O_CLOEXEC  = 0x80000;
    }
}

impl OpenFlags {
    pub const O_RDONLY: OpenFlags = OpenFlags::empty();

    pub fn access_mode(self) -> u32 {
        self.bits() & 0x3
    }

    pub fn vfs_mode(self) -> Option<&'static str> {
        match self.access_mode() {
            0 => Some("r"),
            1 => Some("w"),
            2 => Some("r+"),
            _ => None,
        }
    }
}

#[repr(C)]
pub struct Timeval {
    pub tv_sec: i64,
    pub tv_usec: i64,
}
