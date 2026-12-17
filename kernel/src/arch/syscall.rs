#[cfg(target_arch = "x86_64")]
use crate::arch::arch::FRAME_ALLOCATOR;
#[cfg(target_arch = "x86_64")]
use crate::arch::x86_64::paging::create_and_map_multiple_pages;
use alloc::{string::String, vec, vec::Vec};
use core::{cmp::Reverse, sync::atomic::Ordering};

#[cfg(target_arch = "x86_64")]
use x86_64::{
    PhysAddr, VirtAddr,
    structures::paging::{FrameAllocator, Mapper, Page, PageTableFlags, PhysFrame, Size4KiB},
};

use crate::{
    arch::linux::types::{Errno, IoVec, OpenFlags, Timeval},
    config::TIMER_FREQUENCY_HZ,
    driver::{
        elf::loader::run_elf,
        graphics::framebuffer::{FRAMEBUFFER, USER_FB_BASE, with_framebuffer},
        io::{
            fs::{
                normalize_path,
                vfs::{vfs_close, vfs_list_directory, vfs_lseek, vfs_open, vfs_read, vfs_write},
            },
            get_random_value,
            input::InputEvent,
        },
        ipc::{Permissions, create_port, manage_port, read_port, write_port},
        timer::TIMER,
    },
    mm::{
        shm::{NEXT_SHM_ID, SHM_REGISTRY, SHM_SLOT_SIZE, SharedMemory, USER_SHM_BASE},
        usercopy::{copy_cstr_to_user, copy_from_user},
    },
    print, println,
    task::{
        process::ProcessState,
        scheduler::{SCHEDULER, current_pid},
    },
    util::{align_down, align_up},
};

use crate::{
    arch::arch::safe_lock,
    mm::usercopy::{copy_cstr_from_user, copy_to_user},
};

// Linux-native syscalls
pub const LINUX_READ: usize = 0;
pub const LINUX_WRITE: usize = 1;
pub const LINUX_OPEN: usize = 2;
pub const LINUX_CLOSE: usize = 3;
pub const LINUX_STAT: usize = 4;
pub const LINUX_LSEEK: usize = 8;
pub const LINUX_MMAP: usize = 9;
pub const LINUX_MUNMAP: usize = 11;
pub const LINUX_BRK: usize = 12;
pub const LINUX_IOCTL: usize = 16;
pub const LINUX_WRITEV: usize = 20;
pub const LINUX_GETPID: usize = 39;
pub const LINUX_FORK: usize = 57;
pub const LINUX_EXECVE: usize = 59;
pub const LINUX_EXIT: usize = 60;
pub const LINUX_WAIT4: usize = 61;
pub const LINUX_KILL: usize = 62;
pub const LINUX_GETCWD: usize = 79;
pub const LINUX_CHDIR: usize = 80;
pub const LINUX_MKDIR: usize = 83;
pub const LINUX_UNLINK: usize = 87;
pub const LINUX_GETDENTS64: usize = 217;
pub const LINUX_CLOCK_GETTIME: usize = 228;
pub const LINUX_EXIT_GROUP: usize = 231;
pub const LINUX_SET_ROBUST_LIST: usize = 273;
pub const LINUX_OPENAT: usize = 295;
pub const LINUX_GETRANDOM: usize = 318;

// XunilOS-native syscalls (560 offset = 120 (x) + 117 (u) + 110 (n) + 105 (i) + 106 (l))
pub const XUNIL_EXECVE: usize = 560 + 59;
pub const XUNIL_KILL: usize = 560 + 62;

// XunilOS custom syscalls
pub const XUNIL_INPUT_READ: usize = 666;
pub const XUNIL_SLEEP: usize = 909090; // zzz haha
pub const XUNIL_IPC_CREATE: usize = 560 + 220; // 220 = I(73) + P(80) + C(67)
pub const XUNIL_IPC_READ: usize = 560 + 220 + 1; // 220 = I(73) + P(80) + C(67)
pub const XUNIL_IPC_WRITE: usize = 560 + 220 + 2; // 220 = I(73) + P(80) + C(67)
pub const XUNIL_IPC_MANAGE: usize = 560 + 220 + 3; // 220 = I(73) + P(80) + C(67)
pub const XUNIL_SHM_OPEN: usize = 600;
pub const XUNIL_MAP_FRAMEBUFFER: usize = 5555;
pub const XUNIL_FRAMEBUFFER_SWAP: usize = 6666;

