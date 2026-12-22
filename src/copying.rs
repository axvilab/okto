//! A whole talk to read and to copy from: as it was written, however many screens it takes.

use std::error::Error;
use std::ops::RangeInclusive;
use std::time::Duration;

use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{
    Event as Happened, KeyCode, KeyModifiers, MouseButton, MouseEventKind,
};
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::language::Texts;
use crate::look::{self, CREAM, DUST, HONEY, MINT, SKIN, WATER, bold, color};
use crate::memory::Piece;
use crate::session::{self, Event, Session};
use crate::{clipboard, input, screen};

/// Held at the edge, the mouse moves the text this often.
const PULL: Duration = Duration::from_millis(40);

/// The margins of the screen, the mark of what is chosen and its air.
const BESIDE: u16 = 18;

/// A paragraph or a piece of code: the least that is copied.
struct Part {
    message: usize,
    is_mine: bool,
    text: String,
    is_code: bool,
}

/// What one row of the screen belongs to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Owner {
    Nobody,
    /// The name over a message: all of it.
    Message(usize),
    Part(usize),
}

pub fn show(
    terminal: &mut DefaultTerminal,
    session: &Session,
    texts: &Texts,
) -> Result<(), Box<dyn Error>> {
    let parts = parts(&session::told(&session.account, &session.id)?);
    let Some(last) = parts.len().checked_sub(1) else {
        return Ok(());
    };
    let (mut cursor, mut anchor) = (last, last);
    let mut top = usize::MAX;
    let mut held: Option<(u16, u16)> = None;
    let mut note: Option<String> = None;
    let mut area = Rect::ZERO;
    let mut width = 0;
    let mut rows: Vec<(Line<'static>, Owner)> = Vec::new();

    loop {
        let size = terminal.size()?;
        if width != size.width {
            width = size.width;
            rows = lay_out(&parts, usize::from(width.saturating_sub(BESIDE)), texts);
        }
        let chosen = cursor.min(anchor)..=cursor.max(anchor);
        terminal.draw(|frame| {
            let [head, middle, bottom] = screen(frame, 2);
            area = middle;
            top = top.min(rows.len().saturating_sub(middle.height.into()));
            let title = vec![
                Span::styled(format!("  {}   ", session.project()), bold(SKIN)),
                match &note {
                    Some(note) => Span::styled(note.clone(), bold(MINT)),
                    None => Span::styled(texts.copy_hint, color(CREAM)),
                },
            ];
            frame.render_widget(Line::from(title), head);
            let inside = usize::from(middle.width.saturating_sub(4));
            let shown = rows
                .iter()
                .skip(top)
                .take(middle.height.into())
                .map(|(line, owner)| {
                    let is_chosen = matches!(owner, Owner::Part(at) if chosen.contains(at));
                    let mut spans = vec![Span::styled(
                        if is_chosen { "  ▌ " } else { "    " },
                        color(SKIN),
                    )];
                    spans.extend(line.spans.iter().cloned());
                    look::spread(spans, Span::raw(""), inside, is_chosen)
                });
            frame.render_widget(Paragraph::new(shown.collect::<Vec<_>>()), middle);
            let keys = [
                format!("↑↓ {}", texts.choose),
                format!("Shift+↑↓ {}", texts.more),
                format!("Enter {}", texts.copy.to_lowercase()),
                format!("A {}", texts.whole_message),
                texts.back.to_owned(),
            ];
            input::keys(frame, bottom, &keys.each_ref().map(String::as_str));
        })?;

        let height = usize::from(area.height);
        let row_at = |row: u16, top: usize| {
            top + usize::from(row.clamp(area.y, area.bottom().saturating_sub(1)) - area.y)
        };
        let happened = input::event(if held.is_some() { PULL } else { crate::WAIT })?;
        // Pulled over the edge, the text goes on as long as the button is held
        if happened.is_none()
            && let Some((_, row)) = held
        {
            if row <= area.y {
                top = top.saturating_sub(1);
            } else if row + 1 >= area.bottom() {
                top += 1;
            } else {
                continue;
            }
            top = top.min(rows.len().saturating_sub(height));
            if let Some(at) = nearest(&rows, row_at(row, top)) {
                cursor = at;
            }
            continue;
        }
        let mut is_ready = false;
        match happened {
            Some(Happened::Key(key)) if key.is_press() => {
                note = None;
                let is_more = key.modifiers.contains(KeyModifiers::SHIFT);
                let was = cursor;
                match key.code {
                    KeyCode::Esc => return Ok(()),
                    KeyCode::Up => cursor = cursor.saturating_sub(1),
                    KeyCode::Down => cursor = (cursor + 1).min(last),
                    KeyCode::Home => cursor = 0,
                    KeyCode::End => cursor = last,
                    KeyCode::PageUp => top = top.saturating_sub(height),
                    KeyCode::PageDown => top += height,
                    KeyCode::Enter => is_ready = true,
                    KeyCode::Char(letter) => match input::latin(letter) {
                        'a' | 'A' => {
                            (anchor, cursor) = of_message(&parts, parts[cursor].message);
                            is_ready = true;
                        }
                        'c' => is_ready = true,
                        'q' => return Ok(()),
                        _ => {}
                    },
                    _ => {}
                }
                if cursor != was {
                    if !is_more {
                        anchor = cursor;
                    }
                    top = in_sight(&rows, cursor, top, height);
                }
            }
            Some(Happened::Mouse(mouse)) => match mouse.kind {
                MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                    let is_up = mouse.kind == MouseEventKind::ScrollUp;
                    top = if is_up {
                        top.saturating_sub(3)
                    } else {
                        top + 3
                    };
                    top = top.min(rows.len().saturating_sub(height));
                    if held.is_some()
                        && let Some(at) = nearest(&rows, row_at(mouse.row, top))
                    {
                        cursor = at;
                    }
                }
                MouseEventKind::Down(MouseButton::Left)
                    if area.contains((mouse.column, mouse.row).into()) =>
                {
                    note = None;
                    let row = row_at(mouse.row, top);
                    if let Some((_, Owner::Message(message))) = rows.get(row) {
                        (anchor, cursor) = of_message(&parts, *message);
                        is_ready = true;
                    } else if let Some(at) = nearest(&rows, row) {
                        (anchor, cursor) = (at, at);
                        held = Some((mouse.column, mouse.row));
                    }
                }
                MouseEventKind::Down(MouseButton::Left) => {
                    match input::click((mouse.column, mouse.row).into()) {
                        Some(input::Input::Key(KeyCode::Esc)) => return Ok(()),
                        Some(input::Input::Key(KeyCode::Enter)) => is_ready = true,
                        Some(input::Input::Key(KeyCode::Char('a'))) => {
                            (anchor, cursor) = of_message(&parts, parts[cursor].message);
                            is_ready = true;
                        }
                        _ => {}
                    }
                }
                MouseEventKind::Drag(MouseButton::Left) if held.is_some() => {
                    held = Some((mouse.column, mouse.row));
                    if let Some(at) = nearest(&rows, row_at(mouse.row, top)) {
                        cursor = at;
                    }
                }
                MouseEventKind::Up(MouseButton::Left) => is_ready = held.take().is_some(),
                _ => {}
            },
            _ => {}
        }
        if is_ready {
            let text = chosen_text(&parts, cursor.min(anchor)..=cursor.max(anchor));
            clipboard::put(&text)?;
            note = Some(format!(
                "✓ {} · {}: {}",
                texts.copied,
                texts.rows,
                text.lines().count()
            ));
        }
    }
}

