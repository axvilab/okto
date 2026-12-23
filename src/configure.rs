//! The settings: the accounts, each with a name of the user's own, whose each folder is, and the language.

use std::collections::HashMap;
use std::error::Error;
use std::fs;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::thread;

use ratatui::crossterm::event::KeyCode;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::{DefaultTerminal, Frame};

use crate::account::{self, Account};
use crate::claude::{self, Login};
use crate::confirm;
use crate::input::{self, Input};
use crate::language::{LANGUAGES, Texts};
use crate::look::{self, ALARM, CREAM, DUST, HONEY, MINT, SKIN, WATER, bold, color};
use crate::memory::Memory;
use crate::settings::Settings;
use crate::sharing::{self, THINGS, Thing};
use crate::start;
use crate::whose::Rule;
use crate::{BEAT, first_line, hand_over, keeping, screen, scrolled};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// Two columns from this width on.
const WIDE: u16 = 120;

/// What is typed, and what for.
enum Typing {
    Name(String),
    NewAccount(String),
    Folder(String),
}

/// What stands in the rows, one kind after another.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Row {
    Account(usize),
    AddAccount,
    Keeping(usize),
    Remembering,
    Versions,
    Common(Thing),
    Plugins,
    Rule(usize),
    AddRule,
    Language(usize),
}

pub fn show(
    terminal: &mut DefaultTerminal,
    accounts: &mut Vec<Account>,
    settings: &mut Settings,
) -> Result<()> {
    let mut screen = SettingsScreen::new(accounts, settings)?;

    loop {
        screen.logins.extend(screen.coming.try_iter());
        let rows = screen.rows();
        screen.picked = screen.picked.min(rows.len() - 1);
        let row = rows[screen.picked];
        let actions = screen.actions(row);
        screen.action = screen.action.min(actions.len().saturating_sub(1));
        terminal.draw(|frame| screen.draw(frame, row, &actions))?;

        let Some(input) = input::next(BEAT)? else {
            continue;
        };
        let Some(key) = screen.key_of(input) else {
            continue;
        };
        if screen.typing.is_some() {
            screen.type_key(terminal, key, row)?;
            continue;
        }
        let is_button = matches!(input, Input::Press(_));
        let Some(key) = screen.walk(key, &actions, is_button) else {
            continue;
        };
        if matches!(key, KeyCode::Esc | KeyCode::Char('q')) {
            return Ok(());
        }
        screen.act(terminal, key, row)?;
    }
}

struct SettingsScreen<'okto> {
    accounts: &'okto mut Vec<Account>,
    settings: &'okto mut Settings,
    /// Whose each folder is, by its path.
    rules: Vec<Rule>,
    logins: HashMap<String, Login>,
    /// The logins that are still being asked for.
    coming: Receiver<(String, Login)>,
    /// How many messages Okto remembers.
    remembered: i64,
    picked: usize,
    /// The button of the picked row.
    action: usize,
    typing: Option<Typing>,
    /// There is no such folder as was typed.
    is_wrong: bool,
}

impl<'okto> SettingsScreen<'okto> {
    fn new(accounts: &'okto mut Vec<Account>, settings: &'okto mut Settings) -> Result<Self> {
        let mut rules = settings.rules.clone().unwrap_or_default();
        rules.sort_by(|a, b| a.path.cmp(&b.path));

        Ok(Self {
            logins: HashMap::new(),
            coming: ask_logins(accounts),
            remembered: count(&Memory::open(&Memory::path())?)?,
            accounts,
            settings,
            rules,
            picked: 0,
            action: 0,
            typing: None,
            is_wrong: false,
        })
    }