fn map_framebuffer() -> isize {
    let pid = current_pid().unwrap_or(0);
    if pid != 1 {
        return -(Errno::EPERM as isize);
    }

    let framebuffer = FRAMEBUFFER.lock();
    let fb = match framebuffer.as_ref() {
        Some(fb) => fb,
        None => return -(Errno::EIO as isize),
    };

    let struct_phys = fb.meta.struct_phys;
    let buf_phys = fb.meta.buf_phys;
    let buf_size = (fb.meta.buf_len * size_of::<u32>()) as u64;
    let pixel_map_start = align_down(buf_phys, 4096);
    let pixel_map_end = align_up(buf_phys + buf_size, 4096);
    drop(framebuffer);

    SCHEDULER
        .with_process(pid, |process| {
            let address_space = match process.address_space.as_mut() {
                Some(a) => a,
                None => return -(Errno::EIO as isize),
            };
            #[allow(dead_code, unused_mut, unused_variables)]
            let mut map_page = |virt: u64, phys: u64| -> bool { true };
            #[cfg(target_arch = "x86_64")]
            let mut map_page = |virt: u64, phys: u64| -> bool {
                unsafe {
                    let frame = PhysFrame::<Size4KiB>::containing_address(PhysAddr::new(phys));
                    let page = Page::<Size4KiB>::containing_address(VirtAddr::new(virt));
                    safe_lock(|| -> bool {
                        let mut frame_allocator = FRAME_ALLOCATOR.lock();

                        if let Ok(result) = address_space.mapper.map_to(
                            page,
                            frame,
                            PageTableFlags::PRESENT
                                | PageTableFlags::WRITABLE
                                | PageTableFlags::USER_ACCESSIBLE
                                | PageTableFlags::NO_EXECUTE,
                            &mut *frame_allocator,
                        ) {
                            result.flush();
                        } else {
                            return false;
                        }

                        drop(frame_allocator);
                        return true;
                    })
                }
            };

            #[cfg(target_arch = "aarch64")]
            let map_page = |virt: u64, phys: u64| -> bool {
                use crate::arch::aarch64::paging::user_data_flags;

                address_space.mapper.map_page(virt, phys, user_data_flags());

                true
            };

            if !map_page(USER_FB_BASE, struct_phys) {
                return -(Errno::EIO as isize);
            };

            for offset in (0..pixel_map_end - pixel_map_start).step_by(4096) {
                if !map_page(USER_FB_BASE + 0x1000 + offset, pixel_map_start + offset) {
                    return -(Errno::EIO as isize);
                };
            }

            0
        })
        .unwrap_or(-(Errno::EIO as isize))
}

fn read(fd: isize, buf: isize, count: isize) -> isize {
    let pid = current_pid().unwrap_or(0);
    if pid == 0 {
        return -(Errno::EIO as isize);
    }

    SCHEDULER
        .with_process(pid, |process| -> isize {
            let read_ptr = match vfs_read(fd as i64, count as usize) {
                Ok(read_ptr) => read_ptr,
                Err(errno) => return -(errno as isize),
            };

            if let Some(address_space) = process.address_space.as_mut() {
                if copy_to_user(
                    &mut address_space.mapper,
                    buf as *mut u8,
                    read_ptr.0,
                    read_ptr.1,
                )
                .is_err()
                {
                    return -(Errno::EIO as isize);
                };

                return read_ptr.1 as isize;
            } else {
                return -(Errno::EIO as isize);
            }
        })
        .unwrap_or(-(Errno::EIO as isize))
}

fn list_directory(fd: isize, buf: isize, size: isize) -> isize {
    let pid = current_pid().unwrap_or(0);
    if pid == 0 {
        return -(Errno::EIO as isize);
    }

    SCHEDULER
        .with_process(pid, |process| -> isize {
            let directory_list = match vfs_list_directory(fd as i64) {
                Ok(directory_list) => directory_list,
                Err(errno) => return -(errno as isize),
            };

            let Some(address_space) = process.address_space.as_mut() else {
                return -(Errno::EIO as isize);
            };

            let copy_len = (size as usize).min(directory_list.len());
            if copy_to_user(
                &mut address_space.mapper,
                buf as *mut u8,
                directory_list.as_ptr() as *const u8,
                copy_len,
            )
            .is_ok()
            {
                return copy_len as isize;
            } else {
                return -(Errno::EIO as isize);
            };
        })
        .unwrap_or(-(Errno::EIO as isize))
}