fn parts(events: &[Event]) -> Vec<Part> {
    let mut parts = Vec::new();
    for (message, event) in events.iter().enumerate() {
        let (is_mine, text) = match event {
            Event::Asked(text) => (true, text),
            Event::Said(text) => (false, text),
            Event::Step(_) => continue,
        };
        parts.extend(blocks(text).into_iter().map(|(text, is_code)| Part {
            message,
            is_mine,
            text,
            is_code,
        }));
    }

    parts
}

/// Paragraphs, with a piece of code whole whatever empty lines it has.
fn blocks(text: &str) -> Vec<(String, bool)> {
    let mut blocks = Vec::new();
    let mut block: Vec<&str> = Vec::new();
    let mut fence: Option<&str> = None;
    let mut close = |block: &mut Vec<&str>, is_code: bool| {
        if !block.is_empty() {
            blocks.push((block.join("\n"), is_code));
            block.clear();
        }
    };
    for line in text.lines() {
        let mark = line.trim_start();
        match fence {
            Some(open) => {
                block.push(line);
                if mark.trim_end() == open {
                    close(&mut block, true);
                    fence = None;
                }
            }
            None if mark.starts_with("```") => {
                close(&mut block, false);
                let wide = mark.len() - mark.trim_start_matches('`').len();
                fence = Some(&mark[..wide]);
                block.push(line);
            }
            None if mark.is_empty() => close(&mut block, false),
            None => block.push(line),
        }
    }
    close(&mut block, fence.is_some());

    blocks
}

