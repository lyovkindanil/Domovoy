//! disk — драйвер диска virtio-blk.
//!
//! Обычная программа кольца 3. У неё есть право на порты своего устройства и
//! на память для обмена с ним. Диск сам читает запросы из этой памяти и сам
//! кладёт туда ответы; драйвер только расставляет запросы в очередь.
//!
//! Пока драйвер опрашивает устройство, а не ждёт прерывания, и проверяет
//! диск при запуске. Обслуживать другие программы он начнёт вместе с
//! файловой системой.
#![no_std]
#![no_main]

use domovoy_user::*;

const PORTS: u64 = 0;
const MEMORY: u64 = 1;

// Регистры устройства virtio (вариант с портами), считая от начала его портов.
const GUEST_FEATURES: u64 = 0x04;
const QUEUE_ADDRESS: u64 = 0x08;
const QUEUE_SIZE: u64 = 0x0C;
const QUEUE_SELECT: u64 = 0x0E;
const QUEUE_NOTIFY: u64 = 0x10;
const STATUS: u64 = 0x12;
const CAPACITY: u64 = 0x14;

const SECTOR: usize = 512;
const PAGE: u64 = 4096;

/// Запись очереди: где лежит кусок запроса и что за ним следует.
#[repr(C)]
struct Descriptor {
    address: u64,
    length: u32,
    flags: u16,
    next: u16,
}
const NEXT: u16 = 1;
/// В этот кусок пишет устройство.
const DEVICE_WRITES: u16 = 2;

struct Disk {
    queue_size: u64,
    /// Физический адрес очереди и страницы под запрос.
    queue: u64,
    request: u64,
    /// Сколько ответов устройства уже учтено.
    seen: u16,
}

fn local(physical: u64) -> *mut u8 {
    (DEVICE_MEMORY_BASE + physical) as *mut u8
}

impl Disk {
    fn register_read(&self, offset: u64, width: u64) -> u64 {
        port_read(PORTS, offset, width).unwrap_or(0)
    }

    fn register_write(&self, offset: u64, width: u64, value: u64) {
        port_write(PORTS, offset, width, value);
    }

    /// Выполнить один запрос: прочитать или записать сектор.
    fn transfer(&mut self, sector: u64, data: &mut [u8; SECTOR], write: bool) -> bool {
        const HEADER: u64 = 0;
        const DATA: u64 = 16;
        const RESULT: u64 = 16 + SECTOR as u64;
        unsafe {
            let request = local(self.request);
            (request as *mut u32).write_volatile(write as u32);
            (request.add(4) as *mut u32).write_volatile(0);
            (request.add(8) as *mut u64).write_volatile(sector);
            if write {
                core::ptr::copy_nonoverlapping(data.as_ptr(), request.add(DATA as usize), SECTOR);
            }
            request.add(RESULT as usize).write_volatile(0xFF);

            // Запрос из трёх кусков: заголовок, данные, байт результата.
            let descriptors = local(self.queue) as *mut Descriptor;
            descriptors.write_volatile(Descriptor { address: self.request + HEADER, length: 16, flags: NEXT, next: 1 });
            descriptors.add(1).write_volatile(Descriptor {
                address: self.request + DATA,
                length: SECTOR as u32,
                flags: NEXT | if write { 0 } else { DEVICE_WRITES },
                next: 2,
            });
            descriptors.add(2).write_volatile(Descriptor {
                address: self.request + RESULT,
                length: 1,
                flags: DEVICE_WRITES,
                next: 0,
            });

            // Кладём запрос в список «к исполнению» и сообщаем устройству.
            let available = local(self.queue + 16 * self.queue_size) as *mut u16;
            let index = available.add(1).read_volatile();
            available.add(2 + (index as u64 % self.queue_size) as usize).write_volatile(0);
            available.add(1).write_volatile(index.wrapping_add(1));
            self.register_write(QUEUE_NOTIFY, 2, 0);

            // Ждём, пока устройство отметит запрос выполненным.
            let used_offset = (16 * self.queue_size + 6 + 2 * self.queue_size).next_multiple_of(PAGE);
            let used = local(self.queue + used_offset) as *const u16;
            let mut done = false;
            for _ in 0..1_000_000u32 {
                if used.add(1).read_volatile() != self.seen {
                    done = true;
                    break;
                }
                core::hint::spin_loop();
            }
            if !done {
                return false;
            }
            self.seen = self.seen.wrapping_add(1);
            if request.add(RESULT as usize).read_volatile() != 0 {
                return false;
            }
            if !write {
                core::ptr::copy_nonoverlapping(request.add(DATA as usize), data.as_mut_ptr(), SECTOR);
            }
        }
        true
    }
}

#[no_mangle]
pub fn main() -> u64 {
    let mut disk = Disk { queue_size: 0, queue: 0, request: 0, seen: 0 };

    // Знакомство с устройством по правилам virtio: сброс, «вижу тебя»,
    // «умею с тобой работать», настройка очереди, «готов».
    disk.register_write(STATUS, 1, 0);
    disk.register_write(STATUS, 1, 1);
    disk.register_write(STATUS, 1, 3);
    disk.register_write(GUEST_FEATURES, 4, 0);
    disk.register_write(QUEUE_SELECT, 2, 0);
    disk.queue_size = disk.register_read(QUEUE_SIZE, 2);
    if disk.queue_size == 0 || disk.queue_size > 1024 {
        return 1;
    }
    let first_part = (16 * disk.queue_size + 6 + 2 * disk.queue_size).next_multiple_of(PAGE);
    let queue_pages = (first_part + (6 + 8 * disk.queue_size).next_multiple_of(PAGE)) / PAGE;
    let (Some(queue), Some(request)) = (memory_allocate(MEMORY, queue_pages), memory_allocate(MEMORY, 1)) else {
        return 1;
    };
    disk.queue = queue;
    disk.request = request;
    disk.register_write(QUEUE_ADDRESS, 4, queue / PAGE);
    disk.register_write(STATUS, 1, 7);

    let sectors = disk.register_read(CAPACITY, 4) | disk.register_read(CAPACITY + 4, 4) << 32;
    say!("virtio disk ready: {} MiB, queue of {} requests", sectors / 2048, disk.queue_size);

    // Проверка. В первом секторе образа лежит метка, во втором — счётчик
    // загрузок: читаем его, увеличиваем, записываем и перечитываем с диска.
    let mut sector = [0u8; SECTOR];
    if !disk.transfer(0, &mut sector, false) {
        return 1;
    }
    let label = core::str::from_utf8(&sector[..12]).unwrap_or("?");
    say!("sector 0 read, label: {}", label);
    if label != "DOMOVOY DISK" {
        return 1;
    }
    if !disk.transfer(1, &mut sector, false) {
        return 1;
    }
    let boots = u64::from_le_bytes(sector[..8].try_into().unwrap_or([0; 8])) + 1;
    sector[..8].copy_from_slice(&boots.to_le_bytes());
    let mut check = [0u8; SECTOR];
    if !disk.transfer(1, &mut sector, true) || !disk.transfer(1, &mut check, false) || check != sector {
        return 1;
    }
    say!("boot counter on disk is now {}, written and read back", boots);
    0
}