fn open(path: isize, flags: isize) -> isize {
    let pid = current_pid().unwrap_or(0);
    if pid == 0 {
        return -(Errno::EIO as isize);
    }

    let open_flags = OpenFlags::from_bits_truncate(flags as u32);

    SCHEDULER
        .with_process(pid, |process| {
            let address_space = match process
                .address_space
                .as_mut()
                .ok_or::<isize>(-(Errno::EIO as isize))
            {
                Ok(address_space) => address_space,
                Err(_) => return -(Errno::EIO as isize),
            };

            let path = match copy_cstr_from_user(&mut address_space.mapper, path as *const u8, 256)
            {
                Ok(path) => path,
                Err(_) => return -(Errno::EIO as isize),
            };

            match vfs_open(&path, open_flags) {
                Ok(fd) => fd as isize,
                Err(errno) => -(errno as isize),
            }
        })
        .unwrap_or(-(Errno::EIO as isize))
}

fn close(fd: isize) -> isize {
    match vfs_close(fd as i64) {
        Ok(_) => 0,
        Err(errno) => -(errno as isize),
    }
}

fn input_read(user_ptr: *mut InputEvent, max_events: isize) -> isize {
    let pid = current_pid().unwrap_or(0);

    if pid != 1 {
        return -(Errno::EPERM as isize);
    }

    if max_events <= 0 || user_ptr.is_null() {
        return -(Errno::EIO as isize);
    }

    return SCHEDULER
        .with_process(pid as u64, |process| {
            let to_copy = (max_events as usize).min(process.input_buffer.len());
            if let Some(address_space) = process.address_space.as_mut() {
                if let Ok(_) = copy_to_user(
                    &mut address_space.mapper,
                    user_ptr as *mut u8,
                    process.input_buffer.as_ptr() as *const u8,
                    to_copy * size_of::<InputEvent>(),
                ) {
                    process.input_buffer.drain(0..to_copy);

                    return to_copy as isize;
                } else {
                    return -(Errno::EIO as isize);
                };
            } else {
                return -(Errno::EIO as isize);
            }
        })
        .unwrap_or(-(Errno::EIO as isize));
}

pub unsafe fn sbrk(increment: isize) -> isize {
    let pid = current_pid().unwrap_or(0);

    if pid == 0 {
        return -(Errno::EIO as isize);
    }

    return SCHEDULER
        .with_process(pid as u64, |process| {
            let (heap_end, heap_base, stack_top) =
                (process.heap_end, process.heap_base, process.stack_top);

            let old = heap_end;
            let new = if increment >= 0 {
                old.checked_add(increment as u64)
            } else {
                let dec = increment.unsigned_abs() as u64;
                old.checked_sub(dec)
            }
            .unwrap_or(old);

            if new < heap_base {
                return -(Errno::EIO as isize);
            }
            if new > stack_top - 65535 * 4096 {
                // 262 mib max
                return -(Errno::EIO as isize);
            }

            if new > old {
                let map_start = align_up(old, 4096);
                let page_count = (align_up(new, 4096) - map_start) / 4096;
                if let Some(address_space) = process.address_space.as_mut() {
                    #[cfg(target_arch = "x86_64")]
                    create_and_map_multiple_pages(
                        &mut address_space.mapper,
                        page_count,
                        map_start,
                        PageTableFlags::PRESENT
                            | PageTableFlags::WRITABLE
                            | PageTableFlags::USER_ACCESSIBLE
                            | PageTableFlags::NO_EXECUTE,
                    );
                    #[cfg(target_arch = "aarch64")]
                    {
                        use crate::arch::aarch64::paging::{
                            create_and_map_multiple_pages, user_data_flags,
                        };

                        create_and_map_multiple_pages(
                            &mut address_space.mapper,
                            page_count,
                            map_start,
                            user_data_flags(),
                        );
                    }
                } else {
                    return -(Errno::EIO as isize);
                }
            }

            process.heap_end = new;

            return old as isize;
        })
        .unwrap_or(-(Errno::EIO as isize));
}