    fn texts(&self) -> &'static Texts {
        Texts::of(self.settings.language.as_deref())
    }

    /// One account has nobody to share with.
    fn common(&self) -> &'static [Thing] {
        if self.accounts.len() > 1 {
            &THINGS
        } else {
            &[]
        }
    }

    fn rows(&self) -> Vec<Row> {
        let accounts = self.accounts.len();
        let common = self.common();

        (0..accounts)
            .map(Row::Account)
            .chain([Row::AddAccount])
            .chain((0..accounts).map(Row::Keeping))
            .chain([Row::Remembering, Row::Versions])
            .chain(common.iter().copied().map(Row::Common))
            .chain((!common.is_empty()).then_some(Row::Plugins))
            .chain((0..=LANGUAGES.len()).map(Row::Language))
            .chain((0..self.rules.len()).map(Row::Rule))
            .chain([Row::AddRule])
            .collect()
    }

    /// The first row of the folders: they stand last, in a column of their own when there is room.
    fn folders(&self) -> usize {
        self.rows().len() - self.rules.len() - 1
    }

    fn actions(&self, row: Row) -> Vec<(&'static str, KeyCode)> {
        if self.typing.is_some() {
            return Vec::new();
        }

        actions(row, self.accounts, self.texts())
    }

    fn hint(&self, row: Row) -> String {
        let texts = self.texts();
        let hint = match (&self.typing, row) {
            (Some(_), _) if self.is_wrong => texts.no_such_folder,
            (Some(Typing::Folder(_)), _) => texts.type_a_folder,
            (Some(_), _) => texts.type_a_name,
            (None, Row::Account(_)) if self.action == 1 => texts.say_sign_in,
            (None, Row::Account(0)) => {
                return format!("{}. {}", texts.say_rename, texts.say_main);
            }
            (None, Row::Account(_)) => texts.say_rename,
            (None, Row::AddAccount) => texts.add_account_hint,
            (None, Row::Keeping(_)) => texts.keeping_keys,
            (None, Row::Remembering) => texts.say_remember,
            (None, Row::Versions) => texts.say_versions,
            (None, Row::Common(_)) => texts.say_sharing,
            (None, Row::Plugins) => texts.say_plugins,
            (None, Row::Rule(_)) if self.action == 1 => texts.say_take_away,
            (None, Row::Rule(_)) => texts.say_rule,
            (None, Row::AddRule) => texts.add_rule_hint,
            (None, Row::Language(_)) => "",
        };

        hint.to_owned()
    }

    fn draw(&self, frame: &mut Frame, row: Row, actions: &[(&str, KeyCode)]) {
        let texts = self.texts();
        let [top, middle, bottom] = screen(frame, 2);
        let tone = if self.typing.is_some() { HONEY } else { CREAM };
        frame.render_widget(
            Line::styled(format!("  {}", self.hint(row)), color(tone)),
            top,
        );

        if middle.width >= WIDE {
            let halves = Layout::horizontal([Constraint::Fill(1), Constraint::Fill(1)]).spacing(1);
            let [left, right] = halves.areas(middle);
            let cards = self.own_cards(&self.shown(row, left));
            self.draw_column(frame, left, cards, 0, actions);
            let cards = vec![self.folder_card(&self.shown(row, right))];
            self.draw_column(frame, right, cards, self.folders(), actions);
        } else {
            let shown = self.shown(row, middle);
            let mut cards = self.own_cards(&shown);
            cards.push(self.folder_card(&shown));
            self.draw_column(frame, middle, cards, 0, actions);
        }

        let keys = [
            format!("↑↓ {}", texts.choose),
            format!("←→ {}", texts.act),
            format!("Enter {}", texts.press),
            texts.back.to_owned(),
        ];
        input::keys(frame, bottom, &keys.each_ref().map(String::as_str));
    }

    fn shown(&self, row: Row, area: Rect) -> Shown<'_> {
        Shown {
            row,
            typing: self.typing.as_ref(),
            width: area.width.into(),
            texts: self.texts(),
        }
    }

    /// Every card but the folders, each with the number of its rows.
    fn own_cards(&self, shown: &Shown) -> Vec<Card> {
        let (accounts, settings) = (&self.accounts[..], &*self.settings);
        let common = self.common();
        let shared = common.len() + usize::from(!common.is_empty());

        vec![
            (
                accounts_card(accounts, &self.logins, shown),
                accounts.len() + 1,
            ),
            (keeping_card(accounts, shown), accounts.len()),
            (remembering_card(settings, self.remembered, shown), 1),
            (versions_card(settings, shown), 1),
            (common_card(accounts, common, shown), shared),
            (languages_card(settings, shown), LANGUAGES.len() + 1),
        ]
    }

    fn folder_card(&self, shown: &Shown) -> Card {
        let card = rules_card(&self.rules, self.accounts, shown);

        (card, self.rules.len() + 1)
    }

    /// Cards one under another, their rows counted from `next`, and the buttons under the picked one.
    fn draw_column(
        &self,
        frame: &mut Frame,
        area: Rect,
        cards: Vec<Card>,
        mut next: usize,
        actions: &[(&str, KeyCode)],
    ) {
        let (mut lines, mut whose) = (Vec::new(), Vec::new());
        for (card, count) in cards.into_iter().filter(|(card, _)| !card.is_empty()) {
            lines.extend(card);
            whose.push(None);
            whose.extend((next..next + count).map(|at| Some(Input::Pick(at))));
            whose.push(None);
            next += count;
        }

        let picked = Some(Input::Pick(self.picked));
        let names: Vec<String> = actions.iter().map(|(name, _)| (*name).to_owned()).collect();
        let under = whose.iter().position(|one| *one == picked);
        let under = under.filter(|_| !names.is_empty());
        if let Some(at) = under {
            let rows = button_rows(&names, self.action, area.width.into());
            lines.splice(at + 1..=at, rows);
            whose.splice(at + 1..=at, [picked; 3]);
        }
        let end = whose.iter().rposition(|one| *one == picked).unwrap_or(0);
        let from = first_line(lines.len(), area.height.into(), end);
        scrolled(frame, area, lines, &whose, from);

        let y = under
            .and_then(|at| (at + 2).checked_sub(from))
            .and_then(|y| u16::try_from(y).ok());
        if let Some(y) = y.filter(|y| *y < area.height) {
            let keys: Vec<KeyCode> = actions.iter().map(|(_, key)| *key).collect();
            input::buttons(frame, area.x + 6, area.y + y, &names, &keys);
        }
    }

    /// An input as a key. A click on a row picks it, on the picked one it is Enter.
    fn key_of(&mut self, input: Input) -> Option<KeyCode> {
        match input {
            Input::Key(KeyCode::Char(letter)) if self.typing.is_none() => {
                Some(KeyCode::Char(input::latin(letter)))
            }
            Input::Key(key) | Input::Press(key) => Some(key),
            Input::Paste => None,
            // While something is typed the rows stand still
            Input::Pick(_) | Input::PickOther(_) if self.typing.is_some() => None,
            Input::Pick(at) | Input::PickOther(at) if at == self.picked => Some(KeyCode::Enter),
            Input::Pick(at) | Input::PickOther(at) => {
                (self.picked, self.action) = (at, 0);
                None
            }
        }
    }

    fn type_key(&mut self, terminal: &mut DefaultTerminal, key: KeyCode, row: Row) -> Result<()> {
        const LONGEST_NAME: usize = 16;

        self.is_wrong = false;
        let Some(typing) = &mut self.typing else {
            return Ok(());
        };
        let is_folder = matches!(typing, Typing::Folder(_));
        let (Typing::Name(text) | Typing::NewAccount(text) | Typing::Folder(text)) = typing;
        match key {
            KeyCode::Esc => self.typing = None,
            KeyCode::Backspace => drop(text.pop()),
            KeyCode::Tab if is_folder => *text = completed(text),
            KeyCode::Char(letter) if is_folder || text.chars().count() < LONGEST_NAME => {
                text.push(letter)
            }
            KeyCode::Enter => self.finish_typing(terminal, row)?,
            _ => {}
        }

        Ok(())
    }

    fn finish_typing(&mut self, terminal: &mut DefaultTerminal, row: Row) -> Result<()> {
        match (self.typing.take(), row) {
            (Some(Typing::Name(name)), Row::Account(at)) => {
                rename(&mut self.accounts[at], name.trim(), self.settings)?;
            }
            (Some(Typing::NewAccount(name)), _) => {
                add_account(terminal, self.accounts, name.trim(), self.settings)?;
                self.coming = ask_logins(self.accounts);
            }
            (Some(Typing::Folder(text)), _) => self.add_folder(text)?,
            _ => {}
        }

        Ok(())
    }

    /// The new one is picked, so that Enter gives it its account at once.
    fn add_folder(&mut self, text: String) -> Result<()> {
        let path = typed_path(&text);
        if !path.is_absolute() || !path.is_dir() {
            self.is_wrong = true;
            self.typing = Some(Typing::Folder(text));
            return Ok(());
        }
        let folders = self.folders();
        let at = match self.rules.binary_search_by(|rule| rule.path.cmp(&path)) {
            Ok(at) => at,
            Err(at) => {
                let account = self.accounts[0].name.clone();
                self.rules.insert(at, Rule { path, account });
                at
            }
        };
        self.picked = folders + at;

        self.keep_rules()
    }

    fn keep_rules(&mut self) -> Result<()> {
        self.settings.rules = Some(self.rules.clone());

        Ok(self.settings.write(&Settings::path())?)
    }

    /// The arrows go between the rows, the buttons and the columns. Gives the key when it means something else.
    fn walk(
        &mut self,
        key: KeyCode,
        actions: &[(&str, KeyCode)],
        is_button: bool,
    ) -> Option<KeyCode> {
        let folders = self.folders();
        match key {
            KeyCode::Up => (self.picked, self.action) = (self.picked.saturating_sub(1), 0),
            KeyCode::Down => (self.picked, self.action) = (self.picked + 1, 0),
            KeyCode::Left if self.action > 0 => self.action -= 1,
            KeyCode::Right if self.action + 1 < actions.len() => self.action += 1,
            // The other column is next past the first and the last button
            KeyCode::Left if self.picked >= folders => self.picked = 0,
            KeyCode::Right if self.picked < folders => (self.picked, self.action) = (folders, 0),
            KeyCode::Left | KeyCode::Right => {}
            // The first button is what Enter does anyway
            KeyCode::Enter if self.action > 0 && !is_button => {
                return Some(actions.get(self.action).map_or(key, |(_, key)| *key));
            }
            _ => return Some(key),
        }

        None
    }

    fn act(&mut self, terminal: &mut DefaultTerminal, key: KeyCode, row: Row) -> Result<()> {
        match (key, row) {
            (KeyCode::Char('l'), Row::Account(at)) => {
                hand_over(terminal, || claude::sign_in(&self.accounts[at]))?;
                self.coming = ask_logins(self.accounts);
            }
            (KeyCode::Enter, Row::Account(at)) => {
                self.typing = Some(Typing::Name(self.accounts[at].label.clone()));
            }
            (KeyCode::Enter, Row::AddAccount) => {
                self.typing = Some(Typing::NewAccount(String::new()));
            }
            (KeyCode::Enter, Row::Keeping(at)) => {
                let account = &self.accounts[at];
                if let Some(days) = keeping::longer(keeping::days(account)?) {
                    keeping::keep(account, days)?;
                }
            }
            (KeyCode::Char('-'), Row::Keeping(at)) => self.keep_shorter(terminal, at)?,
            (KeyCode::Enter, Row::Common(thing)) => self.share(terminal, thing)?,
            (KeyCode::Enter, Row::Remembering) => {
                let longer = self.settings.remember.and_then(keeping::remember_longer);
                self.settings.remember = longer;
                self.settings.write(&Settings::path())?;
            }
            (KeyCode::Char('-'), Row::Remembering) => self.remember_shorter(terminal)?,
            (KeyCode::Enter, Row::Versions) => {
                self.settings.is_quiet_about_versions = !self.settings.is_quiet_about_versions;
                self.settings.write(&Settings::path())?;
            }
            (KeyCode::Enter, Row::Rule(at)) => {
                let rule = &mut self.rules[at];
                let mut accounts = self.accounts.iter();
                let now = accounts.position(|account| account.name == rule.account);
                let next = now.map_or(0, |now| (now + 1) % self.accounts.len());
                rule.account.clone_from(&self.accounts[next].name);
                self.keep_rules()?;
            }
            (KeyCode::Char('x') | KeyCode::Delete, Row::Rule(at)) => {
                self.rules.remove(at);
                self.keep_rules()?;
            }
            (KeyCode::Enter, Row::AddRule) => {
                let here = std::env::current_dir()?;
                self.typing = Some(Typing::Folder(start::shortly(&here)));
            }
            (KeyCode::Enter, Row::Language(at)) => {
                let language = at.checked_sub(1).map(|at| LANGUAGES[at].0.to_owned());
                self.settings.language = language;
                self.settings.write(&Settings::path())?;
            }
            _ => {}
        }

        Ok(())
    }

    /// Claude Code deletes what is older at its next start, so it is asked about first.
    fn keep_shorter(&self, terminal: &mut DefaultTerminal, at: usize) -> Result<()> {
        let (account, texts) = (&self.accounts[at], self.texts());
        let Some(days) = keeping::shorter(keeping::days(account)?) else {
            return Ok(());
        };
        let older = keeping::older(account, days)?;
        let about = format!("{}. {}: {older}", texts.keep_shorter, texts.deleted_now);
        let yes = format!("{} → {}", account.label, texts.period(days));
        if confirm::ask(terminal, texts.ask_shorter, &about, &yes, texts)? {
            keeping::keep(account, days)?;
        }

        Ok(())
    }

    fn remember_shorter(&mut self, terminal: &mut DefaultTerminal) -> Result<()> {
        let texts = self.texts();
        let Some(days) = keeping::remember_shorter(self.settings.remember) else {
            return Ok(());
        };
        let shorter = Settings {
            remember: Some(days),
            ..Settings::default()
        };
        let moment = shorter.forgets_before().ok_or("the time is out of range")?;
        let mut memory = Memory::open(&Memory::path())?;
        let forgotten = memory.count_before(moment)?.0;
        let about = format!("{}: {forgotten}", texts.forget_about);
        let yes = format!("Okto → {}", texts.period(days));
        if confirm::ask(terminal, texts.ask_forget, &about, &yes, texts)? {
            self.settings.remember = Some(days);
            self.settings.write(&Settings::path())?;
            memory.forget_before(moment)?;
            self.remembered = count(&memory)?;
        }

        Ok(())
    }

    fn share(&self, terminal: &mut DefaultTerminal, thing: Thing) -> Result<()> {
        let texts = self.texts();
        let (shared, all) = sharing::shared(thing, self.accounts);
        let is_common = shared == all;
        let (about, yes) = if is_common {
            (texts.ask_own, texts.make_own)
        } else {
            (texts.ask_common, texts.make_common)
        };
        if !confirm::ask(terminal, name_of(thing, texts), about, yes, texts)? {
            return Ok(());
        }
        if is_common {
            sharing::separate(thing, self.accounts)?;
        } else {
            sharing::share(thing, self.accounts)?;
        }

        Ok(())
    }
}

