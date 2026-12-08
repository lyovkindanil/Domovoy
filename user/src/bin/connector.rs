//! connector — связь с моделью ИИ по сети. Открывает защищённое соединение
//! (TLS 1.3) с узлом и проверяет, что узел тот, за кого себя выдаёт.
//!
//! Это отдельная программа, а не часть службы `ai`: разговор по сети может
//! длиться секунды, а служба ИИ обязана всё время слушать ядро. Ключи
//! соединения живут только здесь; сетевая служба видит лишь зашифрованное.
//!
//! Программа умеет две вещи: проверить соединение с узлом (открыть его,
//! запросить страницу и вернуть первую строку ответа) и задать вопрос
//! модели Claude: отправить запрос, дождаться ответа и вернуть его текст.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write as _;
use domovoy_user::*;
use embedded_io::{ErrorKind, ErrorType, Read, Write};
use embedded_tls::blocking::{Aes128GcmSha256, Certificate, CryptoProvider, TlsClock, TlsConfig, TlsConnection, TlsContext, TlsVerifier};
use embedded_tls::pki::CertVerifier;
use embedded_tls::{CryptoRngCore, TlsError};

/// Канал с просьбами, сетевая служба (просьбы, ответы, общая память) и
/// общая память с тем, кто просит.
const REQUESTS: u64 = 0;
const NET: u64 = 1;
const NET_REPLIES: u64 = 2;
const NET_BUFFER: u64 = 3;
const SHARED: u64 = 4;

/// Место под одну запись TLS в каждую сторону и под сертификат узла.
const RECORD: usize = 16640;
static mut INCOMING: [u8; RECORD] = [0; RECORD];
static mut OUTGOING: [u8; RECORD] = [0; RECORD];
const CERTIFICATE: usize = 8192;
/// Сколько доверенных центров помним и какой подошёл в прошлый раз.
const ROOTS: usize = 12;
static mut TRUSTED: [u8; model::ROOTS_BYTES] = [0; model::ROOTS_BYTES];
/// Самый длинный ответ узла, который готовы принять.
const REPLY_LIMIT: usize = 1 << 20;

/// Соединение TCP сетевой службы в том виде, которого ждёт библиотека TLS.
struct Socket<'a>(&'a mut net::Client);

impl ErrorType for Socket<'_> {
    type Error = ErrorKind;
}

impl Read for Socket<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> Result<usize, ErrorKind> {
        let data = self.0.receive(buffer.len()).ok_or(ErrorKind::ConnectionReset)?;
        buffer[..data.len()].copy_from_slice(data);
        Ok(data.len())
    }
}

impl Write for Socket<'_> {
    fn write(&mut self, data: &[u8]) -> Result<usize, ErrorKind> {
        if self.0.send(data) { Ok(data.len()) } else { Err(ErrorKind::ConnectionReset) }
    }

    fn flush(&mut self) -> Result<(), ErrorKind> {
        Ok(())
    }
}

/// Случайные числа от процессора (инструкция RDRAND).
struct Random;

impl rand_core::RngCore for Random {
    fn next_u32(&mut self) -> u32 {
        self.next_u64() as u32
    }

    fn next_u64(&mut self) -> u64 {
        loop {
            let (value, ok): (u64, u8);
            unsafe { core::arch::asm!("rdrand {v}", "setc {ok}", v = out(reg) value, ok = out(reg_byte) ok) };
            if ok != 0 {
                return value;
            }
        }
    }

    fn fill_bytes(&mut self, bytes: &mut [u8]) {
        for chunk in bytes.chunks_mut(8) {
            chunk.copy_from_slice(&self.next_u64().to_le_bytes()[..chunk.len()]);
        }
    }

    fn try_fill_bytes(&mut self, bytes: &mut [u8]) -> Result<(), rand_core::Error> {
        self.fill_bytes(bytes);
        Ok(())
    }
}

impl rand_core::CryptoRng for Random {}

/// Время по часам компьютера: по нему проверяются сроки действия
/// сертификатов. Здесь хранится разница между ним (в секундах с 1970 года)
/// и временем работы системы; пока драйвер часов молчит, она равна нулю и
/// сроки не проверяются.
static WALL: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

struct Wall;

impl TlsClock for Wall {
    fn now() -> Option<u64> {
        let base = WALL.load(core::sync::atomic::Ordering::Relaxed);
        (base != 0).then(|| base + time() / 100)
    }
}

