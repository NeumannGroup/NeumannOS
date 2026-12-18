use alloc::sync::Arc;
use spin::mutex::Mutex;

use crate::driver::io::usb::xhci::{regs::XHCIRegs, ring::Ring};

#[derive(Clone)]
pub enum DeviceType {
    MassStorage,
}

#[derive(Clone)]
pub struct XHCIDevice {
    pub regs: XHCIRegs,
    pub slot_id: u8,
    pub port: u8,
    pub output_ctx: u64,
    pub stride: u8,
    pub needs_reset: bool,
    pub ep_in: u8,
    pub ep_out: u8,
    pub bulk_in: Ring,
    pub bulk_out: Ring,
    pub event_ring: Arc<Mutex<Ring>>,
    pub device_type: DeviceType,
}

impl XHCIDevice {
    pub fn initialize(&mut self) {}
}
