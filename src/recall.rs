//! The screen where Okto is asked what he remembers: what was found on the left, the whole answer on the right.

use std::error::Error;
use std::time::Duration;

use ratatui::crossterm::event::KeyCode;
use ratatui::layout::{Constraint, Layout};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::{DefaultTerminal, Frame};

use crate::account::Account;
use crate::input::{self, Input};
use crate::language::Texts;
use crate::look::{self, CREAM, DUST, HONEY, LINE, SKIN, bold, color};
use crate::meaning::Asker;
use crate::memory::{Found, Memory, Piece};
use crate::spending::Spending;
use crate::{screen, time};

const ANSWERS: u32 = 30;
const BEAT: Duration = Duration::from_millis(100);
/// How many rows of a long question are shown.
const ASKED: usize = 4;

/// Asks and shows what is remembered. Gives the session to open, when one was picked.
pub fn show(
    terminal: &mut DefaultTerminal,
    accounts: &[Account],
    words: String,
    texts: &Texts,
) -> Result<Option<Found>, Box<dyn Error>> {
    let mut memory = Memory::open(&Memory::path("personal"))?;
    memory.learn(accounts)?;
    let name = texts.recall.trim_start_matches("/ ").to_uppercase();
    let latest = memory.recall("", ANSWERS)?;

    look_through(terminal, &memory, accounts, (&name, latest), words, texts)
}

/// Today's talks about one project, the latest first.
pub fn today(
    memory: &mut Memory,
    accounts: &[Account],
    project: &str,
) -> Result<Vec<Found>, Box<dyn Error>> {
    memory.learn(accounts)?;
    let spending = Spending::open(&Memory::path("spending"))?;
    let mut found = Vec::new();
    for (asked_at, talk) in memory.since(jiff::Zoned::now().start_of_day()?.timestamp())? {
        if spending.was_at(&talk.session, project, asked_at, talk.at)? {
            found.push(talk);
        }
    }

    Ok(found)
}

/// `at_first` is what stands in the list, under its name, until something is looked for.
pub fn look_through(
    terminal: &mut DefaultTerminal,
    memory: &Memory,
    accounts: &[Account],
    at_first: (&str, Vec<Found>),
    mut words: String,
    texts: &Texts,
) -> Result<Option<Found>, Box<dyn Error>> {
    let (name, at_first) = at_first;
    let recall = |words: &str| {
        if words.trim().is_empty() {
            Ok(at_first.clone())
        } else {
            memory.recall(words, ANSWERS)
        }
    };
    let mut found = recall(&words)?;
    let asker = Asker::start();
    if let Some(asker) = &asker {
        asker.ask(&words);
    }
    let (mut picked, mut scrolled) = (0_usize, 0_u16);

    loop {
        terminal.draw(|frame| {
            draw(
                frame,
                (name, accounts),
                &words,
                &found,
                (picked, scrolled),
                texts,
            )
        })?;
        // Words are found at once, the meaning a moment later; the picked one stays picked
        let numbers = asker
            .as_ref()
            .and_then(|asker| asker.answers.try_iter().last());
        if let Some((_, numbers)) = numbers.filter(|(question, _)| *question == words) {
            let was = (picked > 0).then(|| found.swap_remove(picked));
            found = memory.recall_near(&words, &numbers, ANSWERS)?;
            let same = |one: &Found| {
                was.as_ref()
                    .is_some_and(|was| was.at == one.at && was.session == one.session)
            };
            picked = found.iter().position(same).unwrap_or(0);
            continue;
        }
        let Some(input) = input::next(BEAT)? else {
            continue;
        };
        let key = match input {
            Input::Key(key) | Input::Press(key) => key,
            Input::Paste => continue,
            // The first click shows the whole answer, the second enters the talk
            Input::Pick(at) | Input::PickOther(at) if at == picked => KeyCode::Enter,
            Input::Pick(at) | Input::PickOther(at) => {
                (picked, scrolled) = (at, 0);
                continue;
            }
        };
        let before = picked;
        match key {
            KeyCode::Esc => return Ok(None),
            KeyCode::Enter => return Ok(found.get(picked).cloned()),
            KeyCode::Up => picked = picked.saturating_sub(1),
            KeyCode::Down => picked = (picked + 1).min(found.len().saturating_sub(1)),
            KeyCode::PageDown => scrolled = scrolled.saturating_add(8),
            KeyCode::PageUp => scrolled = scrolled.saturating_sub(8),
            KeyCode::Backspace | KeyCode::Char(_) => {
                match key {
                    KeyCode::Char(letter) => words.push(letter),
                    _ => drop(words.pop()),
                }
                found = recall(&words)?;
                if let Some(asker) = &asker {
                    asker.ask(&words);
                }
                (picked, scrolled) = (0, 0);
            }
            _ => {}
        }
        if picked != before {
            scrolled = 0;
        }
    }
}

