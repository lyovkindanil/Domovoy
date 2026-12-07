//! rogue — нарушитель. Проверяет, что система выдерживает плохую программу.
#![no_std]
#![no_main]

use domovoy_user::*;

#[no_mangle]
pub fn main() -> u64 {
    // Прав у программы нет, но она пробует писать в канал наугад.
    say!("send without a right: {}", if send(0, 666) { "ACCEPTED" } else { "denied" });

    // Долгий цикл без системных вызовов: ядро должно само отобрать процессор.
    let mut counter = 0u64;
    for step in 0..60_000_000u64 {
        counter = core::hint::black_box(counter.wrapping_add(step));
    }

    // Адрес из верхней половины: там живёт ядро, приложению туда нельзя.
    say!("writing to kernel memory, expect to be killed");
    unsafe { (0xFFFF_8000_0010_0000u64 as *mut u64).write_volatile(counter) };
    1 // сюда управление попасть не должно
}
