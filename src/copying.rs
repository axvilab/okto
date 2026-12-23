//! A whole talk to read and to copy from: as it was written, however many screens it takes.

use std::error::Error;
use std::io;
use std::ops::RangeInclusive;
use std::time::Duration;

use ratatui::crossterm::event::{
    Event as Happened, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Position, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::{DefaultTerminal, Frame};

use crate::input::{self, Input};
use crate::language::Texts;
use crate::look::{self, CREAM, DUST, HONEY, MINT, SKIN, WATER, bold, color};
use crate::session::{self, Event, Session};
use crate::{clipboard, screen};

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
    if parts.is_empty() {
        return Ok(());
    }
    let mut reader = Reader::new(session.project(), parts, texts);

    loop {
        reader.fit_to(terminal.size()?.width);
        terminal.draw(|frame| reader.draw(frame))?;

        let wait = if reader.held.is_some() {
            PULL
        } else {
            crate::WAIT
        };
        let wish = match input::event(wait)? {
            Some(Happened::Key(key)) if key.is_press() => reader.press(key),
            Some(Happened::Mouse(mouse)) => reader.point(mouse),
            None => {
                reader.pull();
                Wish::Read
            }
            _ => Wish::Read,
        };
        match wish {
            Wish::Read => {}
            Wish::Copy => reader.copy()?,
            Wish::Leave => return Ok(()),
        }
    }
}

/// What a key or the mouse asks for.
enum Wish {
    Read,
    Copy,
    Leave,
}

struct Reader<'texts> {
    project: String,
    texts: &'texts Texts,
    parts: Vec<Part>,
    /// The parts as they stand on a screen this wide.
    rows: Vec<(Line<'static>, Owner)>,
    width: u16,
    /// Where the text is, and its first row that is seen.
    area: Rect,
    top: usize,
    /// What is chosen goes from the one to the other, whichever is the first.
    anchor: usize,
    cursor: usize,
    /// The row of the mouse while its button is held.
    held: Option<u16>,
    note: Option<String>,
}

impl<'texts> Reader<'texts> {
    /// A talk is read from its end.
    fn new(project: String, parts: Vec<Part>, texts: &'texts Texts) -> Self {
        let last = parts.len() - 1;

        Self {
            project,
            texts,
            parts,
            rows: Vec::new(),
            width: 0,
            area: Rect::ZERO,
            top: usize::MAX,
            anchor: last,
            cursor: last,
            held: None,
            note: None,
        }
    }

    fn fit_to(&mut self, width: u16) {
        if self.width != width {
            self.width = width;
            let inside = usize::from(width.saturating_sub(BESIDE));
            self.rows = lay_out(&self.parts, inside, self.texts);
        }
    }

    fn chosen(&self) -> RangeInclusive<usize> {
        self.cursor.min(self.anchor)..=self.cursor.max(self.anchor)
    }

    fn draw(&mut self, frame: &mut Frame) {
        let texts = self.texts;
        let [head, middle, bottom] = screen(frame, 2);
        self.area = middle;
        self.scroll_to(self.top);
        let says = match &self.note {
            Some(note) => Span::styled(note.clone(), bold(MINT)),
            None => Span::styled(texts.copy_hint, color(CREAM)),
        };
        let project = Span::styled(format!("  {}   ", self.project), bold(SKIN));
        frame.render_widget(Line::from(vec![project, says]), head);

        let inside = usize::from(middle.width.saturating_sub(4));
        let chosen = self.chosen();
        let rows = self.rows.iter().skip(self.top).take(self.height());
        let rows = rows.map(|(line, owner)| {
            let is_chosen = matches!(owner, Owner::Part(at) if chosen.contains(at));
            let mut spans = vec![Span::raw("  "), look::mark(is_chosen)];
            spans.extend(line.spans.iter().cloned());
            look::spread(spans, Span::raw(""), inside, is_chosen)
        });
        frame.render_widget(Paragraph::new(rows.collect::<Vec<_>>()), middle);

        let keys = [
            format!("↑↓ {}", texts.choose),
            format!("Shift+↑↓ {}", texts.more),
            format!("Enter {}", texts.copy.to_lowercase()),
            format!("A {}", texts.whole_message),
            texts.back.to_owned(),
        ];
        input::keys(frame, bottom, &keys.each_ref().map(String::as_str));
    }

    fn height(&self) -> usize {
        self.area.height.into()
    }

    fn scroll_to(&mut self, top: usize) {
        self.top = top.min(self.rows.len().saturating_sub(self.height()));
    }

