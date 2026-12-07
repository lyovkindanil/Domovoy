//! Последовательный порт COM1: журнал ядра, который виден в консоли эмулятора.

use crate::arch::{inb, outb};
use core::fmt;

const COM1: u16 = 0x3F8;

/// Настроить COM1: 115200 бод, 8 бит, без чётности, один стоп-бит.
pub fn init() {
    outb(COM1 + 1, 0x00); // прерывания порта выключены
    outb(COM1 + 3, 0x80); // доступ к делителю скорости
    outb(COM1, 0x01); // делитель 1 = 115200 бод
    outb(COM1 + 1, 0x00);
    outb(COM1 + 3, 0x03); // 8N1
    outb(COM1 + 2, 0xC7); // FIFO включён и очищен
    outb(COM1 + 4, 0x03); // DTR и RTS
}

fn write_byte(byte: u8) {
    // Ждём, пока передатчик освободится, но не бесконечно:
    // на реальном ПК порта может не быть.
    let mut spins = 0u32;
    while inb(COM1 + 5) & 0x20 == 0 && spins < 100_000 {
        spins += 1;
    }
    outb(COM1, byte);
}

/// Писатель в COM1 для макросов `write!`.
pub struct Serial;

impl fmt::Write for Serial {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for byte in s.bytes() {
            if byte == b'\n' {
                write_byte(b'\r');
            }
            write_byte(byte);
        }
        Ok(())
    }
}