/// Чем шифруем и как проверяем узел: его сертификат должен быть подписан
/// доверенным центром, а имя в сертификате — совпасть с тем, куда мы шли.
struct Provider<'a> {
    random: Random,
    verifier: CertVerifier<'a, Aes128GcmSha256, Wall, CERTIFICATE>,
}

impl CryptoProvider for Provider<'_> {
    type CipherSuite = Aes128GcmSha256;
    type Signature = [u8; 0];

    fn rng(&mut self) -> impl CryptoRngCore {
        &mut self.random
    }

    fn verifier(&mut self) -> Result<&mut impl TlsVerifier<Aes128GcmSha256>, TlsError> {
        Ok(&mut self.verifier)
    }
}

type Link<'a, 'b> = TlsConnection<'a, Socket<'b>, Aes128GcmSha256>;

/// Как прошёл разговор: шаг, на котором он сорвался, и пояснение узла.
struct Failure {
    step: u64,
    told: usize,
}

impl From<u64> for Failure {
    fn from(step: u64) -> Self {
        Failure { step, told: 0 }
    }
}

/// Открыть защищённое соединение и провести по нему разговор `talk`.
/// Доверенных центров несколько, а библиотека проверяет узел по одному,
/// поэтому пробуем их по очереди, начиная с того, что подошёл в прошлый раз.
fn secure<T>(
    network: &mut net::Client,
    address: u64,
    port: u16,
    roots: &[&[u8]],
    favourite: &mut usize,
    name: &str,
    mut talk: impl FnMut(&mut Link) -> Result<T, Failure>,
) -> Result<T, Failure> {
    let config = TlsConfig::new().with_server_name(name);
    for attempt in 0..roots.len() {
        let chosen = (*favourite + attempt) % roots.len();
        if !network.connect(address, port) {
            network.close();
            return Err(model::STEP_CONNECT.into());
        }
        let provider = Provider { random: Random, verifier: CertVerifier::new(Certificate::X509(roots[chosen])) };
        let (incoming, outgoing) = unsafe { (&mut *(&raw mut INCOMING), &mut *(&raw mut OUTGOING)) };
        let mut link: Link = TlsConnection::new(Socket(network), incoming, outgoing);
        let opened = link.open(TlsContext::new(&config, provider)).is_ok();
        let outcome = if opened { Some(talk(&mut link)) } else { None };
        match link.close() {
            Ok(socket) | Err((socket, _)) => socket.0.close(),
        }
        if let Some(outcome) = outcome {
            *favourite = chosen;
            return outcome;
        }
    }
    Err(model::STEP_HANDSHAKE.into())
}

/// Запросить страницу и положить первую строку ответа в начало `answer`.
fn check(link: &mut Link, name: &str, answer: &mut [u8]) -> Result<usize, Failure> {
    let mut request = Line::new();
    let _ = write!(request, "GET / HTTP/1.0\r\nHost: {}\r\n\r\n", name);
    link.write_all(request.as_str().as_bytes()).map_err(|_| model::STEP_EXCHANGE)?;
    link.flush().map_err(|_| model::STEP_EXCHANGE)?;
    let mut page = [0u8; 256];
    let length = link.read(&mut page).map_err(|_| model::STEP_EXCHANGE)?;
    let line = page[..length].split(|&byte| byte == b'\r' || byte == b'\n').next().unwrap_or(&[]);
    let shown = line.len().min(answer.len());
    answer[..shown].copy_from_slice(&line[..shown]);
    Ok(shown)
}

/// Ответ узла по HTTP: код и тело целиком.
struct Reply {
    status: u16,
    body: Vec<u8>,
}

/// Дочитать из соединения ещё кусок. Ноль — узел закончил.
fn more(link: &mut Link, data: &mut Vec<u8>) -> usize {
    let mut piece = [0u8; 2048];
    let length = link.read(&mut piece).unwrap_or(0);
    data.extend_from_slice(&piece[..length]);
    length
}

