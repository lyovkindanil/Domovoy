//! Ядро Domovoy OS.
//!
//! На этом этапе ядро собирается как приложение UEFI: прошивка загружает его,
//! ядро забирает у неё кадровый буфер и карту памяти, завершает загрузочные
//! службы и дальше работает само, без прошивки и без чужого кода.

#![no_std]
#![no_main]

mod arch;
mod console;
mod font;
mod memory;
mod serial;
mod uefi;

use console::Console;
use core::fmt::{self, Write};
use memory::FrameAllocator;
use serial::Serial;

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Журнал ядра: пишет одновременно в последовательный порт и на экран.
struct Log {
    console: Option<Console>,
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
    fn style(&mut self, scale: usize, color: console::Color) {
        if let Some(console) = self.console.as_mut() {
            console.set_style(scale, color);
        }
    }

    fn skip(&mut self, pixels: usize) {
        if let Some(console) = self.console.as_mut() {
            console.skip(pixels);
        }
    }
}

/// Точка входа: сюда прошивка UEFI передаёт управление.
#[no_mangle]
pub extern "efiapi" fn efi_main(image: uefi::Handle, system_table: *mut uefi::SystemTable) -> uefi::Status {
    serial::init();
    let _ = writeln!(Serial, "domovoy: kernel {} started by UEFI firmware", VERSION);

    let boot_info = match unsafe { uefi::exit_to_kernel(image, system_table) } {
        Ok(info) => info,
        Err(status) => {
            let _ = writeln!(Serial, "domovoy: boot failed, UEFI status {:#x}", status);
            return status;
        }
    };

    // С этого момента прошивка больше не участвует в работе системы.
    arch::disable_interrupts();
    kernel_main(boot_info)
}

fn kernel_main(boot_info: uefi::BootInfo) -> ! {
    let mut log = Log { console: boot_info.framebuffer.map(Console::new) };
    if let Some(console) = log.console.as_mut() {
        console.clear(console::BACKGROUND);
    }

    log.style(8, console::ACCENT);
    let _ = writeln!(log, "Domovoy");
    log.style(2, console::MUTED);
    let _ = writeln!(log, "kernel {} / x86_64 / UEFI", VERSION);
    log.skip(24);

    log.style(2, console::TEXT);
    let _ = writeln!(log, "[ok] firmware boot services exited, kernel owns the machine");

    match boot_info.framebuffer {
        Some(fb) => {
            let _ = writeln!(log, "[ok] framebuffer {}x{} at {:#x}", fb.width, fb.height, fb.base as usize);
        }
        None => {
            let _ = writeln!(log, "[--] no framebuffer, serial console only");
        }
    }

    let summary = boot_info.memory_map.summary();
    let _ = writeln!(
        log,
        "[ok] memory map: {} entries, {} MiB usable in {} regions, largest {} MiB",
        boot_info.memory_map.len(),
        summary.usable_bytes / (1024 * 1024),
        summary.usable_regions,
        summary.largest_region_bytes / (1024 * 1024),
    );

    // Проверяем выделитель кадров: берём несколько кадров и убеждаемся,
    // что в полученную память действительно можно писать.
    let mut frames = FrameAllocator::new(boot_info.memory_map);
    let mut first = 0u64;
    let mut healthy = true;
    for index in 0..16u64 {
        match frames.allocate() {
            Some(address) => {
                if index == 0 {
                    first = address;
                }
                let cell = address as *mut u64;
                let pattern = 0xD0D0_0000_0000_0000 | index;
                unsafe {
                    cell.write_volatile(pattern);
                    healthy &= cell.read_volatile() == pattern;
                }
            }
            None => healthy = false,
        }
    }
    if healthy {
        let _ = writeln!(
            log,
            "[ok] frame allocator: {} frames allocated and verified, first at {:#x}",
            frames.allocated_frames(),
            first
        );
    } else {
        let _ = writeln!(log, "[!!] frame allocator self-test failed");
    }

    log.skip(24);
    if healthy {
        log.style(2, console::OK);
        let _ = writeln!(log, "domovoy: boot ok");
    } else {
        log.style(2, console::ACCENT);
        let _ = writeln!(log, "domovoy: boot failed");
    }

    #[cfg(feature = "qemu-exit")]
    arch::qemu_exit(if healthy { 0x10 } else { 0x11 });

    arch::halt_forever()
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    let _ = writeln!(Serial, "domovoy: KERNEL PANIC: {}", info);
    #[cfg(feature = "qemu-exit")]
    arch::qemu_exit(0x11);
    arch::halt_forever()
}
