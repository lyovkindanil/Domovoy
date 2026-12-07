//! keyboard — драйвер клавиатуры PS/2.
//!
//! Обычная программа кольца 3. Набранные символы отправляет в канал, из
//! которого их читает оболочка. У неё есть право на порты контроллера
//! клавиатуры и на его линию прерывания, больше ни на что. Ошибка в драйвере
//! не может повредить ядро: в худшем случае перестанет работать клавиатура.
#![no_std]
#![no_main]

use domovoy_user::*;

const PORTS: u64 = 0;
const INTERRUPT: u64 = 1;
/// Канал, в который драйвер отправляет набранные символы.
const KEYS: u64 = 2;
// Номера портов отсчитываются от начала выданного диапазона (0x60).
const DATA: u64 = 0;
const CONTROL: u64 = 4;

const OUTPUT_FULL: u64 = 1;
const INPUT_FULL: u64 = 2;

fn status() -> u64 {
    port_read(PORTS, CONTROL, 1).unwrap_or(0)
}

/// Дождаться, пока контроллер будет готов принять байт.
fn wait_until_ready() {
    for _ in 0..10_000 {
        if status() & INPUT_FULL == 0 {
            return;
        }
    }
}

/// Дождаться байта от контроллера, не полагаясь на прерывание.
fn read_reply() -> Option<u64> {
    for _ in 0..10_000 {
        if status() & OUTPUT_FULL != 0 {
            return port_read(PORTS, DATA, 1);
        }
    }
    None
}

fn command(code: u64) {
    wait_until_ready();
    port_write(PORTS, CONTROL, 1, code);
}

/// Перевести код клавиши (набор 1) в символ.
fn symbol(code: u64) -> Option<u8> {
    const ROWS: [(u64, &[u8]); 4] =
        [(0x02, b"1234567890-"), (0x10, b"qwertyuiop"), (0x1E, b"asdfghjkl"), (0x2C, b"zxcvbnm,.")];
    if code == 0x39 {
        return Some(b' ');
    }
    ROWS.iter().find_map(|&(first, keys)| keys.get(code.checked_sub(first)? as usize).copied())
}

#[no_mangle]
pub fn main() -> u64 {
    // Выбрасываем то, что накопилось до нас.
    while status() & OUTPUT_FULL != 0 {
        port_read(PORTS, DATA, 1);
    }
    // Настройка контроллера: прерывание клавиатуры включено, коды клавиш
    // переводятся в набор 1.
    command(0x20);
    let Some(settings) = read_reply() else { return 1 };
    command(0x60);
    wait_until_ready();
    port_write(PORTS, DATA, 1, (settings | 0x41) & !0x10);
    command(0xAE); // включить порт клавиатуры
    wait_until_ready();
    port_write(PORTS, DATA, 1, 0xF4); // клавиатуре: начать присылать нажатия
    say!("ready, waiting for keys");

    const ENTER: u64 = 0x1C;
    const BACKSPACE: u64 = 0x0E;
    loop {
        if interrupt_wait(INTERRUPT).is_none() {
            return 1;
        }
        while status() & OUTPUT_FULL != 0 {
            let Some(code) = port_read(PORTS, DATA, 1) else { return 1 };
            // Коды отпускания клавиш и служебные ответы символов не дают.
            let key = match code {
                ENTER => Some(b'\n'),
                BACKSPACE => Some(8),
                _ => symbol(code),
            };
            if let Some(key) = key {
                if !send(KEYS, key as u64) {
                    return 1;
                }
            }
        }
    }
}
