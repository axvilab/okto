//! Claude Code itself inside Okto: a terminal in the right half, with a talk of the background attached to it.

use std::cell::Cell;
use std::error::Error;
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use portable_pty::{Child, MasterPty, PtySize, native_pty_system};
use ratatui::Frame;
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Position, Rect, Size};
use ratatui::style::{Color, Modifier, Style};

use crate::account::Account;
use crate::{claude, input};

pub struct Window {
    pub account: Account,
    /// The beginning of the talk's id, all that is known of a new one.
    pub short: String,
    master: Box<dyn MasterPty + Send>,
    keys: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
    screen: Arc<Mutex<vt100::Parser>>,
    is_changed: Arc<AtomicBool>,
    /// Where it stood when it was drawn last.
    area: Cell<Rect>,
}

impl Window {
    pub fn open(account: &Account, short: &str) -> Result<Self, Box<dyn Error>> {
        // The true size comes with the first drawing
        let size = Size::new(80, 24);
        let pty = native_pty_system().openpty(in_cells(size))?;
        let child = pty
            .slave
            .spawn_command(claude::attaching(account, short)?)?;
        let screen = Arc::new(Mutex::new(vt100::Parser::new(
            at_least_one(size.height),
            at_least_one(size.width),
            0,
        )));
        let is_changed = Arc::new(AtomicBool::new(false));
        let mut from = pty.master.try_clone_reader()?;
        let (drawn, changed) = (Arc::clone(&screen), Arc::clone(&is_changed));
        thread::spawn(move || {
            let mut bytes = [0; 16384];
            while let Ok(count @ 1..) = from.read(&mut bytes) {
                drawn
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .process(&bytes[..count]);
                changed.store(true, Ordering::Release);
            }
            changed.store(true, Ordering::Release);
        });

        Ok(Self {
            account: account.clone(),
            short: short.to_owned(),
            keys: pty.master.take_writer()?,
            master: pty.master,
            child,
            screen,
            is_changed,
            area: Cell::new(Rect::ZERO),
        })
    }

    pub fn shows(&self, account: &str, id: &str) -> bool {
        self.account.name == account && id.starts_with(&self.short)
    }

    /// Something was drawn in it since this was asked last.
    pub fn has_changed(&self) -> bool {
        self.is_changed.swap(false, Ordering::AcqRel)
    }

    /// Claude Code has left: by itself, or because the talk was stopped.
    pub fn is_over(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }

    pub fn holds(&self, at: Position) -> bool {
        self.area.get().contains(at)
    }

    pub fn press(&mut self, key: KeyEvent) -> std::io::Result<()> {
        let is_application = self.read(|screen| screen.application_cursor());

        self.send(&written(key, is_application))
    }

    /// What Claude Code asks with a list of answers, just as it stands on its screen.
    pub fn question(&self) -> Option<Question> {
        self.read(|screen| {
            let (_, width) = screen.size();
            Question::read(&screen.rows(0, width.get()).collect::<Vec<_>>())
        })
    }

    /// Gives an answer by its number. False when the screen asks something else by now: then nothing is pressed.
    pub fn answer(&mut self, question: &Question, at: usize) -> std::io::Result<bool> {
        if self.question().as_ref() != Some(question) {
            return Ok(false);
        }
        let Some(number) = char::from_digit(u32::try_from(at + 1).unwrap_or(0), 10) else {
            return Ok(false);
        };
        self.send(number.to_string().as_bytes())?;

        Ok(true)
    }

    pub fn paste(&mut self, text: &str) -> std::io::Result<()> {
        // What closes the pasted text must not come from the text itself
        let text = text.replace('\u{1b}', "");
        if self.read(|screen| screen.bracketed_paste()) {
            self.send(format!("\u{1b}[200~{text}\u{1b}[201~").as_bytes())
        } else {
            self.send(text.as_bytes())
        }
    }

    pub fn mouse(&mut self, mouse: MouseEvent) -> std::io::Result<()> {
        if self.read(|screen| screen.mouse_protocol_mode()) == vt100::MouseProtocolMode::None {
            return Ok(());
        }
        let area = self.area.get();
        let Some(told) = told(mouse, area) else {
            return Ok(());
        };

        self.send(told.as_bytes())
    }

