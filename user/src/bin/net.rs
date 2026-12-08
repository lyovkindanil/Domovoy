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
/// Общая память с клиентом: данные UDP и TCP.
const SHARED: u64 = 5;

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

/// Адреса на случай, если сеть не выдала их сама (так устроена сеть QEMU).
const FALLBACK_ADDRESS: [u8; 4] = [10, 0, 2, 15];
const FALLBACK_GATEWAY: [u8; 4] = [10, 0, 2, 2];
const EVERYONE: [u8; 4] = [255; 4];
/// Порты, по которым выдаются адреса (DHCP), и сколько тиков ждём ответа.
const DHCP_SERVER_PORT: u16 = 67;
const DHCP_CLIENT_PORT: u16 = 68;
const DHCP_TIMEOUT: u64 = 200;
const DHCP_DISCOVER: u8 = 1;
const DHCP_OFFER: u8 = 2;
const DHCP_REQUEST: u8 = 3;
const DHCP_ACK: u8 = 5;
const BROADCAST: [u8; 6] = [0xFF; 6];
const ETHERNET: usize = 14;
const TYPE_ARP: [u8; 2] = [0x08, 0x06];
const TYPE_IPV4: [u8; 2] = [0x08, 0x00];
const PING_IDENTIFIER: [u8; 2] = [0xD0, 0xD0];
/// Сколько ждать ответа на ping, в тиках по 10 мс.
const PING_TIMEOUT: u64 = 200;

const PROTOCOL_TCP: u8 = 6;
const PROTOCOL_UDP: u8 = 17;
const FIN: u8 = 0x01;
const SYN: u8 = 0x02;
const RST: u8 = 0x04;
const PUSH: u8 = 0x08;
const ACK: u8 = 0x10;
/// Сколько данных мы готовы принять, не подтвердив прежние.
const WINDOW: u16 = 8192;
/// Через сколько тиков повторяем неподтверждённое, сколько раз, и сколько
/// всего ждём ответа узла.
const RETRY_TICKS: u64 = 50;
const MAX_RETRIES: u32 = 6;
const UDP_TIMEOUT: u64 = 200;
const TCP_TIMEOUT: u64 = 1000;

/// Пакет IPv4, который сейчас собирается для отправки, и данные клиента,
/// которые уходят по TCP (их, возможно, придётся отправить повторно).
static mut PACKET: [u8; 1500] = [0; 1500];
static mut REQUEST: [u8; 256] = [0; 256];

