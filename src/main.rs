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
mod day_screen;
mod day_view;
mod emblem;
mod files;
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
mod shim;
mod spending;
mod start;
mod status;
mod system;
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
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{Event, KeyCode, KeyModifiers, MouseButton, MouseEventKind};
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::{DefaultTerminal, Frame};

use account::Account;
use day::{Day, Known};
use input::Input;
use language::{Texts, named};
use limits::Limits;
use look::{DUST, HONEY, SKIN, bold, color};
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

const HELP: &str = "\
okto            the day: what waits, what works, what is done
okto new        Claude Code in this folder, on the account you pick (or: okto n)
okto claude     Claude Code in this folder, on the account the folder belongs to
okto recall     look through the talks, or: okto recall <words> (or: okto r)
okto update     take the newest version; the talks go on";

fn run_okto() -> Result<(), Box<dyn Error>> {
    // Under the name `claude`, or as `okto claude`, it only picks the account and steps aside
    let mut typed = std::env::args_os();
    if typed
        .next()
        .is_some_and(|name| Path::new(&name).ends_with("claude"))
        || typed.next().is_some_and(|first| first == "claude")
    {
        return Err(shim::become_claude(typed.collect()).into());
    }

    let mut arguments = std::env::args().skip(1);
    let first = arguments.next().unwrap_or_default();
    // These work before Claude Code ever ran here
    match first.as_str() {
        "help" | "--help" | "-h" => {
            println!("{HELP}");
            return Ok(());
        }
        "--version" | "-V" => {
            println!("okto {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        "update" => return renew::update(),
        _ => {}
    }

    let mut accounts = account::all(&PathBuf::from(std::env::var("HOME")?))?;
    let mut settings = Settings::read(&Settings::path())?;
    settings.name(&mut accounts);
    if accounts.is_empty() {
        return Err("Claude Code hasn't run here yet. Start `claude` once, then come back".into());
    }
    let texts = Texts::of(settings.language.as_deref());

    match first.as_str() {
        "" => {
            let mut terminal = input::open_screen()?;
            let result = day_screen::show(&mut terminal, accounts, settings);
            input::close_screen();
            result
        }
        "new" | "n" => begin_here(&accounts, &mut settings),
        "recall" | "r" => {
            let words = arguments.collect::<Vec<_>>().join(" ");
            recall_words(&accounts, words, texts)
        }
        "statusline" => {
            let mut lines = vec![status::line(&accounts)?];
            if arguments.next().as_deref() == Some("back") {
                lines.push(Line::styled(status::WAY_BACK, color(SKIN)));
            }
            Ok(print_as(&lines, true)?)
        }
        // What a window of its own runs: `okto enter <account> <id>`
        "enter" => {
            let account = arguments.next().unwrap_or_default();
            let session = talk(&accounts, &account, &arguments.next().unwrap_or_default())?;
            Ok(claude::enter(&session.ok_or("there is no such talk")?)?)
        }
        "--text" => print_day(&accounts, texts),
        unknown => Err(format!("there is no `okto {unknown}`; see `okto help`").into()),
    }
}

fn begin_here(accounts: &[Account], settings: &mut Settings) -> Result<(), Box<dyn Error>> {
    let mut terminal = input::open_screen()?;
    let chosen = start_here(&mut terminal, accounts, settings);
    input::close_screen();
    if let Some((account, folder)) = chosen? {
        whose::keep(&folder, &account, settings)?;
        claude::start(&account, &folder)?;
    }

    Ok(())
}

/// On a screen when somebody looks at it, as plain lines when another program reads them.
fn recall_words(accounts: &[Account], words: String, texts: &Texts) -> Result<(), Box<dyn Error>> {
    if !io::stdout().is_terminal() {
        return match answer(accounts, &words, texts) {
            // `okto recall … | head` has read all it wanted
            Err(error) if is_closed(error.as_ref()) => Ok(()),
            result => result,
        };
    }

    let mut terminal = input::open_screen()?;
    let result = remember(&mut terminal, accounts, words, texts);
    input::close_screen();
    // There is no list here for it to stand beside
    if let Opened::Here(account, short) = result? {
        claude::attach(&account, &short)?;
    }

    Ok(())
}

fn print_day(accounts: &[Account], texts: &Texts) -> Result<(), Box<dyn Error>> {
    let day = Day::read_whole(accounts, &mut Known::default())?;
    for line in [
        day.heading(0, &[], None, texts, 90),
        day.sessions((None, &[], 0), 0, texts, 90).0,
        day.day_card(None, texts, 90).0,
    ]
    .concat()
    {
        println!("{line}");
    }

    Ok(())
}

/// A talk by the name of its account and its id.
fn talk(accounts: &[Account], account: &str, id: &str) -> io::Result<Option<Session>> {
    let account = accounts.iter().find(|known| known.name == account);

    Ok(account
        .map(|account| session::one(account, id))
        .transpose()?
        .flatten())
}

/// `okto new`: the folder is the one the terminal is in, the account is picked.
fn start_here(
    terminal: &mut DefaultTerminal,
    accounts: &[Account],
    settings: &Settings,
) -> Result<Option<(Account, PathBuf)>, Box<dyn Error>> {
    let limits = limits::known(&limits::path());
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
    let mut memory = Memory::open(&Memory::path())?;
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
            spans.extend(look::found(row));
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
    let mut memory = Memory::open(&Memory::path())?;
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
    match talk(accounts, account, id)? {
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
    let Some((project, record)) = Memory::open(&Memory::path())?.record(id)? else {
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
    let limits = limits::known(&limits::path());
    let Some((account, folder)) =
        start::choose(terminal, accounts, &rules, &limits, project, texts)?
    else {
        return Ok(Opened::Nothing);
    };
    whose::keep(&folder, &account, &mut settings)?;

    let records = files::data("records");
    files::private_folder(&records)?;
    let path = records.join(format!("{id}.md"));
    files::write_whole(&path, &record)?;
    let Some(short) = claude::begin_from(&account, &folder, &path)? else {
        return Ok(Opened::Refused(texts.no_background));
    };
    if is_wide(terminal)? {
        return Ok(Opened::Here(account, short));
    }
    hand_over(terminal, || claude::attach(&account, &short))?;

    Ok(Opened::Nothing)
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

/// The version to mention on the screen. Who doesn't want to hear of it has GitHub never asked.
fn told_version(settings: &Settings) -> Option<String> {
    if settings.is_quiet_about_versions {
        return None;
    }
    renew::ask_once_a_day();

    renew::newer()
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
