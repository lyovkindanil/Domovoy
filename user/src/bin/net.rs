//! net — сетевая служба: драйвер сетевой карты virtio-net и первая версия
//! сетевого стека в одной программе кольца 3.
//!
//! Умеет ровно то, что нужно для проверки связи: ARP (кто есть кто в
//! локальной сети), IPv4 и ICMP (ping в обе стороны). Адрес пока задан
//! жёстко — тот, что QEMU выдаёт виртуальной машине; получение адреса по
//! DHCP, UDP и TCP появятся позже, а драйвер и стек разойдутся по разным
//! службам.
//!
//! Служба ждёт в одном канале и запросы клиентов, и уведомления ядра о
//! прерываниях карты и о срабатывании таймера.
#![no_std]
#![no_main]

use domovoy_user::*;

const PORTS: u64 = 0;
const MEMORY: u64 = 1;
const INTERRUPT: u64 = 2;
const INBOX: u64 = 3;
const REPLIES: u64 = 4;

// Регистры устройства virtio (вариант с портами), считая от начала его портов.
const GUEST_FEATURES: u64 = 0x04;
const QUEUE_ADDRESS: u64 = 0x08;
const QUEUE_SIZE: u64 = 0x0C;
const QUEUE_SELECT: u64 = 0x0E;
const QUEUE_NOTIFY: u64 = 0x10;
const STATUS: u64 = 0x12;
const INTERRUPT_STATUS: u64 = 0x13;
const MAC_ADDRESS: u64 = 0x14;
/// Возможность устройства: у него есть собственный адрес (MAC).
const FEATURE_MAC: u64 = 1 << 5;

const PAGE: u64 = 4096;
/// Перед каждым кадром virtio кладёт служебный заголовок.
const HEADER: usize = 10;
const RECEIVE_BUFFERS: u64 = 8;
const BUFFER: u64 = 2048;

const OUR_ADDRESS: [u8; 4] = [10, 0, 2, 15];
const GATEWAY: [u8; 4] = [10, 0, 2, 2];
const BROADCAST: [u8; 6] = [0xFF; 6];
const ETHERNET: usize = 14;
const TYPE_ARP: [u8; 2] = [0x08, 0x06];
const TYPE_IPV4: [u8; 2] = [0x08, 0x00];
const PING_IDENTIFIER: [u8; 2] = [0xD0, 0xD0];
/// Сколько ждать ответа на ping, в тиках по 10 мс.
const PING_TIMEOUT: u64 = 200;

#[repr(C)]
struct Descriptor {
    address: u64,
    length: u32,
    flags: u16,
    next: u16,
}
/// В этот кусок пишет устройство.
const DEVICE_WRITES: u16 = 2;

fn local(physical: u64) -> *mut u8 {
    (DEVICE_MEMORY_BASE + physical) as *mut u8
}

fn register_read(offset: u64, width: u64) -> u64 {
    port_read(PORTS, offset, width).unwrap_or(0)
}

fn register_write(offset: u64, width: u64, value: u64) {
    port_write(PORTS, offset, width, value);
}

/// Очередь virtio: через неё драйвер и устройство передают друг другу буферы.
struct Queue {
    number: u64,
    size: u64,
    memory: u64,
    /// Сколько возвращённых устройством буферов уже учтено.
    seen: u16,
}

impl Queue {
    fn setup(number: u64) -> Option<Queue> {
        register_write(QUEUE_SELECT, 2, number);
        let size = register_read(QUEUE_SIZE, 2);
        if size == 0 || size > 1024 {
            return None;
        }
        let pages = (Self::returned_offset(size) + (6 + 8 * size).next_multiple_of(PAGE)) / PAGE;
        let memory = memory_allocate(MEMORY, pages)?;
        register_write(QUEUE_ADDRESS, 4, memory / PAGE);
        Some(Queue { number, size, memory, seen: 0 })
    }