/// Lines of a card, and how many rows it has to pick from.
type Card = (Vec<Line<'static>>, usize);

/// All the messages Okto remembers.
fn count(memory: &Memory) -> Result<i64> {
    Ok(memory.count_before(jiff::Timestamp::UNIX_EPOCH)?.1)
}

/// The buttons of the picked row with air around them, inside the edges of its card.
fn button_rows(names: &[String], action: usize, width: usize) -> Vec<Line<'static>> {
    let mark = look::mark(true);
    let inside = look::inside(width);
    let mut line = vec![mark.clone(), Span::raw("  ")];
    line.extend(look::buttons(names, Some(action)));
    let line = look::spread(line, Span::raw(""), inside, true);
    let air = look::spread(vec![mark], Span::raw(""), inside, true);
    let card = look::card("", SKIN, "", vec![air.clone(), line, air], width);

    card.into_iter().skip(1).take(3).collect()
}

/// What can be done with a row, by the keys that do it.
fn actions(row: Row, accounts: &[Account], texts: &Texts) -> Vec<(&'static str, KeyCode)> {
    match row {
        Row::Account(_) => vec![
            (texts.rename, KeyCode::Enter),
            (texts.sign_in, KeyCode::Char('l')),
        ],
        Row::Keeping(_) | Row::Remembering => vec![
            (texts.longer, KeyCode::Enter),
            (texts.shorter, KeyCode::Char('-')),
        ],
        Row::Versions => vec![(texts.switch, KeyCode::Enter)],
        Row::Rule(_) => vec![
            (texts.other_account, KeyCode::Enter),
            (texts.take_away, KeyCode::Char('x')),
        ],
        Row::Common(thing) => {
            let (shared, all) = sharing::shared(thing, accounts);
            vec![(
                if shared == all {
                    texts.make_own
                } else {
                    texts.make_common
                },
                KeyCode::Enter,
            )]
        }
        Row::Plugins | Row::AddAccount | Row::AddRule | Row::Language(_) => Vec::new(),
    }
}