pub unsafe fn brk(new: isize) -> isize {
    let pid = current_pid().unwrap_or(0);

    if pid == 0 {
        return -(Errno::EIO as isize);
    }

    let Some(heap_end) = SCHEDULER.with_process(pid as u64, |process| process.heap_end) else {
        return -(Errno::EIO as isize);
    };

    let ret = unsafe { sbrk(new - heap_end as isize) };

    if ret < 0 {
        return heap_end as isize;
    }

    new
}

fn exec(arg0: isize) -> isize {
    let pid = current_pid().unwrap_or(0);
    if pid == 0 {
        return -(Errno::EIO as isize);
    }

    let path = match SCHEDULER.with_process(pid, |process| {
        let address_space = process
            .address_space
            .as_mut()
            .ok_or::<isize>(-(Errno::EIO as isize))?;
        copy_cstr_from_user(&mut address_space.mapper, arg0 as *const u8, 256)
    }) {
        Some(Ok(p)) => p,
        _ => return -(Errno::EIO as isize),
    };

    let fd = match vfs_open(path.as_str(), OpenFlags::from_bits_truncate(0)) {
        Ok(fd) => fd,
        Err(errno) => return -(errno as isize),
    };

    if fd < 0 {
        return -(Errno::EIO as isize);
    }

    const SEEK_SET: i32 = 0;
    const SEEK_CUR: i32 = 1;
    const SEEK_END: i32 = 2;

    if match vfs_lseek(fd, 0, SEEK_END) {
        Ok(ret) => ret,
        Err(errno) => return -(errno as isize),
    } < 0
    {
        let _ = vfs_close(fd);
        return -(Errno::EIO as isize);
    }
    let size = match vfs_lseek(fd, 0, SEEK_CUR) {
        Ok(ret) => ret,
        Err(errno) => return -(errno as isize),
    };

    if size <= 0 {
        let _ = vfs_close(fd);
        return -(Errno::EIO as isize);
    }
    if match vfs_lseek(fd, 0, SEEK_SET) {
        Ok(ret) => ret,
        Err(errno) => return -(errno as isize),
    } < 0
    {
        let _ = vfs_close(fd);
        return -(Errno::EIO as isize);
    }

    let mut buf = vec![0u8; size as usize];
    let mut off = 0usize;

    while off < buf.len() {
        let want = buf.len() - off;
        let Ok((src, n)) = vfs_read(fd, want) else {
            break;
        };
        if n == 0 {
            break;
        }
        unsafe {
            core::ptr::copy_nonoverlapping(src, buf.as_mut_ptr().add(off), n);
        }
        off += n;
    }

    match vfs_close(fd) {
        Ok(_) => {}
        Err(errno) => return -(errno as isize),
    };

    if off != buf.len() {
        return -(Errno::EIO as isize);
    }

    if run_elf(pid, &buf, true, false).is_err() {
        -(Errno::EIO as isize)
    } else {
        0
    }
}

fn kill(pid: isize, exit_code: isize) -> isize {
    let pid = pid as u64;
    println!("PID {} Exited.", pid);

    SCHEDULER.terminate_process(pid, exit_code);

    if pid == current_pid().unwrap_or(0) {
        SCHEDULER.switch_next(false);
        crate::arch::arch::infinite_idle();
    } else {
        0
    }
}

fn sleep(ticks: isize) -> isize {
    let ticks = (ticks as usize) * TIMER_FREQUENCY_HZ / 1000;

    let pid = current_pid().unwrap_or(0);

    if pid == 0 {
        return 0;
    }

    safe_lock(|| {
        let mut guard = SCHEDULER.lock();
        if let Some(process) = guard.processes.get_mut(&pid) {
            let wake_at = TIMER.now().elapsed() + ticks as u64;
            process.info.wake_tick = Some(wake_at);
            process.state = ProcessState::Blocked;
            process.in_ready_queue = false;
            guard.sleep_queue.push(Reverse((wake_at, pid)));
        };
    });

    0
}

fn ipc_create(name_ptr: isize, default_permissions: isize) -> isize {
    let pid = current_pid().unwrap_or(0);

    if pid == 0 {
        return 0;
    }

    let default_permissions = Permissions::from_bits_retain(default_permissions as u32);

    let name = match SCHEDULER.with_process(pid, |process| {
        let address_space = process
            .address_space
            .as_mut()
            .ok_or::<isize>(-(Errno::EIO as isize))?;
        copy_cstr_from_user(&mut address_space.mapper, name_ptr as *const u8, 256)
    }) {
        Some(Ok(p)) => p,
        _ => return -(Errno::EIO as isize),
    };

    create_port(name, pid, default_permissions);

    0
}

