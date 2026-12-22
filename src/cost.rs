//! The screen of what was spent: by days, projects, models and accounts.

use std::collections::BTreeMap;
use std::error::Error;

use jiff::ToSpan;
use jiff::civil::Date;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::{DefaultTerminal, Frame};

use crate::account::Account;
use crate::input::{self, Input};
use crate::language::{Texts, named};
use crate::look::{self, CREAM, DUST, HONEY, LINE, MINT, SKIN, WATER, bold, color};
use crate::memory::Memory;
use crate::spending::{Spending, Spent, Tokens, by};
use crate::{WAIT, screen};

/// In days; the last is all there is.
const PERIODS: [i32; 4] = [1, 7, 30, 36_500];
const ALL: usize = PERIODS.len() - 1;

pub fn show(
    terminal: &mut DefaultTerminal,
    accounts: &[Account],
    texts: &Texts,
) -> Result<(), Box<dyn Error>> {
    // The first time reads every transcript, which takes seconds
    terminal.draw(|frame| {
        let [top, ..] = screen(frame, 2);
        frame.render_widget(Line::styled(format!("  {}…", name(texts)), bold(SKIN)), top);
    })?;
    let mut spending = Spending::open(&Memory::path("spending"))?;
    spending.learn(accounts)?;
    let now = jiff::Zoned::now();
    let spent = spending.last(PERIODS[ALL], now.date(), now.time_zone())?;
    let mut period = 1;

    loop {
        terminal.draw(|frame| draw(frame, &spent, accounts, now.date(), period, texts))?;

        let Some(input) = input::next(WAIT)? else {
            continue;
        };
        let key = match input {
            Input::Key(KeyCode::Char(letter)) => KeyCode::Char(input::latin(letter)),
            Input::Key(key) | Input::Press(key) => key,
            Input::Paste => continue,
            Input::Pick(at) | Input::PickOther(at) => {
                period = at;
                continue;
            }
        };
        match key {
            KeyCode::Esc | KeyCode::Char('q' | 'c') => return Ok(()),
            KeyCode::Tab | KeyCode::Right => period = (period + 1) % PERIODS.len(),
            KeyCode::Left => period = (period + PERIODS.len() - 1) % PERIODS.len(),
            _ => {}
        }
    }
}

fn name(texts: &Texts) -> String {
    named(texts.cost)
}

/// `opus-5-5`, without the maker and the day it came out.
fn model(name: &str) -> &str {
    let name = name.trim_start_matches("claude-");

    name.rsplit_once("-20").map_or(name, |(name, _)| name)
}

fn since(today: Date, days: i32) -> Date {
    today.saturating_sub((days - 1).days())
}

fn draw(
    frame: &mut Frame,
    spent: &[Spent],
    known: &[Account],
    today: Date,
    period: usize,
    texts: &Texts,
) {
    let [top, middle, bottom] = screen(frame, 2);
    let [middle, note] =
        Layout::vertical([Constraint::Fill(1), Constraint::Length(2)]).areas(middle);

    let mut heading = vec![Span::styled(format!("  {}   ", name(texts)), bold(SKIN))];
    for (at, days) in PERIODS.into_iter().enumerate() {
        let from = since(today, days);
        let sum: f64 = spent
            .iter()
            .filter(|one| one.day >= from)
            .filter_map(|one| one.dollars)
            .sum();
        let is_picked = at == period;
        heading.extend([
            Span::styled(
                format!("{} ", texts.periods[at]),
                color(if is_picked { CREAM } else { DUST }),
            ),
            Span::styled(
                money(sum),
                if is_picked { bold(HONEY) } else { color(DUST) },
            ),
            Span::raw("    "),
        ]);
    }
    let mut x = top.x + u16::try_from(heading[0].width()).unwrap_or(0);
    let places: Vec<Rect> = heading[1..]
        .chunks(3)
        .map(|period| {
            let wide = |spans: &[Span]| {
                u16::try_from(spans.iter().map(Span::width).sum::<usize>()).unwrap_or(0)
            };
            let place = Rect::new(x, top.y, wide(&period[..2]), 1);
            x += wide(period);
            place
        })
        .collect();
    frame.render_widget(Line::from(heading), top);
    for (at, place) in places.into_iter().enumerate() {
        input::spot(frame, place, Input::Pick(at));
    }

    let [left, right] = Layout::horizontal([Constraint::Fill(1), Constraint::Fill(1)])
        .spacing(1)
        .areas(middle);
    let (left_width, right_width) = (usize::from(left.width), usize::from(right.width));
    let room = usize::from(left.height.saturating_sub(2));
    let by_days = if period == ALL {
        months(spent, room)
    } else {
        days(spent, today, room.min(30))
    };
    let by_days = look::card(
        &name(texts),
        SKIN,
        "",
        rows(&by_days, look::inside(left_width)),
        left_width,
    );
    frame.render_widget(Paragraph::new(by_days), left);

    let from = since(today, PERIODS[period]);
    let chosen = || spent.iter().filter(|one| one.day >= from);
    let mut projects = by(chosen(), |one| &one.project);
    projects.retain(|(_, sum)| *sum >= 0.01);
    projects.truncate(10);
    let models = by(chosen(), |one| model(&one.model));
    let mut accounts = by(chosen(), |one| &one.account);
    for (name, _) in &mut accounts {
        if let Some(account) = known.iter().find(|account| account.name == *name) {
            name.clone_from(&account.label);
        }
    }
    let tokens: Tokens = chosen().map(|one| one.tokens).sum();
    let read = tokens.read + tokens.fresh();
    let share = if read == 0 {
        0
    } else {
        tokens.read * 100 / read
    };
    let of_tokens = [
        (texts.from_cache, tokens.read),
        (texts.fresh, tokens.fresh()),
        (texts.answers, tokens.output),
    ];
    let of_tokens = of_tokens.map(|(name, count)| (name.to_owned(), count as f64));
    let mut cards = look::card(
        texts.tokens,
        HONEY,
        &format!("{} {share}%", texts.cache),
        bars(&of_tokens, look::inside(right_width), short),
        right_width,
    );
    for (title, tone, sums) in [
        (texts.projects, MINT, projects),
        (texts.models, WATER, models),
        (texts.account, SKIN, accounts),
    ] {
        cards.extend(look::card(
            title,
            tone,
            texts.periods[period],
            rows(&sums, look::inside(right_width)),
            right_width,
        ));
    }
    frame.render_widget(Paragraph::new(cards), right);

    frame.render_widget(
        Line::styled(format!("  {}", texts.api_prices), color(DUST)),
        note,
    );
    input::keys(
        frame,
        bottom,
        &[&format!("Tab {}", texts.choose), texts.back],
    );
}