fn draw(
    frame: &mut Frame,
    (name, accounts): (&str, &[Account]),
    words: &str,
    found: &[Found],
    (picked, scrolled): (usize, u16),
    texts: &Texts,
) {
    let [top, middle, bottom] = screen(frame, 2);
    frame.render_widget(look::asking("/", words, texts.what_to_recall), top);

    if found.is_empty() && !words.trim().is_empty() {
        frame.render_widget(
            Line::styled(format!("  {}", texts.not_remembered), color(DUST)),
            middle,
        );
    }
    if let Some(answer) = found.get(picked) {
        let columns = Layout::horizontal([Constraint::Fill(2), Constraint::Fill(3)]).spacing(1);
        let [left, right] = columns.areas(middle);
        let (list_width, answer_width) = (usize::from(left.width), usize::from(right.width));
        let height = usize::from(left.height.saturating_sub(2));

        // Two rows and an empty one each: the picked one stays in sight
        let fit = (height / 3).max(1);
        let from = picked.saturating_sub(fit - 1);
        let list = found.iter().enumerate().skip(from).take(fit);
        let list = list.flat_map(|(at, found)| {
            in_list(
                found,
                whose(found, accounts),
                at == picked,
                texts,
                look::inside(list_width),
            )
        });
        let place = format!("{} / {}", picked + 1, found.len());
        let list = look::card(name, SKIN, &place, list.collect(), list_width);
        frame.render_widget(Paragraph::new(list), left);

        let mut rows = whole(answer, look::inside(answer_width));
        let last = rows.len().saturating_sub(height);
        rows.drain(..usize::from(scrolled).min(last));
        rows.truncate(height);
        let when = time::exact(answer.at, &jiff::Zoned::now());
        let answer = look::card(
            &answer.project,
            look::project(&answer.project),
            &when,
            rows,
            answer_width,
        );
        frame.render_widget(Paragraph::new(answer), right);
        input::text(right);
        let shown = (from..found.len())
            .take(fit)
            .flat_map(|at| [Some(Input::Pick(at)), Some(Input::Pick(at)), None]);
        input::rows(frame, left, shown);
    }
    let keys = ["↑↓ ", "PgUp/PgDn ", texts.open, texts.back];
    input::keys(frame, bottom, &keys);
}

/// The account a talk was on, when it is not the main one: `work · `.
fn whose(found: &Found, accounts: &[Account]) -> String {
    let account = accounts
        .iter()
        .find(|account| account.name == found.account && !account.is_main());

    account
        .map(|account| format!("{} · ", account.label))
        .unwrap_or_default()
}

fn in_list(
    found: &Found,
    whose: String,
    is_picked: bool,
    texts: &Texts,
    width: usize,
) -> [Line<'static>; 3] {
    let mark = Span::styled(if is_picked { "▌ " } else { "  " }, color(SKIN));
    let about = found.asked.as_deref().unwrap_or(&found.text);
    let about = about.lines().next().unwrap_or_default().to_owned();
    let name = vec![
        mark.clone(),
        Span::styled(found.project.clone(), bold(look::project(&found.project))),
    ];
    let at = Span::styled(
        format!(
            "{whose}{}",
            time::human(found.at, jiff::Timestamp::now(), texts)
        ),
        color(DUST),
    );
    let about = vec![
        mark,
        Span::styled(about, if is_picked { bold(CREAM) } else { color(CREAM) }),
    ];

    [
        look::spread(name, at, width, is_picked),
        look::spread(about, Span::raw(""), width, is_picked),
        Line::default(),
    ]
}

/// What was asked and all that was answered, with the found words lit.
fn whole(found: &Found, width: usize) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if let Some(asked) = &found.asked {
        let asked = [Piece {
            text: asked.replace('\n', " "),
            is_found: false,
        }];
        let rows = look::wrap(&asked, width.saturating_sub(2))
            .into_iter()
            .take(ASKED);
        lines.extend(rows.enumerate().map(|(at, row)| {
            let mark = if at == 0 { "› " } else { "  " };
            let text: String = row.into_iter().map(|piece| piece.text).collect();
            Line::styled(format!("{mark}{text}"), color(SKIN))
        }));
    }
    lines.push(Line::styled("─".repeat(width), color(LINE)));
    for line in found.text.lines() {
        for row in look::wrap(&found.marked(line), width) {
            lines.push(Line::from_iter(row.into_iter().map(|piece| {
                Span::styled(
                    piece.text,
                    if piece.is_found {
                        bold(HONEY)
                    } else {
                        color(CREAM)
                    },
                )
            })));
        }
        lines.push(Line::default());
    }

    lines
}
