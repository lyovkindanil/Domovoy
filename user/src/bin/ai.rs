//! ai — служба Domovoy AI. Работает вне ядра, как обычная программа.
//!
//! Ядро сообщает ей о событиях через ИИ-шину и принимает от неё подсказки,
//! но никогда её не ждёт: если служба зависнет или её не будет, система
//! работает по обычным правилам. Кто именно решает — задаёт `Model`: сейчас
//! это простые встроенные правила, позже на это место встанет локальная
//! модель или Claude.
//!
//! Программы с правом на службу могут спросить, чем она занята: это основа
//! журнала прозрачности ИИ.
#![no_std]
#![no_main]

use domovoy_user::*;

/// ИИ-шина ядра и канал, куда приходят вопросы программ и уведомления шины.
const BUS: u64 = 0;
const REQUESTS: u64 = 1;

/// Тот, кто принимает решения. Получает событие ядра и может ответить
/// подсказкой: какой задаче и на сколько тиков таймера дать приоритет.
trait Model {
    const NAME: &'static str;
    fn advise(&mut self, kind: u64, task: u64) -> Option<(u64, u64)>;
}

/// Встроенные правила: только что запущенная программа ненадолго получает
/// приоритет, чтобы быстрее показать себя пользователю.
struct Rules;

impl Model for Rules {
    const NAME: &'static str = "built-in rules";

    fn advise(&mut self, kind: u64, task: u64) -> Option<(u64, u64)> {
        (kind == event::TASK_STARTED).then_some((task, 20))
    }
}

fn serve(mut model: impl Model) -> u64 {
    let (mut events, mut hints, mut alerts) = (0u64, 0u64, 0u64);
    loop {
        let Some(message) = receive_message(REQUESTS) else { return 1 };
        if message.word >= note::BASE {
            // В шине появились события: разбираем все, что накопились.
            while let Some((kind, task)) = poll_event(BUS) {
                events += 1;
                if kind == event::ACCESS_DENIED || kind == event::TASK_KILLED {
                    alerts += 1;
                }
                if let Some((target, ticks)) = model.advise(kind, task) {
                    hints += hint_boost(BUS, target, ticks) as u64;
                }
            }
            continue;
        }
        if message.word == ai::STALL {
            // Проверка сторожа: ведём себя как зависшая модель — ждём
            // сообщения, которое никто не отправит.
            say!("asked to stall, going silent");
            if let Some(nowhere) = endpoint_create() {
                receive(nowhere);
            }
            return 1;
        }
        // Вопрос программы: отвечаем в канал, право на который она прислала.
        let Some(reply) = message.right else { continue };
        if message.word == ai::QUERY {
            for (kind, count) in [(ai::EVENTS, events), (ai::HINTS, hints), (ai::ALERTS, alerts)] {
                post(reply, ai::REPLY | kind << 48 | count & ai::COUNT);
            }
        }
        drop_right(reply);
    }
}

#[no_mangle]
pub fn main() -> u64 {
    if !events_bind(BUS, REQUESTS) {
        say!("cannot listen to the ai bus");
        return 1;
    }
    say!("ready, model: {}, runs on this device", Rules::NAME);
    serve(Rules)
}
