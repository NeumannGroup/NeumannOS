use crate::{arch::arch::safe_lock, util::wait_until};
use x86_64::instructions::port::Port;

pub static mut LAPIC_BASE: u64 = 0;

fn wait_input_buffer_clear(port: &mut Port<u8>) -> bool {
    wait_until(|| unsafe { port.read() & 2 == 0 }, 100_000)
}

fn wait_output_buffer_full(port: &mut Port<u8>) -> bool {
    wait_until(|| unsafe { port.read() & 1 != 0 }, 100_000)
}

fn read_ccb(command_port: &mut Port<u8>, data_port: &mut Port<u8>) -> Option<u8> {
    unsafe {
        if !wait_input_buffer_clear(command_port) {
            return None;
        };

        command_port.write(0x20);

        if !wait_output_buffer_full(command_port) {
            return None;
        };

        return Some(data_port.read());
    }
}

fn write_ccb(command_port: &mut Port<u8>, data_port: &mut Port<u8>, value: u8) -> bool {
    unsafe {
        if !wait_input_buffer_clear(command_port) {
            return false;
        };

        command_port.write(0x60);

        if !wait_input_buffer_clear(command_port) {
            return false;
        };

        data_port.write(value);

        return true;
    }
}

fn ps2_present() -> bool {
    unsafe {
        let mut cmd = Port::<u8>::new(0x64);
        let mut data = Port::<u8>::new(0x60);

        // drop anything firmware left in the output buffer
        wait_until(
            || {
                let result = cmd.read() & 1 != 0;
                if result {
                    data.read();
                }
                result
            },
            100_000,
        );

        if !wait_input_buffer_clear(&mut cmd) {
            return false;
        }

        cmd.write(0xAA);

        wait_output_buffer_full(&mut cmd) && data.read() == 0x55
    }
}

fn check_clear_and_write(command_port: &mut Port<u8>, inst: u8) -> bool {
    unsafe {
        if !wait_input_buffer_clear(command_port) {
            return false;
        };
        command_port.write(inst);
        return true;
    }
}

fn write_and_expect_output(
    command_port: &mut Port<u8>,
    data_port: &mut Port<u8>,
    inst: u8,
    expected_output: u8,
) -> bool {
    unsafe {
        if !check_clear_and_write(command_port, inst) {
            return false;
        };

        if !wait_output_buffer_full(command_port) {
            return false;
        };

        return data_port.read() == expected_output;
    }
}

fn clear_and_expect_output(
    command_port: &mut Port<u8>,
    data_port: &mut Port<u8>,
    expected_output: u8,
) -> bool {
    unsafe {
        if !wait_input_buffer_clear(command_port) {
            return false;
        };

        if !wait_output_buffer_full(command_port) {
            return false;
        };

        return data_port.read() == expected_output;
    }
}

pub fn setup_kmi() {
    if !ps2_present() {
        return;
    }

    safe_lock(|| {
        let mut command_port: Port<u8> = Port::new(0x64);
        let mut data_port: Port<u8> = Port::new(0x60);

        unsafe {
            if !check_clear_and_write(&mut command_port, 0xAD) {
                return;
            }; // disable port 1

            if !check_clear_and_write(&mut command_port, 0xA7) {
                return;
            }; // disable port 2

            let Some(mut ccb) = read_ccb(&mut command_port, &mut data_port) else {
                return;
            };

            ccb = ccb | 0b00000001; // enable keyboard IRQ
            ccb = ccb | 0b00000010; // enable mouse IRQ
            ccb = ccb & 0b11011111; // disable mouse gating
            ccb = ccb & 0b10111111; // disable scancode translation

            if !write_ccb(&mut command_port, &mut data_port, ccb) {
                return;
            };

            if !check_clear_and_write(&mut command_port, 0xAE) {
                return;
            }; // enable port 1
            if !check_clear_and_write(&mut command_port, 0xA8) {
                return;
            }; // enable port 2

            if !write_and_expect_output(&mut command_port, &mut data_port, 0xA9, 0x00) {
                // mouse test reply doesnt work!
                return;
            }

            // Reset Mouse
            if !wait_input_buffer_clear(&mut command_port) {
                return;
            };

            command_port.write(0xD4);

            if !wait_input_buffer_clear(&mut command_port) {
                return;
            };

            data_port.write(0xFF);

            if !clear_and_expect_output(&mut command_port, &mut data_port, 0xFA) {
                // ACK
                return;
            }
            if !clear_and_expect_output(&mut command_port, &mut data_port, 0xAA) {
                // Self-test passed
                return;
            }
            if !clear_and_expect_output(&mut command_port, &mut data_port, 0x00) {
                // Mouse ID
                return;
            }

            // Enable data reporting
            if !wait_input_buffer_clear(&mut command_port) {
                return;
            };

            command_port.write(0xD4);

            if !wait_input_buffer_clear(&mut command_port) {
                return;
            };

            data_port.write(0xF4);

            if !clear_and_expect_output(&mut command_port, &mut data_port, 0xFA) {
                return; // ACK
            }

            return;
        }
    })
}

pub unsafe fn read_mouse_control() -> u8 {
    let mut command_port: Port<u8> = Port::new(0x64);
    unsafe { command_port.read() }
}

pub unsafe fn read_mouse_data() -> u8 {
    let mut data: Port<u8> = Port::new(0x60);
    unsafe { data.read() }
}

pub unsafe fn write_mouse_control(byte: u8) {
    let mut command_port: Port<u8> = Port::new(0x64);
    unsafe { command_port.write(byte) }
}

pub unsafe fn write_mouse_data(byte: u8) {
    let mut command_port: Port<u8> = Port::new(0x60);
    unsafe { command_port.write(byte) }
}

pub unsafe fn read_keyboard_data() -> u8 {
    unsafe { read_mouse_data() }
}
pub unsafe fn read_keyboard_control() -> u8 {
    unsafe { read_mouse_control() }
}
