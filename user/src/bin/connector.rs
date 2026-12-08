//! connector — связь с моделью ИИ по сети. Открывает защищённое соединение
//! (TLS 1.3) с узлом и проверяет, что узел тот, за кого себя выдаёт.
//!
//! Это отдельная программа, а не часть службы `ai`: разговор по сети может
//! длиться секунды, а служба ИИ обязана всё время слушать ядро. Ключи
//! соединения живут только здесь; сетевая служба видит лишь зашифрованное.
//!
//! Пока программа умеет одно: по просьбе оболочки открыть соединение,
//! запросить страницу и вернуть первую строку ответа. Запросы к модели
//! появятся на этом же месте.
#![no_std]
#![no_main]

use domovoy_user::*;
use embedded_io::{ErrorKind, ErrorType, Read, Write};
use embedded_tls::blocking::{Aes128GcmSha256, Certificate, CryptoProvider, NoClock, TlsConfig, TlsConnection, TlsContext, TlsVerifier};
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
const CERTIFICATE: usize = 4096;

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

/// Чем шифруем и как проверяем узел: его сертификат должен быть подписан
/// доверенным центром, а имя в сертификате — совпасть с тем, куда мы шли.
struct Provider<'a> {
    random: Random,
    verifier: CertVerifier<'a, Aes128GcmSha256, NoClock, CERTIFICATE>,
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

/// Открыть защищённое соединение, запросить страницу и положить первую
/// строку ответа в начало `answer`. Возвращает её длину или шаг, на котором
/// всё сорвалось.
fn check(network: &mut net::Client, address: u64, port: u16, authority: &[u8], name: &str, answer: &mut [u8]) -> Result<usize, u64> {
    if !network.connect(address, port) {
        network.close();
        return Err(model::STEP_CONNECT);
    }
    let config = TlsConfig::new().with_server_name(name);
    let provider = Provider { random: Random, verifier: CertVerifier::new(Certificate::X509(authority)) };
    let (incoming, outgoing) = unsafe { (&mut *(&raw mut INCOMING), &mut *(&raw mut OUTGOING)) };
    let mut link: TlsConnection<'_, _, Aes128GcmSha256> = TlsConnection::new(Socket(network), incoming, outgoing);
    let outcome = (|| {
        link.open(TlsContext::new(&config, provider)).map_err(|_| model::STEP_HANDSHAKE)?;
        let mut request = Line::new();
        let _ = core::fmt::write(&mut request, format_args!("GET / HTTP/1.0\r\nHost: {}\r\n\r\n", name));
        link.write(request.as_str().as_bytes()).map_err(|_| model::STEP_EXCHANGE)?;
        link.flush().map_err(|_| model::STEP_EXCHANGE)?;
        let mut page = [0u8; 256];
        let length = link.read(&mut page).map_err(|_| model::STEP_EXCHANGE)?;
        let line = page[..length].split(|&byte| byte == b'\r' || byte == b'\n').next().unwrap_or(&[]);
        let shown = line.len().min(answer.len());
        answer[..shown].copy_from_slice(&line[..shown]);
        Ok(shown)
    })();
    let network = match link.close() {
        Ok(socket) | Err((socket, _)) => socket.0,
    };
    network.close();
    outcome
}

#[no_mangle]
pub fn main() -> u64 {
    let (Some(mut network), Some(shared)) = (net::Client::new(NET, NET_REPLIES, NET_BUFFER), memory_map(SHARED)) else {
        say!("no network, nothing to do");
        return 1;
    };
    let shared = unsafe { core::slice::from_raw_parts_mut(shared, model::BUFFER_BYTES) };
    say!("ready, secure connections use TLS 1.3");
    let mut authority = [0u8; model::NAME_AT];
    loop {
        let Some(message) = receive_message(REQUESTS) else { return 1 };
        let Some(reply) = message.right else { continue };
        let word = message.word;
        if word >> 60 == model::CHECK {
            // Просьба: доверенный сертификат в начале общей памяти, имя узла — дальше.
            let length = ((word >> 48 & 0xFFF) as usize).min(authority.len());
            authority[..length].copy_from_slice(&shared[..length]);
            let name = &shared[model::NAME_AT..model::NAME_AT + 64];
            let name_length = name.iter().position(|&byte| byte == 0).unwrap_or(0);
            let mut host = [0u8; 64];
            host[..name_length].copy_from_slice(&name[..name_length]);
            let host = core::str::from_utf8(&host[..name_length]).unwrap_or("");
            let outcome = check(&mut network, word & 0xFFFF_FFFF, (word >> 32) as u16, &authority[..length], host, shared);
            post(reply, match outcome {
                Ok(length) => model::DONE | length as u64,
                Err(step) => model::FAILED | step,
            });
        }
        drop_right(reply);
    }
}