/// The code of a fenced block, without the fence.
fn code(text: &str) -> String {
    let lines: Vec<&str> = text.lines().skip(1).collect();
    let end = lines.len()
        - usize::from(
            lines
                .last()
                .is_some_and(|line| line.trim_start().starts_with("```")),
        );

    lines[..end].join("\n")
}

/// One piece of code goes without its fence, ready to be run; among other things it keeps it.
fn chosen_text(parts: &[Part], chosen: RangeInclusive<usize>) -> String {
    let chosen = &parts[chosen];
    match chosen {
        [one] if one.is_code => code(&one.text),
        _ => chosen
            .iter()
            .map(|part| part.text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n"),
    }
}

/// The part on a row or, from an empty one, the next to it.
fn nearest(rows: &[(Line, Owner)], row: usize) -> Option<usize> {
    let row = row.min(rows.len().checked_sub(1)?);
    let part = |(_, owner): &(Line, Owner)| {
        if let Owner::Part(at) = owner {
            Some(*at)
        } else {
            None
        }
    };

    rows[row..]
        .iter()
        .find_map(part)
        .or_else(|| rows[..row].iter().rev().find_map(part))
}

fn of_message(parts: &[Part], message: usize) -> (usize, usize) {
    let first = parts
        .iter()
        .position(|part| part.message == message)
        .unwrap_or(0);
    let last = parts
        .iter()
        .rposition(|part| part.message == message)
        .unwrap_or(first);

    (first, last)
}

fn lay_out(parts: &[Part], width: usize, texts: &Texts) -> Vec<(Line<'static>, Owner)> {
    let mut rows = Vec::new();
    let mut message = None;
    for (at, part) in parts.iter().enumerate() {
        if message != Some(part.message) {
            message = Some(part.message);
            let (name, tone) = if part.is_mine {
                (texts.you, HONEY)
            } else {
                ("Claude", SKIN)
            };
            let name = vec![
                Span::styled(name.to_owned(), bold(tone)),
                Span::styled(format!("   ▸ {}", texts.whole_message), color(DUST)),
            ];
            rows.push((Line::from(name), Owner::Message(part.message)));
        }
        let text = if part.is_code {
            code(&part.text)
        } else {
            part.text.clone()
        };
        for line in text.lines() {
            let (line, tone) = if part.is_code {
                (line.replace('\t', "    "), WATER)
            } else {
                (look::plain(line), CREAM)
            };
            rows.extend(
                look::wrap(
                    &[Piece {
                        text: line,
                        is_found: false,
                    }],
                    width,
                )
                .into_iter()
                .map(|row| {
                    let row: String = row.into_iter().map(|piece| piece.text).collect();
                    (
                        Line::styled(row.clone(), color(tone))
                            .spans(vec![Span::styled(row, color(tone))]),
                        Owner::Part(at),
                    )
                }),
            );
        }
        rows.push((Line::default(), Owner::Nobody));
    }

    rows
}

/// Moves the text no more than it takes to see the part, from its beginning when it is longer than the screen.
fn in_sight(rows: &[(Line, Owner)], part: usize, top: usize, height: usize) -> usize {
    let is_its = |(_, owner): &(Line, Owner)| *owner == Owner::Part(part);
    let first = rows.iter().position(is_its).unwrap_or(0);
    let last = rows.iter().rposition(is_its).unwrap_or(first);
    if first < top || last - first >= height {
        first.saturating_sub(2)
    } else {
        top.max((last + 2).saturating_sub(height))
    }
}

#[cfg(test)]
mod tests {
    use super::{blocks, chosen_text, of_message, parts};
    use crate::session::Event;

    #[test]
    fn code_is_one_piece_and_goes_alone_without_its_fence() {
        let answer = "Do this:\n\n```sh\ncargo test\n\ncargo build\n```\n\nThen **push**.";
        let split = blocks(answer);

        assert_eq!(split.len(), 3);
        assert_eq!((split[1].1, split[2].1), (true, false));
        let parts = parts(&[
            Event::Asked("how?".to_owned()),
            Event::Step("Look".to_owned()),
            Event::Said(answer.to_owned()),
        ]);
        assert_eq!(chosen_text(&parts, 2..=2), "cargo test\n\ncargo build");
        assert_eq!(chosen_text(&parts, 1..=3), answer, "as it was written");
        assert_eq!(of_message(&parts, 2), (1, 3));
    }

    #[test]
    fn code_that_was_cut_off_is_still_code() {
        assert_eq!(
            blocks("```rust\nfn main() {"),
            [("```rust\nfn main() {".to_owned(), true)]
        );
    }
}
