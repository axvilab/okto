//! Walks the folders of the disk to pick one, or to make a new one.

use std::error::Error;
use std::path::{Path, PathBuf};
use std::{fs, io};

use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::{DefaultTerminal, Frame};

use crate::input::{self, Input};
use crate::language::Texts;
use crate::look::{self, CREAM, HONEY, MINT, SKIN, bold, color};
use crate::start::shortly;
use crate::{WAIT, screen};

#[derive(Clone, Debug, PartialEq, Eq)]
enum Row {
    Inner(String),
    /// Typed, and there is no such folder yet.
    Make(String),
}

/// Take this folder, make one in it, go one level up. No letter does it: letters are looked for.
const BUTTONS: [KeyCode; 3] = [KeyCode::F(2), KeyCode::F(3), KeyCode::F(4)];

/// Begins in `folder`; with `is_new` it asks at once how to name a new one there.
pub fn choose(
    terminal: &mut DefaultTerminal,
    mut folder: PathBuf,
    is_new: bool,
    texts: &Texts,
) -> Result<Option<PathBuf>, Box<dyn Error>> {
    let mut naming = is_new.then(String::new);
    let mut words = String::new();
    let mut note = None;
    let mut inner = inside(&folder);
    let mut picked = 0_usize;
    // One of the buttons, when the arrows stand there
    let mut button: Option<usize> = None;

    loop {
        let rows = rows(&inner, &words);
        picked = picked.min(rows.len().saturating_sub(1));
        if rows.is_empty() {
            button = button.or(Some(0));
        }
        let typed = naming.as_deref().unwrap_or(&words);
        let stands = (picked, button.filter(|_| naming.is_none()));
        terminal.draw(|frame| {
            draw(
                frame,
                &folder,
                &rows,
                stands,
                (typed, naming.is_some()),
                note,
                texts,
            )
        })?;

        let Some(input) = input::next(WAIT)? else {
            continue;
        };
        let key = match input {
            Input::Key(key) | Input::Press(key) => key,
            Input::Paste => continue,
            Input::Pick(_) | Input::PickOther(_) if naming.is_some() => continue,
            Input::Pick(at) | Input::PickOther(at) => {
                (picked, button) = (at, None);
                KeyCode::Enter
            }
        };
        note = None;
        if let Some(name) = &mut naming {
            match key {
                KeyCode::Esc => naming = None,
                KeyCode::Backspace => drop(name.pop()),
                KeyCode::Char(letter) => name.push(letter),
                KeyCode::Enter => match make(&folder, name) {
                    Ok(made) => return Ok(Some(made)),
                    Err(error) => note = Some(why(&error, texts)),
                },
                _ => {}
            }
            continue;
        }

        let key = match (key, button) {
            (KeyCode::Enter, Some(at)) => BUTTONS[at],
            (KeyCode::Left, Some(at)) => {
                button = Some(at.saturating_sub(1));
                continue;
            }
            (KeyCode::Right, Some(at)) => {
                button = Some((at + 1).min(BUTTONS.len() - 1));
                continue;
            }
            (KeyCode::Down, Some(_)) => {
                button = None;
                continue;
            }
            (KeyCode::Up, None) if picked == 0 => {
                button = Some(0);
                continue;
            }
            (KeyCode::Up, Some(_)) => continue,
            _ => key,
        };
        let mut there = None;
        match key {
            KeyCode::Esc => return Ok(None),
            KeyCode::F(2) => return Ok(Some(folder)),
            KeyCode::F(3) => naming = Some(String::new()),
            KeyCode::F(4) | KeyCode::Left => there = folder.parent().map(Path::to_owned),
            KeyCode::Enter | KeyCode::Right => match rows.get(picked) {
                Some(Row::Inner(name)) => there = Some(folder.join(name)),
                Some(Row::Make(name)) => match make(&folder, name) {
                    Ok(made) => return Ok(Some(made)),
                    Err(error) => note = Some(why(&error, texts)),
                },
                None => {}
            },
            KeyCode::Backspace if words.is_empty() => there = folder.parent().map(Path::to_owned),
            KeyCode::Backspace => {
                words.pop();
                (picked, button) = (0, None);
            }
            KeyCode::Up => picked = picked.saturating_sub(1),
            KeyCode::Down => picked += 1,
            KeyCode::Char(letter) => {
                words.push(letter);
                (picked, button) = (0, None);
            }
            _ => {}
        }
        if let Some(there) = there {
            // Going up, one stands on the folder one came from
            let came = folder
                .file_name()
                .filter(|_| folder.parent() == Some(there.as_path()));
            let came = came.map(|name| name.to_string_lossy().into_owned());
            inner = inside(&there);
            picked = inner
                .iter()
                .position(|name| Some(name) == came.as_ref())
                .unwrap_or(0);
            (folder, button) = (there, None);
            words.clear();
        }
    }
}

fn why(error: &io::Error, texts: &Texts) -> &'static str {
    match error.kind() {
        io::ErrorKind::AlreadyExists => texts.name_taken,
        io::ErrorKind::InvalidInput => texts.name_wrong,
        _ => texts.not_made,
    }
}