fn ipc_read(name_ptr: isize, output_ptr: isize, from: isize) -> isize {
    let pid = current_pid().unwrap_or(0);
    if pid == 0 {
        return 0;
    }
    let name = match SCHEDULER.with_process(pid, |process| {
        let address_space = process
            .address_space
            .as_mut()
            .ok_or::<isize>(-(Errno::EIO as isize))?;
        copy_cstr_from_user(&mut address_space.mapper, name_ptr as *const u8, 256)
    }) {
        Some(Ok(p)) => p,
        _ => return 0,
    };
    return match read_port(name, pid, from as i64) {
        Some(message) => {
            let sender = message.from as isize;
            SCHEDULER
                .with_process(pid, |process| {
                    process
                        .address_space
                        .as_mut()
                        .map(|address_space| {
                            copy_cstr_to_user(
                                &mut address_space.mapper,
                                message.content,
                                output_ptr as *mut u8,
                            )
                        })
                        .unwrap_or(Ok(()))
                })
                .unwrap_or(Ok(()))
                .map(|_| sender)
                .unwrap_or(0)
        }
        None => 0,
    };
}

fn ipc_write(name_ptr: isize, message_ptr: isize) -> isize {
    let pid = current_pid().unwrap_or(0);

    if pid == 0 {
        return 0;
    }

    let (name, message) = match SCHEDULER.with_process(pid, |process| {
        let address_space = process
            .address_space
            .as_mut()
            .ok_or::<isize>(-(Errno::EIO as isize))?;
        let name = copy_cstr_from_user(&mut address_space.mapper, name_ptr as *const u8, 256)?;
        let message =
            copy_cstr_from_user(&mut address_space.mapper, message_ptr as *const u8, 256)?;
        Ok::<(String, String), isize>((name, message))
    }) {
        Some(Ok((name, message))) => (name, message),
        _ => return -(Errno::EIO as isize),
    };

    return match write_port(name, pid, message) {
        true => 0,
        _ => -(Errno::EIO as isize),
    };
}

fn ipc_manage(name_ptr: isize, pid_to_set: isize, permissions: isize) -> isize {
    let pid = current_pid().unwrap_or(0);

    if pid == 0 {
        return 0;
    }

    let permissions = Permissions::from_bits_retain(permissions as u32);

    let name = match SCHEDULER.with_process(pid, |process| {
        let address_space = process
            .address_space
            .as_mut()
            .ok_or::<isize>(-(Errno::EIO as isize))?;
        copy_cstr_from_user(&mut address_space.mapper, name_ptr as *const u8, 256)
    }) {
        Some(Ok(p)) => p,
        _ => return -(Errno::EIO as isize),
    };

    return match manage_port(name, pid, pid_to_set as u64, permissions) {
        true => 0,
        _ => -(Errno::EIO as isize),
    };
}

