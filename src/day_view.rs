//! How the main screen is drawn. What is done on it is in `day_screen`.

use ratatui::Frame;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::{Constraint, Layout, Margin, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};

use crate::account::Account;
use crate::day::{self, Day};
use crate::input::{self, Input};
use crate::language::{Texts, named};
use crate::limits::Limits;
use crate::look::{self, CREAM, HONEY, MINT, SKIN, bold, color};
use crate::session::{Session, State};
use crate::window::Window;
use crate::{ANSWER, INTO_THE_WINDOW, WIDE, emblem, first_line, is_of, peek, screen, scrolled};

/// What the arrows stand on: the menu, the row that begins a new talk, or a talk.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Menu(usize),
    New,
    Talk,
    /// A project of the day.
    Project(usize),
}

/// The screens of the menu by their keys; the first one is this screen itself.
pub const MENU: [KeyCode; 4] = [
    KeyCode::Null,
    KeyCode::Char('/'),
    KeyCode::Char('c'),
    KeyCode::Char('s'),
];

/// The column the words beside the octopus begin at, a button's edge before them.
const BESIDE: u16 = 17;

pub struct Shown<'screen> {
    pub picked: usize,
    pub place: Place,
    pub action: usize,
    pub actions: &'screen [(String, KeyCode)],
    pub beat: usize,
    pub note: Option<&'screen str>,
    /// The chosen talk is looked into.
    pub is_peeking: bool,
    /// What is being written to it.
    pub words: Option<&'screen str>,
    /// Claude Code itself on the right, and whether the keys are his.
    pub window: Option<&'screen Window>,
    pub is_inside: bool,
    /// A version newer than this one.
    pub newer: Option<&'screen str>,
}

/// Lines to draw, and what a click on each of them gives.
type Rows = (Vec<Line<'static>>, Vec<Option<Input>>);

pub fn draw_day(
    frame: &mut Frame,
    day: &Day,
    shown: &Shown,
    down: &mut usize,
    limits: &[(Account, Limits)],
    texts: &'static Texts,
) {
    let [top, middle, bottom] = screen(frame, emblem::HEIGHT as u16 + 1);
    let [middle, hint] =
        Layout::vertical([Constraint::Fill(1), Constraint::Length(2)]).areas(middle);
    let heading = day.heading(shown.beat, limits, shown.newer, texts, top.width.into());
    frame.render_widget(Paragraph::new(heading), top);
    // Beside the octopus, under what he says
    let menu = Rect {
        x: top.x + BESIDE,
        y: top.y + emblem::HEIGHT as u16 - 1,
        width: top.width.saturating_sub(BESIDE),
        height: 1,
    };
    draw_menu(frame, menu, shown.place, texts);

    if frame.area().width >= WIDE {
        // The right one is read and written in, the left one only chosen from
        let columns = Layout::horizontal([Constraint::Fill(2), Constraint::Fill(3)]).spacing(1);
        let [left, right] = columns.areas(middle);
        let (lines, whose) = talks(day, shown, left.width, texts);
        let from = shown.in_sight(&whose, left.height);
        scrolled(frame, left, lines, &whose, from);
        place_buttons(frame, left, shown, &whose, from);
        draw_right(frame, right, day, shown, down, texts);
    } else {
        draw_one_column(frame, middle, day, shown, down, texts);
    }

    draw_hint(frame, hint, day, shown, texts);
    draw_keys(frame, bottom, shown.is_inside, texts);
}

impl Shown<'_> {
    fn is_on_talk(&self) -> bool {
        self.place == Place::Talk
    }

    fn project(&self) -> Option<usize> {
        if let Place::Project(at) = self.place {
            Some(at)
        } else {
            None
        }
    }

    /// The names of the buttons and their keys. Inside the window the arrows are not here.
    fn buttons(&self) -> (Vec<String>, Vec<KeyCode>) {
        let actions = if self.is_inside { &[] } else { self.actions };

        actions.iter().cloned().unzip()
    }

    /// The first line to show, so that the one the arrows stand on is seen.
    fn in_sight(&self, whose: &[Option<Input>], height: u16) -> usize {
        let on_talk = self.is_on_talk().then_some(Input::Pick(self.picked));
        let chosen = self.project().map(Input::PickOther).or(on_talk);
        let end = chosen.and_then(|chosen| whose.iter().rposition(|one| *one == Some(chosen)));

        first_line(whose.len(), height.into(), end.unwrap_or(0))
    }
}

/// The row that begins a new talk, and the list under it.
fn talks(day: &Day, shown: &Shown, width: u16, texts: &Texts) -> Rows {
    let (names, _) = shown.buttons();
    let picked = shown.is_on_talk().then_some(shown.picked);
    let (mut lines, whose) = day.sessions(
        (picked, &names, shown.action),
        shown.beat,
        texts,
        width.into(),
    );
    let is_new = shown.place == Place::New;
    let new = Span::styled(format!("+ {}", named(texts.new_session)), bold(MINT));
    let new = look::spread(
        vec![Span::raw(" "), look::mark(is_new), new],
        Span::raw(""),
        usize::from(width) - 1,
        is_new,
    );
    lines.insert(0, new);
    let mut whose = inputs(whose, Input::Pick);
    whose.insert(0, Some(Input::Key(KeyCode::Char('n'))));

    (lines, whose)
}

