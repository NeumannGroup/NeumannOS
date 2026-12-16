#![no_std]
#![no_main]
#![cfg_attr(target_arch = "x86_64", feature(abi_x86_interrupt))]
#![feature(core_float_math)]
#![feature(naked_functions_rustic_abi)]

extern crate alloc;

use core::{
    fmt::{self, Write},
    sync::atomic::{AtomicU64, Ordering},
};

use limine::{
    BaseRevision, RequestsEndMarker, RequestsStartMarker,
    request::{
        DateAtBootRequest, ExecutableAddressRequest, FramebufferRequest, HhdmRequest, MemmapRequest,
    },
};

use crate::{
    arch::{
        arch::{HHDM_OFFSET, infinite_idle, init, kernel_crash, serial_print},
        linux::types::OpenFlags,
    },
    driver::{
        elf::loader::run_elf,
        graphics::{
            font_render::render_text,
            framebuffer::{Framebuffer, init_framebuffer, with_framebuffer},
            rgb,
        },
        io::{
            fs::vfs::{vfs_lseek, vfs_open, vfs_read},
            input::init_input,
        },
        timer::TIMER,
    },
    util::U64Buf,
};

#[cfg(target_arch = "aarch64")]
use aarch64_cpu::registers::{DAIF, Write as Aarch64Write};

#[cfg(target_arch = "aarch64")]
use crate::arch::aarch64::paging::AArchPageTable;

#[cfg(target_arch = "x86_64")]
use crate::arch::arch::KERNEL_MAPPER;

#[cfg(target_arch = "x86_64")]
use crate::driver::io::ps2::init_keyboard;

pub mod arch;
mod bootlog;
pub mod config;
pub mod driver;
pub mod mm;
pub mod task;
pub mod util;

/// Sets the base revision to the latest revision supported by the crate.
/// See specification for further info.
/// Be sure to mark all limine requests with #[used], otherwise they may be removed by the compiler.
#[used]
// The .requests section allows limine to find the requests faster and more safely.
#[unsafe(link_section = ".requests")]
static BASE_REVISION: BaseRevision = BaseRevision::new();

#[used]
#[unsafe(link_section = ".requests")]
static FRAMEBUFFER_REQUEST: FramebufferRequest = FramebufferRequest::new();

#[used]
#[unsafe(link_section = ".requests")]
static HHDM_REQUEST: HhdmRequest = HhdmRequest::new();

#[used]
#[unsafe(link_section = ".requests")]
static MEMORY_MAP_REQUEST: MemmapRequest = MemmapRequest::new();

#[used]
#[unsafe(link_section = ".requests")]
static DATE_AT_BOOT_REQUEST: DateAtBootRequest = DateAtBootRequest::new();

#[used]
#[unsafe(link_section = ".requests")]
static EXECUTABLE_ADDRESS_REQUEST: ExecutableAddressRequest = ExecutableAddressRequest::new();

/// Define the stand and end markers for Limine requests.
#[used]
#[unsafe(link_section = ".requests_start_marker")]
static _START_MARKER: RequestsStartMarker = RequestsStartMarker::new();
#[used]
#[unsafe(link_section = ".requests_end_marker")]
static _END_MARKER: RequestsEndMarker = RequestsEndMarker::new();

pub static KERNEL_PHYS_BASE: AtomicU64 = AtomicU64::new(0);
pub static KERNEL_VIRT_BASE: AtomicU64 = AtomicU64::new(0);

#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => {
        $crate::_print(core::format_args!($($arg)*))
    };
}

#[macro_export]
macro_rules! println {
    () => {
        $crate::_print(core::format_args!("\n"))
    };
    ($($arg:tt)*) => {
        $crate::_print(core::format_args!("{}\n", core::format_args!($($arg)*)))
    };
}

pub struct SerialWriter {}

impl Write for SerialWriter {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        serial_print(s);
        Ok(())
    }
}

#[doc(hidden)]
pub fn _print(args: core::fmt::Arguments) {
    let mut writer = SerialWriter {};
    let _ = writer.write_fmt(args);
}

