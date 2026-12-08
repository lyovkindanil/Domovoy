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
/// Дальше идут пары прав клиентов: канал для ответов и общая память с
/// данными. Клиента служба узнаёт по метке права, с которым пришла просьба.
const FIRST_CLIENT: u64 = 4;
const CLIENTS: usize = 2;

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
/// Сколько ждём данных от узла. Модель думает над ответом десятки секунд.
const TCP_TIMEOUT: u64 = 9000;

/// Пакет IPv4, который сейчас собирается для отправки.
static mut PACKET: [u8; 1500] = [0; 1500];
/// Данные клиентов: то, что уходит по TCP (возможно, придётся повторить),
/// и то, что пришло и ещё не забрано.
const SEGMENT: usize = 1400;
const RECEIVED_BYTES: usize = 16384;
static mut OUTGOING: [[u8; net::BUFFER_BYTES]; CLIENTS] = [[0; net::BUFFER_BYTES]; CLIENTS];
static mut RECEIVED: [[u8; RECEIVED_BYTES]; CLIENTS] = [[0; RECEIVED_BYTES]; CLIENTS];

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
    Open,
    /// Узел оборвал соединение или перестал отвечать.
    Broken,
}

/// Чего клиент сейчас ждёт от соединения.
#[derive(Clone, Copy, PartialEq)]
enum Waiting {
    Nothing,
    Connect,
    Send,
    Receive { limit: usize, deadline: u64 },
}

/// Соединение TCP клиента. У каждого клиента оно одно.
#[derive(Clone, Copy)]
struct Connection {
    target: [u8; 4],
    port: u16,
    local_port: u16,
    state: TcpState,
    /// Наш начальный номер в потоке, сколько наших байт узел подтвердил и
    /// следующий номер, которого ждём от узла.
    first_sequence: u32,
    sent: u32,
    expected: u32,
    /// Данные клиента в пути: сколько их всего и сколько уже подтверждено.
    outgoing: usize,
    confirmed: usize,
    retry_at: u64,
    retries: u32,
    /// Сколько принятых байт ждут, пока клиент их заберёт.
    received: usize,
    peer_closed: bool,
    waiting: Waiting,
}

/// Датаграмма UDP, на которую клиент ждёт ответ.
#[derive(Clone, Copy)]
struct Datagram {
    target: [u8; 4],
    local_port: u16,
    deadline: u64,
}

struct Client {
    replies: u64,
    shared: &'static mut [u8],
    connection: Option<Connection>,
    datagram: Option<Datagram>,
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
    /// Ответа ждёт этот клиент (иначе это собственная проверка службы).
    client: Option<usize>,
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
    clients: [Option<Client>; CLIENTS],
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