/// `~/work/` is a folder of the user's home.
fn typed_path(text: &str) -> PathBuf {
    let text = text.trim();
    let path = match text.strip_prefix('~') {
        Some(rest) => std::env::home_dir()
            .unwrap_or_default()
            .join(rest.trim_start_matches('/')),
        None => PathBuf::from(text),
    };

    // Without the slash at the end
    path.components().collect()
}

/// As a shell does it: goes on as far as the folders that begin so are the same.
fn completed(text: &str) -> String {
    let (before, begun) = text.rsplit_once('/').unwrap_or(("", text));
    let folder = typed_path(&format!("{before}/"));
    let names = fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().is_dir());
    let names = names.map(|entry| entry.file_name().to_string_lossy().into_owned());
    let names: Vec<String> = names
        .filter(|name| {
            name.starts_with(begun) && (begun.starts_with('.') || !name.starts_with('.'))
        })
        .collect();
    let Some(first) = names.first() else {
        return text.to_owned();
    };
    let same = first
        .char_indices()
        .map(|(at, letter)| at + letter.len_utf8());
    let same = same
        .take_while(|end| names.iter().all(|name| name.starts_with(&first[..*end])))
        .last()
        .unwrap_or(0);
    let slash = if names.len() == 1 { "/" } else { "" };

    format!("{before}/{}{slash}", &first[..same])
}