    /// Claude Code shows it by its cursor, and knows then whether anybody looks.
    pub fn focus(&mut self, is_inside: bool) -> std::io::Result<()> {
        self.send(if is_inside { b"\x1b[I" } else { b"\x1b[O" })
    }

    pub fn draw(&self, frame: &mut Frame, area: Rect, is_inside: bool) {
        if area.is_empty() {
            return;
        }
        if self.area.replace(area).as_size() != area.as_size() {
            let mut screen = self.screen.lock().unwrap_or_else(PoisonError::into_inner);
            screen
                .screen_mut()
                .set_size(at_least_one(area.height), at_least_one(area.width));
            // It is drawn as it was, should the new size not come through
            let _ = self.master.resize(in_cells(area.as_size()));
        }
        self.read(|screen| {
            for at in area.positions() {
                let Some(cell) = screen.cell(at.y - area.y, at.x - area.x) else {
                    continue;
                };
                if cell.is_wide_continuation() {
                    continue;
                }
                let text = if cell.has_contents() {
                    cell.contents()
                } else {
                    " "
                };
                frame.buffer_mut()[at]
                    .set_symbol(text)
                    .set_style(look(cell));
            }
            if is_inside && !screen.hide_cursor() {
                let (row, column) = screen.cursor_position();
                let at = Position::new(area.x + column, area.y + row);
                if area.contains(at) {
                    frame.set_cursor_position(at);
                }
            }
        });
    }

    fn read<Told>(&self, tell: impl FnOnce(&vt100::Screen) -> Told) -> Told {
        tell(
            self.screen
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .screen(),
        )
    }

