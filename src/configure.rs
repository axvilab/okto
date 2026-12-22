//! The settings: the accounts, each with a name of the user's own, whose each folder is, and the language.

use std::collections::HashMap;
use std::error::Error;
use std::fs;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::thread;

use ratatui::DefaultTerminal;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::{Constraint, Layout};
use ratatui::text::{Line, Span};

use crate::account::{self, Account};
use crate::claude::{self, Login};
use crate::confirm;
use crate::input::{self, Input};
use crate::language::{LANGUAGES, Texts};
use crate::look::{self, ALARM, CREAM, DUST, HONEY, MINT, SKIN, WATER, bold, color};
use crate::memory::Memory;
use crate::settings::Settings;
use crate::sharing::{self, THINGS, Thing};
use crate::start::{self, Rule};
use crate::{BEAT, first_line, hand_over, keeping, screen, scrolled};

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
) -> Result<(), Box<dyn Error>> {
    let mut picked = 0_usize;
    let mut typing: Option<Typing> = None;
    let mut logins = HashMap::new();
    let mut coming = ask_logins(accounts);

    let mut is_wrong = false;
    let mut remembered = Memory::open(&Memory::path())?
        .count_before(jiff::Timestamp::UNIX_EPOCH)?
        .1;
    let mut action = 0_usize;
    let mut rules = settings.rules.clone().unwrap_or_default();
    rules.sort_by(|a, b| a.path.cmp(&b.path));

    loop {
        logins.extend(coming.try_iter());
        let texts = Texts::of(settings.language.as_deref());
        // One account has nobody to share with
        let common: &[Thing] = if accounts.len() > 1 { &THINGS } else { &[] };
        let rows: Vec<Row> = (0..accounts.len())
            .map(Row::Account)
            .chain([Row::AddAccount])
            .chain((0..accounts.len()).map(Row::Keeping))
            .chain([Row::Remembering, Row::Versions])
            .chain(common.iter().copied().map(Row::Common))
            .chain((!common.is_empty()).then_some(Row::Plugins))
            .chain((0..=LANGUAGES.len()).map(Row::Language))
            .chain((0..rules.len()).map(Row::Rule))
            .chain([Row::AddRule])
            .collect();
        picked = picked.min(rows.len() - 1);
        // The folders stand last
        let folders = rows.len() - rules.len() - 1;
        let row = rows[picked];
        let actions = if typing.is_some() {
            Vec::new()
        } else {
            actions(row, accounts, texts)
        };
        action = action.min(actions.len().saturating_sub(1));
        let hint = match (&typing, row) {
            (Some(_), _) if is_wrong => texts.no_such_folder,
            (Some(Typing::Folder(_)), _) => texts.type_a_folder,
            (Some(_), _) => texts.type_a_name,
            (None, Row::Account(_)) if action == 1 => texts.say_sign_in,
            (None, Row::Account(0)) => &format!("{}. {}", texts.say_rename, texts.say_main),
            (None, Row::Account(_)) => texts.say_rename,
            (None, Row::AddAccount) => texts.add_account_hint,
            (None, Row::Keeping(_)) => texts.keeping_keys,
            (None, Row::Remembering) => texts.say_remember,
            (None, Row::Versions) => texts.say_versions,
            (None, Row::Common(_)) => texts.say_sharing,
            (None, Row::Plugins) => texts.say_plugins,
            (None, Row::Rule(_)) if action == 1 => texts.say_take_away,
            (None, Row::Rule(_)) => texts.say_rule,
            (None, Row::AddRule) => texts.add_rule_hint,
            (None, Row::Language(_)) => "",
        };
        terminal.draw(|frame| {
            let [top, middle, bottom] = screen(frame, 2);
            let line = Line::styled(
                format!("  {hint}"),
                color(if typing.is_some() { HONEY } else { CREAM }),
            );
            frame.render_widget(line, top);

            let names: Vec<String> = actions.iter().map(|(name, _)| (*name).to_owned()).collect();
            let keys: Vec<KeyCode> = actions.iter().map(|(_, key)| *key).collect();
            let is_wide = middle.width >= WIDE;
            let columns = if is_wide {
                Layout::horizontal([Constraint::Fill(1), Constraint::Fill(1)])
                    .spacing(1)
                    .split(middle)
                    .to_vec()
            } else {
                vec![middle]
            };
            for (at, area) in columns.iter().enumerate() {
                let width = usize::from(area.width);
                let shown = Shown {
                    row,
                    typing: typing.as_ref(),
                    width,
                    texts,
                };
                let own = [
                    (accounts_card(accounts, &logins, &shown), accounts.len() + 1),
                    (keeping_card(accounts, &shown), accounts.len()),
                    (remembering_card(settings, remembered, &shown), 1),
                    (versions_card(settings, &shown), 1),
                    (
                        common_card(accounts, common, &shown),
                        common.len() + usize::from(!common.is_empty()),
                    ),
                    (languages_card(settings, &shown), LANGUAGES.len() + 1),
                ];
                let folder_card = (rules_card(&rules, accounts, &shown), rules.len() + 1);
                let (cards, mut next) = match (is_wide, at) {
                    (true, 0) => (own.to_vec(), 0),
                    (true, _) => (vec![folder_card], folders),
                    (false, _) => (own.into_iter().chain([folder_card]).collect(), 0),
                };
                let (mut lines, mut whose) = (Vec::new(), Vec::new());
                for (card, count) in cards {
                    if card.is_empty() {
                        continue;
                    }
                    lines.extend(card);
                    whose.push(None);
                    whose.extend((next..next + count).map(|at| Some(Input::Pick(at))));
                    whose.push(None);
                    next += count;
                }

                let under = whose
                    .iter()
                    .position(|one| *one == Some(Input::Pick(picked)));
                let under = under.filter(|_| !names.is_empty());
                if let Some(at) = under {
                    let mark = look::mark(true);
                    let mut line = vec![mark.clone(), Span::raw("  ")];
                    line.extend(look::buttons(&names, Some(action)));
                    let inside = look::inside(width);
                    let air = look::spread(vec![mark], Span::raw(""), inside, true);
                    let rows = vec![
                        air.clone(),
                        look::spread(line, Span::raw(""), inside, true),
                        air,
                    ];
                    lines.splice(
                        at + 1..=at,
                        look::card("", SKIN, "", rows, width)
                            .into_iter()
                            .skip(1)
                            .take(3),
                    );
                    whose.splice(at + 1..=at, [Some(Input::Pick(picked)); 3]);
                }
                let end = whose
                    .iter()
                    .rposition(|one| *one == Some(Input::Pick(picked)))
                    .unwrap_or(0);
                let from = first_line(lines.len(), area.height.into(), end);
                scrolled(frame, *area, lines, &whose, from);
                let y = under
                    .and_then(|at| (at + 2).checked_sub(from))
                    .filter(|y| *y < usize::from(area.height));
                if let Some(y) = y {
                    input::buttons(
                        frame,
                        area.x + 6,
                        area.y + u16::try_from(y).unwrap_or(0),
                        &names,
                        &keys,
                    );
                }
            }
            let keys = [
                format!("↑↓ {}", texts.choose),
                format!("←→ {}", texts.act),
                format!("Enter {}", texts.press),
                texts.back.to_owned(),
            ];
            input::keys(frame, bottom, &keys.each_ref().map(String::as_str));
        })?;

        let Some(input) = input::next(BEAT)? else {
            continue;
        };
        let key = match input {
            Input::Key(KeyCode::Char(letter)) if typing.is_none() => {
                KeyCode::Char(input::latin(letter))
            }
            Input::Key(key) | Input::Press(key) => key,
            Input::Paste => continue,
            // While something is typed the rows stand still
            Input::Pick(_) | Input::PickOther(_) if typing.is_some() => continue,
            Input::Pick(at) | Input::PickOther(at) if at == picked => KeyCode::Enter,
            Input::Pick(at) | Input::PickOther(at) => {
                (picked, action) = (at, 0);
                continue;
            }
        };
        if let Some(what) = &mut typing {
            is_wrong = false;
            let is_folder = matches!(what, Typing::Folder(_));
            let (Typing::Name(text) | Typing::NewAccount(text) | Typing::Folder(text)) = what;
            match key {
                KeyCode::Esc => typing = None,
                KeyCode::Backspace => drop(text.pop()),
                KeyCode::Tab if is_folder => *text = completed(text),
                KeyCode::Char(letter) if is_folder || text.chars().count() < 16 => {
                    text.push(letter)
                }
                KeyCode::Enter => match typing.take() {
                    Some(Typing::Name(name)) => {
                        if let Row::Account(at) = row {
                            rename(&mut accounts[at], name.trim(), settings)?;
                        }
                    }
                    Some(Typing::NewAccount(name)) => {
                        add_account(terminal, accounts, name.trim(), settings)?;
                        coming = ask_logins(accounts);
                    }
                    Some(Typing::Folder(text)) => {
                        let path = typed_path(&text);
                        if path.is_absolute() && path.is_dir() {
                            let at = rules
                                .iter()
                                .position(|rule| rule.path == path)
                                .unwrap_or_else(|| {
                                    let at = rules.partition_point(|rule| rule.path < path);
                                    rules.insert(
                                        at,
                                        Rule {
                                            path,
                                            account: accounts[0].name.clone(),
                                        },
                                    );
                                    at
                                });
                            keep(&rules, settings)?;
                            // The new one is picked, so that Enter gives it its account at once
                            picked = folders + at;
                        } else {
                            is_wrong = true;
                            typing = Some(Typing::Folder(text));
                        }
                    }
                    None => {}
                },
                _ => {}
            }
            continue;
        }

        let key = match key {
            // The other column is next past the first and the last button
            KeyCode::Left if action == 0 => {
                if picked >= folders {
                    picked = 0;
                }
                continue;
            }
            KeyCode::Right if action + 1 >= actions.len() => {
                if picked < folders {
                    (picked, action) = (folders, 0);
                }
                continue;
            }
            KeyCode::Left => {
                action = action.saturating_sub(1);
                continue;
            }
            KeyCode::Right => {
                action += 1;
                continue;
            }
            KeyCode::Up | KeyCode::Down => {
                action = 0;
                key
            }
            // The first button is what Enter does anyway
            KeyCode::Enter if action > 0 && !matches!(input, Input::Press(_)) => {
                actions.get(action).map_or(key, |(_, key)| *key)
            }
            _ => key,
        };
        match (key, row) {
            (KeyCode::Esc | KeyCode::Char('q'), _) => return Ok(()),
            (KeyCode::Up, _) => picked = picked.saturating_sub(1),
            (KeyCode::Down, _) => picked += 1,
            (KeyCode::Char('l'), Row::Account(at)) => {
                hand_over(terminal, || claude::sign_in(&accounts[at]))?;
                coming = ask_logins(accounts);
            }
            (KeyCode::Enter, Row::Account(at)) => {
                typing = Some(Typing::Name(accounts[at].label.clone()))
            }
            (KeyCode::Enter, Row::AddAccount) => typing = Some(Typing::NewAccount(String::new())),
            (KeyCode::Enter, Row::Keeping(at)) => {
                if let Some(days) = keeping::longer(keeping::days(&accounts[at])?) {
                    keeping::keep(&accounts[at], days)?;
                }
            }
            (KeyCode::Char('-'), Row::Keeping(at)) => {
                if let Some(days) = keeping::shorter(keeping::days(&accounts[at])?) {
                    let older = keeping::older(&accounts[at], days)?;
                    let about = format!("{}. {}: {older}", texts.keep_shorter, texts.deleted_now);
                    let yes = format!("{} → {}", accounts[at].label, texts.period(days));
                    if confirm::ask(terminal, texts.ask_shorter, &about, &yes, texts)? {
                        keeping::keep(&accounts[at], days)?;
                    }
                }
            }
            (KeyCode::Enter, Row::Common(thing)) => {
                let (shared, all) = sharing::shared(thing, accounts);
                let name = name_of(thing, texts);
                let (about, yes) = if shared == all {
                    (texts.ask_own, texts.make_own)
                } else {
                    (texts.ask_common, texts.make_common)
                };
                if confirm::ask(terminal, name, about, yes, texts)? {
                    if shared == all {
                        sharing::separate(thing, accounts)?
                    } else {
                        sharing::share(thing, accounts)?
                    }
                }
            }
            (KeyCode::Enter, Row::Remembering) => {
                settings.remember = settings.remember.and_then(keeping::remember_longer);
                settings.write(&Settings::path())?;
            }
            (KeyCode::Char('-'), Row::Remembering) => {
                if let Some(days) = keeping::remember_shorter(settings.remember) {
                    let shorter = Settings {
                        remember: Some(days),
                        ..Settings::default()
                    };
                    let mut memory = Memory::open(&Memory::path())?;
                    let moment = shorter.forgets_before().ok_or("the time is out of range")?;
                    let about =
                        format!("{}: {}", texts.forget_about, memory.count_before(moment)?.0);
                    let yes = format!("Okto → {}", texts.period(days));
                    if confirm::ask(terminal, texts.ask_forget, &about, &yes, texts)? {
                        settings.remember = Some(days);
                        settings.write(&Settings::path())?;
                        memory.forget_before(moment)?;
                        remembered = memory.count_before(jiff::Timestamp::UNIX_EPOCH)?.1;
                    }
                }
            }
            (KeyCode::Enter, Row::Versions) => {
                settings.is_quiet_about_versions = !settings.is_quiet_about_versions;
                settings.write(&Settings::path())?;
            }
            (KeyCode::Enter, Row::Rule(at)) => {
                let now = accounts
                    .iter()
                    .position(|account| account.name == rules[at].account);
                let next = now.map_or(0, |now| (now + 1) % accounts.len());
                rules[at].account.clone_from(&accounts[next].name);
                keep(&rules, settings)?;
            }
            (KeyCode::Char('x') | KeyCode::Delete, Row::Rule(at)) => {
                rules.remove(at);
                keep(&rules, settings)?;
            }
            (KeyCode::Enter, Row::AddRule) => {
                let here = std::env::current_dir()?;
                typing = Some(Typing::Folder(start::shortly(&here)));
            }
            (KeyCode::Enter, Row::Language(at)) => {
                settings.language = at.checked_sub(1).map(|at| LANGUAGES[at].0.to_owned());
                settings.write(&Settings::path())?;
            }
            _ => {}
        }
    }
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

fn keep(rules: &[Rule], settings: &mut Settings) -> Result<(), Box<dyn Error>> {
    settings.rules = Some(rules.to_vec());
    settings.write(&Settings::path())?;

    Ok(())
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
fn rename(
    account: &mut Account,
    name: &str,
    settings: &mut Settings,
) -> Result<(), Box<dyn Error>> {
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
) -> Result<(), Box<dyn Error>> {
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
