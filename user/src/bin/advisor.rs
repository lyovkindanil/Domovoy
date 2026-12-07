//! advisor — заглушка службы ИИ. Читает события ядра и даёт подсказки,
//! а потом «зависает»: система должна работать дальше без неё.
#![no_std]
#![no_main]

use domovoy_user::*;

const BUS: u64 = 0;

#[no_mangle]
pub fn main() -> u64 {
    let mut last_task = 0;
    for _ in 0..4 {
        let Some((kind, task)) = next_event(BUS) else { return 1 };
        last_task = task;
        if kind == event::TASK_STARTED && !hint_boost(BUS, task, 20) {
            return 1;
        }
    }
    say!("4 events read, priority hints sent");

    // Подсказка за пределами разумного: ядро обязано её отклонить.
    if hint_boost(BUS, last_task, 1_000_000) {
        return 1;
    }
    say!("oversized hint was rejected, going silent now");

    // Имитация зависшей модели: ждём сообщения, которое никто не отправит.
    match endpoint_create() {
        Some(nowhere) => {
            receive(nowhere);
            1
        }
        None => 1,
    }
}
