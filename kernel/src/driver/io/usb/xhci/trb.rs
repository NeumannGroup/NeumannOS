// TRB types
pub const TRB_TYPE_NORMAL: u32 = 1 << 10;
pub const TRB_TYPE_SETUP: u32 = 2 << 10;
pub const TRB_TYPE_DATA: u32 = 3 << 10;
pub const TRB_TYPE_STATUS: u32 = 4 << 10;
pub const TRB_TYPE_LINK: u32 = 6 << 10;
pub const TRB_TYPE_ENABLE_SLOT: u32 = 9 << 10;
pub const TRB_TYPE_ADDRESS_DEVICE: u32 = 11 << 10;
pub const TRB_TYPE_CONFIGURE_ENDPOINT: u32 = 12 << 10;

// generic flags
pub const TRB_CYCLE: u32 = 1 << 0;
pub const TRB_TOGGLE_CYCLE: u32 = 1 << 1;
pub const TRB_ISP: u32 = 1 << 2;
pub const TRB_CHAIN: u32 = 1 << 4;
pub const TRB_IOC: u32 = 1 << 5;
pub const TRB_IDT: u32 = 1 << 6;

// setup TRB
pub const TRB_DATA_OUT: u32 = 2 << 16;
pub const TRB_DATA_IN: u32 = 3 << 16;

// status/data TRB
pub const TRB_DIRECTION_IN: u32 = 1 << 16;

#[repr(C)]
pub struct TRB {
    pub dw0: u32,
    pub dw1: u32,
    pub dw2: u32,
    pub dw3: u32,
}

pub fn normal_trb(buf_phys: u64, length: u32, flags: u32) -> TRB {
    TRB {
        dw0: buf_phys as u32,
        dw1: (buf_phys >> 32) as u32,
        dw2: length,
        dw3: TRB_TYPE_NORMAL | flags,
    }
}

pub fn setup_trb(
    request_type: u8,
    request: u8,
    value: u16,
    index: u16,
    length: u16,
    data_dir: Option<bool>,
) -> TRB {
    let mut dw3 = TRB_TYPE_SETUP | TRB_IDT;
    if let Some(is_in) = data_dir {
        dw3 |= if is_in { TRB_DATA_IN } else { TRB_DATA_OUT };
    }

    TRB {
        dw0: request_type as u32 | (request as u32) << 8 | (value as u32) << 16,
        dw1: index as u32 | (length as u32) << 16,
        dw2: 8,
        dw3,
    }
}

pub fn data_trb(buf_phys: u64, length: u32, flags: u32, data_dir: Option<bool>) -> TRB {
    let mut dw3 = TRB_TYPE_DATA | flags;
    if let Some(true) = data_dir {
        dw3 |= TRB_DIRECTION_IN;
    }
    TRB {
        dw0: buf_phys as u32,
        dw1: (buf_phys >> 32) as u32,
        dw2: length,
        dw3,
    }
}

pub fn status_trb(flags: u32) -> TRB {
    TRB {
        dw0: 0,
        dw1: 0,
        dw2: 0,
        dw3: TRB_TYPE_STATUS | flags,
    }
}

pub fn link_trb(segment_ptr: u64, interrupter_target: u16, toggle_cycle: bool, flags: u32) -> TRB {
    let dw2 = ((interrupter_target as u32) << 2) & !0b11;
    let mut dw3 = TRB_TYPE_LINK | flags;
    if toggle_cycle {
        dw3 |= TRB_TOGGLE_CYCLE;
    }

    TRB {
        dw0: segment_ptr as u32,
        dw1: (segment_ptr >> 32) as u32,
        dw2,
        dw3,
    }
}

pub fn enable_slot_command_trb() -> TRB {
    TRB {
        dw0: 0,
        dw1: 0,
        dw2: 0,
        dw3: TRB_TYPE_ENABLE_SLOT,
    }
}

pub fn address_device_command_trb(input_ctx: u64, bsr: bool, slot: u8) -> TRB {
    let mut dw3 = TRB_TYPE_ADDRESS_DEVICE | ((slot as u32) << 24);

    if bsr {
        dw3 |= 1 << 9
    }

    TRB {
        dw0: input_ctx as u32,
        dw1: (input_ctx >> 32) as u32,
        dw2: 0,
        dw3,
    }
}

pub fn configure_endpoint_command_trb(input_ctx: u64, dc: bool, slot: u8) -> TRB {
    let mut dw3 = TRB_TYPE_CONFIGURE_ENDPOINT | ((slot as u32) << 24);

    if dc {
        dw3 |= 1 << 9
    }

    TRB {
        dw0: input_ctx as u32,
        dw1: (input_ctx >> 32) as u32,
        dw2: 0,
        dw3,
    }
}