#[unsafe(no_mangle)]
unsafe extern "C" fn kmain() -> ! {
    // mask everything early to prevent stack corruption and other undefined behavior
    #[cfg(target_arch = "aarch64")]
    {
        DAIF.write(DAIF::D::Masked + DAIF::A::Masked + DAIF::I::Masked + DAIF::F::Masked);

        // Enable FP/SIMD at EL1 to fix NEON instructions getting trapped
        unsafe {
            let mut cpacr: u64;
            core::arch::asm!("mrs {}, cpacr_el1", out(reg) cpacr);
            cpacr |= 0b11 << 20;
            core::arch::asm!("msr cpacr_el1, {}", "isb", in(reg) cpacr);
        }
    }

    if let Some(hhdm_response) = HHDM_REQUEST.response() {
        HHDM_OFFSET.store(hhdm_response.offset, core::sync::atomic::Ordering::Relaxed);
        #[allow(unused_variables)]
        if let Some(memory_map_response) = MEMORY_MAP_REQUEST.response() {
            if let Some(executable_address_response) = EXECUTABLE_ADDRESS_REQUEST.response() {
                KERNEL_PHYS_BASE
                    .store(executable_address_response.physical_base, Ordering::Relaxed);

                KERNEL_VIRT_BASE.store(executable_address_response.virtual_base, Ordering::Relaxed);

                #[cfg(target_arch = "aarch64")]
                use crate::arch::aarch64::init::preinit_aarch64;
                #[cfg(target_arch = "aarch64")]
                preinit_aarch64(
                    hhdm_response,
                    memory_map_response,
                    executable_address_response,
                );

                #[cfg(target_arch = "x86_64")]
                unsafe {
                    kernel_main_x86_64()
                }

                #[cfg(target_arch = "aarch64")]
                loop {}
            } else {
                kernel_crash()
            }
        } else {
            kernel_crash(); // Could not get required info from Limine's memory map.
        }
    } else {
        kernel_crash(); // Could not get required info from Limine's higher-half direct mapping.
    }
}

#[cfg(target_arch = "aarch64")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kernel_main_aarch64(mapper: &mut AArchPageTable) -> ! {
    // All limine requests must also be referenced in a called function, otherwise they may be
    // removed by the linker.
    assert!(BASE_REVISION.is_supported());
    init(mapper);

    if let Some(framebuffer_response) = FRAMEBUFFER_REQUEST.response() {
        if let Some(framebuffers) = framebuffer_response.framebuffers_rev1() {
            if framebuffers.len() == 0 {
                serial_print("no framebuffers found");
                kernel_crash()
            }

            init_framebuffer(&framebuffers[0]);
            with_framebuffer(|fb| fb.setup_aarch64());
        }
    }

    init_input();

    if let Some(date_at_boot_response) = DATE_AT_BOOT_REQUEST.response() {
        TIMER.set_date_at_boot(date_at_boot_response.timestamp as u64);
    } else {
        println!("Could not get date at boot. Will default to 0.")
    }
    DAIF.write(DAIF::D::Masked + DAIF::A::Masked + DAIF::I::Unmasked + DAIF::F::Masked);

    run_init();

    loop {
        println!("This should not happen!")
    }
}

#[cfg(target_arch = "x86_64")]
pub unsafe fn kernel_main_x86_64() -> ! {
    // All limine requests must also be referenced in a called function, otherwise they may be
    // removed by the linker.
    assert!(BASE_REVISION.is_supported());

    let (hhdm_response, memory_map_response) = {
        if let Some(a) = HHDM_REQUEST.response() {
            if let Some(b) = MEMORY_MAP_REQUEST.response() {
                (a, b)
            } else {
                kernel_crash(); // Could not get required info from Limine's memory map.
            }
        } else {
            kernel_crash(); // Could not get required info from Limine's higher-half direct mapping.
        }
    };

    if let Some(framebuffer_response) = FRAMEBUFFER_REQUEST.response() {
        if let Some(framebuffers) = framebuffer_response.framebuffers_rev1() {
            if framebuffers.len() == 0 {
                serial_print("no framebuffers found");
                kernel_crash()
            }

            init_framebuffer(&framebuffers[0]);
        }
    }

    let mut mapper = init(hhdm_response, memory_map_response);

    with_framebuffer(|fb| fb.setup_x86_64(&mut mapper));

    init_keyboard();
    init_input();

    #[allow(static_mut_refs)]
    unsafe {
        *KERNEL_MAPPER.get_mut() = Some(mapper)
    };

    if let Some(date_at_boot_response) = DATE_AT_BOOT_REQUEST.response() {
        TIMER.set_date_at_boot(date_at_boot_response.timestamp as u64);
    } else {
        println!("Could not get date at boot. Will default to 0.")
    }

    run_init();

    loop {
        println!("This should not happen!")
    }
}