/// Отправить запрос HTTP и принять ответ, какой бы длины он ни был: с
/// заранее известной длиной, по кускам или до закрытия соединения.
fn exchange(link: &mut Link, request: &[u8]) -> Option<Reply> {
    link.write_all(request).ok()?;
    link.flush().ok()?;
    let mut data = Vec::new();
    let head = loop {
        if let Some(end) = data.windows(4).position(|window| window == b"\r\n\r\n") {
            break end;
        }
        if data.len() > 16384 || more(link, &mut data) == 0 {
            return None;
        }
    };
    let headers = core::str::from_utf8(&data[..head]).ok()?;
    let mut lines = headers.split("\r\n");
    let status = lines.next()?.split(' ').nth(1)?.parse::<u16>().ok()?;
    let (mut length, mut pieces) = (None, false);
    for line in lines {
        let Some((key, value)) = line.split_once(':') else { continue };
        if key.eq_ignore_ascii_case("content-length") {
            length = value.trim().parse::<usize>().ok();
        } else if key.eq_ignore_ascii_case("transfer-encoding") {
            pieces = value.trim().eq_ignore_ascii_case("chunked");
        }
    }
    let mut rest = data.split_off(head + 4);
    if pieces {
        // Тело идёт кусками: перед каждым его длина в шестнадцатеричном виде.
        let mut body = Vec::new();
        let mut at = 0;
        loop {
            let line_end = loop {
                if let Some(end) = rest[at..].windows(2).position(|window| window == b"\r\n") {
                    break at + end;
                }
                if more(link, &mut rest) == 0 {
                    return None;
                }
            };
            let size = core::str::from_utf8(&rest[at..line_end]).ok()?.split(';').next()?.trim();
            let size = usize::from_str_radix(size, 16).ok()?;
            if size == 0 {
                return Some(Reply { status, body });
            }
            if body.len() + size > REPLY_LIMIT {
                return None;
            }
            let start = line_end + 2;
            while rest.len() < start + size + 2 {
                if more(link, &mut rest) == 0 {
                    return None;
                }
            }
            body.extend_from_slice(&rest[start..start + size]);
            // Прочитанное больше не нужно: не копим весь ответ дважды.
            rest.drain(..start + size + 2);
            at = 0;
        }
    }
    let wanted = length.unwrap_or(REPLY_LIMIT);
    if wanted > REPLY_LIMIT {
        return None;
    }
    while rest.len() < wanted {
        if more(link, &mut rest) == 0 {
            if length.is_some() {
                return None;
            }
            break;
        }
    }
    rest.truncate(wanted);
    Some(Reply { status, body: rest })
}

/// Положить текст в начало `answer`; что не поместилось — отбросить, не
/// разрывая знак посередине.
fn place(text: &[u8], answer: &mut [u8]) -> usize {
    let mut length = text.len().min(answer.len());
    while length < text.len() && length > 0 && text[length] & 0xC0 == 0x80 {
        length -= 1;
    }
    answer[..length].copy_from_slice(&text[..length]);
    length
}

/// Задать вопрос модели Claude и положить её ответ в начало `answer`.
fn ask(link: &mut Link, name: &str, key: &str, question: &str, answer: &mut [u8]) -> Result<usize, Failure> {
    let mut body = String::new();
    let _ = write!(body, "{{\"model\":\"{}\",\"max_tokens\":4096,\"output_config\":{{\"effort\":\"low\"}},\"fallbacks\":\"default\",", model::NAME);
    body.push_str("\"system\":\"You are Domovoy AI, the assistant built into the Domovoy operating system. Answer briefly and in the language of the question.\",");
    // Вопрос может нести прежний разговор: реплики разделены знаком
    // `ai::mail::TURN` и чередуются — человек, модель, человек.
    body.push_str("\"messages\":[");
    for (index, turn) in question.split(ai::mail::TURN).enumerate() {
        let _ = write!(body, "{}{{\"role\":\"{}\",\"content\":", if index == 0 { "" } else { "," }, if index % 2 == 0 { "user" } else { "assistant" });
        let _ = json::quote(if turn.is_empty() { " " } else { turn }, &mut body);
        body.push('}');
    }
    body.push_str("]}");
    let mut request = String::new();
    let _ = write!(
        request,
        "POST /v1/messages HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nx-api-key: {}\r\nanthropic-version: 2026-10-21\r\nanthropic-beta: server-side-fallback-2026-07-01\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        name,
        key,
        body.len(),
        body
    );
    let reply = exchange(link, request.as_bytes()).ok_or(model::STEP_EXCHANGE)?;
    let mut text = Vec::new();
    if reply.status != 200 {
        // Отказ: узел объясняет его в поле error — вид и сообщение.
        let _ = write!(Text(&mut text), "{}", reply.status);
        if let Some(error) = json::field(&reply.body, "error") {
            for part in ["type", "message"] {
                text.extend_from_slice(b": ");
                json::field(error, part).map(|value| json::text(value, |byte| text.push(byte)));
            }
        }
        return Err(Failure { step: model::STEP_REFUSED, told: place(&text, answer) });
    }
    // Ответ модели — список частей; нам нужны текстовые.
    let content = json::field(&reply.body, "content").ok_or(model::STEP_EXCHANGE)?;
    for part in json::items(content) {
        if json::field(part, "type") == Some(b"\"text\"") {
            json::field(part, "text").map(|value| json::text(value, |byte| text.push(byte)));
        }
    }
    if text.is_empty() && json::field(&reply.body, "stop_reason") == Some(b"\"refusal\"") {
        text.extend_from_slice(b"the model declined to answer this request");
        return Err(Failure { step: model::STEP_REFUSED, told: place(&text, answer) });
    }
    Ok(place(&text, answer))
}

