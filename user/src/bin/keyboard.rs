//! keyboard — драйвер клавиатуры и мыши PS/2 (у них общий контроллер).
//!
//! Обычная программа кольца 3. Набранные символы отправляет в канал, из
//! которого их читает оболочка, а движения мыши — службе экрана. У неё есть
//! право на порты контроллера и на две его линии прерывания, больше ни на что. Ошибка в драйвере
//! не может повредить ядро: в худшем случае перестанет работать клавиатура.
#![no_std]
#![no_main]

use domovoy_user::*;

const PORTS: u64 = 0;
const INTERRUPT: u64 = 1;
/// Канал, в который драйвер отправляет набранные символы.
const KEYS: u64 = 2;
/// Линия прерывания мыши и канал службы экрана, куда уходят её движения.
const MOUSE_INTERRUPT: u64 = 3;
const POINTER: u64 = 4;
// Номера портов отсчитываются от начала выданного диапазона (0x60).
const DATA: u64 = 0;
const CONTROL: u64 = 4;

const OUTPUT_FULL: u64 = 1;
const INPUT_FULL: u64 = 2;
/// Байт в порту данных пришёл от мыши, а не от клавиатуры.
const FROM_MOUSE: u64 = 0x20;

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

/// Перевести код клавиши (набор 1) в символ с учётом раскладки и Shift.
/// Раскладки две: латинская и русская, как на обычной клавиатуре.
fn symbol(code: u64, russian: bool, shift: bool) -> Option<char> {
    // Ряды клавиш: код первой клавиши и символы в четырёх вариантах —
    // латинские, латинские с Shift, русские, русские с Shift.
    const ROWS: [(u64, [&str; 4]); 6] = [
        (0x02, ["1234567890-=", "!@#$%^&*()_+", "1234567890-=", "!\"№;%:?*()_+"]),
        (0x10, ["qwertyuiop[]", "QWERTYUIOP{}", "йцукенгшщзхъ", "ЙЦУКЕНГШЩЗХЪ"]),
        (0x1E, ["asdfghjkl;'`", "ASDFGHJKL:\"~", "фывапролджэё", "ФЫВАПРОЛДЖЭЁ"]),
        (0x2B, ["\\zxcvbnm,./", "|ZXCVBNM<>?", "\\ячсмитьбю.", "/ЯЧСМИТЬБЮ,"]),
        (0x39, [" ", " ", " ", " "]),
        (0x0F, ["\t", "\t", "\t", "\t"]),
    ];
    let variant = (russian as usize) * 2 + shift as usize;
    ROWS.iter().find_map(|&(first, keys)| keys[variant].chars().nth(code.checked_sub(first)? as usize))
}

#[no_mangle]
pub fn main() -> u64 {
    // Выбрасываем то, что накопилось до нас.
    while status() & OUTPUT_FULL != 0 {
        port_read(PORTS, DATA, 1);
    }
    // Настройка контроллера: прерывания клавиатуры и мыши включены, коды
    // клавиш переводятся в набор 1.
    command(0x20);
    let Some(settings) = read_reply() else { return 1 };
    command(0x60);
    wait_until_ready();
    port_write(PORTS, DATA, 1, (settings | 0x43) & !0x30);
    command(0xAE); // включить порт клавиатуры
    command(0xA8); // включить порт мыши
    command(0xD4); // следующий байт — мыши: начать присылать движения
    wait_until_ready();
    port_write(PORTS, DATA, 1, 0xF4);
    let mouse = read_reply() == Some(0xFA);
    wait_until_ready();
    port_write(PORTS, DATA, 1, 0xF4); // клавиатуре: начать присылать нажатия
    read_reply();

    // Обе линии прерывания приходят уведомлениями в один канал.
    let Some(signals) = endpoint_create() else { return 1 };
    if !interrupt_bind(INTERRUPT, signals) || !interrupt_bind(MOUSE_INTERRUPT, signals) {
        return 1;
    }
    say!("ready, waiting for keys{}", if mouse { " and mouse" } else { ", no mouse found" });

    const ENTER: u64 = 0x1C;
    const BACKSPACE: u64 = 0x0E;
    const ESCAPE: u64 = 0x01;
    // Мышь присылает движение тремя байтами: кнопки и знаки, сдвиг по
    // горизонтали, сдвиг по вертикали.
    let mut packet = [0u64; 3];
    let mut filled = 0;
    let mut buttons = 0;
    // Зажатые Shift и Alt и выбранная раскладка. Alt+Shift её переключает.
    let (mut shift, mut alt, mut russian) = (false, false, false);
    while receive(signals).is_some() {
        let (mut moved_x, mut moved_y, mut changed) = (0i64, 0i64, false);
        loop {
            let state = status();
            if state & OUTPUT_FULL == 0 {
                break;
            }
            let Some(code) = port_read(PORTS, DATA, 1) else { return 1 };
            if state & FROM_MOUSE != 0 {
                // В первом байте пакета бит 3 всегда установлен: по нему
                // находим начало, если сбились.
                if filled == 0 && code & 8 == 0 {
                    continue;
                }
                packet[filled] = code;
                filled += 1;
                if filled == 3 {
                    filled = 0;
                    moved_x += packet[1] as i64 - if packet[0] & 0x10 != 0 { 256 } else { 0 };
                    moved_y -= packet[2] as i64 - if packet[0] & 0x20 != 0 { 256 } else { 0 };
                    buttons = packet[0] & 7;
                    changed = true;
                }
                continue;
            }
            // Коды отпускания клавиш и служебные ответы символов не дают.
            const SHIFTS: [u64; 2] = [0x2A, 0x36];
            const ALT: u64 = 0x38;
            let pressed = code & 0x80 == 0;
            let base = code & 0x7F;
            if SHIFTS.contains(&base) || base == ALT {
                let both_before = shift && alt;
                if base == ALT {
                    alt = pressed;
                } else {
                    shift = pressed;
                }
                if shift && alt && !both_before {
                    russian = !russian;
                    send(KEYS, screen::LAYOUT | russian as u64);
                }
                continue;
            }
            let key = match code {
                ENTER => Some('\n'),
                BACKSPACE => Some('\u{8}'),
                ESCAPE => Some('\u{1b}'),
                // Стрелки и листание страниц.
                0x48 => Some(screen::key::UP),
                0x50 => Some(screen::key::DOWN),
                0x49 => Some(screen::key::PAGE_UP),
                0x51 => Some(screen::key::PAGE_DOWN),
                _ => symbol(code, russian, shift),
            };
            if let Some(key) = key {
                if !send(KEYS, key as u64) {
                    return 1;
                }
            }
        }
        if changed {
            let (x, y) = (moved_x.clamp(-30000, 30000) as u16 as u64, moved_y.clamp(-30000, 30000) as u16 as u64);
            send(POINTER, screen::POINTER | buttons << 32 | y << 16 | x);
        }
        interrupt_done(INTERRUPT);
        interrupt_done(MOUSE_INTERRUPT);
    }
    1
}