/// What the cards need to draw themselves.
struct Shown<'screen> {
    row: Row,
    typing: Option<&'screen Typing>,
    width: usize,
    texts: &'static Texts,
}

/// Only the name on the screen changes: the folder, the rules and the limits keep the account's own one.
fn rename(account: &mut Account, name: &str, settings: &mut Settings) -> Result<()> {
    if name.is_empty() || name == account.name {
        settings.names.remove(&account.name);
        account.label.clone_from(&account.name);
    } else {
        settings.names.insert(account.name.clone(), name.to_owned());
        name.clone_into(&mut account.label);
    }
    settings.write(&Settings::path())?;

    Ok(())
}

/// A folder of its own, then Claude Code asks to sign in. When nobody did, the folder goes away again.
fn add_account(
    terminal: &mut DefaultTerminal,
    accounts: &mut Vec<Account>,
    label: &str,
    settings: &mut Settings,
) -> Result<()> {
    let home = std::env::home_dir().ok_or("the home folder is unknown")?;
    let Some(mut account) = account::create(&home, label)? else {
        return Ok(());
    };
    hand_over(terminal, || claude::sign_in(&account))?;
    if !claude::login(&account).is_ok_and(|login| login.is_signed_in) {
        account::forget_empty(&account)?;
        return Ok(());
    }
    rename(&mut account, label, settings)?;
    accounts.push(account);

    Ok(())
}