    fn send(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.keys.write_all(bytes)?;
        self.keys.flush()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    /// All that stands over the answers on the screen: the command, the file, what it is for.
    about: Vec<String>,
    /// In their order, from the first.
    pub answers: Vec<String>,
}

impl Question {
    /// The last list on the screen that begins with a chosen `❯` row and counts from one.
    fn read(rows: &[String]) -> Option<Self> {
        let numbered = |row: &str| {
            let row = row.trim_start().trim_start_matches('❯').trim_start();
            let (number, text) = row.split_once(". ")?;
            Some((number.parse::<usize>().ok()?, text.trim().to_owned()))
        };
        let first = rows
            .iter()
            .rposition(|row| numbered(row).is_some_and(|(number, _)| number == 1))?;
        let mut answers: Vec<String> = Vec::new();
        let mut is_chosen = false;
        for row in &rows[first..] {
            match numbered(row) {
                Some((number, text)) if number == answers.len() + 1 => answers.push(text),
                Some(_) => break,
                // An answer that didn't fit goes on under its own words
                None if row.starts_with("     ") && !row.trim().is_empty() => {
                    if let Some(answer) = answers.last_mut() {
                        *answer += " ";
                        *answer += row.trim();
                    }
                }
                None => break,
            }
            is_chosen |= row.trim_start().starts_with('❯');
        }
        // Over the line above the question the talk itself may still move
        let line = rows[..first]
            .iter()
            .rposition(|row| row.starts_with("────────"));
        let about = rows[line.unwrap_or(0)..first]
            .iter()
            .map(|row| row.trim_end().to_owned())
            .collect();

        (is_chosen && (2..=9).contains(&answers.len())).then_some(Self { about, answers })
    }
}

/// Only the window onto the talk ends; the talk goes on in the background.
impl Drop for Window {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn at_least_one(cells: u16) -> NonZeroU16 {
    NonZeroU16::new(cells).unwrap_or(NonZeroU16::MIN)
}

fn in_cells(size: Size) -> PtySize {
    PtySize {
        rows: size.height,
        cols: size.width,
        pixel_width: 0,
        pixel_height: 0,
    }
}

fn look(cell: &vt100::Cell) -> Style {
    let color = |color| match color {
        vt100::Color::Default => Color::Reset,
        vt100::Color::Idx(at) => Color::Indexed(at),
        vt100::Color::Rgb(red, green, blue) => Color::Rgb(red, green, blue),
    };
    let marks = [
        (cell.bold(), Modifier::BOLD),
        (cell.dim(), Modifier::DIM),
        (cell.italic(), Modifier::ITALIC),
        (cell.underline(), Modifier::UNDERLINED),
        (cell.inverse(), Modifier::REVERSED),
    ];
    let marks = marks
        .into_iter()
        .filter(|(is_on, _)| *is_on)
        .map(|(_, mark)| mark)
        .collect();

    Style::reset()
        .fg(color(cell.fgcolor()))
        .bg(color(cell.bgcolor()))
        .add_modifier(marks)
}

/// A key as a terminal writes it.
fn written(key: KeyEvent, is_application: bool) -> Vec<u8> {
    let has = |modifier| key.modifiers.contains(modifier);
    let mut bytes = Vec::new();
    if let KeyCode::Char(letter) = key.code {
        let letter = if has(KeyModifiers::CONTROL) {
            input::latin(letter)
        } else {
            letter
        };
        if has(KeyModifiers::ALT) {
            bytes.push(0x1b);
        }
        match letter {
            'a'..='z' | 'A'..='Z' | '[' | ']' | '\\' if has(KeyModifiers::CONTROL) => {
                bytes.push(letter as u8 & 0x1f)
            }
            ' ' | '@' if has(KeyModifiers::CONTROL) => bytes.push(0),
            '_' | '-' | '/' if has(KeyModifiers::CONTROL) => bytes.push(0x1f),
            // From a terminal that tells less these come under the names of digits: Ctrl+_ is Ctrl+7
            '4'..='7' if has(KeyModifiers::CONTROL) => bytes.push(letter as u8 - b'4' + 0x1c),
            _ => bytes.extend(letter.encode_utf8(&mut [0; 4]).as_bytes()),
        }
        return bytes;
    }

    // 2 is Shift, 3 Alt, 5 Ctrl, and their sums
    let with = 1
        + u8::from(has(KeyModifiers::SHIFT))
        + 2 * u8::from(has(KeyModifiers::ALT))
        + 4 * u8::from(has(KeyModifiers::CONTROL));
    let letter = |letter: char| match (with, is_application) {
        (1, true) => format!("\x1bO{letter}"),
        (1, false) => format!("\x1b[{letter}"),
        _ => format!("\x1b[1;{with}{letter}"),
    };
    let number = |number: u8| {
        if with == 1 {
            format!("\x1b[{number}~")
        } else {
            format!("\x1b[{number};{with}~")
        }
    };
    let alt = if has(KeyModifiers::ALT) { "\x1b" } else { "" };

    match key.code {
        // Claude Code takes it for a new line, and Shift+Enter alone says nothing in a plain terminal
        KeyCode::Enter if has(KeyModifiers::SHIFT) => "\x1b\r".to_owned(),
        KeyCode::Enter => format!("{alt}\r"),
        KeyCode::Backspace if has(KeyModifiers::CONTROL) => format!("{alt}\x08"),
        KeyCode::Backspace => format!("{alt}\x7f"),
        KeyCode::Tab => "\t".to_owned(),
        KeyCode::BackTab => "\x1b[Z".to_owned(),
        KeyCode::Esc => "\x1b".to_owned(),
        KeyCode::Up => letter('A'),
        KeyCode::Down => letter('B'),
        KeyCode::Right => letter('C'),
        KeyCode::Left => letter('D'),
        KeyCode::Home => letter('H'),
        KeyCode::End => letter('F'),
        KeyCode::Insert => number(2),
        KeyCode::Delete => number(3),
        KeyCode::PageUp => number(5),
        KeyCode::PageDown => number(6),
        KeyCode::F(at @ 1..=4) => format!("\x1bO{}", ['P', 'Q', 'R', 'S'][usize::from(at) - 1]),
        KeyCode::F(at @ 5..=12) => number([15, 17, 18, 19, 20, 21, 23, 24][usize::from(at) - 5]),
        _ => String::new(),
    }
    .into_bytes()
}

/// The mouse as a terminal tells of it, counted from the corner of the window.
fn told(mouse: MouseEvent, area: Rect) -> Option<String> {
    let button = |button| match button {
        MouseButton::Left => 0,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
    };
    let (code, end) = match mouse.kind {
        MouseEventKind::Down(which) => (button(which), 'M'),
        MouseEventKind::Up(which) => (button(which), 'm'),
        MouseEventKind::Drag(which) => (button(which) + 32, 'M'),
        MouseEventKind::Moved => (35, 'M'),
        MouseEventKind::ScrollUp => (64, 'M'),
        MouseEventKind::ScrollDown => (65, 'M'),
        _ => return None,
    };
    let (x, y) = (
        mouse.column.checked_sub(area.x)? + 1,
        mouse.row.checked_sub(area.y)? + 1,
    );

    Some(format!(
        "\x1b[<{code};{};{}{end}",
        x.min(area.width),
        y.min(area.height)
    ))
}

#[cfg(test)]
mod tests {
    use ratatui::crossterm::event::{
        KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    };
    use ratatui::layout::Rect;