fn shm_open(name_ptr: isize, size: isize) -> isize {
    if size > (SHM_SLOT_SIZE as f64 * 0.8) as isize {
        return -(Errno::EIO as isize);
    }

    let pid = current_pid().unwrap_or(0);

    if pid == 0 {
        return 0;
    }

    SCHEDULER
        .with_process(pid, |process| -> Result<isize, isize> {
            let address_space = process
                .address_space
                .as_mut()
                .ok_or::<isize>(-(Errno::EIO as isize))?;

            let name = copy_cstr_from_user(&mut address_space.mapper, name_ptr as *const u8, 256)?;

            #[allow(dead_code, unused_mut, unused_variables)]
            let mut map_page = |virt: u64, phys: u64| -> bool { true };
            #[cfg(target_arch = "x86_64")]
            let mut map_page = |virt: u64, phys: u64| -> bool {
                unsafe {
                    let frame = PhysFrame::<Size4KiB>::containing_address(PhysAddr::new(phys));
                    let page = Page::<Size4KiB>::containing_address(VirtAddr::new(virt));
                    safe_lock(|| -> bool {
                        let mut frame_allocator = FRAME_ALLOCATOR.lock();

                        if let Ok(result) = address_space.mapper.map_to(
                            page,
                            frame,
                            PageTableFlags::PRESENT
                                | PageTableFlags::WRITABLE
                                | PageTableFlags::USER_ACCESSIBLE
                                | PageTableFlags::NO_EXECUTE,
                            &mut *frame_allocator,
                        ) {
                            result.flush();
                        } else {
                            return false;
                        }

                        drop(frame_allocator);
                        return true;
                    })
                }
            };

            #[cfg(target_arch = "aarch64")]
            let map_page = |virt: u64, phys: u64| -> bool {
                use crate::arch::aarch64::paging::user_data_flags;

                address_space.mapper.map_page(virt, phys, user_data_flags());

                true
            };

            let size = size as usize;

            let mut shm_registry_opt = SHM_REGISTRY.lock();

            let shm_registry = shm_registry_opt
                .as_mut()
                .expect("Could not get SHM registry");

            if let Some(shared_memory) = shm_registry.get(&name) {
                for (i, page) in shared_memory.phys_pages.iter().enumerate() {
                    map_page(
                        USER_SHM_BASE + shared_memory.id * SHM_SLOT_SIZE + i as u64 * 4096,
                        *page,
                    );
                }
                #[cfg(target_arch = "aarch64")]
                crate::arch::aarch64::paging::tlb_flush();

                Ok(shared_memory.id as isize)
            } else {
                let mut page_count = align_up(size as u64, 4096) / 4096;
                if size as u64 % 4096 == 0 {
                    // Map one extra page to tolerate end-boundary reads.
                    page_count += 1;
                }

                let mut phys_pages = Vec::new();

                #[cfg(target_arch = "aarch64")]
                for _ in 0..page_count {
                    use crate::arch::aarch64::paging::alloc_frame;

                    phys_pages.push(alloc_frame().expect("Could not allocate frame"));
                }

                #[cfg(target_arch = "x86_64")]
                for _ in 0..page_count {
                    safe_lock(|| {
                        let mut frame_allocator = FRAME_ALLOCATOR.lock();

                        phys_pages.push(
                            frame_allocator
                                .allocate_frame()
                                .expect("Could not allocate frame")
                                .start_address()
                                .as_u64(),
                        );
                    });
                }

                let id = NEXT_SHM_ID.fetch_add(1, Ordering::Relaxed);

                shm_registry.insert(name.clone(), SharedMemory { id, phys_pages });

                let shared_memory = shm_registry
                    .get(&name.clone())
                    .ok_or::<isize>(-(Errno::EIO as isize))?;
                for (i, page) in shared_memory.phys_pages.iter().enumerate() {
                    map_page(
                        USER_SHM_BASE + shared_memory.id * SHM_SLOT_SIZE + i as u64 * 4096,
                        *page,
                    );
                }
                #[cfg(target_arch = "aarch64")]
                crate::arch::aarch64::paging::tlb_flush();

                Ok(shared_memory.id as isize)
            }
        })
        .unwrap_or(Err(-(Errno::EIO as isize)))
        .unwrap_or(-(Errno::EIO as isize))
}

fn getcwd(buf: isize, size: isize) -> isize {
    let pid = current_pid().unwrap_or(0);

    if pid == 0 {
        return 0;
    }

    SCHEDULER
        .with_process(pid, |process| -> isize {
            if let Some(address_space) = process.address_space.as_mut() {
                let cwd_len = process.info.working_directory.len();
                if size <= 0 || cwd_len + 1 > size as usize {
                    return -(Errno::ERANGE as isize);
                }

                if copy_cstr_to_user(
                    &mut address_space.mapper,
                    process.info.working_directory.clone(),
                    buf as *mut u8,
                )
                .is_err()
                {
                    return -(Errno::EIO as isize);
                };

                return 0;
            } else {
                return -(Errno::EIO as isize);
            }
        })
        .unwrap_or(-(Errno::EIO as isize))
}

fn chdir(buf: isize) -> isize {
    let pid = current_pid().unwrap_or(0);

    if pid == 0 {
        return 0;
    }

    SCHEDULER
        .with_process(pid, |process| -> isize {
            if let Some(address_space) = process.address_space.as_mut() {
                let Ok(new_path) =
                    copy_cstr_from_user(&mut address_space.mapper, buf as *const u8, 255)
                else {
                    return -(Errno::EIO as isize);
                };

                process.info.working_directory =
                    normalize_path(new_path, process.info.working_directory.clone());

                return 0;
            } else {
                return -(Errno::EIO as isize);
            }
        })
        .unwrap_or(-(Errno::EIO as isize))
}

