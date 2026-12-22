//! Keys and the mouse. What can be clicked is told while the screen is drawn, and a click gives the same as its key.

use std::cell::{Cell, RefCell};
use std::io;
use std::time::Duration;

use ratatui::crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event, KeyCode, KeyboardEnhancementFlags, MouseButton, MouseEventKind,
    PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{Clear, ClearType};
use ratatui::layout::{Position, Rect};
use ratatui::style::Color;
use ratatui::{DefaultTerminal, Frame};

use crate::look;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    Key(KeyCode),
    /// A button clicked: it does what its key does, whichever button the arrows stand on.
    Press(KeyCode),
    /// A text came from the clipboard whole: `pasted` gives it.
    Paste,
    /// A row of the list.
    Pick(usize),
    /// A row of the other list, when there are two.
    PickOther(usize),
}

/// Nothing as wide as this is a button.
const WHOLE_ROW: u16 = 40;
const OVER_A_KEY: Color = Color::Rgb(142, 126, 214);
const OVER_A_ROW: Color = Color::Rgb(50, 45, 78);

thread_local! {
    static SPOTS: RefCell<Vec<(Rect, Input)>> = const { RefCell::new(Vec::new()) };
    /// Where the wheel scrolls a text instead of moving the arrows.
    static TEXT: Cell<Rect> = const { Cell::new(Rect::ZERO) };
    static MOUSE: Cell<Option<Position>> = const { Cell::new(None) };
    static PASTED: RefCell<String> = const { RefCell::new(String::new()) };
}

pub fn open_screen() -> io::Result<DefaultTerminal> {
    let terminal = ratatui::init();
    execute!(io::stdout(), EnableMouseCapture, Clear(ClearType::All))?;

    Ok(terminal)
}

pub fn close_screen() {
    // The terminal is given back even when it takes no more commands
    let _ = execute!(
        io::stdout(),
        DisableMouseCapture,
        DisableBracketedPaste,
        PopKeyboardEnhancementFlags
    );
    ratatui::restore();
}

/// While a message is written a pasted text comes whole. Otherwise a new line in it would be Enter, and send the half.
pub fn paste_whole(is_whole: bool) -> io::Result<()> {
    if is_whole {
        execute!(io::stdout(), EnableBracketedPaste)
    } else {
        execute!(io::stdout(), DisableBracketedPaste)
    }
}

/// While the keys are Claude Code's the terminal tells Shift+Enter from Enter. One that can't lets it pass.
pub fn tell_keys_apart(is_wanted: bool) -> io::Result<()> {
    if is_wanted {
        execute!(
            io::stdout(),
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        )
    } else {
        execute!(io::stdout(), PopKeyboardEnhancementFlags)
    }
}

pub fn pasted() -> String {
    PASTED.take()
}

/// Before a screen is drawn: nothing on it can be clicked yet.
pub fn forget_spots() {
    SPOTS.with_borrow_mut(Vec::clear);
    TEXT.set(Rect::ZERO);
}

/// A place drawn just now that gives `input` when clicked; it lights up under the mouse.
pub fn spot(frame: &mut Frame, area: Rect, input: Input) {
    let area = area.intersection(frame.area());
    if MOUSE.get().is_some_and(|mouse| area.contains(mouse)) {
        let is_button = matches!(input, Input::Key(_) | Input::Press(_))
            && area.height == 1
            && area.width < WHOLE_ROW;
        let light = if is_button { OVER_A_KEY } else { OVER_A_ROW };
        for at in area.positions() {
            let cell = &mut frame.buffer_mut()[at];
            // Buttons on a row keep their own colour while the row lights up
            if is_button || !look::is_button(cell.bg) {
                cell.set_bg(light);
            }
        }
    }
    SPOTS.with_borrow_mut(|spots| spots.push((area, input)));
}

/// Rows inside a card, one under another, from its first.
pub fn rows(frame: &mut Frame, card: Rect, inputs: impl Iterator<Item = Option<Input>>) {
    for (y, input) in (card.y + 1..card.bottom()).zip(inputs) {
        if let Some(input) = input {
            spot(
                frame,
                Rect::new(card.x + 1, y, card.width.saturating_sub(2), 1),
                input,
            );
        }
    }
}