    /// Где в памяти очереди лежит список буферов, возвращённых устройством.
    fn returned_offset(size: u64) -> u64 {
        (16 * size + 6 + 2 * size).next_multiple_of(PAGE)
    }

    fn describe(&self, index: u16, address: u64, length: u32, flags: u16) {
        let descriptors = local(self.memory) as *mut Descriptor;
        unsafe { descriptors.add(index as usize).write_volatile(Descriptor { address, length, flags, next: 0 }) };
    }

    /// Отдать буфер устройству.
    fn offer(&mut self, index: u16) {
        unsafe {
            let offered = local(self.memory + 16 * self.size) as *mut u16;
            let position = offered.add(1).read_volatile();
            offered.add(2 + (position as u64 % self.size) as usize).write_volatile(index);
            offered.add(1).write_volatile(position.wrapping_add(1));
        }
        register_write(QUEUE_NOTIFY, 2, self.number);
    }

    /// Забрать буфер, который устройство вернуло: его номер и число байт в нём.
    fn take(&mut self) -> Option<(u16, usize)> {
        unsafe {
            let returned = local(self.memory + Self::returned_offset(self.size));
            if (returned.add(2) as *const u16).read_volatile() == self.seen {
                return None;
            }
            let record = returned.add(4 + 8 * (self.seen as u64 % self.size) as usize) as *const u32;
            self.seen = self.seen.wrapping_add(1);
            Some((record.read_volatile() as u16, record.add(1).read_volatile() as usize))
        }
    }
}