/// Запись отформатированного текста в конец списка байтов.
struct Text<'a>(&'a mut Vec<u8>);

impl core::fmt::Write for Text<'_> {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        self.0.extend_from_slice(text.as_bytes());
        Ok(())
    }
}

/// Что запомнено для вопросов от службы ИИ.
struct Settings {
    address: u64,
    port: u16,
    host: String,
    key: String,
    roots: Vec<u8>,
    /// Режим «только локально»: в сеть к модели ничего не отправляем.
    local: bool,
}

/// Разложить доверенные сертификаты: они лежат подряд, каждый начинается
/// с заголовка, по которому видна его длина.
fn split(trusted: &[u8]) -> ([&[u8]; ROOTS], usize) {
    let mut roots: [&[u8]; ROOTS] = [&[]; ROOTS];
    let (mut count, mut at) = (0, 0);
    while count < ROOTS && at + 4 <= trusted.len() && trusted[at] == 0x30 && trusted[at + 1] == 0x82 {
        let end = at + 4 + ((trusted[at + 2] as usize) << 8 | trusted[at + 3] as usize);
        if end > trusted.len() {
            break;
        }
        roots[count] = &trusted[at..end];
        count += 1;
        at = end;
    }
    (roots, count)
}

/// Вопрос от службы ИИ: он лежит в присланной памяти, туда же идёт ответ.
fn mail(network: &mut net::Client, settings: &Option<Settings>, favourite: &mut usize, memory: u64) {
    if memory_size(memory).is_none_or(|pages| pages < ai::mail::PAGES) {
        return;
    }
    let Some(start) = memory_map(memory) else { return };
    let shared = unsafe { core::slice::from_raw_parts_mut(start, ai::mail::BYTES) };
    let (state, text) = ai::mail::get(shared);
    let question = String::from(core::str::from_utf8(text).unwrap_or(""));
    if state == ai::mail::ASKED {
        let outcome = answer(network, settings, favourite, &question);
        let (state, text) = match &outcome {
            Ok(text) => (ai::mail::ANSWERED, text.as_slice()),
            Err(text) => (ai::mail::FAILED, text.as_bytes()),
        };
        ai::mail::put(shared, state, text);
    }
    memory_unmap(memory);
}

fn answer(network: &mut net::Client, settings: &Option<Settings>, favourite: &mut usize, question: &str) -> Result<Vec<u8>, String> {
    if settings.as_ref().is_some_and(|settings| settings.local) {
        return Err(String::from(model::LOCAL_TEXT));
    }
    let Some(settings) = settings.as_ref().filter(|settings| !settings.key.is_empty()) else {
        return Err(String::from("No access key yet. Save it in the terminal: write claude.key KEY"));
    };
    let mut address = settings.address;
    if address == 0 {
        // Адрес узла узнаём по имени.
        let id = time() as u16 ^ 0x3C3C;
        let mut asked = [0u8; 255];
        let found = net::dns::question(&settings.host, id, &mut asked)
            .and_then(|length| network.datagram(net::dns::SERVER, net::dns::PORT, &asked[..length]).and_then(|reply| net::dns::answer(reply, id)));
        match found {
            Some(found) => address = u32::from_be_bytes(found) as u64,
            None => return Err(String::from("Cannot find the model's host. Is the network up?")),
        }
    }
    let (roots, count) = split(&settings.roots);
    *favourite %= count.max(1);
    let mut text = alloc::vec![0u8; ai::mail::BYTES];
    let outcome = secure(network, address, settings.port, &roots[..count], favourite, &settings.host, |link| ask(link, &settings.host, &settings.key, question, &mut text));
    match outcome {
        Ok(length) => {
            text.truncate(length);
            Ok(text)
        }
        Err(failure) if failure.step == model::STEP_REFUSED => {
            let mut told = String::from("The model's host refused: ");
            told.push_str(core::str::from_utf8(&text[..failure.told]).unwrap_or("?"));
            Err(told)
        }
        Err(failure) => Err(String::from(match failure.step {
            model::STEP_CONNECT => "Cannot connect to the model's host.",
            model::STEP_HANDSHAKE => "The model's host did not prove who it is, so nothing was sent.",
            _ => "The conversation with the model broke off.",
        })),
    }
}