/// Each asking starts Claude Code for a moment, so the screen doesn't wait for it.
fn ask_logins(accounts: &[Account]) -> Receiver<(String, Login)> {
    let (sender, coming) = mpsc::channel();
    for account in accounts.iter().cloned() {
        let sender = sender.clone();
        thread::spawn(move || {
            if let Ok(login) = claude::login(&account) {
                let _ = sender.send((account.name, login));
            }
        });
    }

    coming
}

fn accounts_card(
    accounts: &[Account],
    logins: &HashMap<String, Login>,
    shown: &Shown,
) -> Vec<Line<'static>> {
    let (typing, texts) = (shown.typing, shown.texts);
    let width = look::inside(shown.width);
    let mut rows: Vec<Line> = accounts
        .iter()
        .enumerate()
        .map(|(at, account)| {
            let is_picked = shown.row == Row::Account(at);
            let name = match typing {
                Some(Typing::Name(text)) if is_picked => format!("{text}▏"),
                _ => account.label.clone(),
            };
            let (who, tone, dot) = match logins.get(&account.name) {
                Some(login) if login.is_signed_in => {
                    (login.who.clone(), DUST, Span::styled("● ", color(MINT)))
                }
                Some(_) => (
                    texts.not_signed_in.to_owned(),
                    ALARM,
                    Span::styled("○ ", color(ALARM)),
                ),
                None => ("…".to_owned(), DUST, Span::styled("· ", color(DUST))),
            };
            // The one taken where no rule speaks of the folder
            let star = Span::styled(if account.is_main() { " ★" } else { "" }, color(HONEY));
            let left = vec![
                look::mark(is_picked),
                dot,
                Span::styled(name, bold(CREAM)),
                star,
            ];
            look::spread(left, Span::styled(who, color(tone)), width, is_picked)
        })
        .collect();
    let is_picked = shown.row == Row::AddAccount;
    let add = match typing {
        Some(Typing::NewAccount(text)) => format!("+ {text}▏"),
        _ => format!("+ {}", texts.add_account),
    };
    let left = vec![look::mark(is_picked), Span::styled(add, color(MINT))];
    rows.push(look::spread(left, Span::raw(""), width, is_picked));

    look::card(texts.accounts, SKIN, "", rows, shown.width)
}