    fn start_ping(&mut self, target: [u8; 4], client: Option<usize>) {
        self.sequence = self.sequence.wrapping_add(1);
        let now = time();
        self.ping =
            Some(Ping { target, sequence: self.sequence, started: now, deadline: now + PING_TIMEOUT, sent: false, client });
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

    /// Ответить клиенту. Служба не ждёт, пока он прочитает ответ.
    fn reply(&mut self, client: usize, word: u64) {
        if let Some(client) = &self.clients[client] {
            post(client.replies, word);
        }
    }

    fn connection(&self, client: usize) -> Option<Connection> {
        self.clients[client].as_ref().and_then(|client| client.connection)
    }

    fn update(&mut self, client: usize, change: impl FnOnce(&mut Connection)) {
        if let Some(connection) = self.clients[client].as_mut().and_then(|client| client.connection.as_mut()) {
            change(connection);
        }
    }

    /// Отправить отрезок TCP по соединению клиента.
    fn send_tcp(&mut self, client: usize, flags: u8, data: &[u8]) {
        let Some(connection) = self.connection(client) else { return };
        // Просьба о соединении занимает один номер в потоке, данные идут за ней.
        let position = if flags & SYN != 0 { 0 } else { connection.sent.wrapping_add(1) };
        let sequence = connection.first_sequence.wrapping_add(position);
        let size = if flags & SYN != 0 { 24 } else { 20 };
        let window = (RECEIVED_BYTES - connection.received).min(0xFFFF) as u16;
        let mut header = [0u8; 24];
        header[..2].copy_from_slice(&connection.local_port.to_be_bytes());
        header[2..4].copy_from_slice(&connection.port.to_be_bytes());
        header[4..8].copy_from_slice(&sequence.to_be_bytes());
        header[8..12].copy_from_slice(&connection.expected.to_be_bytes());
        header[12] = (size as u8 / 4) << 4;
        header[13] = flags;
        header[14..16].copy_from_slice(&window.to_be_bytes());
        // При открытии сообщаем наибольший размер отрезка, который примем.
        header[20..24].copy_from_slice(&[2, 4, 0x05, 0xB4]);
        let length = ((size + data.len()) as u16).to_be_bytes();
        let (ours, theirs) = (self.address, connection.target);
        let pseudo = [ours[0], ours[1], ours[2], ours[3], theirs[0], theirs[1], theirs[2], theirs[3], 0, PROTOCOL_TCP, length[0], length[1]];
        let sum = checksum_of(&[&pseudo, &header[..size], data]);
        header[16..18].copy_from_slice(&sum);
        self.send_ip(PROTOCOL_TCP, connection.target, &[&header[..size], data]);
    }

    /// Отправить (или повторить) очередной отрезок данных клиента.
    fn send_chunk(&mut self, client: usize) {
        let Some(connection) = self.connection(client) else { return };
        let outgoing = unsafe { &(*(&raw const OUTGOING))[client] };
        let end = (connection.confirmed + SEGMENT).min(connection.outgoing);
        if end > connection.confirmed {
            self.send_tcp(client, ACK | PUSH, &outgoing[connection.confirmed..end]);
        }
    }

    /// Клиент просит открыть соединение с узлом.
    fn connect(&mut self, client: usize, word: u64) {
        if self.connection(client).is_some() || self.gateway_mac.is_none() {
            return self.reply(client, net::FAILED);
        }
        self.sequence = self.sequence.wrapping_add(1);
        let now = time();
        let connection = Connection {
            target: (word as u32).to_be_bytes(),
            port: (word >> 32) as u16,
            local_port: 49152 + self.sequence % 1000,
            state: TcpState::Opening,
            first_sequence: (now as u32).wrapping_mul(64021).wrapping_add(self.sequence as u32),
            sent: 0,
            expected: 0,
            outgoing: 0,
            confirmed: 0,
            retry_at: now + RETRY_TICKS,
            retries: 0,
            received: 0,
            peer_closed: false,
            waiting: Waiting::Connect,
        };
        if let Some(client) = self.clients[client].as_mut() {
            client.connection = Some(connection);
        }
        timer(INBOX, RETRY_TICKS / 2);
        self.send_tcp(client, SYN, &[]);
    }

    /// Клиент положил данные в общую память и просит их отправить.
    fn start_send(&mut self, client: usize, length: usize) {
        let ready = self.connection(client).is_some_and(|connection| {
            connection.state == TcpState::Open && connection.waiting == Waiting::Nothing && connection.outgoing == connection.confirmed
        });
        if !ready || length == 0 || length > net::BUFFER_BYTES {
            return self.reply(client, net::FAILED);
        }
        if let Some(client_state) = &self.clients[client] {
            let outgoing = unsafe { &mut (*(&raw mut OUTGOING))[client] };
            outgoing[..length].copy_from_slice(&client_state.shared[..length]);
        }
        let now = time();
        self.update(client, |connection| {
            (connection.outgoing, connection.confirmed) = (length, 0);
            (connection.retry_at, connection.retries) = (now + RETRY_TICKS, 0);
            connection.waiting = Waiting::Send;
        });
        self.send_chunk(client);
    }

    /// Клиент просит принятые данные: отдаём, что есть, или ждём.
    fn start_receive(&mut self, client: usize, limit: usize) {
        if self.connection(client).is_none_or(|connection| connection.waiting != Waiting::Nothing) {
            return self.reply(client, net::FAILED);
        }
        let waiting = Waiting::Receive { limit: limit.clamp(1, net::BUFFER_BYTES), deadline: time() + TCP_TIMEOUT };
        self.update(client, |connection| connection.waiting = waiting);
        self.deliver(client);
    }

    /// Если клиент ждёт данных и они есть (или уже не придут) — отвечаем.
    fn deliver(&mut self, client: usize) {
        let Some(connection) = self.connection(client) else { return };
        let Waiting::Receive { limit, .. } = connection.waiting else { return };
        let answer = if connection.received > 0 {
            let count = connection.received.min(limit);
            let received = unsafe { &mut (*(&raw mut RECEIVED))[client] };
            if let Some(client) = self.clients[client].as_mut() {
                client.shared[..count].copy_from_slice(&received[..count]);
            }
            received.copy_within(count..connection.received, 0);
            self.update(client, |connection| connection.received -= count);
            count as u64
        } else if connection.peer_closed {
            0 // узел всё передал и закрыл соединение
        } else if connection.state == TcpState::Broken {
            net::FAILED
        } else {
            return;
        };
        self.update(client, |connection| connection.waiting = Waiting::Nothing);
        self.reply(client, answer);
        // Места для данных стало больше: сообщаем об этом узлу.
        if answer != 0 && answer != net::FAILED && connection.state == TcpState::Open && !connection.peer_closed {
            self.send_tcp(client, ACK, &[]);
        }
    }

    /// Клиент закрывает соединение.
    fn close(&mut self, client: usize) {
        if self.connection(client).is_some_and(|connection| connection.state == TcpState::Open) {
            self.send_tcp(client, FIN | ACK, &[]);
        }
        if let Some(client) = self.clients[client].as_mut() {
            client.connection = None;
        }
        self.reply(client, 0);
    }

    /// Соединение оборвалось: тот, кто чего-то ждал, получает отказ (а тот,
    /// кто ждал данных, сначала получает уже принятое).
    fn fail(&mut self, client: usize) {
        let Some(connection) = self.connection(client) else { return };
        self.update(client, |connection| connection.state = TcpState::Broken);
        match connection.waiting {
            Waiting::Connect | Waiting::Send => {
                self.update(client, |connection| connection.waiting = Waiting::Nothing);
                self.reply(client, net::FAILED);
            }
            Waiting::Receive { .. } => self.deliver(client),
            Waiting::Nothing => {}
        }
    }

    /// Клиент просит отправить датаграмму UDP и ждёт ответную.
    fn start_datagram(&mut self, client: usize, word: u64) {
        let length = (word >> 48 & 0xFF) as usize;
        let busy = self.clients[client].as_ref().is_none_or(|client| client.datagram.is_some());
        if busy || self.gateway_mac.is_none() {
            return self.reply(client, net::FAILED);
        }
        self.sequence = self.sequence.wrapping_add(1);
        let datagram = Datagram { target: (word as u32).to_be_bytes(), local_port: 49152 + self.sequence % 1000, deadline: time() + UDP_TIMEOUT };
        let mut message = [0u8; 8 + 255];
        message[..2].copy_from_slice(&datagram.local_port.to_be_bytes());
        message[2..4].copy_from_slice(&((word >> 32) as u16).to_be_bytes());
        message[4..6].copy_from_slice(&((8 + length) as u16).to_be_bytes());
        // Контрольная сумма UDP в IPv4 необязательна: ноль значит «нет».
        if let Some(client) = self.clients[client].as_mut() {
            message[8..8 + length].copy_from_slice(&client.shared[..length]);
            client.datagram = Some(datagram);
        }
        timer(INBOX, RETRY_TICKS / 2);
        self.send_ip(PROTOCOL_UDP, datagram.target, &[&message[..8 + length]]);
    }

    /// Просьба клиента.
    fn request(&mut self, client: usize, word: u64) {
        match word >> 56 {
            net::PING if self.ping.is_none() => self.start_ping((word as u32).to_be_bytes(), Some(client)),
            net::UDP => self.start_datagram(client, word),
            net::CONNECT => self.connect(client, word),
            net::SEND => self.start_send(client, (word & 0xFFFF) as usize),
            net::RECEIVE => self.start_receive(client, (word & 0xFFFF) as usize),
            net::CLOSE => self.close(client),
            _ => self.reply(client, net::FAILED),
        }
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
        self.start_ping(self.gateway, None);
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
        let waiting = |client: &Option<Client>| {
            client.as_ref().and_then(|client| client.datagram).is_some_and(|awaited| {
                from == awaited.target && datagram[2..4] == awaited.local_port.to_be_bytes()
            })
        };
        let Some(index) = self.clients.iter().position(waiting) else { return };
        let Some(client) = self.clients[index].as_mut() else { return };
        let length = (datagram.len() - 8).min(client.shared.len());
        client.shared[..length].copy_from_slice(&datagram[8..8 + length]);
        client.datagram = None;
        self.reply(index, length as u64);
    }

    fn handle_tcp(&mut self, from: [u8; 4], segment: &[u8]) {
        let offset = if segment.len() >= 20 { (segment[12] >> 4) as usize * 4 } else { 0 };
        if !(20..=segment.len()).contains(&offset) {
            return;
        }
        let ours = |client: &Option<Client>| {
            client.as_ref().and_then(|client| client.connection).is_some_and(|connection| {
                from == connection.target
                    && segment[..2] == connection.port.to_be_bytes()
                    && segment[2..4] == connection.local_port.to_be_bytes()
            })
        };
        let Some(client) = self.clients.iter().position(ours) else { return };
        let Some(connection) = self.connection(client) else { return };
        let number = |at: usize| u32::from_be_bytes([segment[at], segment[at + 1], segment[at + 2], segment[at + 3]]);
        let (sequence, confirmed, flags, data) = (number(4), number(8), segment[13], &segment[offset..]);
        if flags & RST != 0 {
            return self.fail(client);
        }
        let now = time();
        match connection.state {
            TcpState::Opening => {
                if flags & (SYN | ACK) == SYN | ACK && confirmed == connection.first_sequence.wrapping_add(1) {
                    self.update(client, |connection| {
                        connection.state = TcpState::Open;
                        connection.expected = sequence.wrapping_add(1);
                        connection.waiting = Waiting::Nothing;
                    });
                    self.send_tcp(client, ACK, &[]);
                    self.reply(client, 0);
                }
                return;
            }
            TcpState::Broken => return,
            TcpState::Open => {}
        }
        // Узел подтвердил отрезок наших данных: отправляем следующий.
        let chunk = (connection.outgoing - connection.confirmed).min(SEGMENT);
        let chunk_end = connection.first_sequence.wrapping_add(1 + connection.sent + chunk as u32);
        if chunk > 0 && flags & ACK != 0 && confirmed == chunk_end {
            self.update(client, |connection| {
                connection.sent = connection.sent.wrapping_add(chunk as u32);
                connection.confirmed += chunk;
                (connection.retry_at, connection.retries) = (now + RETRY_TICKS, 0);
            });
            if connection.confirmed + chunk < connection.outgoing {
                self.send_chunk(client);
            } else if connection.waiting == Waiting::Send {
                self.update(client, |connection| connection.waiting = Waiting::Nothing);
                self.reply(client, connection.outgoing as u64);
            }
        }
        // Данные принимаем только по порядку и только если для них есть место.
        if sequence == connection.expected && data.len() <= RECEIVED_BYTES - connection.received {
            let received = unsafe { &mut (*(&raw mut RECEIVED))[client] };
            received[connection.received..connection.received + data.len()].copy_from_slice(data);
            let finished = flags & FIN != 0;
            self.update(client, |connection| {
                connection.received += data.len();
                connection.expected = sequence.wrapping_add(data.len() as u32 + finished as u32);
                connection.peer_closed |= finished;
            });
        }
        if !data.is_empty() || flags & FIN != 0 {
            // Подтверждаем принятое; на отрезок не по порядку повторяем
            // прежнее подтверждение, чтобы узел прислал пропущенное.
            self.send_tcp(client, ACK, &[]);
        }
        self.deliver(client);
    }

    /// Тик таймера: повторяем неподтверждённое и следим за сроками.
    fn on_timer(&mut self) {
        if self.dhcp.is_some_and(|(_, deadline)| time() >= deadline) {
            self.finish_dhcp("assumed, the network gave none");
        }
        if self.ping.as_ref().is_some_and(|ping| time() >= ping.deadline) {
            self.finish_ping(false);
        }
        let now = time();
        let mut busy = self.dhcp.is_some() || self.ping.is_some();
        for client in 0..CLIENTS {
            let Some(state) = self.clients[client].as_mut() else { continue };
            if state.datagram.is_some_and(|datagram| now >= datagram.deadline) {
                state.datagram = None;
                self.reply(client, net::FAILED);
            }
            let Some(connection) = self.connection(client) else { continue };
            let unconfirmed = connection.state == TcpState::Opening || connection.confirmed < connection.outgoing;
            if connection.state != TcpState::Broken && unconfirmed && now >= connection.retry_at {
                if connection.retries >= MAX_RETRIES {
                    self.fail(client);
                } else {
                    self.update(client, |connection| {
                        connection.retries += 1;
                        connection.retry_at = now + RETRY_TICKS;
                    });
                    match connection.state {
                        TcpState::Opening => self.send_tcp(client, SYN, &[]),
                        _ => self.send_chunk(client),
                    }
                }
            }
            if matches!(connection.waiting, Waiting::Receive { deadline, .. } if now >= deadline) {
                self.update(client, |connection| connection.waiting = Waiting::Nothing);
                self.reply(client, net::FAILED);
            }
        }
        busy |= self.clients.iter().flatten().any(|client| client.connection.is_some() || client.datagram.is_some());
        if busy {
            timer(INBOX, RETRY_TICKS / 2);
        }
    }

    fn finish_ping(&mut self, answered: bool) {
        let Some(ping) = self.ping.take() else { return };
        timer(INBOX, RETRY_TICKS / 2);
        let [a, b, c, d] = ping.target;
        if let Some(client) = ping.client {
            self.reply(client, if answered { time() - ping.started } else { net::FAILED });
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
        clients: core::array::from_fn(|index| {
            let (replies, memory) = (FIRST_CLIENT + index as u64 * 2, FIRST_CLIENT + index as u64 * 2 + 1);
            let shared = memory_map(memory)?;
            Some(Client { replies, shared: unsafe { core::slice::from_raw_parts_mut(shared, net::BUFFER_BYTES) }, connection: None, datagram: None })
        }),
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

    while let Some(message) = receive_message(INBOX) {
        let word = message.word;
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
            continue;
        }
        if let Some(right) = message.right {
            drop_right(right);
        }
        // Клиент — тот, чьей меткой помечено право, с которым пришла просьба.
        let client = (message.badge as usize).wrapping_sub(1);
        if client < CLIENTS && network.clients[client].is_some() {
            network.request(client, word);
        }
    }
    0
}