/// Контрольная сумма интернет-протоколов.
fn checksum(data: &[u8]) -> [u8; 2] {
    let mut sum = 0u32;
    for pair in data.chunks(2) {
        sum += u16::from_be_bytes([pair[0], *pair.get(1).unwrap_or(&0)]) as u32;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    (!(sum as u16)).to_be_bytes()
}

struct Ping {
    target: [u8; 4],
    sequence: u16,
    started: u64,
    deadline: u64,
    /// Запрос уже ушёл в сеть (иначе ждём адрес шлюза).
    sent: bool,
    /// Ответа ждёт клиент (иначе это собственная проверка службы).
    for_client: bool,
}

struct Network {
    receiving: Queue,
    sending: Queue,
    receive_memory: u64,
    send_memory: u64,
    mac: [u8; 6],
    gateway_mac: Option<[u8; 6]>,
    ping: Option<Ping>,
    sequence: u16,
    answered_pings: u64,
}

impl Network {
    /// Отправить кадр: заголовок Ethernet и содержимое.
    fn send_frame(&mut self, to: [u8; 6], kind: [u8; 2], payload: &[u8]) {
        let length = (ETHERNET + payload.len()).max(60);
        let frame = unsafe { core::slice::from_raw_parts_mut(local(self.send_memory), HEADER + length) };
        frame.fill(0);
        let packet = &mut frame[HEADER..];
        packet[..6].copy_from_slice(&to);
        packet[6..12].copy_from_slice(&self.mac);
        packet[12..14].copy_from_slice(&kind);
        packet[ETHERNET..ETHERNET + payload.len()].copy_from_slice(payload);
        self.sending.describe(0, self.send_memory, (HEADER + length) as u32, 0);
        self.sending.offer(0);
        // Ждём, пока карта заберёт кадр: буфер для отправки один.
        for _ in 0..100_000 {
            if self.sending.take().is_some() {
                break;
            }
            core::hint::spin_loop();
        }
    }

    /// ARP: спросить адрес (`reply` = false) или ответить на вопрос.
    fn send_arp(&mut self, reply: bool, to: [u8; 6], address: [u8; 4]) {
        let mut packet = [0u8; 28];
        packet[..8].copy_from_slice(&[0, 1, 0x08, 0x00, 6, 4, 0, if reply { 2 } else { 1 }]);
        packet[8..14].copy_from_slice(&self.mac);
        packet[14..18].copy_from_slice(&OUR_ADDRESS);
        if reply {
            packet[18..24].copy_from_slice(&to);
        }
        packet[24..28].copy_from_slice(&address);
        self.send_frame(to, TYPE_ARP, &packet);
    }

    /// Отправить сообщение ICMP внутри пакета IPv4.
    fn send_icmp(&mut self, to_mac: [u8; 6], to: [u8; 4], kind: u8, rest: &[u8]) {
        let mut packet = [0u8; 20 + 8 + 64];
        let length = 20 + 4 + rest.len().min(68);
        packet[0] = 0x45;
        packet[2..4].copy_from_slice(&(length as u16).to_be_bytes());
        packet[6] = 0x40; // не дробить
        packet[8] = 64; // сколько узлов пакет может пройти
        packet[9] = 1; // ICMP
        packet[12..16].copy_from_slice(&OUR_ADDRESS);
        packet[16..20].copy_from_slice(&to);
        let sum = checksum(&packet[..20]);
        packet[10..12].copy_from_slice(&sum);
        packet[20] = kind;
        packet[24..length].copy_from_slice(&rest[..length - 24]);
        let sum = checksum(&packet[20..length]);
        packet[22..24].copy_from_slice(&sum);
        self.send_frame(to_mac, TYPE_IPV4, &packet[..length]);
    }

    fn send_ping(&mut self) {
        let (Some(gateway), Some(ping)) = (self.gateway_mac, self.ping.as_mut()) else { return };
        ping.sent = true;
        let (target, sequence) = (ping.target, ping.sequence);
        let mut rest = [0u8; 36];
        rest[..2].copy_from_slice(&PING_IDENTIFIER);
        rest[2..4].copy_from_slice(&sequence.to_be_bytes());
        rest[4..].copy_from_slice(b"domovoy os says hello to the net");
        // Всё, что не мы сами, отправляем через шлюз.
        self.send_icmp(gateway, target, 8, &rest);
    }

    fn start_ping(&mut self, target: [u8; 4], for_client: bool) {
        self.sequence = self.sequence.wrapping_add(1);
        let now = time();
        self.ping =
            Some(Ping { target, sequence: self.sequence, started: now, deadline: now + PING_TIMEOUT, sent: false, for_client });
        timer(INBOX, PING_TIMEOUT);
        if self.gateway_mac.is_some() {
            self.send_ping();
        } else {
            self.send_arp(false, BROADCAST, GATEWAY);
        }
    }

    fn finish_ping(&mut self, answered: bool) {
        let Some(ping) = self.ping.take() else { return };
        timer(INBOX, 0);
        let [a, b, c, d] = ping.target;
        if ping.for_client {
            send(REPLIES, if answered { time() - ping.started } else { net::FAILED });
        } else if answered {
            say!("{}.{}.{}.{} answered ping, the network works", a, b, c, d);
        } else {
            say!("{}.{}.{}.{} did not answer ping", a, b, c, d);
        }
    }

    /// Разобрать принятый кадр.
    fn handle(&mut self, frame: &[u8]) {
        if frame.len() < ETHERNET + 28 {
            return;
        }
        let (sender, packet) = (&frame[6..12], &frame[ETHERNET..]);
        if frame[12..14] == TYPE_ARP {
            let (asked, their_mac, their_address) = (packet[7] == 1, &packet[8..14], &packet[14..18]);
            if asked && packet[24..28] == OUR_ADDRESS {
                self.send_arp(true, their_mac.try_into().unwrap_or(BROADCAST), their_address.try_into().unwrap_or([0; 4]));
            } else if !asked && their_address == GATEWAY {
                self.gateway_mac = their_mac.try_into().ok();
                if self.ping.as_ref().is_some_and(|ping| !ping.sent) {
                    self.send_ping();
                }
            }
        } else if frame[12..14] == TYPE_IPV4 && packet[0] >> 4 == 4 {
            let header = (packet[0] & 0xF) as usize * 4;
            let total = (u16::from_be_bytes([packet[2], packet[3]]) as usize).min(packet.len());
            if packet[9] != 1 || packet[16..20] != OUR_ADDRESS || header < 20 || total < header + 8 {
                return;
            }
            let message = &packet[header..total];
            match message[0] {
                // Нас спрашивают — отвечаем тем же содержимым.
                8 => {
                    self.answered_pings += 1;
                    let mut rest = [0u8; 68];
                    let length = (message.len() - 4).min(rest.len());
                    rest[..length].copy_from_slice(&message[4..4 + length]);
                    let from = packet[12..16].try_into().unwrap_or([0; 4]);
                    self.send_icmp(sender.try_into().unwrap_or(BROADCAST), from, 0, &rest[..length]);
                }
                // Ответ на наш запрос.
                0 => {
                    let ours = self.ping.as_ref().is_some_and(|ping| {
                        message[4..6] == PING_IDENTIFIER && message[6..8] == ping.sequence.to_be_bytes()
                    });
                    if ours {
                        self.finish_ping(true);
                    }
                }
                _ => {}
            }
        }
    }
}

#[no_mangle]
pub fn main() -> u64 {
    // Знакомство с устройством по правилам virtio.
    register_write(STATUS, 1, 0);
    register_write(STATUS, 1, 1);
    register_write(STATUS, 1, 3);
    register_write(GUEST_FEATURES, 4, FEATURE_MAC);
    let (Some(receiving), Some(sending)) = (Queue::setup(0), Queue::setup(1)) else { return 1 };
    let (Some(receive_memory), Some(send_memory)) =
        (memory_allocate(MEMORY, RECEIVE_BUFFERS * BUFFER / PAGE), memory_allocate(MEMORY, 1))
    else {
        return 1;
    };
    let mut mac = [0u8; 6];
    for (index, byte) in mac.iter_mut().enumerate() {
        *byte = register_read(MAC_ADDRESS + index as u64, 1) as u8;
    }
    let mut network = Network {
        receiving,
        sending,
        receive_memory,
        send_memory,
        mac,
        gateway_mac: None,
        ping: None,
        sequence: 0,
        answered_pings: 0,
    };
    // Отдаём карте буферы под входящие кадры и объявляем готовность.
    for index in 0..RECEIVE_BUFFERS {
        network.receiving.describe(index as u16, receive_memory + index * BUFFER, BUFFER as u32, DEVICE_WRITES);
        network.receiving.offer(index as u16);
    }
    register_write(STATUS, 1, 7);
    if !interrupt_bind(INTERRUPT, INBOX) {
        return 1;
    }
    say!(
        "virtio network card ready, address {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}, ip 10.0.2.15",
        mac[0],
        mac[1],
        mac[2],
        mac[3],
        mac[4],
        mac[5]
    );

    // Проверка при запуске: спрашиваем шлюз.
    network.start_ping(GATEWAY, false);

    while let Some(word) = receive(INBOX) {
        if word >= note::BASE {
            if word & note::INTERRUPT != 0 {
                register_read(INTERRUPT_STATUS, 1); // чтение снимает сигнал карты
                while let Some((index, length)) = network.receiving.take() {
                    if length > HEADER && length <= BUFFER as usize {
                        let buffer = local(network.receive_memory + index as u64 * BUFFER);
                        let frame = unsafe { core::slice::from_raw_parts(buffer.add(HEADER), length - HEADER) };
                        network.handle(frame);
                    }
                    network.receiving.offer(index);
                }
                interrupt_done(INTERRUPT);
            }
            if word & note::TIMER != 0 && network.ping.as_ref().is_some_and(|ping| time() >= ping.deadline) {
                network.finish_ping(false);
            }
        } else if word >> 56 == net::PING {
            if network.ping.is_some() {
                send(REPLIES, net::FAILED);
            } else {
                network.start_ping((word as u32).to_be_bytes(), true);
            }
        }
    }
    0
}
