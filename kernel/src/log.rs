//! Журнал ядра: пишет одновременно в последовательный порт и на экран.

use crate::console::{Color, Console};
use crate::serial::Serial;
use alloc::collections::VecDeque;
use core::fmt::{self, Write};

/// Сколько последних байт журнала ядро хранит для службы экрана.
const TAP_BYTES: usize = 32 * 1024;

pub struct Log {
    pub console: Option<Console>,
    /// Копия недавнего журнала: её забирает служба экрана и показывает в терминале.
    pub tap: VecDeque<u8>,
}

impl Write for Log {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        Serial.write_str(s)?;
        for byte in s.bytes() {
            if self.tap.len() >= TAP_BYTES {
                self.tap.pop_front();
            }
            self.tap.push_back(byte);
        }
        if let Some(console) = self.console.as_mut() {
            console.write_str(s)?;
        }
        Ok(())
    }
}

impl Log {
    pub fn style(&mut self, scale: usize, color: Color) {
        if let Some(console) = self.console.as_mut() {
            console.set_style(scale, color);
        }
    }

    pub fn pin_header(&mut self) {
        if let Some(console) = self.console.as_mut() {
            console.pin_header();
        }
    }

    pub fn skip(&mut self, pixels: usize) {
        if let Some(console) = self.console.as_mut() {
            console.skip(pixels);
        }
    }
}
