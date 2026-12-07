//! ping — отправляет три запроса и проверяет ответы.
#![no_std]
#![no_main]

use domovoy_user::*;

const REQUESTS: u64 = 0;
const REPLIES: u64 = 1;
const DONE: u64 = 2;

#[no_mangle]
pub fn main() -> u64 {
    // Право на запросы выдано только на отправку: читать из канала нельзя.
    if receive(REQUESTS).is_some() {
        return 1;
    }
    for number in 1..=3u64 {
        if !send(REQUESTS, number) {
            return 1;
        }
        match receive(REPLIES) {
            Some(reply) if reply == number * 2 => say!("request {}, reply {}", number, reply),
            _ => return 1,
        }
    }
    if send(DONE, 1) {
        0
    } else {
        1
    }
}