pub fn text(area: Rect) {
    TEXT.set(area);
}

/// Buttons drawn just now, beginning at `x`: each gives what its key does.
pub fn buttons(frame: &mut Frame, mut x: u16, y: u16, names: &[String], keys: &[KeyCode]) {
    for (name, key) in names.iter().zip(keys) {
        let wide = width(name) + 2;
        spot(frame, Rect::new(x, y, wide, 1), Input::Press(*key));
        x += wide + 2;
    }
}

pub fn mouse() -> Option<Position> {
    MOUSE.get()
}

/// The letter of the same key on a Latin keyboard: a shortcut goes with the key, whatever language one types in. Those
/// who write in Latin letters press the letter itself, wherever their keyboard has it.
pub fn latin(letter: char) -> char {
    const KEYBOARDS: [(&str, &str); 6] = [
        (
            "йцукенгшщзхїфівапролджєячсмитьбю",
            "qwertyuiop[]asdfghjkl;'zxcvbnm,.",
        ),
        ("ыэъ", "s']"),
        ("ςερτυθιοπασδφγηξκλζχψωβνμ", "wertyuiopasdfghjklzxcvbnm"),
        ("קראטוןםפשדגכעיחלךזסבהנמצ", "ertyuiopasdfghjklzxcvbnm"),
        ("ضصثقفغعهخحشسيبلاتنمئءؤرىة", "qwertyuiopasdfghjklzxcvnm"),
        (
            "ㅂㅈㄷㄱㅅㅛㅕㅑㅐㅔㅁㄴㅇㄹㅎㅗㅓㅏㅣㅋㅌㅊㅍㅠㅜㅡ",
            "qwertyuiopasdfghjklzxcvbnm",
        ),
    ];

    let lower = letter.to_lowercase().next().unwrap_or(letter);
    let mut keys = KEYBOARDS
        .iter()
        .flat_map(|(here, latin)| here.chars().zip(latin.chars()));

    keys.find(|(here, _)| *here == lower)
        .map_or(letter, |(_, latin)| latin)
}

/// What the mouse stands on now.
pub fn under_mouse() -> Option<Input> {
    MOUSE.get().and_then(clicked)
}

/// The keys at the foot of a screen, each of them a button.
pub fn keys(frame: &mut Frame, area: Rect, keys: &[&str]) {
    frame.render_widget(look::keys(keys), area);
    let mut x = area.x + 1;
    for key in keys {
        let (name, does) = key.split_once(' ').unwrap_or((key, ""));
        let button = width(name) + 2;
        if let Some(code) = code(name) {
            spot(frame, Rect::new(x, area.y, button, 1), Input::Key(code));
            // What it does can be clicked too, only the key lights up
            let does = Rect::new(x + button, area.y, width(does) + 1, 1).intersection(area);
            SPOTS.with_borrow_mut(|spots| spots.push((does, Input::Key(code))));
        }
        x += button + width(does) + 4;
    }
}

fn width(text: &str) -> u16 {
    u16::try_from(look::wide(text)).unwrap_or(u16::MAX / 4)
}

fn code(name: &str) -> Option<KeyCode> {
    let mut letters = name.chars();
    match (name, letters.next(), letters.next()) {
        ("Enter", ..) => Some(KeyCode::Enter),
        ("Esc", ..) => Some(KeyCode::Esc),
        ("Tab", ..) => Some(KeyCode::Tab),
        (_, Some(letter), None) => Some(KeyCode::Char(letter.to_ascii_lowercase())),
        _ => None,
    }
}

/// What happened with the terminal, as it is: for a window that takes the keys and the mouse itself.
pub fn event(wait: Duration) -> io::Result<Option<Event>> {
    if !event::poll(wait)? {
        return Ok(None);
    }
    let event = event::read()?;
    if let Event::Mouse(mouse) = event {
        MOUSE.set(Some(Position::new(mouse.column, mouse.row)));
    }

    Ok(Some(event))
}

/// What a click at a place gives.
pub fn click(at: Position) -> Option<Input> {
    clicked(at)
}

/// A place that gives `input` when clicked and doesn't light up: what is drawn there has colours of its own.
pub fn quiet_spot(area: Rect, input: Input) {
    SPOTS.with_borrow_mut(|spots| spots.push((area, input)));
}

