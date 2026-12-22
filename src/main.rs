mod account;
mod alive;
mod browse;
mod carry;
mod claude;
mod clipboard;
mod configure;
mod confirm;
mod copying;
mod cost;
mod day;
mod emblem;
mod input;
mod keeping;
mod language;
mod limits;
mod look;
mod meaning;
mod memory;
mod peek;
mod recall;
mod renew;
mod session;
mod settings;
mod sharing;
mod spending;
mod start;
mod status;
mod time;
mod whose;
mod window;
mod work;
mod write;

use crate::session::can_enter;
use std::collections::HashMap;
use std::error::Error;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{Event, KeyCode, KeyModifiers, MouseButton, MouseEventKind};
use ratatui::layout::{Constraint, Layout, Margin, Position, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use ratatui::{DefaultTerminal, Frame};

use account::Account;
use day::{Day, Known};
use input::Input;
use language::{Texts, named};
use limits::{Limits, Watch};
use look::{CREAM, DUST, HONEY, MINT, SKIN, bold, color};
use meaning::Model;
use memory::Memory;
use session::{Session, State};
use settings::Settings;
use spending::Worked;
use window::{Question, Window};

const REFRESH: Duration = Duration::from_secs(3);
/// How often the screen is drawn: often enough for Okto to blink.
const BEAT: Duration = Duration::from_millis(120);
/// How many beats pass at once while nothing turns.
const CALM: usize = 3;
/// Lines the day goes by at once.
const PAGE: usize = 3;
/// How long a still screen waits before it looks again.
const WAIT: Duration = Duration::from_secs(1);

fn main() -> ExitCode {
    match run_okto() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("okto: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run_okto() -> Result<(), Box<dyn Error>> {
    // Under the name `claude`, or as `okto claude`, it only picks the account and steps aside
    let mut typed = std::env::args_os();
    let is_claude = typed
        .next()
        .is_some_and(|name| Path::new(&name).ends_with("claude"));
    if is_claude {
        return Err(claude::become_claude(typed.collect()).into());
    }
    if typed.next().is_some_and(|first| first == "claude") {
        return Err(claude::become_claude(typed.collect()).into());
    }

    let mut arguments = std::env::args().skip(1);
    let first = arguments.next();
    // These work before Claude Code ever ran here
    if matches!(first.as_deref(), Some("help" | "--help" | "-h")) {
        println!("okto            the day: what waits, what works, what is done");
        println!(
            "okto new        Claude Code in this folder, on the account you pick (or: okto n)"
        );
        println!(
            "okto claude     Claude Code in this folder, on the account the folder belongs to"
        );
        println!("okto recall     look through the talks, or: okto recall <words> (or: okto r)");
        println!("okto update     take the newest version; the talks go on");
        return Ok(());
    }
    if first.as_deref() == Some("update") {
        return renew::update();
    }
    if matches!(first.as_deref(), Some("--version" | "-V")) {
        println!("okto {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let mut accounts = account::all(&PathBuf::from(std::env::var("HOME")?))?;
    let mut settings = Settings::read(&Settings::path())?;
    settings.name(&mut accounts);
    if accounts.is_empty() {
        return Err("Claude Code hasn't run here yet. Start `claude` once, then come back".into());
    }

    if matches!(first.as_deref(), Some("recall" | "r")) {
        let words = arguments.collect::<Vec<_>>().join(" ");
        if io::stdout().is_terminal() {
            let mut terminal = input::open_screen()?;
            let result = remember(
                &mut terminal,
                &accounts,
                words,
                Texts::of(settings.language.as_deref()),
            );
            input::close_screen();
            // There is no list here for it to stand beside
            if let Opened::Here(account, short) = result? {
                claude::attach(&account, &short)?;
            }
            return Ok(());
        }
        return match answer(&accounts, &words, Texts::of(settings.language.as_deref())) {
            // `okto recall … | head` has read all it wanted
            Err(error) if is_closed(error.as_ref()) => Ok(()),
            result => result,
        };
    }
    if matches!(first.as_deref(), Some("new" | "n")) {
        let mut terminal = input::open_screen()?;
        let chosen = start_here(&mut terminal, &accounts, &settings);
        input::close_screen();
        if let Some((account, folder)) = chosen? {
            whose::keep(&folder, &account, &mut settings)?;
            claude::start(&account, &folder)?;
        }
        return Ok(());
    }
    if first.as_deref() == Some("statusline") {
        let mut lines = vec![status::line(&accounts)?];
        if arguments.next().as_deref() == Some("back") {
            lines.push(Line::styled(status::WAY_BACK, color(SKIN)));
        }
        return Ok(print_as(&lines, true)?);
    }
    // In a window of its own: `okto enter <account> <id>`
    if first.as_deref() == Some("enter") {
        let (account, id) = (
            arguments.next().unwrap_or_default(),
            arguments.next().unwrap_or_default(),
        );
        let account = accounts.iter().find(|known| known.name == account);
        let session = account
            .map(|account| session::one(account, &id))
            .transpose()?
            .flatten();
        return Ok(claude::enter(&session.ok_or("there is no such talk")?)?);
    }
    if let Some(unknown) = first.as_deref().filter(|first| !first.starts_with("--")) {
        return Err(format!("there is no `okto {unknown}`; see `okto help`").into());
    }
    if first.as_deref() == Some("--text") {
        let texts = Texts::of(settings.language.as_deref());
        let day = Day::read_whole(&accounts, &mut Known::default())?;
        for line in [
            day.heading(0, &[], None, texts, 90),
            day.sessions((None, &[], 0), 0, texts, 90).0,
            day.day_card(None, texts, 90).0,
        ]
        .concat()
        {
            println!("{line}");
        }
        return Ok(());
    }

    let mut terminal = input::open_screen()?;
    let result = show(&mut terminal, accounts, settings);
    input::close_screen();
    result
}

/// `okto new`: the folder is the one the terminal is in, the account is picked.
fn start_here(
    terminal: &mut DefaultTerminal,
    accounts: &[Account],
    settings: &Settings,
) -> Result<Option<(Account, PathBuf)>, Box<dyn Error>> {
    let known = Watch::start(limits::path(&Memory::path("personal")), accounts).known;
    let limits: Vec<_> = accounts
        .iter()
        .filter_map(|account| Some((account.clone(), known.get(&account.name)?.clone())))
        .collect();
    let here = std::env::current_dir()?.to_string_lossy().into_owned();
    let rules = settings.rules.as_deref().unwrap_or_default();

    start::choose(
        terminal,
        accounts,
        rules,
        &limits,
        here,
        Texts::of(settings.language.as_deref()),
    )
}

fn is_closed(error: &(dyn Error + 'static)) -> bool {
    error
        .downcast_ref::<io::Error>()
        .is_some_and(|error| error.kind() == io::ErrorKind::BrokenPipe)
}

/// How many answers `okto recall` gives, and how many rows each may take.
const ANSWERS: u32 = 6;
const ROWS: usize = 3;

/// `okto recall why no reddit`
fn answer(accounts: &[Account], words: &str, texts: &Texts) -> Result<(), Box<dyn Error>> {
    let mut memory = Memory::open(&Memory::path("personal"))?;
    memory.learn(accounts)?;
    let found = match Model::folder().filter(|_| !words.trim().is_empty()) {
        Some(folder) => {
            memory.recall_near(words, &Model::load(&folder)?.question(words)?, ANSWERS)?
        }
        None => memory.recall(words, ANSWERS)?,
    };
    let width = ratatui::crossterm::terminal::size()
        .map_or(90, |(width, _)| usize::from(width).min(100))
        - 4;
    let mut lines = vec![Line::default()];

    if found.is_empty() {
        lines.push(Line::styled(
            format!("  {}", texts.not_remembered),
            color(DUST),
        ));
    }
    for found in found {
        lines.push(Line::from(vec![
            Span::styled(
                format!("  {}", time::human(found.at, jiff::Timestamp::now(), texts)),
                color(DUST),
            ),
            Span::styled(
                format!("  {}", found.project),
                color(look::project(&found.project)),
            ),
        ]));
        if let Some(asked) = &found.asked {
            let asked = asked.lines().next().unwrap_or_default();
            lines.push(Line::styled(
                format!("  › {}", look::fit(asked, width - 2)),
                color(SKIN),
            ));
        }
        for row in look::wrap(&found.gist(), width - 2).into_iter().take(ROWS) {
            let mut spans = vec![Span::raw("    ")];
            spans.extend(row.into_iter().map(|piece| {
                Span::styled(
                    piece.text,
                    if piece.is_found {
                        bold(HONEY)
                    } else {
                        color(CREAM)
                    },
                )
            }));
            lines.push(Line::from(spans));
        }
        lines.push(Line::default());
    }
    print(&lines)?;

    Ok(())
}

fn print_as(lines: &[Line], is_seen: bool) -> io::Result<()> {
    use ratatui::backend::IntoCrossterm;
    use ratatui::crossterm::style::StyledContent;

    let mut out = io::stdout().lock();
    for line in lines {
        for span in &line.spans {
            if is_seen {
                let style = line.style.patch(span.style).into_crossterm();
                write!(out, "{}", StyledContent::new(style, &span.content))?;
            } else {
                write!(out, "{}", span.content)?;
            }
        }
        writeln!(out)?;
    }

    Ok(())
}

/// Coloured for a person, plain for a file or another program.
fn print(lines: &[Line]) -> io::Result<()> {
    print_as(lines, io::stdout().is_terminal())
}

fn show(
    terminal: &mut DefaultTerminal,
    mut accounts: Vec<Account>,
    mut settings: Settings,
) -> Result<(), Box<dyn Error>> {
    meaning::learn_beside(accounts.clone());
    // The screen comes at once, the time of the day right after it
    let known = Arc::new(Mutex::new(Known::default()));
    let mut day = Day::read(
        &accounts,
        &mut known.lock().unwrap_or_else(PoisonError::into_inner),
    )?;
    settings.title(&mut day.sessions);
    let mut limits = Watch::start(limits::path(&Memory::path("personal")), &accounts);
    let mut read_at = Instant::now() - REFRESH;
    let mut newer = None;
    let mut reading: Option<Receiver<Option<Day>>> = None;
    let mut picked = 0_usize;
    let mut place = Place::Talk;
    let mut action = 0_usize;
    let mut note: Option<String> = None;
    let mut is_peeking = false;
    let mut words: Option<String> = None;
    let mut sending: Option<Sending> = None;
    let mut window: Option<Window> = None;
    let mut is_inside = false;
    // The talk whose question was brought to the right, so that it is tried once
    let mut asked_by: Option<String> = None;
    let mut down = 0_usize;
    let started = Instant::now();
    let mut beat = 0;

    loop {
        let texts = Texts::of(settings.language.as_deref());
        limits.look();
        let spent: Vec<_> = accounts
            .iter()
            .filter_map(|account| Some((account.clone(), limits.known.get(&account.name)?.clone())))
            .collect();
        if let Place::Project(at) = place {
            place = day
                .worked
                .len()
                .checked_sub(1)
                .map_or(Place::Talk, |last| Place::Project(at.min(last)));
        }
        if day.sessions.is_empty() && place == Place::Talk {
            place = Place::New;
        }
        // What a chosen talk asks is brought to the right by itself, to be read whole before it is answered
        let asking = day.sessions.get(picked).filter(|session| {
            session.state == State::Asking && session.is_background && place == Place::Talk
        });
        if let Some(session) = asking.filter(|session| asked_by.as_ref() != Some(&session.id))
            && !is_inside
            && words.is_none()
            && is_wide(terminal)?
        {
            asked_by = Some(session.id.clone());
            if !window.as_ref().is_some_and(|there| is_of(there, session)) {
                close(window.take())?;
                window = Some(Window::open(&session.account, claude::short(session))?);
            }
        }
        if asking.is_none() {
            asked_by = None;
        }
        let own = window
            .as_ref()
            .filter(|there| asking.is_some_and(|session| is_of(there, session)));
        let question = own.and_then(Window::question);
        let actions = day.sessions.get(picked).map(|session| match &question {
            Some(question) => answers(question, texts),
            None => actions(session, &day, accounts.len() > 1, texts),
        });
        let actions = actions.unwrap_or_default();
        action = action.min(actions.len().saturating_sub(1));
        let shown = Shown {
            picked,
            place,
            action,
            actions: &actions,
            beat,
            note: note.as_deref(),
            is_peeking,
            words: words.as_deref(),
            window: window.as_ref(),
            is_inside,
            newer: newer.as_deref(),
        };
        terminal.draw(|frame| draw_day(frame, &day, &shown, &mut down, &spent, texts))?;

        let beats = if day.is_working() { 1 } else { CALM };
        let wait = BEAT * u32::try_from(beats)?;
        if window.as_mut().is_some_and(Window::is_over) {
            close(window.take())?;
            if std::mem::take(&mut is_inside) {
                input::paste_whole(false)?;
                input::tell_keys_apart(false)?;
            }
            read_at = Instant::now() - REFRESH;
        }
        let input = match window.as_mut().filter(|_| is_inside) {
            Some(window) => match stay(window, wait)? {
                Stay::Here => None,
                Stay::Left(input) => {
                    is_inside = false;
                    window.focus(false)?;
                    input::paste_whole(false)?;
                    input::tell_keys_apart(false)?;
                    read_at = Instant::now() - REFRESH;
                    input
                }
            },
            None => input::next(wait)?,
        };
        beat = usize::try_from(started.elapsed().as_millis() / BEAT.as_millis())?;
        if let Some(told) = sending
            .as_ref()
            .and_then(|sending| sending.told.try_recv().ok())
        {
            note = Some(if told { texts.sent } else { texts.not_sent }.to_owned());
            let sent = sending.take();
            if !told
                && words.is_none()
                && sent
                    .as_ref()
                    .is_some_and(|sent| is_chosen(&day, picked, &sent.to))
            {
                // Not lost: it stands in the field again
                words = sent.map(|sent| sent.words);
                input::paste_whole(true)?;
            }
            read_at = Instant::now() - REFRESH;
        }
        // While one writes, every key is a letter
        if let Some(written) = &mut words {
            match input {
                Some(Input::Paste) => written.push_str(&input::pasted().replace('\r', "\n")),
                Some(Input::Key(KeyCode::Char(letter))) => written.push(letter),
                Some(Input::Key(KeyCode::Backspace)) => drop(written.pop()),
                Some(Input::Key(KeyCode::Esc)) => {
                    words = None;
                    note = None;
                    input::paste_whole(false)?;
                }
                Some(Input::Key(KeyCode::Enter))
                    if !written.trim().is_empty() && sending.is_none() =>
                {
                    if let Some(session) = day.sessions.get(picked) {
                        sending = Some(Sending::start(session, written.trim()));
                        note = Some(texts.sending.to_owned());
                    }
                    words = None;
                    input::paste_whole(false)?;
                }
                _ => {}
            }
            if input.is_some() {
                continue;
            }
        }
        let input = match (input, place) {
            (Some(Input::Key(KeyCode::Enter)), Place::Project(at)) => Some(Input::PickOther(at)),
            _ => input,
        };
        let key = match input {
            Some(Input::Key(key) | Input::Press(key)) => Some(key),
            // A click only chooses the talk: its buttons do the rest, so nothing starts by chance
            Some(Input::Pick(at)) => {
                (picked, place, action, note) = (at, Place::Talk, 0, None);
                continue;
            }
            // A project of the day tells what was said about it; without that, it leads to its last talk
            Some(Input::PickOther(at)) => {
                note = match day.worked.get(at) {
                    Some(worked) => {
                        let opened = about(terminal, &accounts, worked, texts)?;
                        settle(opened, &mut window, &mut is_inside)?
                    }
                    None => None,
                };
                read_at = Instant::now() - REFRESH;
                continue;
            }
            Some(Input::Paste) | None => None,
        };
        let is_narrow = terminal.size()?.width < WIDE;
        let is_clicked = matches!(input, Some(Input::Press(_)));
        let key = match (key, place) {
            _ if is_clicked => key,
            (Some(KeyCode::Up), Place::Talk) if picked == 0 => {
                place = Place::New;
                None
            }
            (Some(KeyCode::Up), Place::New) => {
                place = Place::Menu(0);
                None
            }
            (Some(KeyCode::Down), Place::Menu(_)) => {
                place = Place::New;
                None
            }
            (Some(KeyCode::Down), Place::New) => {
                (place, picked, action) = (Place::Talk, 0, 0);
                None
            }
            // In one column the day stands under the talks
            (Some(KeyCode::Down), Place::Talk)
                if is_narrow && picked + 1 >= day.sessions.len() && !day.worked.is_empty() =>
            {
                place = Place::Project(0);
                None
            }
            (Some(KeyCode::Up | KeyCode::Down), Place::Talk) => {
                action = 0;
                key
            }
            (Some(KeyCode::Up), Place::Menu(_)) => None,
            (Some(KeyCode::Left), Place::Menu(at)) => {
                place = Place::Menu(at.saturating_sub(1));
                None
            }
            (Some(KeyCode::Right), Place::Menu(at)) => {
                place = Place::Menu((at + 1).min(MENU.len() - 1));
                None
            }
            (Some(KeyCode::Left), Place::Talk) => {
                action = action.saturating_sub(1);
                None
            }
            // Past the last button, and from the row of a new talk, the day is next
            (Some(KeyCode::Right), Place::Talk) if action + 1 < actions.len() => {
                action += 1;
                None
            }
            (Some(KeyCode::Right), Place::Talk | Place::New) => {
                if !day.worked.is_empty() {
                    place = Place::Project(0);
                }
                None
            }
            (Some(KeyCode::Left), Place::Project(_)) => {
                place = Place::Talk;
                None
            }
            (Some(KeyCode::Up), Place::Project(0)) => {
                place = if is_narrow {
                    Place::Talk
                } else {
                    Place::Menu(0)
                };
                None
            }
            (Some(KeyCode::Up), Place::Project(at)) => {
                place = Place::Project(at - 1);
                None
            }
            (Some(KeyCode::Down), Place::Project(at)) => {
                place = Place::Project((at + 1).min(day.worked.len().saturating_sub(1)));
                None
            }
            (Some(KeyCode::Enter), Place::Menu(0)) => {
                place = Place::New;
                None
            }
            (Some(KeyCode::Enter), Place::Menu(at)) => Some(MENU[at]),
            (Some(KeyCode::Enter), Place::New) => Some(KeyCode::Char('n')),
            (Some(KeyCode::Enter), Place::Talk) => {
                Some(actions.get(action).map_or(KeyCode::Enter, |(_, key)| *key))
            }
            _ => key,
        };
        if key.is_some() {
            note = None;
        }
        let key = key.map(|key| match key {
            KeyCode::Char('.') => KeyCode::Char('/'),
            KeyCode::Char(letter) => KeyCode::Char(input::latin(letter)),
            key => key,
        });
        // In one column the arrows bring the picked talk back in sight
        if is_narrow && matches!(key, Some(KeyCode::Up | KeyCode::Down)) {
            down = 0;
        }
        match key {
            Some(KeyCode::Char('q') | KeyCode::Esc) => {
                close(window.take())?;
                return Ok(());
            }
            Some(KeyCode::Char('n')) => {
                let rules = settings.rules.as_deref().unwrap_or_default();
                let chosen =
                    start::choose(terminal, &accounts, rules, &spent, String::new(), texts)?;
                if let Some((account, folder)) = chosen {
                    whose::keep(&folder, &account, &mut settings)?;
                    let short = if is_narrow {
                        None
                    } else {
                        claude::begin(&account, &folder)?
                    };
                    if let Some(short) = short {
                        settle(Opened::Here(account, short), &mut window, &mut is_inside)?;
                        place = Place::Talk;
                    } else {
                        hand_over(terminal, || claude::start(&account, &folder))?;
                    }
                }
                read_at = Instant::now() - REFRESH;
            }
            Some(KeyCode::Char('/')) => {
                let opened = remember(terminal, &accounts, String::new(), texts)?;
                note = settle(opened, &mut window, &mut is_inside)?;
                read_at = Instant::now() - REFRESH;
            }
            Some(KeyCode::Char('c')) => cost::show(terminal, &accounts, texts)?,
            Some(KeyCode::Char('s')) => configure::show(terminal, &mut accounts, &mut settings)?,
            Some(KeyCode::Char('a')) if accounts.len() > 1 => {
                if let Some(session) = day.sessions.get(picked) {
                    if session.state == State::Working {
                        note = Some(texts.at_work.to_owned());
                    } else if let Some(at) =
                        where_to_go_on(terminal, &accounts, session, &limits.known, texts)?
                    {
                        // On its own account nothing is copied
                        let carried = if accounts[at].name == session.account.name {
                            None
                        } else {
                            carry::to(session, &accounts[at])?
                        };
                        let opened = open(terminal, carried.as_ref().unwrap_or(session), texts)?;
                        note = settle(opened, &mut window, &mut is_inside)?;
                        read_at = Instant::now() - REFRESH;
                    }
                }
            }
            Some(KeyCode::F(number @ ANSWER..)) if number < ANSWER + 9 => {
                if let (Some(question), Some(window)) = (&question, &mut window) {
                    let is_given = window.answer(question, usize::from(number - ANSWER))?;
                    note = (!is_given).then(|| texts.asks_other.to_owned());
                    read_at = Instant::now() - REFRESH;
                }
            }
            Some(KeyCode::Char('e')) => {
                if let Some(session) = day.sessions.get(picked) {
                    let named = session.title.clone().unwrap_or_default();
                    if let Some(name) = confirm::type_in(terminal, texts.name_talk, named, texts)? {
                        // Without a name of the user's own it is called as Claude calls it
                        if name.is_empty() {
                            settings.titles.remove(&session.id);
                        } else {
                            settings.titles.insert(session.id.clone(), name);
                        }
                        settings.write(&Settings::path())?;
                        settings.title(&mut day.sessions);
                        read_at = Instant::now() - REFRESH;
                    }
                }
            }
            Some(KeyCode::Char('v')) => is_peeking = !is_peeking,
            Some(KeyCode::Char('y')) => {
                if let Some(session) = day.sessions.get(picked) {
                    copying::show(terminal, session, texts)?;
                    read_at = Instant::now() - REFRESH;
                }
            }
            Some(KeyCode::Char('m')) => {
                let session = day.sessions.get(picked);
                let own = window
                    .as_ref()
                    .filter(|there| session.is_some_and(|session| is_of(there, session)));
                if let Some(own) = own {
                    // It stands on the right already, with a field of its own
                    let here = Opened::Here(own.account.clone(), own.short.clone());
                    settle(here, &mut window, &mut is_inside)?;
                } else if day.sessions.get(picked).is_some_and(can_write) && sending.is_none() {
                    (is_peeking, place) = (true, Place::Talk);
                    words = Some(String::new());
                    note = Some(texts.write_keys.to_owned());
                    input::paste_whole(true)?;
                }
            }
            Some(KeyCode::Char('t')) => {
                let held = day.sessions.get(picked).filter(|session| can_take(session));
                if let Some(session) = held
                    && confirm::ask(
                        terminal,
                        texts.ask_take_over,
                        texts.about_take_over,
                        texts.take_over,
                        texts,
                    )?
                {
                    read_at = Instant::now() - REFRESH;
                    if !claude::take_over(session)? {
                        note = Some(texts.not_taken.to_owned());
                    } else {
                        // It isn't in that window any more, whatever the list still says
                        let session = Session {
                            state: State::Closed,
                            ..session.clone()
                        };
                        let opened = open(terminal, &session, texts)?;
                        note = settle(opened, &mut window, &mut is_inside)?;
                    }
                }
            }
            Some(KeyCode::Char('w')) => {
                if let Some(session) = day
                    .sessions
                    .get(picked)
                    .filter(|session| can_enter(session))
                {
                    if !claude::enter_apart(session)? {
                        note = Some(texts.no_terminal.to_owned());
                    }
                    read_at = Instant::now() - REFRESH;
                }
            }
            Some(KeyCode::Char('r')) => {
                let mut left = 0;
                for session in day.sessions.iter().filter(|session| session.is_cut) {
                    // One that can't be opened, such as with its folder gone, stays in the list
                    left += usize::from(!claude::raise(session).unwrap_or(false));
                }
                if left > 0 {
                    note = Some(format!("{} · {left}", texts.cut));
                }
                read_at = Instant::now() - REFRESH;
            }
            Some(KeyCode::Char('x'))
                if day
                    .sessions
                    .get(picked)
                    .is_some_and(|session| session.is_cut) =>
            {
                alive::Alive::forget(&alive::path())?;
                read_at = Instant::now() - REFRESH;
            }
            Some(KeyCode::Char('x')) => {
                if let Some(session) = day
                    .sessions
                    .get(picked)
                    .filter(|session| session.is_background)
                {
                    // What Claude is doing would be lost; one that does nothing is stopped at once
                    let is_sure = session.state != State::Working
                        || confirm::ask(
                            terminal,
                            texts.ask_stop,
                            texts.stop_again,
                            &named(texts.stop),
                            texts,
                        )?;
                    if is_sure {
                        claude::stop(session)?;
                        read_at = Instant::now() - REFRESH;
                    }
                }
            }
            Some(KeyCode::PageUp) => down = down.saturating_sub(PAGE),
            Some(KeyCode::PageDown) => down += PAGE,
            Some(KeyCode::Up) => picked = picked.saturating_sub(1),
            Some(KeyCode::Down) => picked = (picked + 1).min(day.sessions.len().saturating_sub(1)),
            Some(KeyCode::Enter | INTO_THE_WINDOW) => {
                if let Some(session) = day.sessions.get(picked) {
                    let opened = open(terminal, session, texts)?;
                    note = settle(opened, &mut window, &mut is_inside)?;
                    read_at = Instant::now() - REFRESH;
                }
            }
            _ => {}
        }

        // Reading takes a moment, so it goes on beside: what turns on the screen never stumbles
        if reading.is_none() && read_at.elapsed() >= REFRESH {
            newer = told_version(&settings);
            let (sender, coming) = mpsc::channel();
            let (accounts, known) = (accounts.clone(), Arc::clone(&known));
            thread::spawn(move || {
                let mut known = known.lock().unwrap_or_else(PoisonError::into_inner);
                // Nobody waits for it any more when the screen is closed
                let _ = sender.send(Day::read_whole(&accounts, &mut known).ok());
            });
            reading = Some(coming);
            read_at = Instant::now();
        }
        match reading.as_ref().map(Receiver::try_recv) {
            Some(Ok(Some(newer))) => {
                let was = day
                    .sessions
                    .get(picked)
                    .map(|session| (session.id.clone(), session.account.name.clone()));
                day = newer;
                settings.title(&mut day.sessions);
                // The rows move as sessions change; the arrows stay on the same one
                let same = day.sessions.iter().position(|session| {
                    was.as_ref().is_some_and(|(id, account)| {
                        *id == session.id && *account == session.account.name
                    })
                });
                // A new talk comes to the list with its first words; one stays on what one is in
                let inside = window.as_ref().filter(|_| is_inside);
                let inside = inside.and_then(|there| {
                    day.sessions
                        .iter()
                        .position(|session| is_of(there, session))
                });
                let same = inside.or(same);
                if same.is_none() {
                    action = 0;
                    // Never to another talk than the one it was meant for
                    if words.take().is_some() {
                        input::paste_whole(false)?;
                        note = None;
                    }
                }
                picked = same.unwrap_or(0);
                reading = None;
            }
            None | Some(Err(TryRecvError::Empty)) => {}
            Some(Ok(None) | Err(TryRecvError::Disconnected)) => reading = None,
        }
    }
}

/// What came of the wish to open a talk.
enum Opened {
    Nothing,
    Refused(&'static str),
    /// It lives in the background, ready to be shown beside the list.
    Here(Account, String),
}

fn is_wide(terminal: &DefaultTerminal) -> io::Result<bool> {
    Ok(terminal.size()?.width >= WIDE)
}

/// Shows an opened talk on the right, in place of the one that was there, and gives it the keys. Tells what to say.
fn settle(
    opened: Opened,
    window: &mut Option<Window>,
    is_inside: &mut bool,
) -> Result<Option<String>, Box<dyn Error>> {
    match opened {
        Opened::Nothing => Ok(None),
        Opened::Refused(why) => Ok(Some(why.to_owned())),
        Opened::Here(account, short) => {
            if let Some(there) = window
                .as_mut()
                .filter(|there| there.shows(&account.name, &short))
            {
                there.focus(true)?;
            } else {
                close(window.take())?;
                *window = Some(Window::open(&account, &short)?);
            }
            input::paste_whole(true)?;
            input::tell_keys_apart(true)?;
            *is_inside = true;

            Ok(None)
        }
    }
}

/// Asks Okto, and opens the session he was asked about.
fn remember(
    terminal: &mut DefaultTerminal,
    accounts: &[Account],
    words: String,
    texts: &Texts,
) -> Result<Opened, Box<dyn Error>> {
    match recall::show(terminal, accounts, words, texts)? {
        Some(talk) => enter(terminal, accounts, (&talk.account, &talk.session), texts),
        None => Ok(Opened::Nothing),
    }
}

/// What was said today about a project, and from there into the talk itself.
fn about(
    terminal: &mut DefaultTerminal,
    accounts: &[Account],
    worked: &Worked,
    texts: &Texts,
) -> Result<Opened, Box<dyn Error>> {
    let mut memory = Memory::open(&Memory::path("personal"))?;
    let talks = recall::today(&mut memory, accounts, &worked.project)?;
    if talks.is_empty() {
        return enter(
            terminal,
            accounts,
            (&worked.account, &worked.session),
            texts,
        );
    }
    let name = format!("{} · {}", worked.project, texts.time(worked.time));

    match recall::look_through(
        terminal,
        &memory,
        accounts,
        (&name, talks),
        String::new(),
        texts,
    )? {
        Some(talk) => enter(terminal, accounts, (&talk.account, &talk.session), texts),
        None => Ok(Opened::Nothing),
    }
}

/// Enters a session known by its id.
fn enter(
    terminal: &mut DefaultTerminal,
    accounts: &[Account],
    (account, id): (&str, &str),
    texts: &Texts,
) -> Result<Opened, Box<dyn Error>> {
    let account = accounts.iter().find(|known| known.name == account);
    let session = account
        .map(|account| session::one(account, id))
        .transpose()?
        .flatten();
    match session {
        Some(session) => open(terminal, &session, texts),
        None => go_on_from_record(terminal, accounts, id, texts),
    }
}

/// Claude Code has deleted the talk, its text is remembered: a new one reads it and goes on.
fn go_on_from_record(
    terminal: &mut DefaultTerminal,
    accounts: &[Account],
    id: &str,
    texts: &Texts,
) -> Result<Opened, Box<dyn Error>> {
    let memory = Memory::path("personal");
    let Some((project, record)) = Memory::open(&memory)?.record(id)? else {
        return Ok(Opened::Refused(texts.no_folder));
    };
    if !confirm::ask(
        terminal,
        texts.ask_record,
        texts.about_record,
        texts.go_on,
        texts,
    )? {
        return Ok(Opened::Nothing);
    }

    // Where it was is not remembered, only what the project was called
    let mut settings = Settings::read(&Settings::path())?;
    let rules = settings.rules.clone().unwrap_or_default();
    let known = limits::known(&limits::path(&memory));
    let limits: Vec<_> = accounts
        .iter()
        .filter_map(|account| Some((account.clone(), known.get(&account.name)?.clone())))
        .collect();
    let Some((account, folder)) =
        start::choose(terminal, accounts, &rules, &limits, project, texts)?
    else {
        return Ok(Opened::Nothing);
    };
    whose::keep(&folder, &account, &mut settings)?;

    let path = memory.with_file_name("records").join(format!("{id}.md"));
    write_for_the_user_only(&path, &record)?;
    let Some(short) = claude::begin_from(&account, &folder, &path)? else {
        return Ok(Opened::Refused(texts.no_background));
    };
    if is_wide(terminal)? {
        return Ok(Opened::Here(account, short));
    }
    hand_over(terminal, || claude::attach(&account, &short))?;

    Ok(Opened::Nothing)
}

fn write_for_the_user_only(path: &Path, text: &str) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

    if let Some(folder) = path.parent().filter(|folder| !folder.is_dir()) {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(folder)?;
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;

    file.write_all(text.as_bytes())
}

/// Asks on which account a talk goes on. The arrows begin at the other one with the most left of its limits.
fn where_to_go_on(
    terminal: &mut DefaultTerminal,
    accounts: &[Account],
    session: &Session,
    limits: &HashMap<String, Limits>,
    texts: &Texts,
) -> Result<Option<usize>, Box<dyn Error>> {
    let spent = |at: &usize| {
        let limits = limits.get(&accounts[*at].name);
        let both = limits.map(|limits| [&limits.session, &limits.week]);
        both.into_iter()
            .flatten()
            .flatten()
            .map(|limit| limit.percent)
            .max()
            .unwrap_or(0)
    };
    let here = accounts
        .iter()
        .position(|account| account.name == session.account.name);
    let freest = (0..accounts.len())
        .filter(|at| Some(*at) != here)
        .min_by_key(spent)
        .unwrap_or(0);
    let about = session.title.as_deref().unwrap_or(texts.untitled);
    let asked = whose::Asked {
        question: texts.where_on,
        about,
        hint: texts.carry_hint,
        here,
    };

    whose::choose(terminal, accounts, &asked, freest, texts)
}

/// Hands the terminal over to Claude Code. What stands in the way comes back as a note.
fn open(
    terminal: &mut DefaultTerminal,
    session: &Session,
    texts: &Texts,
) -> Result<Opened, Box<dyn Error>> {
    if session.state != State::Closed && !session.is_background {
        return Ok(Opened::Refused(texts.already_open));
    }
    if !session.cwd.is_dir() {
        return Ok(Opened::Refused(texts.no_folder));
    }

    if is_wide(terminal)? && claude::keep(session)? {
        return Ok(Opened::Here(
            session.account.clone(),
            claude::short(session).to_owned(),
        ));
    }

    hand_over(terminal, || claude::enter(session))?;

    Ok(Opened::Nothing)
}

/// A key no keyboard sends here: a click on the window.
const INTO_THE_WINDOW: KeyCode = KeyCode::F(20);

/// Keys no keyboard sends here: the answers to what Claude asks, from the first.
const ANSWER: u8 = 30;

/// In Claude Code's own words, with its own numbers: a click must mean what is written there and nothing else.
fn answers(question: &Question, texts: &Texts) -> Vec<(String, KeyCode)> {
    const WIDEST: usize = 48;

    let answers = question.answers.iter().zip(1_u8..);
    let mut actions: Vec<(String, KeyCode)> = answers
        .map(|(answer, number)| {
            (
                look::fit(&format!("{number}. {answer}"), WIDEST),
                KeyCode::F(ANSWER + number - 1),
            )
        })
        .collect();
    // The first Enter must not agree to anything
    actions.insert(0, (texts.go_in.to_owned(), KeyCode::Enter));

    actions
}

fn is_of(window: &Window, session: &Session) -> bool {
    window.shows(&session.account.name, &session.id)
}

fn close(window: Option<Window>) -> io::Result<()> {
    let Some(window) = window else { return Ok(()) };
    let (account, short) = (window.account.clone(), window.short.clone());
    drop(window);

    claude::forget_if_silent(&account, &short)
}

enum Stay {
    Here,
    /// Back to the list, by the key or by a click on something there.
    Left(Option<Input>),
}

/// The keys and the mouse are Claude Code's, until the screen is worth drawing again.
fn stay(window: &mut Window, wait: Duration) -> io::Result<Stay> {
    /// Short enough for a letter to be seen as it is typed.
    const BLINK: Duration = Duration::from_millis(8);

    let started = Instant::now();
    while started.elapsed() < wait {
        match input::event(BLINK)? {
            Some(Event::Key(key)) if key.is_press() => {
                let is_control = key.modifiers.contains(KeyModifiers::CONTROL);
                if is_control
                    && matches!(key.code, KeyCode::Char(letter) if input::latin(letter) == 'z')
                {
                    return Ok(Stay::Left(None));
                }
                window.press(key)?;
            }
            Some(Event::Paste(text)) => window.paste(&text)?,
            Some(Event::Mouse(mouse)) => {
                let at = Position::new(mouse.column, mouse.row);
                if window.holds(at) {
                    window.mouse(mouse)?;
                } else if mouse.kind == MouseEventKind::Down(MouseButton::Left)
                    && let Some(input) = input::click(at)
                {
                    return Ok(Stay::Left(Some(input)));
                }
            }
            Some(Event::Resize(..)) => return Ok(Stay::Here),
            _ => {}
        }
        if window.has_changed() {
            return Ok(Stay::Here);
        }
    }

    Ok(Stay::Here)
}

/// The terminal is Claude Code's until it ends, then this screen comes back.
fn hand_over(
    terminal: &mut DefaultTerminal,
    run: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    input::close_screen();
    let result = run();
    *terminal = input::open_screen()?;

    result
}

/// Two columns when there is room for both, one under the other when there isn't.
const WIDE: u16 = 110;

/// What the arrows stand on: the menu, the row that begins a new talk, or a talk.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    Menu(usize),
    New,
    Talk,
    /// A project of the day.
    Project(usize),
}

/// The screens of the menu by their keys; the first one is this screen itself.
const MENU: [KeyCode; 4] = [
    KeyCode::Null,
    KeyCode::Char('/'),
    KeyCode::Char('c'),
    KeyCode::Char('s'),
];

/// The column the words beside the octopus begin at, a button's edge before them.
const BESIDE: u16 = 17;

/// The version to mention on the screen. Who doesn't want to hear of it has GitHub never asked.
fn told_version(settings: &Settings) -> Option<String> {
    if settings.is_quiet_about_versions {
        return None;
    }
    renew::ask_once_a_day();

    renew::newer()
}

struct Shown<'screen> {
    picked: usize,
    place: Place,
    action: usize,
    actions: &'screen [(String, KeyCode)],
    beat: usize,
    note: Option<&'screen str>,
    /// The chosen talk is looked into.
    is_peeking: bool,
    /// What is being written to it.
    words: Option<&'screen str>,
    /// Claude Code itself on the right, and whether the keys are his.
    window: Option<&'screen Window>,
    is_inside: bool,
    /// A version newer than this one.
    newer: Option<&'screen str>,
}

/// Ending the other window would end what works in it, the agents too.
fn can_take(session: &Session) -> bool {
    !can_enter(session) && session.state == State::Open && session.helpers.is_empty()
}

/// A permission is given in the talk itself, where one sees what it is for.
fn can_write(session: &Session) -> bool {
    can_enter(session) && session.state != State::Asking && !session.is_cut
}

fn is_chosen(day: &Day, picked: usize, id: &str) -> bool {
    day.sessions
        .get(picked)
        .is_some_and(|session| session.id == id)
}

/// Words on their way to a talk; it takes a few seconds, and the screen goes on meanwhile.
struct Sending {
    to: String,
    words: String,
    told: Receiver<bool>,
}

impl Sending {
    fn start(session: &Session, words: &str) -> Self {
        let (sender, told) = mpsc::channel();
        let (to, text) = (session.clone(), words.to_owned());
        thread::spawn(move || {
            // Nobody waits for it any more when the screen is closed
            let _ = sender.send(write::send(&to, &text).unwrap_or(false));
        });

        Self {
            to: session.id.clone(),
            words: words.to_owned(),
            told,
        }
    }
}

/// What can be done with a talk, the usual thing first.
fn actions(
    session: &Session,
    day: &Day,
    has_others: bool,
    texts: &Texts,
) -> Vec<(String, KeyCode)> {
    let mut actions = Vec::new();
    if session.is_cut {
        actions.push((texts.go_on.to_owned(), KeyCode::Enter));
        if day.sessions.iter().filter(|session| session.is_cut).count() > 1 {
            actions.push((named(texts.raise), KeyCode::Char('r')));
        }
        actions.push((texts.drop_all.to_owned(), KeyCode::Char('x')));
        return actions;
    }
    if can_enter(session) {
        let go = if session.is_background {
            texts.go_in
        } else {
            texts.go_on
        };
        actions.push((go.to_owned(), KeyCode::Enter));
        actions.push((texts.apart.to_owned(), KeyCode::Char('w')));
    }
    if can_take(session) {
        actions.push((texts.take_over.to_owned(), KeyCode::Char('t')));
    }
    actions.push((texts.look_in.to_owned(), KeyCode::Char('v')));
    actions.push((texts.copy.to_owned(), KeyCode::Char('y')));
    if can_write(session) {
        actions.push((texts.write.to_owned(), KeyCode::Char('m')));
    }
    actions.push((texts.rename.to_owned(), KeyCode::Char('e')));
    if session.is_background {
        actions.push((named(texts.stop), KeyCode::Char('x')));
    }
    if has_others && session.state != State::Working {
        actions.push((format!("{}…", named(texts.another)), KeyCode::Char('a')));
    }

    actions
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

fn draw_day(
    frame: &mut Frame,
    day: &Day,
    shown: &Shown,
    down: &mut usize,
    limits: &[(Account, Limits)],
    texts: &'static Texts,
) {
    let (picked, beat, note) = (shown.picked, shown.beat, shown.note);
    let is_on_talk = shown.place == Place::Talk;
    let on_project = if let Place::Project(at) = shown.place {
        Some(at)
    } else {
        None
    };
    let [top, middle, bottom] = screen(frame, emblem::HEIGHT as u16 + 1);
    let [middle, hint] =
        Layout::vertical([Constraint::Fill(1), Constraint::Length(2)]).areas(middle);
    frame.render_widget(
        Paragraph::new(day.heading(beat, limits, shown.newer, texts, top.width.into())),
        top,
    );
    // Beside the octopus, under what he says
    let menu = Rect {
        x: top.x + BESIDE,
        y: top.y + emblem::HEIGHT as u16 - 1,
        width: top.width.saturating_sub(BESIDE),
        height: 1,
    };
    draw_menu(frame, menu, shown.place, texts);

    // Inside the window the arrows are not here
    let actions = if shown.is_inside { &[] } else { shown.actions };
    let (names, keys): (Vec<String>, Vec<KeyCode>) = actions.iter().cloned().unzip();
    let sessions = |width: u16| {
        let (mut lines, whose) = day.sessions(
            (is_on_talk.then_some(picked), &names, shown.action),
            beat,
            texts,
            width.into(),
        );
        let is_new = shown.place == Place::New;
        let mark = Span::styled(if is_new { "▌ " } else { "  " }, color(SKIN));
        let new = Span::styled(format!("+ {}", named(texts.new_session)), bold(MINT));
        let new = look::spread(
            vec![Span::raw(" "), mark, new],
            Span::raw(""),
            usize::from(width) - 1,
            is_new,
        );
        lines.insert(0, new);
        let mut whose = inputs(whose, Input::Pick);
        whose.insert(0, Some(Input::Key(KeyCode::Char('n'))));
        (lines, whose)
    };
    // Where the buttons came to stand: under each row of them is an empty line, the last one ends the picked talk
    let place_buttons = |frame: &mut Frame, area: Rect, whose: &[Option<Input>], from: usize| {
        let end = whose
            .iter()
            .rposition(|one| *one == Some(Input::Pick(picked)));
        let Some(end) = end.filter(|_| is_on_talk) else {
            return;
        };
        let inside = look::inside(area.width.into());
        let rows = look::button_rows(&names, inside.saturating_sub(day::BEFORE_BUTTONS));
        for (above, some) in rows.into_iter().rev().enumerate() {
            let y = (end - 1 - 2 * above)
                .checked_sub(from)
                .and_then(|y| u16::try_from(y).ok());
            if let Some(y) = y.filter(|y| *y < area.height) {
                input::buttons(
                    frame,
                    area.x + 6,
                    area.y + y,
                    &names[some.clone()],
                    &keys[some],
                );
            }
        }
    };
    let worked = |width: u16| day.day_card(on_project, texts, width.into());
    // The talks go with the arrows, the day with the wheel or PgUp and PgDn
    let follow = |count: usize, height: u16, whose: &[Option<Input>]| {
        let chosen = on_project
            .map(Input::PickOther)
            .or(is_on_talk.then_some(Input::Pick(picked)));
        let end = chosen
            .and_then(|chosen| whose.iter().rposition(|one| *one == Some(chosen)))
            .unwrap_or(0);
        first_line(count, height.into(), end)
    };
    if middle.width >= WIDE {
        // The right one is read and written in, the left one only chosen from
        let columns = Layout::horizontal([Constraint::Fill(2), Constraint::Fill(3)]).spacing(1);
        let [left, right] = columns.areas(middle);
        let (lines, whose) = sessions(left.width);
        let from = follow(lines.len(), left.height, &whose);
        scrolled(frame, left, lines, &whose, from);
        place_buttons(frame, left, &whose, from);
        let hovered = peeked(day, shown);
        let chosen = day.sessions.get(picked).filter(|_| is_on_talk);
        // What the mouse asks for goes first, unless one is inside
        let window = shown.window.filter(|there| {
            shown.is_inside
                || hovered
                    .or(chosen)
                    .is_some_and(|session| is_of(there, session))
        });
        if let Some(window) = window {
            draw_window(frame, right, window, day, shown.is_inside, texts);
        } else if let Some(session) = hovered {
            let card = peek::card(
                session,
                texts,
                right.width.into(),
                right.height.into(),
                shown.words,
            );
            frame.render_widget(Paragraph::new(card), right);
        } else {
            let (lines, whose) = worked(right.width);
            let whose = inputs(whose, Input::PickOther);
            if on_project.is_some() {
                // The wheel may have taken it out of sight
                let least = follow(lines.len(), right.height, &whose);
                let first = whose
                    .iter()
                    .position(|one| *one == on_project.map(Input::PickOther))
                    .unwrap_or(0);
                *down = (*down).clamp(least, first.saturating_sub(1).max(least));
            }
            *down = (*down).min(lines.len().saturating_sub(right.height.into()));
            scrolled(frame, right, lines, &whose, *down);
            input::text(right);
        }
    } else {
        let (lines, whose) = sessions(middle.width);
        let (below, projects) = worked(middle.width);
        let lines = [lines, below].concat();
        let whose = [whose, inputs(projects, Input::PickOther)].concat();
        let from = follow(lines.len(), middle.height, &whose);
        *down = (*down).min(
            lines
                .len()
                .saturating_sub(usize::from(middle.height) + from),
        );
        scrolled(frame, middle, lines, &whose, from + *down);
        place_buttons(frame, middle, &whose, from + *down);
        if let Some(session) = peeked(day, shown) {
            // Over the half where the talk itself doesn't stand
            let [upper, lower] =
                Layout::vertical([Constraint::Fill(1), Constraint::Fill(1)]).areas(middle);
            let row = input::mouse().map_or(middle.y, |mouse| mouse.y);
            let half = if row < lower.y { lower } else { upper };
            let card = peek::card(
                session,
                texts,
                half.width.into(),
                half.height.into(),
                shown.words,
            );
            frame.render_widget(Clear, half);
            frame.render_widget(Paragraph::new(card), half);
        }
    }

    // One line, always here, says in plain words what the thing under the mouse does, or else the chosen one
    let session = day.sessions.get(picked);
    let meant = match input::under_mouse() {
        Some(Input::Key(key) | Input::Press(key)) => explained(key, session, texts),
        Some(Input::Pick(at)) if !(is_on_talk && at == picked) => Some(texts.say_pick),
        Some(Input::Pick(_)) => None,
        Some(Input::PickOther(_)) => Some(texts.say_project),
        Some(Input::Paste) | None => None,
    };
    let meant = meant.or_else(|| match shown.place {
        Place::Menu(at) => explained(MENU[at], None, texts),
        Place::Project(_) => Some(texts.say_project),
        Place::New => explained(KeyCode::Char('n'), None, texts),
        Place::Talk => {
            let key = shown
                .actions
                .get(shown.action)
                .map_or(KeyCode::Enter, |(_, key)| *key);
            explained(key, session, texts)
        }
    });
    let said = if shown.is_inside {
        Some(texts.inside_keys)
    } else {
        note.or(meant)
    };
    let tone = if note.is_some() {
        bold(HONEY)
    } else {
        color(CREAM)
    };
    frame.render_widget(
        Line::styled(format!("  {}", said.unwrap_or_default()), tone),
        hint,
    );
    if shown.is_inside {
        input::keys(
            frame,
            bottom,
            &[&format!("Ctrl+Z {}", texts.back.trim_start_matches("Esc "))],
        );
        return;
    }
    let keys = [
        format!("↑↓ {}", texts.choose),
        format!("←→ {}", texts.act),
        format!("Enter {}", texts.press),
        format!("Esc {}", named(texts.quit).to_lowercase()),
    ];
    input::keys(frame, bottom, &keys.each_ref().map(String::as_str));
}

fn inputs(whose: Vec<Option<usize>>, input: impl Fn(usize) -> Input) -> Vec<Option<Input>> {
    whose.into_iter().map(|at| at.map(&input)).collect()
}

/// More lines than rows: only those from `from` are shown, and how many are out of sight is said.
fn scrolled(frame: &mut Frame, area: Rect, lines: Vec<Line>, whose: &[Option<Input>], from: usize) {
    let height = usize::from(area.height);
    let from = from.min(lines.len().saturating_sub(height));
    let below = lines.len().saturating_sub(from + height);
    let shown: Vec<Line> = lines.into_iter().skip(from).take(height).collect();
    frame.render_widget(Paragraph::new(shown), area);

    // The lines of one talk light up together
    let mut y = area.y;
    for same in whose
        .iter()
        .skip(from)
        .take(height)
        .collect::<Vec<_>>()
        .chunk_by(|a, b| a == b)
    {
        let rows = u16::try_from(same.len()).unwrap_or(0);
        if let Some(input) = same[0] {
            input::spot(
                frame,
                Rect::new(area.x + 1, y, area.width.saturating_sub(2), rows),
                *input,
            );
        }
        y += rows;
    }

    let top = Rect {
        height: area.height.min(1),
        ..area
    };
    let last = Rect {
        y: area.bottom().saturating_sub(1),
        ..top
    };
    for (sign, count, row) in [("↑", from, top), ("↓", below, last)] {
        if count > 0 {
            // Only its own letters: the frame around keeps its colour
            let more = Line::styled(format!(" {sign} {count} "), bold(HONEY));
            let width = u16::try_from(more.width()).unwrap_or(0);
            let place = Rect {
                x: row.right().saturating_sub(width + 2),
                width,
                ..row
            };
            frame.render_widget(more, place.intersection(row));
        }
    }
}

/// The least that has to go up for the picked row, ending at `end`, to stand above the last line.
fn first_line(count: usize, height: usize, end: usize) -> usize {
    (end + 2)
        .saturating_sub(height)
        .min(count.saturating_sub(height))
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

/// The heading, what fills the screen, and the keys at its foot, with a margin around.
fn screen(frame: &Frame, heading: u16) -> [Rect; 3] {
    input::forget_spots();

    Layout::vertical([
        Constraint::Length(heading),
        Constraint::Fill(1),
        Constraint::Length(1),
    ])
    .horizontal_margin(2)
    .vertical_margin(1)
    .areas(frame.area())
}

#[cfg(test)]
mod tests {
    use super::first_line;

    #[test]
    fn the_picked_row_is_always_in_sight() {
        assert_eq!(first_line(10, 20, 9), 0, "everything fits");
        for end in 1..99 {
            let from = first_line(100, 20, end);
            assert!((from..from + 20).contains(&end), "{end}");
            assert!(from + 20 <= 100);
        }
    }
}