/// The folders in a folder by name, without the hidden ones. One that can't be read has none.
fn inside(folder: &Path) -> Vec<String> {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    let mut names: Vec<String> = entries
        .filter(|entry| entry.path().is_dir())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| !name.starts_with('.'))
        .collect();
    names.sort_by_key(|name| name.to_lowercase());

    names
}

fn rows(inner: &[String], words: &str) -> Vec<Row> {
    let name = words.trim();
    let words = name.to_lowercase();
    let found = inner
        .iter()
        .filter(|name| name.to_lowercase().contains(&words));
    let mut rows: Vec<Row> = found.cloned().map(Row::Inner).collect();
    if !name.is_empty() && !inner.iter().any(|one| one == name) {
        rows.push(Row::Make(name.to_owned()));
    }

    rows
}

/// One folder right here, never somewhere else by way of its name.
fn make(folder: &Path, name: &str) -> io::Result<PathBuf> {
    let name = name.trim();
    if name.is_empty() || name.starts_with('.') || name.contains(['/', '\\']) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let made = folder.join(name);
    fs::create_dir(&made)?;

    Ok(made)
}

fn draw(
    frame: &mut Frame,
    folder: &Path,
    rows: &[Row],
    (picked, button): (usize, Option<usize>),
    (typed, is_naming): (&str, bool),
    note: Option<&str>,
    texts: &Texts,
) {
    let [top, middle, bottom] = screen(frame, 4);
    let (sign, asking) = if is_naming {
        ("+", texts.name_new)
    } else {
        ("/", texts.find_here)
    };
    let mut head = vec![look::asking(sign, typed, asking)];
    head.extend(note.map(|note| Line::styled(format!("  {note}"), bold(HONEY))));
    frame.render_widget(Paragraph::new(head), top);
    if !is_naming {
        let names = [texts.take_this, texts.make_here, texts.one_up].map(str::to_owned);
        let mut line = vec![Span::raw("  ")];
        line.extend(look::buttons(&names, button));
        let row = Rect {
            y: top.y + 2,
            height: 1,
            ..top
        };
        frame.render_widget(Line::from(line), row);
        input::buttons(frame, row.x + 2, row.y, &names, &BUTTONS);
    }

    let width = usize::from(middle.width);
    let fit = usize::from(middle.height.saturating_sub(2)).max(1);
    let from = picked.saturating_sub(fit - 1);
    let listed = rows
        .iter()
        .enumerate()
        .skip(from)
        .take(fit)
        .map(|(at, row)| {
            let is_picked = at == picked && button.is_none() && !is_naming;
            let (text, tone) = match row {
                Row::Inner(name) => (format!("{name}/"), color(CREAM)),
                Row::Make(name) => (format!("+ {}: {name}", texts.make_here), bold(MINT)),
            };
            let mark = Span::styled(if is_picked { "▌ " } else { "  " }, color(SKIN));
            look::spread(
                vec![mark, Span::styled(text, tone)],
                Span::raw(""),
                look::inside(width),
                is_picked,
            )
        });
    let card = look::card(&shortly(folder), SKIN, "", listed.collect(), width);
    frame.render_widget(Paragraph::new(card), middle);
    input::rows(
        frame,
        middle,
        (from..rows.len()).take(fit).map(|at| Some(Input::Pick(at))),
    );

    let enter = format!(
        "Enter {}",
        if is_naming { texts.create } else { texts.press }
    );
    let (choose, up) = (
        format!("↑↓ {}", texts.choose),
        format!("← {}", texts.one_up.to_lowercase()),
    );
    let mut keys = vec![enter.as_str(), texts.back];
    if !is_naming {
        keys.splice(..0, [choose.as_str(), up.as_str()]);
    }
    input::keys(frame, bottom, &keys);
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::ErrorKind;

    use super::{Row, inside, make, rows};

    #[test]
    fn a_folder_is_made_only_where_one_stands() {
        let home = std::env::temp_dir().join(format!("okto-browse-{}", std::process::id()));
        fs::create_dir_all(home.join("Shop")).unwrap();
        fs::create_dir_all(home.join(".hidden")).unwrap();
        fs::write(home.join("file"), "").unwrap();

        assert_eq!(make(&home, " blog ").unwrap(), home.join("blog"));
        assert_eq!(inside(&home), ["blog", "Shop"]);
        assert_eq!(
            make(&home, "Shop").unwrap_err().kind(),
            ErrorKind::AlreadyExists
        );
        for name in ["", "  ", "..", "../there", "a/b"] {
            assert_eq!(
                make(&home, name).unwrap_err().kind(),
                ErrorKind::InvalidInput,
                "{name}"
            );
        }

        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_name_finds_folders_or_offers_to_make_one() {
        let inner = ["blog", "Shop"].map(str::to_owned);
        let (blog, shop) = (Row::Inner("blog".to_owned()), Row::Inner("Shop".to_owned()));

        assert_eq!(rows(&inner, ""), [blog, shop.clone()]);
        assert_eq!(
            rows(&inner, "Shop"),
            std::slice::from_ref(&shop),
            "nothing to make"
        );
        assert_eq!(rows(&inner, "sh "), [shop, Row::Make("sh".to_owned())]);
    }
}