/// None when nothing was pressed in time, or only the mouse moved: then the screen is worth drawing again.
pub fn next(wait: Duration) -> io::Result<Option<Input>> {
    if !event::poll(wait)? {
        return Ok(None);
    }
    loop {
        match event::read()? {
            Event::Key(key) if key.is_press() => {
                // Who takes to the keys has left the mouse lying: what it lies on says nothing
                MOUSE.set(None);
                return Ok(Some(Input::Key(key.code)));
            }
            Event::Paste(text) => {
                PASTED.set(text);
                return Ok(Some(Input::Paste));
            }
            Event::Mouse(mouse) => {
                let at = Position::new(mouse.column, mouse.row);
                MOUSE.set(Some(at));
                let is_text = TEXT.get().contains(at);
                match mouse.kind {
                    MouseEventKind::Down(MouseButton::Left) => return Ok(clicked(at)),
                    MouseEventKind::ScrollUp if is_text => {
                        return Ok(Some(Input::Key(KeyCode::PageUp)));
                    }
                    MouseEventKind::ScrollDown if is_text => {
                        return Ok(Some(Input::Key(KeyCode::PageDown)));
                    }
                    MouseEventKind::ScrollUp => return Ok(Some(Input::Key(KeyCode::Up))),
                    MouseEventKind::ScrollDown => return Ok(Some(Input::Key(KeyCode::Down))),
                    _ => {}
                }
            }
            _ => {}
        }
        // A moving mouse says much: the screen is drawn once it has said all
        if !event::poll(Duration::ZERO)? {
            return Ok(None);
        }
    }
}

fn clicked(at: Position) -> Option<Input> {
    SPOTS.with_borrow(|spots| {
        // A button on a row is smaller than the row
        let under = spots.iter().filter(|(area, _)| area.contains(at));
        under
            .min_by_key(|(area, _)| area.area())
            .map(|(_, input)| *input)
    })
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::KeyCode;
    use ratatui::layout::{Position, Rect};

    use super::{Input, clicked, forget_spots, keys, latin, rows};

    #[test]
    fn a_key_is_the_same_on_every_keyboard() {
        assert_eq!(
            ['с', 'ψ', 'ב', 'ؤ', 'ㅊ', 'c', 'ß'].map(latin),
            ['c', 'c', 'c', 'c', 'c', 'c', 'ß']
        );
        assert_eq!(
            ['Я', 'ζ', 'ز'].map(latin),
            ['z', 'z', 'ز'],
            "one it doesn't know stays as it is"
        );
    }

    #[test]
    fn a_click_is_what_stands_under_it() {
        let mut terminal = Terminal::new(TestBackend::new(60, 6)).unwrap();
        terminal
            .draw(|frame| {
                forget_spots();
                let listed = [Some(Input::Pick(0)), None, Some(Input::Pick(1))];
                rows(frame, Rect::new(0, 0, 60, 5), listed.into_iter());
                keys(
                    frame,
                    Rect::new(0, 5, 60, 1),
                    &["↑↓ ", "Enter відкрити", "N нова сесія"],
                );
            })
            .unwrap();
        let screen: String = (0..60)
            .map(|x| terminal.backend().buffer()[(x, 5)].symbol().to_owned())
            .collect();
        let at = |text: &str| {
            let before = screen.split_once(text).unwrap().0.chars().count();
            clicked(Position::new(u16::try_from(before).unwrap(), 5))
        };

        assert_eq!(at("Enter"), Some(Input::Key(KeyCode::Enter)));
        assert_eq!(at("відкрити"), Some(Input::Key(KeyCode::Enter)));
        assert_eq!(at("N"), Some(Input::Key(KeyCode::Char('n'))));
        assert_eq!(at("сесія"), Some(Input::Key(KeyCode::Char('n'))));
        assert_eq!(at("↑↓"), None);
        assert_eq!(clicked(Position::new(5, 1)), Some(Input::Pick(0)));
        assert_eq!(clicked(Position::new(5, 2)), None);
        assert_eq!(clicked(Position::new(5, 3)), Some(Input::Pick(1)));
        assert_eq!(clicked(Position::new(0, 1)), None, "the edge of the card");
    }
}