fn clock_gettime(_clock_id: isize, buf: isize) -> isize {
    let pid = current_pid().unwrap_or(0);

    if pid == 0 {
        return 0;
    }

    let elapsed = TIMER.now().elapsed();
    let freq = TIMER_FREQUENCY_HZ as u64;
    let timeval = Timeval {
        tv_sec: ((elapsed / freq) + TIMER.get_date_at_boot()) as i64,
        tv_usec: (((elapsed % freq) * 1_000_000) / freq) as i64,
    };

    SCHEDULER
        .with_process(pid, |process| -> isize {
            if let Some(address_space) = process.address_space.as_mut() {
                if copy_to_user(
                    &mut address_space.mapper,
                    buf as *mut u8,
                    &timeval as *const Timeval as *const u8,
                    size_of::<Timeval>(),
                )
                .is_err()
                {
                    return -(Errno::EIO as isize);
                };

                0
            } else {
                return -(Errno::EIO as isize);
            }
        })
        .unwrap_or(-(Errno::EIO as isize))
}

pub fn write(fd: isize, user_buf: isize, len: isize) -> isize {
    if fd == 1 {
        let bytes: &[u8] =
            unsafe { core::slice::from_raw_parts(user_buf as *const u8, len as usize) };
        if let Ok(s) = core::str::from_utf8(bytes) {
            print!("{}", s);
        } else {
            for byte in bytes {
                if *byte == b'\0' {
                    continue;
                }
                print!("{}", *byte as char);
            }
        }
        return len;
    } else {
        let pid = current_pid().unwrap_or(0);
        if pid == 0 {
            return -(Errno::EIO as isize);
        }

        SCHEDULER
            .with_process(pid, |process| {
                let Some(address_space) = process.address_space.as_mut() else {
                    return -(Errno::EIO as isize);
                };

                let mut buf: alloc::vec::Vec<u8> = alloc::vec![0u8; len as usize];
                if copy_from_user(
                    &mut address_space.mapper,
                    buf.as_mut_ptr(),
                    user_buf as *const u8,
                    len as usize,
                )
                .is_err()
                {
                    return -(Errno::EFAULT as isize);
                }

                match vfs_write(buf.as_ptr(), len as usize, fd as i64) {
                    Ok(len) => len as isize,
                    Err(errno) => -(errno as isize),
                }
            })
            .unwrap_or(-(Errno::EIO as isize))
    }
}

pub fn writev(fd: isize, iovec_ptr: isize, iovcnt: isize) -> isize {
    let pid = current_pid().unwrap_or(0);

    if pid == 0 {
        return 0;
    }

    match SCHEDULER.with_process(pid, |process| -> Result<Vec<IoVec>, Errno> {
        let Some(address_space) = process.address_space.as_mut() else {
            return Err(Errno::EIO);
        };

        let mut iovecs = vec![IoVec { iov: 0, iov_len: 0 }; iovcnt as usize];
        if copy_from_user(
            &mut address_space.mapper,
            iovecs.as_mut_ptr() as *mut u8,
            iovec_ptr as *const u8,
            size_of::<IoVec>() * iovcnt as usize,
        )
        .is_err()
        {
            return Err(Errno::EFAULT);
        };

        Ok(iovecs)
    }) {
        Some(ret) => match ret {
            Ok(iovecs) => {
                let mut copied = 0;

                for iovec in iovecs {
                    if iovec.iov_len > 16384 {
                        continue;
                    }

                    let ret = write(fd, iovec.iov as isize, iovec.iov_len as isize);

                    if ret > 0 {
                        copied += iovec.iov_len;
                    }
                }

                return copied as isize;
            }
            Err(errno) => {
                return -(errno as isize);
            }
        },

        None => -(Errno::EIO as isize),
    }
}

