//! pci — служба, которая перечисляет устройства на шине PCI.
//!
//! Работает в кольце 3, как любая программа. К оборудованию обращается
//! только через выданное ей право на восемь портов настройки PCI.
#![no_std]
#![no_main]

use domovoy_user::*;

const PORTS: u64 = 0;
/// Канал, по которому служба сообщает init о найденных устройствах.
const REPORT: u64 = 1;
// Номера портов отсчитываются от начала выданного диапазона (0xCF8).
const ADDRESS: u64 = 0;
const DATA: u64 = 4;

/// Прочитать 32 бита из области настройки устройства.
fn read(bus: u64, device: u64, function: u64, offset: u64) -> u64 {
    let address = 0x8000_0000 | bus << 16 | device << 11 | function << 8 | (offset & 0xFC);
    if !port_write(PORTS, ADDRESS, 4, address) {
        return u64::MAX;
    }
    port_read(PORTS, DATA, 4).unwrap_or(u64::MAX)
}

fn class_name(class: u64) -> &'static str {
    match class {
        0x01 => "storage",
        0x02 => "network",
        0x03 => "display",
        0x04 => "multimedia",
        0x06 => "bridge",
        0x0C => "serial bus",
        _ => "other",
    }
}

#[no_mangle]
pub fn main() -> u64 {
    // Служба пробует выйти за выданные ей восемь портов: ядро должно отказать.
    if port_read(PORTS, 8, 1).is_some() {
        return 1;
    }
    say!("port outside the granted range: denied");

    let mut found = 0;
    for bus in 0..256 {
        for device in 0..32 {
            if read(bus, device, 0, 0) & 0xFFFF == 0xFFFF {
                continue; // устройства нет
            }
            let multifunction = read(bus, device, 0, 0x0C) >> 16 & 0x80 != 0;
            for function in 0..if multifunction { 8 } else { 1 } {
                let id = read(bus, device, function, 0);
                if id & 0xFFFF == 0xFFFF {
                    continue;
                }
                let class = read(bus, device, function, 0x08) >> 24 & 0xFF;
                say!(
                    "{:02x}:{:02x}.{} id {:04x}:{:04x} {}",
                    bus,
                    device,
                    function,
                    id & 0xFFFF,
                    id >> 16 & 0xFFFF,
                    class_name(class)
                );
                // Первая область устройства: если это порты, сообщаем их начало.
                let area = read(bus, device, function, 0x10);
                let ports = if area & 1 == 1 { area & 0xFFFC } else { 0 };
                if id & 0xFFFF == 0x1AF4 {
                    // Устройствам virtio разрешаем порты и самостоятельный обмен с памятью.
                    let command = read(bus, device, function, 0x04) & 0xFFFF;
                    port_write(PORTS, DATA, 2, command | 0x5);
                }
                // Сообщение для init: кто это, где его порты и какая у него линия прерывания.
                let line = read(bus, device, function, 0x3C) & 0xFF;
                if !send(REPORT, (id & 0xFFFF_FFFF) | ports << 32 | line << 48) {
                    return 1;
                }
                found += 1;
            }
        }
    }
    say!("{} devices found", found);
    send(REPORT, 0);
    if found > 0 {
        0
    } else {
        1
    }
}