fn run_init() {
    const SEEK_SET: i32 = 0;
    const SEEK_CUR: i32 = 1;
    const SEEK_END: i32 = 2;

    let fd = match vfs_open("/boot/init", OpenFlags::from_bits_truncate(0)) {
        Ok(fd) => fd,
        Err(errno) => panic!(
            "vfs_open failed for /boot/init, errno: {}",
            -(errno as isize)
        ),
    };

    match vfs_lseek(fd, 0, SEEK_END) {
        Ok(size) => size,
        Err(errno) => panic!("lseek failed for /boot/init, errno: {}", -(errno as isize)),
    };

    let init_elf_size = match vfs_lseek(fd, 0, SEEK_CUR) {
        Ok(size) => size,
        Err(errno) => panic!("ftell failed for /boot/init, errno: {}", -(errno as isize)),
    };

    match vfs_lseek(fd, 0, SEEK_SET) {
        Ok(size) => size,
        Err(errno) => panic!("lseek failed for /boot/init, errno: {}", -(errno as isize)),
    };

    let (file_content, read) = match vfs_read(fd, init_elf_size as usize) {
        Ok((file_content, read)) => (file_content, read),
        Err(errno) => panic!("Could not read /boot/init, errno: {}", -(errno as isize)),
    };

    if read != init_elf_size as usize {
        panic!("Bytes read does match /boot/init full size");
    }

    boot_log!(
        "VFS read {} bytes from /boot/init, entering ELF loader",
        read
    );
    bootlog::finish();
    if run_elf(
        0,
        unsafe { &*file_content.cast_slice(init_elf_size as usize) },
        false,
        true,
    )
    .is_err()
    {
        panic!("Running /bin/init failed");
    };
}

fn fit_font_size(chunks: &[&str], target_w: usize, target_h: usize) -> usize {
    let mut longest = 0;
    let mut cur = 0;
    let mut rows = 1;
    for chunk in chunks {
        if *chunk == "\n" {
            rows += 1;
            longest = longest.max(cur);
            cur = 0;
        } else {
            cur += chunk.chars().count();
        }
    }
    let cols = longest.max(cur).max(1);
    (target_w / (8 * cols)).min(target_h / (12 * rows)).max(1)
}

#[panic_handler]
fn rust_panic(info: &core::panic::PanicInfo) -> ! {
    let msg = info
        .message()
        .as_str()
        .unwrap_or("Could not get panic message");

    let function_ran = with_framebuffer(|fb| {
        if bootlog::render(fb, info) {
            println!("{}", info);
            return;
        }
        fb.clear(rgb(180, 0, 0));

        fn write_chunks(text_list: &[&str], font_size: usize, fb: &mut Framebuffer) {
            let char_w = font_size * 8;
            let spacing = font_size * 3 * 4;
            let mut y = fb.height / 2 - text_list.iter().filter(|t| **t == "\n").count() * char_w;
            let mut prev_x = 0;
            let mut first_of_line = true;

            for (i, text) in text_list.iter().enumerate() {
                if *text == "\n" {
                    serial_print("\n");
                    y += spacing;
                    first_of_line = true;
                } else {
                    if first_of_line {
                        first_of_line = false;
                        let line_w: usize = text_list[i..]
                            .iter()
                            .take_while(|t| **t != "\n")
                            .map(|t| t.len())
                            .sum::<usize>()
                            * char_w;
                        prev_x = (fb.width - line_w) / 2;
                    }
                    serial_print(text);
                    prev_x = render_text(fb, prev_x, y, text, font_size, rgb(0, 0, 0), 0).0;
                }
            }
        }

        if let Some(location) = info.location() {
            let line = U64Buf::new(location.line() as u64);
            let column = U64Buf::new(location.column() as u64);
            let text_list = [
                "KERNEL PANIC",
                "\n",
                "panicked at ",
                location.file(),
                ":",
                line.as_str(),
                ":",
                column.as_str(),
                "\n",
                msg,
            ];

            let font_size = fit_font_size(&text_list, fb.width / 2, fb.height);
            write_chunks(&text_list, font_size, fb);
        } else {
            let text_list = [
                "KERNEL PANIC",
                "\n",
                "panicked at unknown location",
                "\n",
                msg,
            ];

            let font_size = fit_font_size(&text_list, fb.width / 2, fb.height);
            write_chunks(&text_list, font_size, fb);
        };

        fb.present();
    });

    // try just serial as a fallback if framebuffer couldn't initialize
    if function_ran.is_none() {
        if let Some(location) = info.location() {
            let line = U64Buf::new(location.line() as u64);
            let column = U64Buf::new(location.column() as u64);
            let text_list = [
                "KERNEL PANIC",
                "\n",
                "panicked at ",
                location.file(),
                ":",
                line.as_str(),
                ":",
                column.as_str(),
                "\n",
                msg,
            ];

            for text in text_list {
                serial_print(text);
            }
        } else {
            let text_list = [
                "KERNEL PANIC",
                "\n",
                "panicked at unknown location",
                "\n",
                msg,
            ];
            for text in text_list {
                serial_print(text);
            }
        };
    }

    infinite_idle();
}
