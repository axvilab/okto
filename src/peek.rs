//! A look into a talk without entering it: its end, as it was said and done.

use ratatui::text::{Line, Span};

use crate::language::Texts;
use crate::look::{self, CREAM, DUST, HONEY, LINE, MINT, SKIN, WATER, bold, color};
use crate::memory::Piece;
use crate::session::{self, Event, Session};

/// A long request is told by its beginning: the rest of the room is for what came of it.
const ASKED_ROWS: usize = 4;
/// The end of one's own words is in sight while they are written.
const WORDS_ROWS: usize = 6;

/// As high as it is given: the newest stands at the bottom, and what was asked last is always in sight.
pub fn card(
    session: &Session,
    texts: &Texts,
    width: usize,
    height: usize,
    words: Option<&str>,
) -> Vec<Line<'static>> {
    let inside = look::inside(width);
    let below = below(session, texts, inside, words);
    let room = height.saturating_sub(2 + below.len());
    let mut rows = Vec::new();
    let mut asked_at = None;
    for event in &session.said.lately {
        match event {
            Event::Asked(text) => {
                rows.push(Line::default());
                asked_at = Some(rows.len());
                rows.extend(asked(text, texts, inside));
                rows.push(Line::default());
            }
            Event::Said(text) => {
                rows.push(Line::styled("Claude", bold(SKIN)));
                rows.extend(told(text, inside));
            }
            Event::Step(step) => {
                let step = look::column(step, inside.saturating_sub(2))
                    .trim_end()
                    .to_owned();
                rows.push(Line::from(vec![
                    Span::styled("· ", color(WATER)),
                    Span::styled(step, color(DUST)),
                ]));
            }
        }
    }

    let from = rows.len().saturating_sub(room);
    let mut shown = rows.split_off(from);
    if let Some(at) = asked_at.filter(|at| *at < from) {
        // It went up out of sight, so it is told once more at the top
        let end = rows[at..]
            .iter()
            .position(|row| row.width() == 0)
            .map_or(rows.len(), |rest| at + rest + 1);
        let above = rows[at..end].to_vec();
        shown.drain(..above.len().min(shown.len()));
        shown.splice(..0, above);
    }
    shown.truncate(room);
    shown.resize(room, Line::default());
    shown.extend(below);

    let project = session.project();
    look::card(&project, look::project(&project), "", shown, width)
}

fn asked(text: &str, texts: &Texts, width: usize) -> Vec<Line<'static>> {
    let mut rows = told(text, width);
    if rows.len() > ASKED_ROWS {
        rows.truncate(ASKED_ROWS);
        rows.push(Line::styled("…", color(DUST)));
    }
    rows.insert(0, Line::styled(texts.you.to_owned(), bold(HONEY)));

    rows
}

/// The field for words of one's own, or why there is none.
fn below(
    session: &Session,
    texts: &Texts,
    width: usize,
    words: Option<&str>,
) -> Vec<Line<'static>> {
    let rule = Line::styled("─".repeat(width), color(LINE));
    let Some(words) = words else {
        if session::can_enter(session) {
            return Vec::new();
        }
        return vec![
            rule,
            Line::styled(look::fit(texts.held_elsewhere, width), color(DUST)),
        ];
    };
    let mut rows: Vec<Line> = format!("{words}▏")
        .split('\n')
        .flat_map(|line| {
            look::wrap(
                &[Piece {
                    text: line.to_owned(),
                    is_found: false,
                }],
                width.saturating_sub(2),
            )
        })
        .map(|row| {
            Line::styled(
                row.into_iter().map(|piece| piece.text).collect::<String>(),
                color(CREAM),
            )
        })
        .collect();
    let mut rows = rows.split_off(rows.len().saturating_sub(WORDS_ROWS));
    for (at, row) in rows.iter_mut().enumerate() {
        row.spans.insert(
            0,
            Span::styled(if at == 0 { "❯ " } else { "  " }, bold(MINT)),
        );
    }
    rows.insert(0, rule);

    rows
}

/// Without the marks of Markdown, which only a page would show as they are meant.
fn told(text: &str, width: usize) -> Vec<Line<'static>> {
    let lines = text
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty() && !line.starts_with("```"));

    lines
        .flat_map(|line| {
            let line = look::plain(line);
            // A word as long as an address is cut, never pushed over the edge
            look::wrap(
                &[Piece {
                    text: line,
                    is_found: false,
                }],
                width,
            )
            .into_iter()
            .map(move |row| {
                let row: String = row.into_iter().map(|piece| piece.text).collect();
                Line::styled(
                    look::column(&row, width).trim_end().to_owned(),
                    color(CREAM),
                )
            })
        })
        .collect()
}
