//! hello — программа, которой нет в образе ядра: она лежит файлом на
//! шифрованном томе, и оболочка запускает её оттуда командой `run hello`.
#![no_std]
#![no_main]

use domovoy_user::*;

#[no_mangle]
pub fn main() -> u64 {
    say!("hello from a program loaded from the encrypted disk");
    // Прав у программы нет: канал ей никто не выдавал.
    say!("my rights: {}", if send(0, 1) { "something is wrong" } else { "none, as expected" });
    0
}