fn keeping_card(accounts: &[Account], shown: &Shown) -> Vec<Line<'static>> {
    let rows = accounts.iter().enumerate().map(|(at, account)| {
        let is_picked = shown.row == Row::Keeping(at);
        let left = vec![
            look::mark(is_picked),
            Span::styled(account.label.clone(), color(CREAM)),
        ];
        let right = match keeping::days(account) {
            Ok(days) => Span::styled(
                shown.texts.period(days),
                bold(if days > keeping::PERIODS[0] {
                    MINT
                } else {
                    HONEY
                }),
            ),
            Err(error) => Span::styled(error.to_string(), color(ALARM)),
        };
        look::spread(left, right, look::inside(shown.width), is_picked)
    });

    look::card(shown.texts.keeping, SKIN, "", rows.collect(), shown.width)
}

fn remembering_card(settings: &Settings, count: i64, shown: &Shown) -> Vec<Line<'static>> {
    let texts = shown.texts;
    let is_picked = shown.row == Row::Remembering;
    let left = vec![
        look::mark(is_picked),
        Span::styled("Okto", color(CREAM)),
        Span::styled(format!("   {}: {count}", texts.remembered), color(DUST)),
    ];
    let time = settings
        .remember
        .map_or_else(|| texts.for_ever.to_owned(), |days| texts.period(days));
    let row = look::spread(
        left,
        Span::styled(time, bold(MINT)),
        look::inside(shown.width),
        is_picked,
    );

    look::card(texts.remembering, SKIN, "", vec![row], shown.width)
}

fn versions_card(settings: &Settings, shown: &Shown) -> Vec<Line<'static>> {
    let texts = shown.texts;
    let is_picked = shown.row == Row::Versions;
    let (state, tone) = if settings.is_quiet_about_versions {
        (texts.not_told, DUST)
    } else {
        (texts.told, MINT)
    };
    let row = look::spread(
        vec![
            look::mark(is_picked),
            Span::styled(format!("Okto {}", env!("CARGO_PKG_VERSION")), color(CREAM)),
        ],
        Span::styled(state, bold(tone)),
        look::inside(shown.width),
        is_picked,
    );

    look::card(texts.versions, SKIN, "", vec![row], shown.width)
}

fn name_of(thing: Thing, texts: &Texts) -> &'static str {
    match thing {
        Thing::Skills => texts.skills,
        Thing::Instructions => texts.instructions,
        Thing::Agents => texts.agents,
        Thing::Commands => texts.commands,
    }
}

