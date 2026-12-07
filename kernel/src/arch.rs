//! Низкоуровневые операции x86_64: порты ввода-вывода, остановка процессора.

use core::arch::asm;

/// Записать байт в порт ввода-вывода.
#[inline]
pub fn outb(port: u16, value: u8) {
    unsafe {
        asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags));
    }
}

/// Прочитать байт из порта ввода-вывода.
#[inline]
pub fn inb(port: u16) -> u8 {
    let value: u8;
    unsafe {
        asm!("in al, dx", in("dx") port, out("al") value, options(nomem, nostack, preserves_flags));
    }
    value
}

/// Запретить аппаратные прерывания.
#[inline]
pub fn disable_interrupts() {
    unsafe { asm!("cli", options(nomem, nostack)) };
}

/// Остановить процессор навсегда.
pub fn halt_forever() -> ! {
    loop {
        unsafe { asm!("hlt", options(nomem, nostack)) };
    }
}

/// Завершить эмулятор QEMU через устройство isa-debug-exit (порт 0xF4).
/// Код завершения QEMU будет равен `(code << 1) | 1`.
#[cfg(feature = "qemu-exit")]
pub fn qemu_exit(code: u8) {
    outb(0xF4, code);
}
