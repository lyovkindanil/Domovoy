//! clock — драйвер часов компьютера (микросхема часов с батарейкой).
//!
//! Читает дату и время из часов и сообщает их службе экрана: сразу после
//! запуска и затем раз в минуту. У драйвера есть право только на два порта
//! часов и на отправку в канал службы экрана.
#![no_std]
#![no_main]

use domovoy_user::*;

const PORTS: u64 = 0;
const SCREEN: u64 = 1;
/// Программа, которая говорит с моделью ИИ по сети.
const MODEL: u64 = 2;
/// Служба ИИ: временем помечены записи её журнала.
const AI: u64 = 3;
// Номера портов отсчитываются от начала выданного диапазона (0x70).
const SELECT: u64 = 0;
const DATA: u64 = 1;

fn register(number: u64) -> u64 {
    port_write(PORTS, SELECT, 1, number);
    port_read(PORTS, DATA, 1).unwrap_or(0)
}

/// Дата и время: год, месяц, день, час, минута, секунда.
fn read_clock() -> [u64; 6] {
    // Пока часы обновляются, читать их нельзя: значения могут быть разорваны.
    for _ in 0..100_000 {
        if register(0x0A) & 0x80 == 0 {
            break;
        }
    }
    let mut fields = [0x09, 0x08, 0x07, 0x04, 0x02, 0x00].map(register);
    let format = register(0x0B);
    let afternoon = fields[3] & 0x80 != 0;
    fields[3] &= 0x7F;
    if format & 4 == 0 {
        // Числа записаны по десятичной цифре в полубайте.
        fields = fields.map(|value| (value >> 4) * 10 + (value & 0xF));
    }
    if format & 2 == 0 {
        // Двенадцатичасовой формат.
        fields[3] = fields[3] % 12 + if afternoon { 12 } else { 0 };
    }
    fields[0] += 2000;
    fields
}

/// Секунды с начала 2000 года.
fn seconds([year, month, day, hour, minute, second]: [u64; 6]) -> u64 {
    const BEFORE: [u64; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    let years = year - 2000;
    let leap = year % 4 == 0;
    let days = years * 365 + (years + 3) / 4 + BEFORE[(month as usize - 1) % 12] + (leap && month > 2) as u64 + day - 1;
    ((days * 24 + hour) * 60 + minute) * 60 + second
}

#[no_mangle]
pub fn main() -> u64 {
    let Some(ticks) = endpoint_create() else { return 1 };
    let now = read_clock();
    if !(1..=12).contains(&now[1]) || !(1..=31).contains(&now[2]) {
        say!("the clock holds no valid date");
        return 1;
    }
    say!("clock read: {}-{:02}-{:02} {:02}:{:02}:{:02} UTC", now[0], now[1], now[2], now[3], now[4], now[5]);
    loop {
        let now = read_clock();
        if (1..=12).contains(&now[1]) {
            if !send(SCREEN, screen::TIME | seconds(now)) {
                return 1;
            }
            // Время нужно и программе, которая проверяет сертификаты узлов.
            // Её может не быть, поэтому ответа не ждём.
            post(MODEL, seconds(now));
            post(AI, seconds(now));
        }
        timer(ticks, 6000);
        if receive(ticks).is_none() {
            return 1;
        }
    }
}
