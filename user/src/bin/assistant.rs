//! assistant — панель Domovoy AI. Лежит на диске, запускается из меню
//! «Пуск» или командой оболочки `open assistant`.
//!
//! Показывает, чем занята служба ИИ: сколько событий системы она увидела,
//! сколько подсказок дала ядру и сколько заметила отказов и сбоев. Если
//! служба молчит, панель так и пишет — система при этом работает дальше.
#![no_std]
#![no_main]

use domovoy_user::draw::{corner, Rect, Surface};
use domovoy_user::icon::{Icon, LARGE};
use domovoy_user::screen::{event, Window};
use domovoy_user::text::{HEADING, UI, UI_BOLD};
use domovoy_user::ui::{self, theme};
use domovoy_user::*;

/// Право открывать окна и право спрашивать службу ИИ, выданные оболочкой.
const WINDOWS: u64 = 0;
const AI: u64 = 1;

const WIDTH: i32 = 400;
const HEIGHT: i32 = 456;
const GOOD: u32 = 0x6CCB8B;
/// Сколько тиков таймера ждём ответа, прежде чем считать, что служба молчит.
const PATIENCE: u64 = 300;

struct Panel {
    /// Ответы службы: события, подсказки, тревоги.
    counts: [u64; 3],
    /// Когда служба отвечала в последний раз.
    answered: Option<u64>,
    /// Последние записи журнала службы и сколько их в последнем ответе.
    journal: [u64; ai::SHOWN],
    entries: usize,
}

impl Panel {
    fn draw(&self, surface: &Surface) {
        surface.fill(0, 0, WIDTH, HEIGHT, theme::WINDOW);
        surface.round_fill(24, 20, 44, 44, 12, corner::ALL, theme::ACCENT);
        LARGE.draw_centered(surface, 24, 20, 44, theme::INK, Icon::Ai);
        HEADING.draw(surface, 82, 14, theme::TEXT, "Domovoy AI");
        let alive = self.answered.is_some_and(|at| time() - at < PATIENCE);
        let (state, color) = match (alive, self.answered) {
            (true, _) => ("Active · built-in rules · on this device", GOOD),
            (false, None) => ("Waiting for the service to answer", theme::MUTED),
            (false, Some(_)) => ("Not responding", theme::ACCENT),
        };
        UI.draw(surface, 83, 48, color, state);
        let rows = [("Events seen", "what the system told the AI"), ("Hints given", "priority for new programs"), ("Alerts", "denied requests and crashes")];
        for (index, (title, note)) in rows.iter().enumerate() {
            let card = Rect::new(24, 84 + index as i32 * 58, WIDTH - 48, 50);
            ui::card(surface, card);
            ui::caption(surface, card.x + 16, card.y + 6, title, note);
            let mut number = Line::new();
            let _ = core::fmt::write(&mut number, format_args!("{}", self.counts[index]));
            let text = if self.answered.is_some() { number.as_str() } else { "-" };
            UI_BOLD.draw(surface, card.x + card.width - 16 - UI_BOLD.width(text), card.y + 16, theme::TEXT, text);
        }
        UI_BOLD.draw(surface, 24, 264, theme::TEXT, "Recent activity");
        for (row, entry) in self.journal[..self.entries].iter().enumerate() {
            let (task, kind, hinted, seconds) = (entry & 0xFFFF, entry >> 16 & 0xF, entry >> 20 & 1 != 0, entry >> 21 & 0x7_FFFF);
            let what = match (kind, hinted) {
                (_, true) => "started, got a priority hint",
                (domovoy_user::event::ACCESS_DENIED, _) => "was denied a request",
                (domovoy_user::event::TASK_KILLED, _) => "was stopped by the system",
                _ => "did something notable",
            };
            let mut line = Line::new();
            let _ = core::fmt::write(&mut line, format_args!("{:02}:{:02}  program {} {}", seconds / 60, seconds % 60, task, what));
            UI.draw(surface, 24, 288 + row as i32 * 22, if hinted { theme::MUTED } else { theme::ACCENT }, line.as_str());
        }
        if self.entries == 0 {
            UI.draw(surface, 24, 288, theme::MUTED, "Nothing yet.");
        }
        UI.draw(surface, 24, 426, theme::MUTED, "The system keeps working if the AI stops.");
    }
}

#[no_mangle]
pub fn main() -> u64 {
    let Some(window) = Window::open(WINDOWS, "Domovoy AI", WIDTH as usize, HEIGHT as usize) else {
        say!("cannot open a window");
        return 1;
    };
    let mut panel = Panel { counts: [0; 3], answered: None, journal: [0; ai::SHOWN], entries: 0 };
    let mut reported = false;
    loop {
        // Вопрос службе уходит без ожидания: зависшая служба панель не держит.
        if let Some(reply) = derive(window.events, rights::SEND) {
            post_right(AI, ai::QUERY, reply);
            drop_right(reply);
        }
        panel.draw(&window.surface);
        if !window.show() {
            return 1;
        }
        timer(window.events, 100);
        loop {
            let Some(word) = receive(window.events) else { return 1 };
            if word >= note::BASE {
                break;
            }
            if word & ai::REPLY != 0 {
                let kind = (word >> 48 & 3) as usize;
                if kind == ai::ENTRY as usize && panel.entries < ai::SHOWN {
                    panel.journal[panel.entries] = word & ai::COUNT;
                    panel.entries += 1;
                }
                if kind == ai::EVENTS as usize {
                    // Начало нового ответа: журнал придёт следом за числами.
                    panel.entries = 0;
                }
                if (1..=3).contains(&kind) {
                    panel.counts[kind - 1] = word & ai::COUNT;
                    panel.answered = Some(time());
                }
                if kind == ai::ALERTS as usize && !reported {
                    reported = true;
                    say!("ai service answered: {} events, {} hints", panel.counts[0], panel.counts[1]);
                }
                continue;
            }
            if word & event::CLOSED != 0 {
                return 0;
            }
            if word & event::KEY != 0 && word as u8 == b'q' {
                window.close();
                return 0;
            }
        }
    }
}