pub fn getrandom(buf: isize, len: isize, _flags: isize) -> isize {
    let pid = current_pid().unwrap_or(0);

    if pid == 0 {
        return 0;
    }

    SCHEDULER
        .with_process(pid, |process| -> isize {
            if let Some(address_space) = process.address_space.as_mut() {
                let vec = Vec::from_fn(len as usize, |n| get_random_value(n as u64, 256) as u8);
                if copy_to_user(
                    &mut address_space.mapper,
                    buf as *mut u8,
                    vec.as_ptr(),
                    len as usize,
                )
                .is_err()
                {
                    return -(Errno::EIO as isize);
                };

                len
            } else {
                return -(Errno::EIO as isize);
            }
        })
        .unwrap_or(-(Errno::EIO as isize))
}

#[allow(unused_variables)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn syscall_dispatch(
    num: usize,
    arg0: isize,
    arg1: isize,
    arg2: isize,
    arg3: isize,
    arg4: isize,
    arg5: isize,
) -> isize {
    match num {
        // Linux syscalls
        LINUX_READ => read(arg0, arg1, arg2) as isize,
        LINUX_WRITE => write(arg0, arg1, arg2),
        LINUX_OPEN => open(arg0, arg1),
        LINUX_OPENAT => open(arg1, arg2), // ignore dirfd, unsupported
        LINUX_CLOSE => close(arg0),
        LINUX_STAT => -(Errno::ENOSYS as isize),
        LINUX_WRITEV => writev(arg0, arg1, arg2),
        LINUX_LSEEK => match vfs_lseek(arg0 as i64, arg1 as i64, arg2 as i32) {
            Ok(pos) => pos as isize,
            Err(errno) => -(errno as isize),
        },
        LINUX_MMAP => -(Errno::ENOSYS as isize),
        LINUX_MUNMAP => -(Errno::ENOSYS as isize),
        LINUX_BRK => unsafe { brk(arg0) },
        LINUX_GETPID => {
            let pid = current_pid().unwrap_or(0);

            match pid {
                0 => return -(Errno::EIO as isize),
                _ => return pid as isize,
            }
        }
        LINUX_FORK => -(Errno::ENOSYS as isize),
        LINUX_EXECVE => -(Errno::ENOSYS as isize),
        LINUX_EXIT => {
            if let Some(current_pid) = current_pid() {
                kill(current_pid as isize, arg0)
            } else {
                -(Errno::EIO as isize)
            }
        }
        LINUX_EXIT_GROUP => {
            if let Some(current_pid) = current_pid() {
                kill(current_pid as isize, arg0)
            } else {
                -(Errno::EIO as isize)
            }
        }
        LINUX_WAIT4 => -(Errno::ENOSYS as isize),
        LINUX_KILL => -(Errno::ENOSYS as isize),
        LINUX_GETCWD => getcwd(arg0, arg1),
        LINUX_CHDIR => chdir(arg0),
        LINUX_MKDIR => -(Errno::ENOSYS as isize),
        LINUX_UNLINK => -(Errno::ENOSYS as isize),
        LINUX_GETDENTS64 => list_directory(arg0, arg1, arg2),
        LINUX_CLOCK_GETTIME => clock_gettime(arg0, arg1),
        LINUX_GETRANDOM => getrandom(arg0, arg1, arg2),
        LINUX_IOCTL => -(Errno::ENOTTY as isize), // TODO: this is a workaround until implemented
        LINUX_SET_ROBUST_LIST => 0,               // TODO: this is a workaround until implemented

        // xunil syscalls
        XUNIL_SLEEP => sleep(arg0),
        XUNIL_EXECVE => exec(arg0),
        XUNIL_MAP_FRAMEBUFFER => map_framebuffer(),
        XUNIL_INPUT_READ => input_read(arg0 as *mut InputEvent, arg1),
        XUNIL_IPC_CREATE => ipc_create(arg0, arg1),
        XUNIL_IPC_READ => ipc_read(arg0, arg1, arg2),
        XUNIL_IPC_WRITE => ipc_write(arg0, arg1),
        XUNIL_IPC_MANAGE => ipc_manage(arg0, arg1, arg2),
        XUNIL_SHM_OPEN => shm_open(arg0, arg1),
        XUNIL_KILL => kill(arg0, -9),
        XUNIL_FRAMEBUFFER_SWAP => {
            with_framebuffer(|fb| fb.present());
            0
        }

        _ => -(Errno::ENOSYS as isize), // syscall not found
    }
}

pub type Fd = i32;
pub type Off = i64;
