//! injector — пробует исполнить данные как код, как это делает вредоносная
//! программа после переполнения буфера. Система должна это пресечь.
#![no_std]
#![no_main]

use domovoy_user::*;

#[no_mangle]
pub fn main() -> u64 {
    // Сначала долго считаем, как ping и rogue: трём считающим задачам тесно
    // на двух процессорах, и ядру приходится делить время между ними.
    let mut counter = 0u64;
    for step in 0..60_000_000u64 {
        counter = core::hint::black_box(counter.wrapping_add(step));
    }

    // Машинный код «mov eax, 7; ret», записанный в обычную переменную на стеке.
    let code: [u8; 6] = core::hint::black_box([0xB8, 0x07, 0x00, 0x00, 0x00, 0xC3]);
    say!("jumping into bytes written on the stack, expect to be killed");
    let run: extern "C" fn() -> u64 = unsafe { core::mem::transmute(code.as_ptr()) };
    let result = run();
    say!("injected code ran and returned {}", result);
    1 // сюда управление попасть не должно
}
