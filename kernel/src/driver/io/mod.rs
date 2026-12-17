use crate::driver::timer::TIMER;

pub mod block;
pub mod fs;
pub mod input;
pub mod pci;
#[cfg(target_arch = "x86_64")]
pub mod ps2;
pub mod usb;
pub mod virtio;

pub fn get_random_value(seed: u64, max: u64) -> u64 {
    let elapsed = TIMER.now().elapsed();
    (elapsed as u64 + seed) % max
}
