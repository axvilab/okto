//! A small window that asks before something is lost. The arrows stand on No.

use std::error::Error;

use ratatui::DefaultTerminal;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};

use crate::WAIT;
use crate::input::{self, Input};
use crate::language::Texts;
use crate::look::{self, CREAM, DUST, HONEY, MINT, bold, color};
use crate::memory::Piece;

const WIDTH: u16 = 64;

/// A line of the user's own, beginning with what there is. None when it was left as it was.
pub fn type_in(
    terminal: &mut DefaultTerminal,
    question: &str,
    mut words: String,
    texts: &Texts,
) -> Result<Option<String>, Box<dyn Error>> {
    loop {
        terminal.draw(|frame| {
            input::forget_spots();
            let width = WIDTH.min(frame.area().width);
            // The end is in sight while it is written
            let room = look::inside(width.into()).saturating_sub(4);
            let mut shown = words.as_str();
            while look::wide(shown) > room {
                shown = &shown[shown.chars().next().map_or(0, char::len_utf8)..];
            }
            let field = Line::from(vec![
                Span::styled(" ❯ ", bold(MINT)),
                Span::styled(format!("{shown}▏"), color(CREAM)),
            ]);
            let keys = Line::styled(format!(" {}", texts.type_keys), color(DUST));
            let rows = vec![
                Line::default(),
                field,
                Line::default(),
                keys,
                Line::default(),
            ];
            let card = look::card(question, HONEY, "", rows, width.into());
            let place = in_the_middle(frame.area(), width, card.len());
            frame.render_widget(Clear, place);
            frame.render_widget(Paragraph::new(card), place);
        })?;

        let Some(Input::Key(key)) = input::next(WAIT)? else {
            continue;
        };
        match key {
            KeyCode::Esc => return Ok(None),
            KeyCode::Enter => return Ok(Some(words.trim().to_owned())),
            KeyCode::Backspace => drop(words.pop()),
            KeyCode::Char(letter) => words.push(letter),
            _ => {}
        }
    }
}

fn in_the_middle(area: Rect, width: u16, rows: usize) -> Rect {
    let height = u16::try_from(rows).unwrap_or(u16::MAX).min(area.height);

    Rect {
        x: (area.width - width) / 2,
        y: (area.height - height) / 2,
        width,
        height,
    }
}

/// `yes` is what will be done, in the words of its button.
pub fn ask(
    terminal: &mut DefaultTerminal,
    question: &str,
    about: &str,
    yes: &str,
    texts: &Texts,
) -> Result<bool, Box<dyn Error>> {
    let names = [texts.no.to_owned(), yes.to_owned()];
    let mut chosen = 0;

    loop {
        terminal.draw(|frame| {
            input::forget_spots();
            let width = WIDTH.min(frame.area().width);
            let inside = look::inside(width.into());
            let text = [Piece {
                text: about.to_owned(),
                is_found: false,
            }];
            let mut rows = vec![Line::default()];
            rows.extend(
                look::wrap(&text, inside.saturating_sub(2))
                    .into_iter()
                    .map(|row| {
                        let row: String = row.into_iter().map(|piece| piece.text).collect();
                        Line::styled(format!(" {row}"), color(CREAM))
                    }),
            );
            let mut buttons = vec![Span::raw(" ")];
            buttons.extend(look::buttons(&names, Some(chosen)));
            rows.extend([Line::default(), Line::from(buttons), Line::default()]);

            let card = look::card(question, HONEY, "", rows, width.into());
            let place = in_the_middle(frame.area(), width, card.len());
            frame.render_widget(Clear, place);
            frame.render_widget(Paragraph::new(card).style(bold(CREAM)), place);
            let keys = [KeyCode::Esc, KeyCode::Char('y')];
            input::buttons(
                frame,
                place.x + 3,
                place.bottom().saturating_sub(3),
                &names,
                &keys,
            );
        })?;

        let Some(Input::Key(key) | Input::Press(key)) = input::next(WAIT)? else {
            continue;
        };
        match key {
            KeyCode::Esc => return Ok(false),
            KeyCode::Char('y') => return Ok(true),
            KeyCode::Enter => return Ok(chosen == 1),
            KeyCode::Left => chosen = 0,
            KeyCode::Right | KeyCode::Tab => chosen = 1,
            _ => {}
        }
    }
}
