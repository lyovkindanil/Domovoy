//! Журнал ядра: пишет одновременно в последовательный порт и на экран.

use crate::console::{Color, Console};
use crate::serial::Serial;
use core::fmt::{self, Write};

pub struct Log {
    pub console: Option<Console>,
}

impl Write for Log {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        Serial.write_str(s)?;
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
