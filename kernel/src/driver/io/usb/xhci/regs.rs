#[derive(Debug)]
pub struct XHCICap {
    pub s64: u32,
    pub ncs: u32,
    pub np: u32,
}

#[derive(Clone, Copy)]
pub struct XHCIPortRegs {
    pub base: u64,
}

impl XHCIPortRegs {
    pub fn read32(&self, offset: u64) -> u32 {
        unsafe { core::ptr::read_volatile((self.base + offset) as *const u32) }
    }
    pub fn write32(&self, offset: u64, data: u32) {
        unsafe { core::ptr::write_volatile((self.base + offset) as *mut u32, data) }
    }

    pub fn portsc(&self) -> u32 {
        self.read32(0x00)
    }

    pub fn set_portsc(&self, data: u32) {
        self.write32(0x00, data)
    }

    pub fn neutral_portsc(&self) -> u32 {
        const RO: u32 = (1 << 0) | (1 << 3) | (0xF << 10) | (1 << 30);

        const RWS: u32 = (0xF << 5) | (1 << 9) | (0x3 << 14) | (0x7 << 25);

        self.portsc() & (RO | RWS)
    }
}

#[derive(Clone, Copy)]
pub struct XHCIRegs {
    pub base: u64,
    pub caplength: u32,
    pub dboff: u16,
    pub rtsoff: u32,
}

impl XHCIRegs {
    pub fn read32(&self, offset: u64) -> u32 {
        unsafe { core::ptr::read_volatile((self.base + offset) as *const u32) }
    }
    pub fn write32(&self, offset: u64, data: u32) {
        unsafe { core::ptr::write_volatile((self.base + offset) as *mut u32, data) }
    }
    pub fn read64(&self, offset: u64) -> u64 {
        unsafe { core::ptr::read_volatile((self.base + offset) as *const u64) }
    }
    pub fn write64(&self, offset: u64, data: u64) {
        unsafe { core::ptr::write_volatile((self.base + offset) as *mut u32, data as u32) }
        unsafe {
            core::ptr::write_volatile((self.base + (offset + 4)) as *mut u32, (data >> 32) as u32)
        }
        unsafe { core::ptr::read_volatile((self.base + offset) as *const u64) };
    }

    // capability regs
    pub fn caplength(&mut self) -> u32 {
        let raw = self.read32(0x00);
        self.caplength = raw & 0xFF;
        return raw;
    }

    pub fn hcsparams1(&self) -> u32 {
        self.read32(0x04)
    }

    pub fn hcsparams2(&self) -> u32 {
        self.read32(0x08)
    }

    pub fn hccparams(&self) -> u32 {
        self.read32(0x10)
    }

    pub fn set_dboff(&mut self) {
        self.dboff = self.read32(0x14) as u16;
    }

    pub fn set_rtsoff(&mut self) {
        self.rtsoff = self.read32(0x18) & 0xFFFF_FFE0;
    }

    // operational regs
    pub fn usbcmd(&self) -> u32 {
        self.read32(self.caplength as u64)
    }

    pub fn set_usbcmd(&self, data: u32) {
        self.write32(self.caplength as u64, data)
    }

    pub fn usbsts(&self) -> u32 {
        self.read32(self.caplength as u64 + 0x04)
    }

    pub fn pagesize(&self) -> u32 {
        return 1 << (self.read32(self.caplength as u64 + 0x08).trailing_zeros() + 12);
    }

    // command ring control
    pub fn crcr(&self) -> u64 {
        self.read64(self.caplength as u64 + 0x18)
    }

    pub fn set_crcr(&self, data: u64) {
        self.write64(self.caplength as u64 + 0x18, data)
    }

    pub fn dcbaap(&self) -> u64 {
        self.read64(self.caplength as u64 + 0x30)
    }

    pub fn set_dcbaap(&self, data: u64) {
        self.write64(self.caplength as u64 + 0x30, data)
    }

    pub fn config(&self) -> u32 {
        self.read32(self.caplength as u64 + 0x38)
    }

    pub fn set_config(&self, data: u32) {
        self.write32(self.caplength as u64 + 0x38, data)
    }

    // doorbell array
    pub fn ring_doorbell(&self, index: u16, ep_index: u32) {
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        self.write32((self.dboff + index * 4) as u64, ep_index);
    }

    pub fn ring_command_doorbell(&self) {
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        self.write32(self.dboff as u64, 0);
    }

    // runtime registers
    pub fn iman(&self) -> u32 {
        self.read32(self.rtsoff as u64 + 0x20)
    }

    pub fn set_iman(&self, data: u32) {
        self.write32(self.rtsoff as u64 + 0x20, data)
    }

    pub fn erstsz(&self) -> u32 {
        self.read32(self.rtsoff as u64 + 0x28)
    }

    pub fn set_erstsz(&self, data: u32) {
        self.write32(self.rtsoff as u64 + 0x28, data)
    }

    // Event Ring Segment Table Base Address
    pub fn erstba(&self) -> u64 {
        self.read64(self.rtsoff as u64 + 0x30)
    }

    pub fn set_erstba(&self, data: u64) {
        self.write64(self.rtsoff as u64 + 0x30, data)
    }

    // Event Ring Dequeue Pointer
    pub fn erdp(&self) -> u64 {
        self.read64(self.rtsoff as u64 + 0x38)
    }

    pub fn set_erdp(&self, data: u64) {
        self.write64(self.rtsoff as u64 + 0x38, data)
    }

    pub fn port(&self, index: u8) -> XHCIPortRegs {
        return XHCIPortRegs {
            base: self.base + self.caplength as u64 + 0x400 + index as u64 * 0x10,
        };
    }
}