/// Сумма для контрольной суммы интернет-протоколов по нескольким кускам;
/// нечётной длины может быть только последний.
fn checksum_of(parts: &[&[u8]]) -> [u8; 2] {
    let mut sum = 0u32;
    for part in parts {
        for pair in part.chunks(2) {
            sum += u16::from_be_bytes([pair[0], *pair.get(1).unwrap_or(&0)]) as u32;
        }
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    (!(sum as u16)).to_be_bytes()
}

#[derive(Clone, Copy, PartialEq)]
enum TcpState {
    /// Отправили просьбу о соединении, ждём согласия.
    Opening,
    /// Соединение открыто: наши данные ушли, принимаем ответ.
    Open,
}

/// Обмен данными с узлом по просьбе клиента. Одновременно идёт один.
#[derive(Clone, Copy)]
struct Exchange {
    tcp: bool,
    target: [u8; 4],
    port: u16,
    local_port: u16,
    deadline: u64,
    /// Сколько байт ответа уже лежит в общей памяти.
    received: usize,
    // Дальше — только для TCP.
    state: TcpState,
    /// Наш начальный номер в потоке и следующий номер, которого ждём от узла.
    first_sequence: u32,
    expected: u32,
    request_length: usize,
    request_confirmed: bool,
    retry_at: u64,
    retries: u32,
}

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
    /// Наш адрес, шлюз и сервер имён: их выдаёт сеть.
    address: [u8; 4],
    gateway: [u8; 4],
    names: [u8; 4],
    /// Идёт получение адреса: номер разговора с сервером и срок ожидания.
    dhcp: Option<(u32, u64)>,
    ping: Option<Ping>,
    exchange: Option<Exchange>,
    shared: &'static mut [u8],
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
        packet[14..18].copy_from_slice(&self.address);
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
        packet[12..16].copy_from_slice(&self.address);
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
            self.send_arp(false, BROADCAST, self.gateway);
        }
    }

    /// Отправить пакет IPv4 через шлюз: заголовок и содержимое из кусков.
    fn send_ip(&mut self, protocol: u8, to: [u8; 4], parts: &[&[u8]]) {
        // Пока адреса нет, говорить можно только со всеми сразу.
        let Some(gateway) = (if to == EVERYONE { Some(BROADCAST) } else { self.gateway_mac }) else { return };
        let packet = unsafe { &mut *(&raw mut PACKET) };
        let mut length = 20;
        for part in parts {
            packet[length..length + part.len()].copy_from_slice(part);
            length += part.len();
        }
        packet[..20].fill(0);
        packet[0] = 0x45;
        packet[2..4].copy_from_slice(&(length as u16).to_be_bytes());
        packet[6] = 0x40; // не дробить
        packet[8] = 64;
        packet[9] = protocol;
        packet[12..16].copy_from_slice(&self.address);
        packet[16..20].copy_from_slice(&to);
        let sum = checksum(&packet[..20]);
        packet[10..12].copy_from_slice(&sum);
        self.send_frame(gateway, TYPE_IPV4, &packet[..length]);
    }

    /// Отправить отрезок TCP текущего обмена.
    fn send_tcp(&mut self, flags: u8, data: &[u8]) {
        let Some(exchange) = self.exchange else { return };
        // Просьба о соединении занимает один номер в потоке, данные идут за ней.
        let sent = if flags & SYN != 0 { 0 } else { 1 + if data.is_empty() { exchange.request_length as u32 } else { 0 } };
        let sequence = exchange.first_sequence.wrapping_add(sent);
        let size = if flags & SYN != 0 { 24 } else { 20 };
        let mut header = [0u8; 24];
        header[..2].copy_from_slice(&exchange.local_port.to_be_bytes());
        header[2..4].copy_from_slice(&exchange.port.to_be_bytes());
        header[4..8].copy_from_slice(&sequence.to_be_bytes());
        header[8..12].copy_from_slice(&exchange.expected.to_be_bytes());
        header[12] = (size as u8 / 4) << 4;
        header[13] = flags;
        header[14..16].copy_from_slice(&WINDOW.to_be_bytes());
        // При открытии сообщаем наибольший размер отрезка, который примем.
        header[20..24].copy_from_slice(&[2, 4, 0x05, 0xB4]);
        let length = ((size + data.len()) as u16).to_be_bytes();
        let pseudo = [
            self.address[0], self.address[1], self.address[2], self.address[3],
            exchange.target[0], exchange.target[1], exchange.target[2], exchange.target[3],
            0, PROTOCOL_TCP, length[0], length[1],
        ];
        let sum = checksum_of(&[&pseudo, &header[..size], data]);
        header[16..18].copy_from_slice(&sum);
        self.send_ip(PROTOCOL_TCP, exchange.target, &[&header[..size], data]);
    }

    /// Отправить (или повторить) данные клиента по открытому соединению.
    fn send_request(&mut self) {
        let Some(exchange) = self.exchange else { return };
        let request = unsafe { &*(&raw const REQUEST) };
        self.send_tcp(ACK | PUSH, &request[..exchange.request_length]);
    }

    /// Клиент просит обменяться данными с узлом.
    fn start_exchange(&mut self, tcp: bool, word: u64) {
        let length = (word >> 48 & 0xFF) as usize;
        if self.exchange.is_some() || self.gateway_mac.is_none() {
            send(REPLIES, net::FAILED);
            return;
        }
        self.sequence = self.sequence.wrapping_add(1);
        let now = time();
        self.exchange = Some(Exchange {
            tcp,
            target: (word as u32).to_be_bytes(),
            port: (word >> 32) as u16,
            local_port: 49152 + self.sequence % 1000,
            deadline: now + if tcp { TCP_TIMEOUT } else { UDP_TIMEOUT },
            received: 0,
            state: TcpState::Opening,
            first_sequence: (now as u32).wrapping_mul(64021).wrapping_add(self.sequence as u32),
            expected: 0,
            request_length: length,
            request_confirmed: false,
            retry_at: now + RETRY_TICKS,
            retries: 0,
        });
        let request = unsafe { &mut *(&raw mut REQUEST) };
        request[..length].copy_from_slice(&self.shared[..length]);
        timer(INBOX, RETRY_TICKS);
        if tcp {
            self.send_tcp(SYN, &[]);
        } else {
            let Some(exchange) = self.exchange else { return };
            let mut header = [0u8; 8];
            header[..2].copy_from_slice(&exchange.local_port.to_be_bytes());
            header[2..4].copy_from_slice(&exchange.port.to_be_bytes());
            header[4..6].copy_from_slice(&((8 + length) as u16).to_be_bytes());
            // Контрольная сумма UDP в IPv4 необязательна: ноль значит «нет».
            self.send_ip(PROTOCOL_UDP, exchange.target, &[&header, &request[..length]]);
        }
    }

    /// Обмен закончен: клиент получает длину ответа или отказ.
    fn finish_exchange(&mut self, succeeded: bool) {
        let Some(exchange) = self.exchange.take() else { return };
        if self.ping.is_none() {
            timer(INBOX, 0);
        }
        send(REPLIES, if succeeded { exchange.received as u64 } else { net::FAILED });
    }

    /// Положить пришедшие данные в общую память; лишнее отбрасывается.
    fn keep(&mut self, data: &[u8]) {
        let Some(exchange) = self.exchange.as_mut() else { return };
        let room = self.shared.len() - exchange.received;
        let kept = data.len().min(room);
        self.shared[exchange.received..exchange.received + kept].copy_from_slice(&data[..kept]);
        exchange.received += kept;
    }

    /// Сообщение серверу, который выдаёт адреса: ищем его (`DHCP_DISCOVER`)
    /// или просим предложенный адрес (`DHCP_REQUEST`).
    fn send_dhcp(&mut self, kind: u8, offered: [u8; 4], server: [u8; 4]) {
        let Some((conversation, _)) = self.dhcp else { return };
        let mut message = [0u8; 8 + 240 + 24];
        message[..2].copy_from_slice(&DHCP_CLIENT_PORT.to_be_bytes());
        message[2..4].copy_from_slice(&DHCP_SERVER_PORT.to_be_bytes());
        let body = &mut message[8..];
        body[..4].copy_from_slice(&[1, 1, 6, 0]); // вопрос, Ethernet, адрес карты из 6 байт
        body[4..8].copy_from_slice(&conversation.to_be_bytes());
        body[10] = 0x80; // ответ просим отправить всем: своего адреса у нас ещё нет
        body[28..34].copy_from_slice(&self.mac);
        body[236..240].copy_from_slice(&[0x63, 0x82, 0x53, 0x63]);
        // Параметры: вид сообщения; что хотим узнать (маска, шлюз, сервер имён).
        let mut options = [0u8; 24];
        options[..8].copy_from_slice(&[53, 1, kind, 55, 3, 1, 3, 6]);
        let mut used = 8;
        if kind == DHCP_REQUEST {
            options[8..10].copy_from_slice(&[50, 4]);
            options[10..14].copy_from_slice(&offered);
            options[14..16].copy_from_slice(&[54, 4]);
            options[16..20].copy_from_slice(&server);
            used = 20;
        }
        options[used] = 255;
        body[240..264].copy_from_slice(&options);
        let length = message.len() as u16;
        message[4..6].copy_from_slice(&length.to_be_bytes());
        self.send_ip(PROTOCOL_UDP, EVERYONE, &[&message]);
    }

    /// Начать получение адреса от сети.
    fn start_dhcp(&mut self) {
        let conversation = (time() as u32).wrapping_mul(2_654_435_761) ^ u32::from_be_bytes([self.mac[2], self.mac[3], self.mac[4], self.mac[5]]);
        self.dhcp = Some((conversation, time() + DHCP_TIMEOUT));
        timer(INBOX, DHCP_TIMEOUT);
        self.send_dhcp(DHCP_DISCOVER, [0; 4], [0; 4]);
    }

    /// Адрес получен (или сеть его не выдала): дальше обычная работа.
    fn finish_dhcp(&mut self, source: &str) {
        self.dhcp = None;
        if self.address == [0; 4] {
            (self.address, self.gateway) = (FALLBACK_ADDRESS, FALLBACK_GATEWAY);
        }
        let ([a, b, c, d], [e, f, g, h]) = (self.address, self.gateway);
        say!("address {}.{}.{}.{} {}, gateway {}.{}.{}.{}", a, b, c, d, source, e, f, g, h);
        // Проверка: спрашиваем шлюз.
        self.start_ping(self.gateway, false);
    }

    /// Ответ сервера, который выдаёт адреса.
    fn handle_dhcp(&mut self, body: &[u8]) {
        let Some((conversation, _)) = self.dhcp else { return };
        if body.len() < 244 || body[0] != 2 || body[4..8] != conversation.to_be_bytes() || body[28..34] != self.mac {
            return;
        }
        let offered: [u8; 4] = body[16..20].try_into().unwrap_or([0; 4]);
        let (mut kind, mut router, mut names, mut server) = (0, [0u8; 4], [0u8; 4], [0u8; 4]);
        let mut at = 240;
        while at + 1 < body.len() && body[at] != 255 {
            let (option, length) = (body[at], body[at + 1] as usize);
            let value = body.get(at + 2..at + 2 + length).unwrap_or(&[]);
            match (option, value.len()) {
                (0, _) => {
                    at += 1; // заполнитель без длины
                    continue;
                }
                (53, 1) => kind = value[0],
                (3, 4..) => router.copy_from_slice(&value[..4]),
                (6, 4..) => names.copy_from_slice(&value[..4]),
                (54, 4) => server.copy_from_slice(value),
                _ => {}
            }
            at += 2 + length;
        }
        if kind == DHCP_OFFER {
            self.send_dhcp(DHCP_REQUEST, offered, server);
        } else if kind == DHCP_ACK {
            self.address = offered;
            if router != [0; 4] {
                self.gateway = router;
            }
            self.names = names;
            self.finish_dhcp("given by the network");
        }
    }

    fn handle_udp(&mut self, from: [u8; 4], datagram: &[u8]) {
        if datagram[2..4] == DHCP_CLIENT_PORT.to_be_bytes() {
            return self.handle_dhcp(&datagram[8..]);
        }
        let Some(exchange) = self.exchange else { return };
        let ours = !exchange.tcp && from == exchange.target && datagram[2..4] == exchange.local_port.to_be_bytes();
        if ours {
            self.keep(&datagram[8..]);
            self.finish_exchange(true);
        }
    }

    fn handle_tcp(&mut self, from: [u8; 4], segment: &[u8]) {
        let Some(exchange) = self.exchange else { return };
        let offset = if segment.len() >= 20 { (segment[12] >> 4) as usize * 4 } else { 0 };
        let ours = exchange.tcp
            && from == exchange.target
            && (20..=segment.len()).contains(&offset)
            && segment[..2] == exchange.port.to_be_bytes()
            && segment[2..4] == exchange.local_port.to_be_bytes();
        if !ours {
            return;
        }
        let number = |at: usize| u32::from_be_bytes([segment[at], segment[at + 1], segment[at + 2], segment[at + 3]]);
        let (sequence, confirmed, flags, data) = (number(4), number(8), segment[13], &segment[offset..]);
        if flags & RST != 0 {
            // Узел оборвал соединение: отдаём то, что успели принять.
            self.finish_exchange(exchange.received > 0);
            return;
        }
        if exchange.state == TcpState::Opening {
            if flags & (SYN | ACK) == SYN | ACK && confirmed == exchange.first_sequence.wrapping_add(1) {
                if let Some(exchange) = self.exchange.as_mut() {
                    exchange.state = TcpState::Open;
                    exchange.expected = sequence.wrapping_add(1);
                    exchange.retries = 0;
                    exchange.retry_at = time() + RETRY_TICKS;
                }
                self.send_request();
            }
            return;
        }
        let all_sent = exchange.first_sequence.wrapping_add(1 + exchange.request_length as u32);
        let in_order = sequence == exchange.expected;
        if let Some(exchange) = self.exchange.as_mut() {
            exchange.request_confirmed |= flags & ACK != 0 && confirmed == all_sent;
            if in_order {
                exchange.expected = sequence.wrapping_add(data.len() as u32 + (flags & FIN != 0) as u32);
            }
        }
        if in_order {
            self.keep(data);
        }
        if in_order && flags & FIN != 0 {
            // Узел всё передал и закрывает соединение: закрываем и мы.
            self.send_tcp(FIN | ACK, &[]);
            self.finish_exchange(true);
        } else if !data.is_empty() || flags & FIN != 0 {
            // Подтверждаем принятое; на отрезок не по порядку повторяем
            // прежнее подтверждение, чтобы узел прислал пропущенное.
            self.send_tcp(ACK, &[]);
        }
    }

    /// Тик таймера: повторяем неподтверждённое и следим за сроками.
    fn on_timer(&mut self) {
        if self.dhcp.is_some_and(|(_, deadline)| time() >= deadline) {
            self.finish_dhcp("assumed, the network gave none");
        }
        if self.ping.as_ref().is_some_and(|ping| time() >= ping.deadline) {
            self.finish_ping(false);
        }
        let Some(exchange) = self.exchange else { return };
        let now = time();
        if now >= exchange.deadline || exchange.retries > MAX_RETRIES {
            if exchange.tcp && exchange.state == TcpState::Open {
                self.send_tcp(RST | ACK, &[]);
            }
            // Узел, который не закрыл соединение сам, всё же мог ответить.
            self.finish_exchange(exchange.received > 0);
            return;
        }
        if exchange.tcp && now >= exchange.retry_at && !exchange.request_confirmed {
            if let Some(exchange) = self.exchange.as_mut() {
                exchange.retries += 1;
                exchange.retry_at = now + RETRY_TICKS;
            }
            match exchange.state {
                TcpState::Opening => self.send_tcp(SYN, &[]),
                TcpState::Open => self.send_request(),
            }
        }
        timer(INBOX, RETRY_TICKS / 2);
    }

    fn finish_ping(&mut self, answered: bool) {
        let Some(ping) = self.ping.take() else { return };
        timer(INBOX, if self.exchange.is_some() { RETRY_TICKS / 2 } else { 0 });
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
            if asked && packet[24..28] == self.address && self.address != [0; 4] {
                self.send_arp(true, their_mac.try_into().unwrap_or(BROADCAST), their_address.try_into().unwrap_or([0; 4]));
            } else if !asked && their_address == self.gateway {
                self.gateway_mac = their_mac.try_into().ok();
                if self.ping.as_ref().is_some_and(|ping| !ping.sent) {
                    self.send_ping();
                }
            }
        } else if frame[12..14] == TYPE_IPV4 && packet[0] >> 4 == 4 {
            let header = (packet[0] & 0xF) as usize * 4;
            let total = (u16::from_be_bytes([packet[2], packet[3]]) as usize).min(packet.len());
            let for_us = packet[16..20] == self.address || (self.dhcp.is_some() && packet[16..20] == EVERYONE);
            if !for_us || header < 20 || total < header + 8 {
                return;
            }
            let message = &packet[header..total];
            let from: [u8; 4] = packet[12..16].try_into().unwrap_or([0; 4]);
            match packet[9] {
                PROTOCOL_TCP => return self.handle_tcp(from, message),
                PROTOCOL_UDP => return self.handle_udp(from, message),
                1 => {}
                _ => return,
            }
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
    let Some(shared) = memory_map(SHARED) else { return 1 };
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
        address: [0; 4],
        gateway: FALLBACK_GATEWAY,
        names: [0; 4],
        dhcp: None,
        ping: None,
        exchange: None,
        shared: unsafe { core::slice::from_raw_parts_mut(shared, net::BUFFER_BYTES) },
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
        "virtio network card ready, address {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        mac[0],
        mac[1],
        mac[2],
        mac[3],
        mac[4],
        mac[5]
    );

    // Сначала получаем адрес у сети, затем проверяем связь со шлюзом.
    network.start_dhcp();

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
            if word & note::TIMER != 0 {
                network.on_timer();
            }
        } else if word >> 56 == net::PING {
            if network.ping.is_some() {
                send(REPLIES, net::FAILED);
            } else {
                network.start_ping((word as u32).to_be_bytes(), true);
            }
        } else if word >> 56 == net::UDP || word >> 56 == net::TCP {
            network.start_exchange(word >> 56 == net::TCP, word);
        }
    }
    0
}