fn projects(day: &Day, shown: &Shown, width: u16, texts: &Texts) -> Rows {
    let (lines, whose) = day.day_card(shown.project(), texts, width.into());

    (lines, inputs(whose, Input::PickOther))
}

/// Makes the buttons of the picked talk clickable where they came to stand: under each row of them is an empty line,
/// the last one ends the talk.
fn place_buttons(
    frame: &mut Frame,
    area: Rect,
    shown: &Shown,
    whose: &[Option<Input>],
    from: usize,
) {
    let picked = Some(Input::Pick(shown.picked));
    let end = whose.iter().rposition(|one| *one == picked);
    let Some(end) = end.filter(|_| shown.is_on_talk()) else {
        return;
    };
    let (names, keys) = shown.buttons();
    let inside = look::inside(area.width.into());
    let rows = look::button_rows(&names, inside.saturating_sub(day::BEFORE_BUTTONS));
    for (above, some) in rows.into_iter().rev().enumerate() {
        let y = (end - 1 - 2 * above).checked_sub(from);
        let y = y.and_then(|y| u16::try_from(y).ok());
        if let Some(y) = y.filter(|y| *y < area.height) {
            let (names, keys) = (&names[some.clone()], &keys[some]);
            input::buttons(frame, area.x + 6, area.y + y, names, keys);
        }
    }
}

/// An open talk, a look into one, or the day.
fn draw_right(
    frame: &mut Frame,
    area: Rect,
    day: &Day,
    shown: &Shown,
    down: &mut usize,
    texts: &Texts,
) {
    let hovered = peeked(day, shown);
    let chosen = day.sessions.get(shown.picked);
    // What the mouse asks for goes first, unless one is inside
    let meant = hovered.or(chosen.filter(|_| shown.is_on_talk()));
    let window = shown
        .window
        .filter(|there| shown.is_inside || meant.is_some_and(|session| is_of(there, session)));
    if let Some(window) = window {
        return draw_window(frame, area, window, day, shown.is_inside, texts);
    }
    if let Some(session) = hovered {
        return draw_peek(frame, area, session, shown, texts);
    }

    let (lines, whose) = projects(day, shown, area.width, texts);
    if let Some(at) = shown.project() {
        // The wheel may have taken it out of sight
        let least = shown.in_sight(&whose, area.height);
        let first = whose
            .iter()
            .position(|one| *one == Some(Input::PickOther(at)));
        let most = first.unwrap_or(0).saturating_sub(1).max(least);
        *down = (*down).clamp(least, most);
    }
    *down = (*down).min(lines.len().saturating_sub(area.height.into()));
    scrolled(frame, area, lines, &whose, *down);
    input::text(area);
}

/// The day stands under the talks, and a look into one covers a half of both.
fn draw_one_column(
    frame: &mut Frame,
    area: Rect,
    day: &Day,
    shown: &Shown,
    down: &mut usize,
    texts: &Texts,
) {
    let (lines, whose) = talks(day, shown, area.width, texts);
    let (below, others) = projects(day, shown, area.width, texts);
    let lines = [lines, below].concat();
    let whose = [whose, others].concat();
    let from = shown.in_sight(&whose, area.height);
    *down = (*down).min(lines.len().saturating_sub(usize::from(area.height) + from));
    scrolled(frame, area, lines, &whose, from + *down);
    place_buttons(frame, area, shown, &whose, from + *down);

    if let Some(session) = peeked(day, shown) {
        // Over the half where the talk itself doesn't stand
        let halves = Layout::vertical([Constraint::Fill(1), Constraint::Fill(1)]);
        let [upper, lower] = halves.areas(area);
        let row = input::mouse().map_or(area.y, |mouse| mouse.y);
        let half = if row < lower.y { lower } else { upper };
        frame.render_widget(Clear, half);
        draw_peek(frame, half, session, shown, texts);
    }
}

fn draw_peek(frame: &mut Frame, area: Rect, session: &Session, shown: &Shown, texts: &Texts) {
    let (width, height) = (area.width.into(), area.height.into());
    let card = peek::card(session, texts, width, height, shown.words);
    frame.render_widget(Paragraph::new(card), area);
}

