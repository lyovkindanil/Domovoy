//! Общая библиотека программ Domovoy: системные вызовы и точка входа.
//!
//! Программа получает от ядра только «права» — номера в своей таблице прав.
//! Право указывает на объект ядра (канал или ИИ-шину) и говорит, что с ним
//! можно делать. Без права обратиться к объекту нельзя вообще.

#![no_std]

use core::arch::asm;
use core::fmt::{self, Write};

/// «Нет права»: пустое место в списке прав при запуске программы.
pub const NONE: u64 = u64::MAX;

/// Что разрешает право на канал.
pub mod rights {
    pub const SEND: u64 = 1;
    pub const RECEIVE: u64 = 2;
    /// Закрыть канал, отозвав тем самым все выданные на него права.
    pub const MANAGE: u64 = 4;
}

/// Номера программ во встроенном образе системы.
pub mod program {
    pub const ADVISOR: u64 = 1;
    pub const PING: u64 = 2;
    pub const PONG: u64 = 3;
    pub const ROGUE: u64 = 4;
    pub const INJECTOR: u64 = 5;
}

/// Виды событий, которые ядро публикует в ИИ-шину.
pub mod event {
    pub const TASK_STARTED: u64 = 1;
    pub const TASK_EXITED: u64 = 2;
    pub const TASK_KILLED: u64 = 3;
    pub const ACCESS_DENIED: u64 = 4;
    pub const ENDPOINT_CLOSED: u64 = 5;
}

const SYS_LOG: u64 = 0;
const SYS_SEND: u64 = 1;
const SYS_RECEIVE: u64 = 2;
const SYS_EXIT: u64 = 3;
const SYS_ENDPOINT_CREATE: u64 = 4;
const SYS_DERIVE: u64 = 5;
const SYS_CLOSE: u64 = 6;
const SYS_SPAWN: u64 = 7;
const SYS_EVENTS: u64 = 8;
const SYS_HINT: u64 = 9;

/// Системный вызов: номер в RAX, аргументы в RDI, RSI, RDX, R10.
/// Возвращает (RAX, RDX): код результата и значение.
#[inline(always)]
fn syscall(number: u64, a: u64, b: u64, c: u64, d: u64) -> (u64, u64) {
    let status: u64;
    let value: u64;
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") number => status,
            in("rdi") a,
            in("rsi") b,
            inlateout("rdx") c => value,
            in("r10") d,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    (status, value)
}

fn value(result: (u64, u64)) -> Option<u64> {
    if result.0 == 0 {
        Some(result.1)
    } else {
        None
    }
}

/// Записать строку в журнал системы.
pub fn log(text: &str) {
    syscall(SYS_LOG, text.as_ptr() as u64, text.len() as u64, 0, 0);
}

/// Отправить число в канал. Ждёт, пока получатель его заберёт.
pub fn send(right: u64, word: u64) -> bool {
    syscall(SYS_SEND, right, word, 0, 0).0 == 0
}

/// Получить число из канала. Ждёт, пока кто-нибудь его отправит.
pub fn receive(right: u64) -> Option<u64> {
    value(syscall(SYS_RECEIVE, right, 0, 0, 0))
}

pub fn exit(code: u64) -> ! {
    syscall(SYS_EXIT, code, 0, 0, 0);
    loop {}
}

/// Создать канал. Возвращает право со всеми разрешениями.
pub fn endpoint_create() -> Option<u64> {
    value(syscall(SYS_ENDPOINT_CREATE, 0, 0, 0, 0))
}

/// Сделать из права новое, с меньшим набором разрешений.
pub fn derive(right: u64, allowed: u64) -> Option<u64> {
    value(syscall(SYS_DERIVE, right, allowed, 0, 0))
}

/// Закрыть канал: все права на него, у кого бы они ни были, перестают действовать.
pub fn close(right: u64) -> bool {
    syscall(SYS_CLOSE, right, 0, 0, 0).0 == 0
}

/// Запустить программу и передать ей до трёх прав (они станут её правами 0, 1 и 2).
pub fn spawn(program: u64, rights: [u64; 3]) -> Option<u64> {
    value(syscall(SYS_SPAWN, program, rights[0], rights[1], rights[2]))
}

/// Дождаться следующего события из ИИ-шины. Возвращает (вид события, номер задачи).
pub fn next_event(bus: u64) -> Option<(u64, u64)> {
    value(syscall(SYS_EVENTS, bus, 0, 0, 0)).map(|word| (word >> 32, word & 0xFFFF_FFFF))
}

/// Подсказать ядру: дать задаче приоритет на указанное число тиков таймера.
/// Ядро вправе отклонить подсказку.
pub fn hint_boost(bus: u64, task: u64, ticks: u64) -> bool {
    syscall(SYS_HINT, bus, task, ticks, 0).0 == 0
}

/// Строка фиксированного размера для форматирования без кучи.
pub struct Line {
    bytes: [u8; 120],
    length: usize,
}

impl Line {
    pub const fn new() -> Self {
        Line { bytes: [0; 120], length: 0 }
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.length]).unwrap_or("?")
    }
}

impl Write for Line {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let room = self.bytes.len() - self.length;
        let count = s.len().min(room);
        self.bytes[self.length..self.length + count].copy_from_slice(&s.as_bytes()[..count]);
        self.length += count;
        Ok(())
    }
}

/// Записать в журнал отформатированную строку.
#[macro_export]
macro_rules! say {
    ($($argument:tt)*) => {{
        let mut line = $crate::Line::new();
        let _ = core::fmt::Write::write_fmt(&mut line, format_args!($($argument)*));
        $crate::log(line.as_str());
    }};
}

extern "Rust" {
    /// Определяется в каждой программе; возвращает код завершения.
    fn main() -> u64;
}

/// Точка входа: сюда ядро передаёт управление после загрузки программы.
#[no_mangle]
pub unsafe extern "C" fn _start() -> ! {
    exit(main())
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    log("panicked");
    exit(101)
}
