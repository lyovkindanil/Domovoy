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

    // Служба экрана забирает экран у ядра и рисует рабочий стол. В её канал
    // приходят уведомления о журнале и символы, которые набирает пользователь.
    const SCREEN: u64 = 3;
    let Some(screen_inbox) = endpoint_create() else { return 1 };
    let (Some(screen_in), Some(screen_out)) = (derive(screen_inbox, rights::RECEIVE), derive(screen_inbox, rights::SEND))
    else {
        return 1;
    };
    // Окно программы — участок общей памяти: программа в нём рисует, служба
    // экрана показывает его на экране.
    let Some(about_window) = memory_create(screen::ABOUT_PAGES) else { return 1 };
    if spawn(program::SCREEN, [SCREEN, screen_in, about_window]).is_none()
        || spawn(program::ABOUT, [about_window, screen_out, NONE]).is_none()
    {
        return 1;
    }

    // Драйверы — обычные программы. Каждый получает только свои порты и свою
    // линию прерывания, выделенные из права на все устройства.
    const DEVICES: u64 = 1;
    let pci_ports = device_ports(DEVICES, 0xCF8, 8);
    let keyboard_ports = device_ports(DEVICES, 0x60, 5);
    let keyboard_line = device_interrupt(DEVICES, 1);
    let mouse_line = device_interrupt(DEVICES, 12);
    // Набранные символы драйвер клавиатуры отправляет в этот канал.
    let keys = endpoint_create();
    let (Some(pci_ports), Some(keyboard_ports), Some(keyboard_line), Some(mouse_line), Some(keys)) =
        (pci_ports, keyboard_ports, keyboard_line, mouse_line, keys)
    else {
        return 1;
    };
    let (Some(keys_out), Some(keys_in)) = (derive(keys, rights::SEND), derive(keys, rights::RECEIVE)) else {
        return 1;
    };
    // Служба pci сообщает о найденных устройствах по этому каналу.
    let Some(found) = endpoint_create() else { return 1 };
    let Some(report) = derive(found, rights::SEND) else { return 1 };
    say!("starting drivers: pci, keyboard and mouse, each with its own ports only");
    if spawn(program::PCI, [pci_ports, report, NONE]).is_none()
        || spawn_all(program::KEYBOARD, &[keyboard_ports, keyboard_line, keys_out, mouse_line, screen_out]).is_none()
    {
        return 1;
    }

    // Для каждого известного устройства запускаем его драйвер и даём ему
    // порты именно этого устройства. Ноль означает конец списка.
    const VIRTIO_DISK: u64 = 0x1001_1AF4;
    const VIRTIO_NETWORK: u64 = 0x1000_1AF4;
    // Каналы сетевой службы заводим заранее: оболочка получит их в любом случае.
    let (Some(net_inbox), Some(net_replies)) = (endpoint_create(), endpoint_create()) else { return 1 };
    const VIRTIO_PORTS: u64 = 64;
    while let Some(device) = receive(found) {
        if device == 0 {
            break;
        }
        let ports_base = device >> 32 & 0xFFFF;
        if device & 0xFFFF_FFFF == VIRTIO_NETWORK && ports_base != 0 {
            let rights = [
                device_ports(DEVICES, ports_base, 32),
                device_memory(DEVICES),
                device_interrupt(DEVICES, device >> 48 & 0xFF),
                derive(net_inbox, rights::RECEIVE),
                derive(net_replies, rights::SEND),
            ];
            if rights.iter().any(|right| right.is_none()) {
                return 1;
            }
            say!("virtio network card found, starting the network service");
            if spawn_all(program::NET, &rights.map(|right| right.unwrap_or(NONE))).is_none() {
                return 1;
            }
        }
        if device & 0xFFFF_FFFF == VIRTIO_DISK && ports_base != 0 {
            let ports = device_ports(DEVICES, ports_base, VIRTIO_PORTS);
            let memory = device_memory(DEVICES);
            // Цепочка служб: оболочка — файловая служба — драйвер диска. Соседи
            // говорят по каналу (запрос и ответ) и делят участок памяти для
            // данных. Оболочка получает ещё клавиатуру и право запускать программы.
            const LAUNCHER: u64 = 2;
            let (disk_channel, disk_buffer) = (endpoint_create(), memory_create(1));
            let (files_channel, files_buffer) = (endpoint_create(), memory_create(files::BUFFER_PAGES));
            let (Some(ports), Some(memory), Some(disk_channel), Some(disk_buffer), Some(files_channel), Some(files_buffer)) =
                (ports, memory, disk_channel, disk_buffer, files_channel, files_buffer)
            else {
                return 1;
            };
            say!("virtio disk found, starting its driver, the file service and the shell");
            let started = spawn_with(program::DISK, [ports, memory, disk_channel, disk_buffer, NONE]).is_some()
                && spawn_with(program::FILES, [disk_channel, disk_buffer, files_channel, files_buffer, NONE]).is_some()
                && spawn_all(
                    program::SHELL,
                    &[
                        files_channel,
                        files_buffer,
                        keys_in,
                        LAUNCHER,
                        derive(net_inbox, rights::SEND).unwrap_or(NONE),
                        derive(net_replies, rights::RECEIVE).unwrap_or(NONE),
                        screen_out,
                    ],
                )
                .is_some();
            if !started {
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