fn days(spent: &[Spent], today: Date, count: usize) -> Vec<(String, f64)> {
    let of_day = |back: usize| {
        let day = since(today, i32::try_from(back).unwrap_or(0) + 1);
        let sum = spent
            .iter()
            .filter(|one| one.day == day)
            .filter_map(|one| one.dollars)
            .sum();
        (day.strftime("%d.%m").to_string(), sum)
    };

    (0..count).map(of_day).collect()
}

/// The latest first, from the first month anything is known of.
fn months(spent: &[Spent], count: usize) -> Vec<(String, f64)> {
    let mut sums = BTreeMap::new();
    for one in spent {
        *sums.entry(one.day.first_of_month()).or_insert(0.0) += one.dollars.unwrap_or(0.0);
    }

    sums.into_iter()
        .rev()
        .take(count)
        .map(|(month, sum)| (month.strftime("%m.%Y").to_string(), sum))
        .collect()
}

/// `bakery     ━━━━━━━━━━   $12.40`
fn rows(sums: &[(String, f64)], width: usize) -> Vec<Line<'static>> {
    bars(sums, width, money)
}

fn bars(sums: &[(String, f64)], width: usize, told: fn(f64) -> String) -> Vec<Line<'static>> {
    const MONEY: usize = 10;
    const NAME: usize = 18;
    let length = width.saturating_sub(NAME + MONEY).min(40);
    let most = sums.iter().map(|(_, sum)| cents(*sum)).max().unwrap_or(0);

    sums.iter()
        .map(|(name, sum)| {
            let (full, rest) = look::bar(cents(*sum), most, length);
            let left = vec![
                Span::styled(look::column(name, NAME), color(CREAM)),
                Span::styled(full, color(MINT)),
                Span::styled(rest, color(LINE)),
            ];
            look::spread(left, Span::styled(told(*sum), bold(CREAM)), width, false)
        })
        .collect()
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "sums are small and never below zero"
)]
fn cents(dollars: f64) -> usize {
    (dollars * 100.0).round() as usize
}

/// `1.2B`, `340M`, `12K`.
fn short(count: f64) -> String {
    let (count, letter) = match count {
        1e9.. => (count / 1e9, "B"),
        1e6.. => (count / 1e6, "M"),
        1e3.. => (count / 1e3, "K"),
        _ => (count, ""),
    };
    let digits = usize::from(count < 10.0 && !letter.is_empty());

    format!("{count:.digits$}{letter}")
}

fn money(dollars: f64) -> String {
    if dollars >= 100.0 {
        format!("${dollars:.0}")
    } else {
        format!("${dollars:.2}")
    }
}

#[cfg(test)]
mod tests {
    use super::short;

    #[test]
    fn big_numbers_are_told_shortly() {
        let told = [
            0.0,
            950.0,
            1_200.0,
            12_400.0,
            3_400_000.0,
            340_000_000.0,
            1_250_000_000.0,
        ]
        .map(short);

        assert_eq!(told, ["0", "950", "1.2K", "12K", "3.4M", "340M", "1.2B"]);
    }
}
