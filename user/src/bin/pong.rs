//! pong — отвечает на запросы удвоенным значением, пока канал не закроют.
#![no_std]
#![no_main]

use domovoy_user::*;

const REQUESTS: u64 = 0;
const REPLIES: u64 = 1;

#[no_mangle]
pub fn main() -> u64 {
    let mut served = 0u64;
    while let Some(number) = receive(REQUESTS) {
        if !send(REPLIES, number * 2) {
            break;
        }
        served += 1;
    }
    say!("endpoint closed after {} requests, exiting", served);
    if served == 3 {
        0
    } else {
        1
    }
}
