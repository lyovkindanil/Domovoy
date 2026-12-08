//! init — первая программа системы. Создаёт каналы, раздаёт права и запускает остальных.
#![no_std]
#![no_main]

use domovoy_user::*;

#[no_mangle]
pub fn main() -> u64 {
    // Канал службы Domovoy AI: по нему программы спрашивают, чем она занята.
    let Some(ai_requests) = endpoint_create() else { return 1 };
    // Право 0 у init — ИИ-шина; он целиком передаёт её советнику.
    if spawn(program::ADVISOR, [derive(0, rights::SEND | rights::RECEIVE).unwrap_or(NONE), NONE, NONE]).is_none() {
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
    // пишут драйвер клавиатуры и мыши и программы с окнами; по метке права
    // служба отличает одних от других, а каждому окну выдаёт право со своей
    // меткой. Набранное в окне терминала она передаёт оболочке.
    const SCREEN: u64 = 3;
    let (Some(screen_inbox), Some(keys)) = (endpoint_create(), endpoint_create()) else { return 1 };
    let rights = [
        derive(screen_inbox, rights::RECEIVE | rights::SEND),
        derive_badged(screen_inbox, rights::SEND, screen::BADGE_INPUT),
        derive_badged(screen_inbox, rights::SEND, screen::BADGE_CLIENT),
        derive(keys, rights::SEND),
        derive(keys, rights::RECEIVE),
    ];
    let [Some(screen_in), Some(input_out), Some(windows), Some(keys_out), Some(keys_in)] = rights else { return 1 };
    // Право выключить компьютер достаётся службе экрана: кнопка в меню «Пуск».
    const POWER: u64 = 4;
    // Терминал — отдельная программа: окно просит у службы экрана, читает
    // журнал системы и передаёт набранное оболочке.
    const LOG: u64 = 5;
    let Some(system_windows) = derive_badged(screen_inbox, rights::SEND, screen::BADGE_SYSTEM) else { return 1 };
    if spawn_all(program::SCREEN, &[SCREEN, screen_in, keys_out, POWER]).is_none()
        || spawn(program::TERMINAL, [system_windows, LOG, keys_out]).is_none()
    {
        return 1;
    }

    // Драйверы — обычные программы. Каждый получает только свои порты и свою
    // линию прерывания, выделенные из права на все устройства.
    const DEVICES: u64 = 1;
    // Драйвер часов сообщает службе экрана текущее время.
    let clock = [device_ports(DEVICES, 0x70, 2), derive_badged(screen_inbox, rights::SEND, screen::BADGE_CLOCK)];
    let [Some(clock_ports), Some(clock_out)] = clock else { return 1 };
    // Просьбы к программе, которая говорит с моделью ИИ. Время нужно и ей:
    // по нему она проверяет сроки действия сертификатов.
    let Some(model_requests) = endpoint_create() else { return 1 };
    // Служба совместимости с Linux: в её канал ядро сообщает о вызовах
    // программ Linux. Больше никаких прав у неё нет.
    let Some(linux_inbox) = endpoint_create() else { return 1 };
    if spawn_all(program::LINUX, &[derive(linux_inbox, rights::RECEIVE).unwrap_or(NONE)]).is_none() {
        return 1;
    }
    let clock_rights = [
        clock_ports,
        clock_out,
        derive(model_requests, rights::SEND).unwrap_or(NONE),
        // Время нужно и службе ИИ: им помечены записи её журнала.
        derive_badged(ai_requests, rights::SEND, ai::BADGE_CLOCK).unwrap_or(NONE),
    ];
    if spawn_all(program::CLOCK, &clock_rights).is_none() {
        return 1;
    }
    let pci_ports = device_ports(DEVICES, 0xCF8, 8);
    let keyboard_ports = device_ports(DEVICES, 0x60, 5);
    let keyboard_line = device_interrupt(DEVICES, 1);
    let mouse_line = device_interrupt(DEVICES, 12);
    let (Some(pci_ports), Some(keyboard_ports), Some(keyboard_line), Some(mouse_line)) =
        (pci_ports, keyboard_ports, keyboard_line, mouse_line)
    else {
        return 1;
    };
    // Служба pci сообщает о найденных устройствах по этому каналу.
    let Some(found) = endpoint_create() else { return 1 };
    let Some(report) = derive(found, rights::SEND) else { return 1 };
    say!("starting drivers: pci, keyboard and mouse, each with its own ports only");
    if spawn(program::PCI, [pci_ports, report, NONE]).is_none()
        || spawn_all(program::KEYBOARD, &[keyboard_ports, keyboard_line, input_out, mouse_line, input_out]).is_none()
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
    // Общая память оболочки и сетевой службы: в ней ходят данные UDP и TCP.
    let net_buffer = memory_create(1);
    let (Some(model_replies), model_buffer) = (endpoint_create(), memory_create(1)) else { return 1 };
    // Общая память оболочки и программы, которая говорит с моделью ИИ.
    let model_shared = memory_create(model::BUFFER_PAGES);
    // Через что служба ИИ хранит свой журнал на диске (если диск есть).
    let (mut journal_requests, mut journal_buffer) = (None, None);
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
                net_buffer,
                // Второй клиент сети — служба, которая говорит с моделью ИИ.
                derive(model_replies, rights::SEND),
                model_buffer,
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
            // данных. Оболочка получает ещё клавиатуру, право запускать программы и право
            // открывать окна, которое может передать запущенной программе.
            const LAUNCHER: u64 = 2;
            let (disk_channel, disk_buffer) = (endpoint_create(), memory_create(1));
            let (files_channel, files_buffer) = (endpoint_create(), memory_create(files::BUFFER_PAGES));
            let (Some(ports), Some(memory), Some(disk_channel), Some(disk_buffer), Some(files_channel), Some(files_buffer)) =
                (ports, memory, disk_channel, disk_buffer, files_channel, files_buffer)
            else {
                return 1;
            };
            // Ответы оболочке идут в её канал, ответы службе ИИ — в канал
            // её просьб, с меткой файловой службы.
            let Some(files_replies) = endpoint_create() else { return 1 };
            journal_buffer = memory_create(files::JOURNAL_PAGES);
            journal_requests = derive_badged(files_channel, rights::SEND, files::BADGE_AI);
            let files_rights = [
                disk_channel,
                disk_buffer,
                derive(files_channel, rights::RECEIVE).unwrap_or(NONE),
                files_buffer,
                derive(files_replies, rights::SEND).unwrap_or(NONE),
                journal_buffer.unwrap_or(NONE),
                derive_badged(ai_requests, rights::SEND, ai::BADGE_FILES).unwrap_or(NONE),
            ];
            say!("virtio disk found, starting its driver, the file service and the shell");
            let started = spawn_with(program::DISK, [ports, memory, disk_channel, disk_buffer, NONE]).is_some()
                && spawn_all(program::FILES, &files_rights).is_some()
                && spawn_all(
                    program::SHELL,
                    &[
                        derive_badged(files_channel, rights::SEND, files::BADGE_SHELL).unwrap_or(NONE),
                        files_buffer,
                        keys_in,
                        LAUNCHER,
                        // Метка 1: по ней сетевая служба узнаёт оболочку.
                        derive_badged(net_inbox, rights::SEND, 1).unwrap_or(NONE),
                        derive(net_replies, rights::RECEIVE).unwrap_or(NONE),
                        windows,
                        derive_badged(screen_inbox, rights::SEND, screen::BADGE_SETTINGS).unwrap_or(NONE),
                        derive(ai_requests, rights::SEND).unwrap_or(NONE),
                        net_buffer.unwrap_or(NONE),
                        derive(model_requests, rights::SEND).unwrap_or(NONE),
                        model_shared.unwrap_or(NONE),
                        derive(files_replies, rights::RECEIVE).unwrap_or(NONE),
                        // Право сообщать службе ИИ, что ей разрешено.
                        derive_badged(ai_requests, rights::SEND, ai::BADGE_SHELL).unwrap_or(NONE),
                        // Право разрешать и запрещать подсказки ИИ ядру.
                        derive(0, rights::MANAGE).unwrap_or(NONE),
                        // Право назначать службу Linux надзирателем программ Linux.
                        derive(linux_inbox, rights::SEND).unwrap_or(NONE),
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
    // Служба Domovoy AI стартует последней: проверка выше уже показала, что
    // без читателя шины (советник замолчал) система работает как обычно.
    // Связь с моделью ИИ по сети: второй клиент сетевой службы (метка 2).
    let connector = [
        derive(model_requests, rights::RECEIVE),
        derive_badged(net_inbox, rights::SEND, 2),
        derive(model_replies, rights::RECEIVE),
        model_buffer,
        model_shared,
    ];
    if spawn_all(program::CONNECTOR, &connector.map(|right| right.unwrap_or(NONE))).is_none() {
        return 1;
    }
    let ai_inbox = derive(ai_requests, rights::RECEIVE).unwrap_or(NONE);
    // Третье право службы — просьбы к программе, которая говорит с моделью.
    let ai_rights = [
        // Слушать шину и давать подсказки; управлять шиной служба не может.
        derive(0, rights::SEND | rights::RECEIVE).unwrap_or(NONE),
        ai_inbox,
        derive(model_requests, rights::SEND).unwrap_or(NONE),
        journal_requests.unwrap_or(NONE),
        journal_buffer.unwrap_or(NONE),
    ];
    if spawn_all(program::AI, &ai_rights).is_none() {
        return 1;
    }
    say!("ping is done, closing endpoints to revoke every right");
    if close(requests) && close(replies) && close(done) {
        0
    } else {
        1
    }
}