    fn press(&mut self, key: KeyEvent) -> Wish {
        self.note = None;
        let last = self.parts.len() - 1;
        let to = match key.code {
            KeyCode::Up => self.cursor.saturating_sub(1),
            KeyCode::Down => (self.cursor + 1).min(last),
            KeyCode::Home => 0,
            KeyCode::End => last,
            KeyCode::PageUp => {
                self.scroll_to(self.top.saturating_sub(self.height()));
                return Wish::Read;
            }
            KeyCode::PageDown => {
                self.scroll_to(self.top + self.height());
                return Wish::Read;
            }
            KeyCode::Enter => return Wish::Copy,
            KeyCode::Esc => return Wish::Leave,
            KeyCode::Char(letter) => {
                return match input::latin(letter) {
                    'a' | 'A' => self.copy_message(self.parts[self.cursor].message),
                    'c' => Wish::Copy,
                    'q' => Wish::Leave,
                    _ => Wish::Read,
                };
            }
            _ => return Wish::Read,
        };
        if to != self.cursor {
            self.cursor = to;
            if !key.modifiers.contains(KeyModifiers::SHIFT) {
                self.anchor = to;
            }
            self.top = in_sight(&self.rows, to, self.top, self.height());
        }

        Wish::Read
    }

    fn point(&mut self, mouse: MouseEvent) -> Wish {
        const WHEEL: usize = 3;

        let place = Position::new(mouse.column, mouse.row);
        match mouse.kind {
            MouseEventKind::ScrollUp => self.scroll_to(self.top.saturating_sub(WHEEL)),
            MouseEventKind::ScrollDown => self.scroll_to(self.top + WHEEL),
            MouseEventKind::Down(MouseButton::Left) if self.area.contains(place) => {
                return self.take_hold(mouse.row);
            }
            MouseEventKind::Down(MouseButton::Left) => {
                return match input::click(place) {
                    Some(Input::Key(KeyCode::Esc)) => Wish::Leave,
                    Some(Input::Key(KeyCode::Enter)) => Wish::Copy,
                    Some(Input::Key(KeyCode::Char('a'))) => {
                        self.copy_message(self.parts[self.cursor].message)
                    }
                    _ => Wish::Read,
                };
            }
            MouseEventKind::Drag(MouseButton::Left) if self.held.is_some() => {
                self.held = Some(mouse.row);
            }
            MouseEventKind::Up(MouseButton::Left) if self.held.take().is_some() => {
                return Wish::Copy;
            }
            _ => return Wish::Read,
        }
        if self.held.is_some() {
            self.reach(mouse.row);
        }

        Wish::Read
    }

    /// The name over a message is all of it; from any other row one begins to choose.
    fn take_hold(&mut self, row: u16) -> Wish {
        self.note = None;
        let at = self.row_at(row);
        if let Some((_, Owner::Message(message))) = self.rows.get(at) {
            return self.copy_message(*message);
        }
        if let Some(part) = nearest(&self.rows, at) {
            (self.anchor, self.cursor) = (part, part);
            self.held = Some(row);
        }

        Wish::Read
    }

    /// Pulled over the edge, the text goes on as long as the button is held.
    fn pull(&mut self) {
        let Some(row) = self.held else { return };
        if row <= self.area.y {
            self.scroll_to(self.top.saturating_sub(1));
        } else if row + 1 >= self.area.bottom() {
            self.scroll_to(self.top + 1);
        } else {
            return;
        }
        self.reach(row);
    }

    /// What is chosen goes as far as this row of the screen.
    fn reach(&mut self, row: u16) {
        if let Some(part) = nearest(&self.rows, self.row_at(row)) {
            self.cursor = part;
        }
    }

    fn row_at(&self, row: u16) -> usize {
        let last = self.area.bottom().saturating_sub(1);

        self.top + usize::from(row.clamp(self.area.y, last) - self.area.y)
    }

    fn copy_message(&mut self, message: usize) -> Wish {
        (self.anchor, self.cursor) = of_message(&self.parts, message);

        Wish::Copy
    }

    fn copy(&mut self) -> io::Result<()> {
        let text = chosen_text(&self.parts, self.chosen());
        clipboard::put(&text)?;
        let count = text.lines().count();
        self.note = Some(format!(
            "✓ {} · {}: {count}",
            self.texts.copied, self.texts.rows
        ));

        Ok(())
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
            rows.extend(look::wrap_text(&line, width).into_iter().map(|row| {
                let row = Line::from(Span::styled(row, color(tone)));
                (row, Owner::Part(at))
            }));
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