/// One line, always there: what the thing under the mouse does, or else the chosen one.
fn draw_hint(frame: &mut Frame, area: Rect, day: &Day, shown: &Shown, texts: &'static Texts) {
    let session = day.sessions.get(shown.picked);
    let is_picked = |at| shown.is_on_talk() && at == shown.picked;
    let under_mouse = match input::under_mouse() {
        Some(Input::Key(key) | Input::Press(key)) => explained(key, session, texts),
        Some(Input::Pick(at)) if !is_picked(at) => Some(texts.say_pick),
        Some(Input::PickOther(_)) => Some(texts.say_project),
        Some(Input::Pick(_) | Input::Paste) | None => None,
    };
    let chosen = || match shown.place {
        Place::Menu(at) => explained(MENU[at], None, texts),
        Place::Project(_) => Some(texts.say_project),
        Place::New => explained(KeyCode::Char('n'), None, texts),
        Place::Talk => {
            let action = shown.actions.get(shown.action);
            explained(
                action.map_or(KeyCode::Enter, |(_, key)| *key),
                session,
                texts,
            )
        }
    };
    let said = if shown.is_inside {
        Some(texts.inside_keys)
    } else {
        shown.note.or_else(|| under_mouse.or_else(chosen))
    };
    let tone = if shown.note.is_some() {
        bold(HONEY)
    } else {
        color(CREAM)
    };
    let line = Line::styled(format!("  {}", said.unwrap_or_default()), tone);
    frame.render_widget(line, area);
}

fn draw_keys(frame: &mut Frame, area: Rect, is_inside: bool, texts: &Texts) {
    if is_inside {
        let back = format!("Ctrl+Z {}", texts.back.trim_start_matches("Esc "));
        return input::keys(frame, area, &[&back]);
    }
    let keys = [
        format!("↑↓ {}", texts.choose),
        format!("←→ {}", texts.act),
        format!("Enter {}", texts.press),
        format!("Esc {}", named(texts.quit).to_lowercase()),
    ];
    input::keys(frame, area, &keys.each_ref().map(String::as_str));
}

fn draw_window(
    frame: &mut Frame,
    area: Rect,
    window: &Window,
    day: &Day,
    is_inside: bool,
    texts: &Texts,
) {
    let session = day.sessions.iter().find(|session| is_of(window, session));
    let name = session.map_or_else(|| named(texts.new_session).to_owned(), Session::project);
    let tone = if is_inside {
        MINT
    } else {
        look::project(&name)
    };
    let rows = vec![Line::default(); area.height.saturating_sub(2).into()];
    let card = look::card(&name, tone, &window.account.label, rows, area.width.into());
    frame.render_widget(Paragraph::new(card), area);
    let inner = area.inner(Margin::new(1, 1));
    window.draw(frame, inner, is_inside);
    if !is_inside {
        input::quiet_spot(inner, Input::Press(INTO_THE_WINDOW));
    }
}

/// The talk under the mouse, or the chosen one when its button says so.
fn peeked<'day>(day: &'day Day, shown: &Shown) -> Option<&'day Session> {
    let chosen = (shown.place == Place::Talk).then_some(shown.picked);
    let at = match input::under_mouse() {
        Some(Input::Pick(at)) if shown.words.is_none() => Some(at),
        _ => chosen.filter(|_| shown.is_peeking),
    };

    day.sessions.get(at?)
}

/// `Talks   Search   Cost   Settings`, this screen being the first.
fn draw_menu(frame: &mut Frame, row: Rect, place: Place, texts: &Texts) {
    let names = [
        texts.talks.to_owned(),
        texts.search.to_owned(),
        named(texts.cost),
        named(texts.settings),
    ];
    let chosen = if let Place::Menu(at) = place {
        Some(at)
    } else {
        None
    };
    let mut spans = look::buttons(&names, chosen);
    if chosen.is_none() {
        // Where one is stands out without looking pressed
        spans[0] = Span::styled(format!(" {} ", names[0]), bold(SKIN));
    }
    frame.render_widget(Line::from(spans), row);
    input::buttons(frame, row.x, row.y, &names, &MENU);
}

fn explained(
    key: KeyCode,
    session: Option<&Session>,
    texts: &'static Texts,
) -> Option<&'static str> {
    Some(match key {
        KeyCode::Null => texts.say_talks,
        KeyCode::Char('n') => texts.say_new,
        KeyCode::Char('/') => texts.say_search,
        KeyCode::Char('c') => texts.say_cost,
        KeyCode::Char('s') => texts.say_settings,
        KeyCode::Char('w') => texts.say_apart,
        KeyCode::Char('v') => texts.say_look_in,
        KeyCode::Char('y') => texts.say_copy,
        KeyCode::Char('e') => texts.say_name_talk,
        KeyCode::F(ANSWER..) => texts.say_answer,
        KeyCode::Char('m') => texts.say_write,
        KeyCode::Char('t') => texts.say_take_over,
        INTO_THE_WINDOW => texts.say_window,
        KeyCode::Char('a') => texts.say_another,
        KeyCode::Char('r') => texts.say_raise,
        KeyCode::Char('x') if session.is_some_and(|session| session.is_cut) => texts.say_drop,
        KeyCode::Char('x') => texts.say_stop,
        KeyCode::Enter => what_enter_does(session?, texts),
        _ => return None,
    })
}

fn what_enter_does(session: &Session, texts: &'static Texts) -> &'static str {
    if session.state == State::Closed {
        texts.enter_closed
    } else if session.is_background {
        texts.enter_live
    } else {
        texts.already_open
    }
}

fn inputs(whose: Vec<Option<usize>>, input: impl Fn(usize) -> Input) -> Vec<Option<Input>> {
    whose.into_iter().map(|at| at.map(&input)).collect()
}
