use crate::{
    boot_log,
    driver::io::usb::xhci::{
        event::{CompletionCode, XHCIEvent, parse_event},
        regs::XHCIRegs,
        trb::{TRB, TRB_CYCLE, link_trb},
    },
};

#[derive(Clone, Copy)]
pub struct Ring {
    pub enqueue: u16,
    pub dequeue: u16,
    pub phys: u64,
    pub virt: u64,
    pub cycle_state: bool,
    pub trb_count: u16,
    pub has_link: bool,
}
impl Ring {
    fn usable_slots(&self) -> u16 {
        if self.has_link {
            self.trb_count - 1
        } else {
            self.trb_count
        }
    }

    pub fn new_event(phys: u64, virt: u64, trb_count: u16) -> Ring {
        unsafe {
            for i in 0..trb_count {
                core::ptr::write_volatile(
                    (virt as usize + i as usize * size_of::<TRB>()) as *mut TRB,
                    TRB {
                        dw0: 0,
                        dw1: 0,
                        dw2: 0,
                        dw3: 0,
                    },
                );
            }
        }

        Self {
            enqueue: 0,
            dequeue: 0,
            phys,
            virt,
            cycle_state: true,
            trb_count,
            has_link: false,
        }
    }

    pub fn new(phys: u64, virt: u64, trb_count: u16) -> Ring {
        let mut ring = Self::new_event(phys, virt, trb_count);

        ring.has_link = true;
        ring.refresh_link_trb(true);
        ring
    }

    pub fn refresh_link_trb(&mut self, cycle: bool) {
        if !self.has_link {
            return;
        }

        let mut link = link_trb(self.phys, 0, true, 0);
        if cycle {
            link.dw3 |= TRB_CYCLE;
        } else {
            link.dw3 &= !TRB_CYCLE;
        }

        unsafe {
            core::ptr::write_volatile(
                (self.virt as usize + (self.trb_count as usize - 1) * size_of::<TRB>()) as *mut TRB,
                link,
            );
        }
    }

    pub fn enqueue(&mut self, mut trb: TRB) {
        if self.cycle_state {
            trb.dw3 |= TRB_CYCLE;
        } else {
            trb.dw3 &= !TRB_CYCLE;
        }

        unsafe {
            core::ptr::write_volatile(
                (self.virt as usize + self.enqueue as usize * size_of::<TRB>()) as *mut TRB,
                trb,
            )
        };

        let prev_cycle = self.cycle_state;
        self.enqueue = (self.enqueue + 1) % self.usable_slots();
        if self.enqueue == 0 {
            self.cycle_state = !self.cycle_state;
            self.refresh_link_trb(prev_cycle);
        }
    }

    pub fn dequeue(&mut self, regs: &XHCIRegs) -> Option<XHCIEvent> {
        let trb = unsafe {
            core::ptr::read_volatile(
                (self.virt as usize + self.dequeue as usize * size_of::<TRB>()) as *const TRB,
            )
        };

        if (trb.dw3 & TRB_CYCLE != 0) == self.cycle_state {
            self.dequeue = (self.dequeue + 1) % self.usable_slots();

            if self.dequeue == 0 {
                self.cycle_state = !self.cycle_state;
            }

            // acknowledge event
            regs.set_erdp((self.phys + (self.dequeue as u64 * size_of::<TRB>() as u64)) | (1 << 3));

            return Some(parse_event(trb));
        } else {
            return None;
        }
    }
}

#[derive(PartialEq)]
pub enum TransferError {
    Timeout,
    Failed,
}

#[track_caller]
pub fn wait_for_transfer_event(
    ring: &mut Ring,
    regs: &XHCIRegs,
    slot: u8,
    dci: u8,
    expected: Option<u64>,
) -> Result<u32, TransferError> {
    let mf = || regs.read32(regs.rtsoff as u64) & 0x3fff;
    let mut last = mf();
    let mut ticks = 0;
    let mut stalled = 0;

    loop {
        if let Some(XHCIEvent::TransferEvent {
            trb_ptr,
            completion_code: cc,
            residue,
            slot_id,
            ep_index,
        }) = ring.dequeue(regs)
        {
            if slot_id == slot && ep_index == dci - 1 && expected.is_none_or(|p| p == trb_ptr) {
                if cc != CompletionCode::Success as u8 || ticks >= 100 {
                    boot_log!(
                        "USB {}us slot={} dci={} cc={} left={}",
                        ticks * 125,
                        slot,
                        dci,
                        cc,
                        residue
                    );
                }

                return if cc == CompletionCode::Success as u8
                    || (cc == CompletionCode::ShortPacket as u8 && dci > 1 && dci & 1 == 1)
                {
                    Ok(residue)
                } else {
                    Err(TransferError::Failed)
                };
            }

            boot_log!(
                "! stale USB event slot={} ep_index={} ptr={:#x}",
                slot_id,
                ep_index,
                trb_ptr
            );
        }

        // Eight microframes per ms. Accumulate across the 14-bit wrap.
        let now = mf();
        ticks += now.wrapping_sub(last) & 0x3fff;
        stalled = if now == last { stalled + 1 } else { 0 };
        last = now;

        if ticks >= 24000 || stalled >= 1_000_000 {
            boot_log!(
                "! USB timeout {}ms stuck={} slot={} dci={} at {}",
                ticks / 8,
                stalled >= 1_000_000,
                slot,
                dci,
                core::panic::Location::caller()
            );

            boot_log!("! USBSTS={:#x} ERDP={:#x}", regs.usbsts(), regs.erdp());

            for i in 0..(regs.hcsparams1() >> 24) as u8 {
                boot_log!("port {} PORTSC={:#x}", i, regs.port(i).portsc());
            }

            return Err(TransferError::Timeout);
        }

        core::hint::spin_loop();
    }
}