    use super::{Question, told, written};

    #[test]
    fn keys_are_written_as_a_terminal_writes_them() {
        let key = |code, modifiers| {
            String::from_utf8(written(KeyEvent::new(code, modifiers), false)).unwrap()
        };
        let (none, shift, alt, control) = (
            KeyModifiers::NONE,
            KeyModifiers::SHIFT,
            KeyModifiers::ALT,
            KeyModifiers::CONTROL,
        );

        assert_eq!(key(KeyCode::Char('ї'), none), "ї");
        assert_eq!(key(KeyCode::Char('c'), control), "\x03");
        assert_eq!(key(KeyCode::Char('7'), control), "\x1f", "Ctrl+_");
        assert_eq!(key(KeyCode::Char('p'), alt), "\x1bp");
        assert_eq!(key(KeyCode::Enter, none), "\r");
        assert_eq!(key(KeyCode::Enter, alt), "\x1b\r", "a new line");
        assert_eq!(key(KeyCode::Enter, shift), "\x1b\r", "a new line too");
        assert_eq!(
            key(KeyCode::Char('с'), control),
            "\x03",
            "Ctrl+C on a Ukrainian keyboard"
        );
        assert_eq!(key(KeyCode::Char('_'), control), "\x1f");
        assert_eq!(key(KeyCode::BackTab, shift), "\x1b[Z");
        assert_eq!(key(KeyCode::Up, none), "\x1b[A");
        assert_eq!(key(KeyCode::Left, control), "\x1b[1;5D");
        assert_eq!(key(KeyCode::Delete, none), "\x1b[3~");
        assert_eq!(written(KeyEvent::new(KeyCode::Up, none), true), b"\x1bOA");
    }

    #[test]
    fn the_answers_are_read_as_they_stand() {
        let screen = |text: &str| text.lines().map(str::to_owned).collect::<Vec<_>>();
        let asked = Question::read(&screen(
            " Bash command\n mkdir photos\n Do you want to proceed?\n ❯ 1. Yes\n   2. Yes, and always allow access to /work/shop from this\n      project\n   3. No\n tab to amend · esc to cancel",
        ))
        .unwrap();

        assert_eq!(
            asked.answers,
            [
                "Yes",
                "Yes, and always allow access to /work/shop from this project",
                "No"
            ]
        );
        assert_eq!(asked.about[1], " mkdir photos");
        let other = Question::read(&screen(" rm -r photos\n ❯ 1. Yes\n   2. No")).unwrap();
        assert_ne!(asked, other);
        assert!(
            Question::read(&screen("● Three steps:\n  1. Build\n  2. Test\n❯ ")).is_none(),
            "a list in an answer"
        );
    }

    #[test]
    fn the_mouse_is_counted_from_the_corner_of_the_window() {
        let mouse = |kind, column, row| MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        };
        let area = Rect::new(60, 10, 80, 20);

        assert_eq!(
            told(mouse(MouseEventKind::Down(MouseButton::Left), 60, 10), area).unwrap(),
            "\x1b[<0;1;1M"
        );
        assert_eq!(
            told(mouse(MouseEventKind::Up(MouseButton::Left), 65, 12), area).unwrap(),
            "\x1b[<0;6;3m"
        );
        assert_eq!(
            told(mouse(MouseEventKind::ScrollDown, 70, 15), area).unwrap(),
            "\x1b[<65;11;6M"
        );
        assert!(told(mouse(MouseEventKind::Moved, 5, 15), area).is_none());
    }
}
