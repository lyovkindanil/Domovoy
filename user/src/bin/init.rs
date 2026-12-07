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
    // Служба pci сообщает о найденных устройствах по этому каналу.
    let Some(found) = endpoint_create() else { return 1 };
    let Some(report) = derive(found, rights::SEND) else { return 1 };
    say!("starting drivers: pci and keyboard, each with its own ports only");
    if spawn(program::PCI, [pci_ports, report, NONE]).is_none()
        || spawn(program::KEYBOARD, [keyboard_ports, keyboard_line, NONE]).is_none()
    {
        return 1;
    }

    // Для каждого известного устройства запускаем его драйвер и даём ему
    // порты именно этого устройства. Ноль означает конец списка.
    const VIRTIO_DISK: u64 = 0x1001_1AF4;
    const VIRTIO_PORTS: u64 = 64;
    while let Some(device) = receive(found) {
        if device == 0 {
            break;
        }
        let ports_base = device >> 32 & 0xFFFF;
        if device & 0xFFFF_FFFF == VIRTIO_DISK && ports_base != 0 {
            let ports = device_ports(DEVICES, ports_base, VIRTIO_PORTS);
            let memory = device_memory(DEVICES);
            // Файловая служба говорит с драйвером диска по двум каналам, а
            // данные секторов передаёт через общую страницу памяти.
            let (requests, replies, buffer) = (endpoint_create(), endpoint_create(), memory_create(1));
            let (Some(ports), Some(memory), Some(requests), Some(replies), Some(buffer)) =
                (ports, memory, requests, replies, buffer)
            else {
                return 1;
            };
            let disk = [Some(ports), Some(memory), derive(requests, rights::RECEIVE), derive(replies, rights::SEND), Some(buffer)];
            let files = [derive(requests, rights::SEND), derive(replies, rights::RECEIVE), Some(buffer)];
            if disk.iter().chain(files.iter()).any(|right| right.is_none()) {
                return 1;
            }
            say!("virtio disk found, starting its driver and the file service");
            if spawn_with(program::DISK, disk.map(|right| right.unwrap_or(NONE))).is_none()
                || spawn(program::FILES, files.map(|right| right.unwrap_or(NONE))).is_none()
            {
                return 1;
            }
        }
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