/// Текст из общей памяти: с места `at`, не длиннее `limit`, до нуля.
fn field(shared: &[u8], at: usize, limit: usize) -> String {
    let bytes = &shared[at..at + limit];
    let length = bytes.iter().position(|&byte| byte == 0).unwrap_or(limit);
    String::from(core::str::from_utf8(&bytes[..length]).unwrap_or(""))
}

#[no_mangle]
pub fn main() -> u64 {
    let (Some(mut network), Some(shared)) = (net::Client::new(NET, NET_REPLIES, NET_BUFFER), memory_map(SHARED)) else {
        say!("no network, nothing to do");
        return 1;
    };
    let shared = unsafe { core::slice::from_raw_parts_mut(shared, model::BUFFER_BYTES) };
    say!("ready, secure connections use TLS 1.3");
    let trusted = unsafe { &mut *(&raw mut TRUSTED) };
    let mut favourite = 0;
    let mut settings: Option<Settings> = None;
    loop {
        let Some(message) = receive_message(REQUESTS) else { return 1 };
        let word = message.word;
        let kind = word >> 62;
        let Some(reply) = message.right else {
            if kind == model::MAIL && word != 0 {
                // Драйвер часов сообщил время: секунды с 2000 года.
                const YEAR_2000: u64 = 946_684_800;
                let first = WALL.swap(YEAR_2000 + word - time() / 100, core::sync::atomic::Ordering::Relaxed) == 0;
                if first {
                    say!("clock received, certificate dates are checked");
                }
            }
            continue;
        };
        if kind == model::MAIL {
            mail(&mut network, &settings, &mut favourite, reply);
            drop_right(reply);
            continue;
        }
        if kind == model::CONFIGURE {
            let length = ((word >> 48 & 0x3FFF) as usize).min(model::ROOTS_BYTES);
            let host = field(shared, model::NAME_AT, model::NAME_BYTES);
            settings = Some(Settings {
                address: word & 0xFFFF_FFFF,
                port: (word >> 32) as u16,
                host: if host.is_empty() { String::from(model::HOST) } else { host },
                key: field(shared, model::KEY_AT, model::KEY_BYTES),
                roots: Vec::from(&shared[model::ROOTS_AT..model::ROOTS_AT + length]),
                local: shared[model::MODE_AT] == 1,
            });
            shared[model::KEY_AT..model::KEY_AT + model::KEY_BYTES].fill(0);
            post(reply, model::DONE);
            drop_right(reply);
            continue;
        }
        if kind == model::ASK && settings.as_ref().is_some_and(|settings| settings.local) {
            shared[model::KEY_AT..model::KEY_AT + model::KEY_BYTES].fill(0);
            post(reply, model::FAILED | model::STEP_LOCAL);
            drop_right(reply);
            continue;
        }
        if kind == model::CHECK || kind == model::ASK {
            let length = ((word >> 48 & 0x3FFF) as usize).min(trusted.len());
            trusted[..length].copy_from_slice(&shared[model::ROOTS_AT..model::ROOTS_AT + length]);
            let (roots, count) = split(&trusted[..length]);
            let host = field(shared, model::NAME_AT, model::NAME_BYTES);
            let key = field(shared, model::KEY_AT, model::KEY_BYTES);
            let question = field(shared, model::QUESTION_AT, model::QUESTION_BYTES);
            // Ключ доступа не оставляем в общей памяти дольше, чем нужно.
            shared[model::KEY_AT..model::KEY_AT + model::KEY_BYTES].fill(0);
            favourite %= count.max(1);
            let outcome = secure(&mut network, word & 0xFFFF_FFFF, (word >> 32) as u16, &roots[..count], &mut favourite, &host, |link| {
                if kind == model::ASK {
                    ask(link, &host, &key, &question, shared)
                } else {
                    check(link, &host, shared)
                }
            });
            post(reply, match outcome {
                Ok(length) => model::DONE | length as u64,
                Err(failure) => model::FAILED | (failure.told as u64) << 8 | failure.step,
            });
        }
        drop_right(reply);
    }
}
