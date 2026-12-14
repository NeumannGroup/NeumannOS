// AI-generated patch

use core::fmt::{self, Write};
use spin::Mutex;

use crate::driver::graphics::{font_render::render_text, framebuffer::Framebuffer, rgb};

const LINES: usize = 96;
const COLS: usize = 112;

#[derive(Clone, Copy)]
struct Line {
    bytes: [u8; COLS],
    len: usize,
}

impl Line {
    const EMPTY: Self = Self {
        bytes: [0; COLS],
        len: 0,
    };

    fn text(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("?")
    }
}

impl Write for Line {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for b in s.bytes() {
            if b == b'\n' {
                return Err(fmt::Error);
            }

            if self.len == COLS {
                self.bytes[COLS - 3..].copy_from_slice(b"...");
                return Err(fmt::Error);
            }

            self.bytes[self.len] = if b.is_ascii_graphic() || b == b' ' {
                b
            } else {
                b'?'
            };

            self.len += 1;
        }

        Ok(())
    }
}

struct Log {
    active: bool,
    summary: Line,
    lines: [Line; LINES],
    count: usize,
}

static LOG: Mutex<Log> = Mutex::new(Log {
    active: false,
    summary: Line::EMPTY,
    lines: [Line::EMPTY; LINES],
    count: 0,
});

pub fn start() {
    LOG.lock().active = true;
}

pub fn finish() {
    LOG.lock().active = false;
}

pub fn summary(args: fmt::Arguments) {
    let mut log = LOG.lock();
    log.summary = Line::EMPTY;
    let _ = log.summary.write_fmt(args);
}

pub fn record(args: fmt::Arguments) -> bool {
    let Some(mut log) = LOG.try_lock() else {
        return false;
    };
    if !log.active {
        return false;
    }
    let i = log.count % LINES;
    log.lines[i] = Line::EMPTY;
    let _ = log.lines[i].write_fmt(args);
    log.count += 1;
    true
}

#[macro_export]
macro_rules! boot_log {
    ($($arg:tt)*) => {{
        $crate::bootlog::record(core::format_args!($($arg)*));
        $crate::println!($($arg)*);
    }};
}

#[macro_export]
macro_rules! boot_trace {
    ($($arg:tt)*) => {{
        if $crate::bootlog::record(core::format_args!($($arg)*)) {
            $crate::println!($($arg)*);
        }
    }};
}

pub fn render(fb: &mut Framebuffer, info: &core::panic::PanicInfo) -> bool {
    let Some(log) = LOG.try_lock() else {
        return false;
    };

    if !log.active {
        return false;
    }

    let mut title = Line::EMPTY;
    let _ = write!(title, "KERNEL PANIC   {}", info.message());
    let mut location = Line::EMPTY;

    if let Some(loc) = info.location() {
        let _ = write!(location, "{}:{}:{}", loc.file(), loc.line(), loc.column());
    }

    let rows = log.count.min(LINES);

    let widest = log
        .lines
        .iter()
        .map(|line| line.len)
        .max()
        .unwrap_or(0)
        .max(title.len)
        .max(log.summary.len)
        .max(location.len + 36)
        .max(64);

    let scale = (fb.width / (8 * widest + 4))
        .min(fb.height / (12 * (rows + 4)))
        .max(1);

    let visible = rows.min((fb.height / (12 * scale)).saturating_sub(4));
    let first = log.count - visible;
    let mut header = Line::EMPTY;
    let _ = write!(
        header,
        "Storage trace   {} of {} lines   {}",
        visible,
        log.count,
        location.text()
    );

    fb.clear(rgb(10, 18, 30));

    let mut y = 2 * scale;
    let mut draw = |line: &Line, color| {
        render_text(fb, 4 * scale, y, line.text(), scale, color, 0);
        y += 12 * scale;
    };

    draw(&title, rgb(255, 108, 108));
    draw(&header, rgb(162, 181, 207));
    draw(&log.summary, rgb(103, 226, 255));

    y += 6 * scale;
    for i in first..log.count {
        let line = &log.lines[i % LINES];
        let color = if line.text().starts_with('!') {
            rgb(255, 177, 98)
        } else {
            rgb(228, 237, 247)
        };
        render_text(fb, 4 * scale, y, line.text(), scale, color, 0);
        y += 12 * scale;
    }

    fb.present();

    true
}
