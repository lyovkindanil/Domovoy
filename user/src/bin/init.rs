//! init — первая программа системы. Создаёт каналы, раздаёт права и запускает остальных.
#![no_std]
#![no_main]

use domovoy_user::*;

#[no_mangle]
pub fn main() -> u64 {
    // Право 0 у init — ИИ-шина; он целиком передаёт её советнику.
    if spawn(program::ADVISOR, [0, NONE, NONE]).is_none() {
        return 1;
    }

    let (Some(requests), Some(replies), Some(done)) = (endpoint_create(), endpoint_create(), endpoint_create())
    else {
        return 1;
    };
    say!("created 3 endpoints, handing out narrowed rights");

    // Каждая программа получает ровно те разрешения, которые ей нужны.
    let ping = [
        derive(requests, rights::SEND),
        derive(replies, rights::RECEIVE),
        derive(done, rights::SEND),
    ];
    let pong = [derive(requests, rights::RECEIVE), derive(replies, rights::SEND)];
    if ping.iter().chain(pong.iter()).any(|right| right.is_none()) {
        return 1;
    }
    let started = spawn(program::PING, [ping[0].unwrap(), ping[1].unwrap(), ping[2].unwrap()]).is_some()
        && spawn(program::PONG, [pong[0].unwrap(), pong[1].unwrap(), NONE]).is_some()
        && spawn(program::ROGUE, [NONE, NONE, NONE]).is_some()
        && spawn(program::INJECTOR, [NONE, NONE, NONE]).is_some();
    if !started {
        return 1;
    }

    // Драйверы — обычные программы. Каждый получает только свои порты и свою
    // линию прерывания, выделенные из права на все устройства.
    const DEVICES: u64 = 1;
    let pci_ports = device_ports(DEVICES, 0xCF8, 8);
    let keyboard_ports = device_ports(DEVICES, 0x60, 5);
    let keyboard_line = device_interrupt(DEVICES, 1);
    let (Some(pci_ports), Some(keyboard_ports), Some(keyboard_line)) = (pci_ports, keyboard_ports, keyboard_line)
    else {
        return 1;
    };
    say!("starting drivers: pci and keyboard, each with its own ports only");
    if spawn(program::PCI, [pci_ports, NONE, NONE]).is_none()
        || spawn(program::KEYBOARD, [keyboard_ports, keyboard_line, NONE]).is_none()
    {
        return 1;
    }

    // Ждём, пока ping закончит, и отзываем все права на каналы разом.
    if receive(done).is_none() {
        return 1;
    }
    say!("ping is done, closing endpoints to revoke every right");
    if close(requests) && close(replies) && close(done) {
        0
    } else {
        1
    }
}