fn common_card(accounts: &[Account], common: &[Thing], shown: &Shown) -> Vec<Line<'static>> {
    let texts = shown.texts;
    if common.is_empty() {
        return Vec::new();
    }
    let line = |row: Row, name: &str, state: String, tone| {
        let is_picked = shown.row == row;
        let left = vec![
            look::mark(is_picked),
            Span::styled(name.to_owned(), color(CREAM)),
        ];
        look::spread(
            left,
            Span::styled(state, tone),
            look::inside(shown.width),
            is_picked,
        )
    };
    let mut rows: Vec<Line> = common
        .iter()
        .map(|thing| {
            let (state, tone) = match sharing::shared(*thing, accounts) {
                (0, _) => (texts.each_own.to_owned(), color(DUST)),
                (shared, all) if shared == all => (texts.for_all.to_owned(), bold(MINT)),
                (shared, all) => (
                    format!("{} {}/{}", texts.for_some, shared + 1, all + 1),
                    bold(HONEY),
                ),
            };
            line(Row::Common(*thing), name_of(*thing, texts), state, tone)
        })
        .collect();
    rows.push(line(
        Row::Plugins,
        texts.plugins,
        texts.each_own.to_owned(),
        color(DUST),
    ));

    look::card(texts.sharing, SKIN, "", rows, shown.width)
}

fn rules_card(rules: &[Rule], accounts: &[Account], shown: &Shown) -> Vec<Line<'static>> {
    let width = look::inside(shown.width);
    let mut rows: Vec<Line> = rules
        .iter()
        .enumerate()
        .map(|(at, rule)| {
            let is_picked = shown.row == Row::Rule(at);
            let account = accounts.iter().find(|account| account.name == rule.account);
            // A rule of an account that is gone is told apart
            let whose = account.map_or_else(
                || Span::styled(rule.account.clone(), color(ALARM)),
                |account| {
                    Span::styled(
                        account.label.clone(),
                        bold(if account.is_main() { MINT } else { WATER }),
                    )
                },
            );
            let left = vec![
                look::mark(is_picked),
                Span::styled(start::shortly(&rule.path), color(CREAM)),
            ];
            look::spread(left, whose, width, is_picked)
        })
        .collect();
    let is_picked = shown.row == Row::AddRule;
    let add = match shown.typing {
        Some(Typing::Folder(text)) => format!("+ {text}▏"),
        _ => format!("+ {}", shown.texts.add_rule),
    };
    rows.push(look::spread(
        vec![look::mark(is_picked), Span::styled(add, color(MINT))],
        Span::raw(""),
        width,
        is_picked,
    ));

    look::card(shown.texts.folders, SKIN, "", rows, shown.width)
}

fn languages_card(settings: &Settings, shown: &Shown) -> Vec<Line<'static>> {
    let texts = shown.texts;
    let chosen = settings.language.as_deref();
    let chosen = chosen.and_then(|code| LANGUAGES.iter().position(|(known, ..)| *known == code));
    let chosen = chosen.map_or(0, |at| at + 1);
    let names = std::iter::once(texts.as_system).chain(LANGUAGES.iter().map(|(_, name, _)| *name));
    let rows = names.enumerate().map(|(row, name)| {
        let is_picked = shown.row == Row::Language(row);
        let left = vec![look::mark(is_picked), Span::styled(name, color(CREAM))];
        let right = Span::styled(if row == chosen { "✓" } else { "" }, bold(MINT));
        look::spread(left, right, look::inside(shown.width), is_picked)
    });

    look::card(texts.language, SKIN, "", rows.collect(), shown.width)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::{completed, typed_path};

    #[test]
    fn a_path_is_typed_as_in_a_shell() {
        let folder = std::env::temp_dir().join(format!("okto-type-{}", std::process::id()));
        for name in ["shop-one", "shop-two", "site", ".hidden"] {
            fs::create_dir_all(folder.join(name)).unwrap();
        }
        let base = folder.display();

        assert_eq!(completed(&format!("{base}/sh")), format!("{base}/shop-"));
        assert_eq!(completed(&format!("{base}/si")), format!("{base}/site/"));
        assert_eq!(completed(&format!("{base}/none")), format!("{base}/none"));
        assert_eq!(completed(&format!("{base}/.h")), format!("{base}/.hidden/"));
        assert_eq!(typed_path("/work/shop/"), Path::new("/work/shop"));
        assert_eq!(
            typed_path("~/shop"),
            std::env::home_dir().unwrap().join("shop")
        );

        fs::remove_dir_all(folder).unwrap();
    }
}
