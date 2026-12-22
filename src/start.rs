//! A new session: the folder is picked, and the account comes by itself from the rules and from what was used there.

use std::collections::HashMap;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use std::{env, fs};

use ratatui::crossterm::event::KeyCode;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::{DefaultTerminal, Frame};
use serde::{Deserialize, Serialize};

use crate::account::Account;
use crate::day::limits_row;
use crate::input::{self, Input};
use crate::language::Texts;
use crate::limits::Limits;
use crate::look::{self, CREAM, DUST, HONEY, MINT, SKIN, bold, color};
use crate::{WAIT, browse, screen, session, time};

/// Sessions under `path` belong to `account`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub path: PathBuf,
    pub account: String,
}

struct Folder {
    path: PathBuf,
    account: String,
    used: Option<SystemTime>,
    /// Typed, and not on the disk yet: it is made when the talk begins.
    is_new: bool,
}

/// Pick a folder on the disk, and make a new one. No letter does it: letters are looked for.
const BUTTONS: [KeyCode; 2] = [KeyCode::F(2), KeyCode::F(3)];

/// Where to start and for whom.
pub fn choose(
    terminal: &mut DefaultTerminal,
    accounts: &[Account],
    rules: &[Rule],
    limits: &[(Account, Limits)],
    mut words: String,
    texts: &Texts,
) -> Result<Option<(Account, PathBuf)>, Box<dyn Error>> {
    let folders = used(accounts, rules)?;
    let mut picked = 0_usize;
    // The account asked for with Tab goes before the one the folder has
    let mut asked: Option<usize> = None;
    // One of the buttons above the list, when the arrows stand there
    let mut button: Option<usize> = None;
    let mut note = None;

    loop {
        let shown = matching(&folders, &words, rules);
        picked = picked.min(shown.len().saturating_sub(1));
        let own = shown.get(picked).and_then(|folder| {
            accounts
                .iter()
                .position(|account| account.name == folder.account)
        });
        let account = asked.or(own).unwrap_or(0);
        terminal.draw(|frame| {
            draw(
                frame,
                (&words, note),
                &shown,
                (picked, account, button),
                accounts,
                limits,
                texts,
            )
        })?;

        let Some(input) = input::next(WAIT)? else {
            continue;
        };
        let key = match input {
            Input::Key(key) | Input::Press(key) => key,
            Input::Paste => continue,
            // A second click on the same folder starts it
            Input::Pick(at) if at == picked && button.is_none() => KeyCode::Enter,
            Input::Pick(at) => {
                (picked, asked, button) = (at, None, None);
                continue;
            }
            Input::PickOther(at) => {
                asked = Some(at);
                continue;
            }
        };
        note = None;
        let key = match (key, button) {
            (KeyCode::Enter, Some(at)) => BUTTONS[at],
            (KeyCode::Up, None) if picked == 0 => {
                button = Some(0);
                continue;
            }
            (KeyCode::Up, Some(_)) => continue,
            (KeyCode::Left | KeyCode::Right, _) => {
                button = Some(usize::from(key == KeyCode::Right && button.is_some()));
                continue;
            }
            (KeyCode::Down, Some(_)) => {
                button = None;
                continue;
            }
            _ => key,
        };
        match key {
            KeyCode::F(_) => {
                // Next to where one works, that's where a project is looked for
                let near = shown
                    .get(picked)
                    .or(shown.first())
                    .and_then(|folder| folder.path.parent());
                let near = near
                    .map(Path::to_owned)
                    .or_else(env::home_dir)
                    .unwrap_or_else(|| PathBuf::from("/"));
                if let Some(folder) = browse::choose(terminal, near, key == BUTTONS[1], texts)? {
                    // It stands here alone, with its account: Enter begins the talk
                    (words, picked, asked) = (folder.to_string_lossy().into_owned(), 0, None);
                    button = None;
                }
            }
            KeyCode::Esc => return Ok(None),
            KeyCode::Enter => {
                let Some(folder) = shown.get(picked) else {
                    continue;
                };
                if folder.is_new && fs::create_dir(&folder.path).is_err() {
                    note = Some(texts.not_made);
                    continue;
                }
                return Ok(Some((accounts[account].clone(), folder.path.clone())));
            }
            KeyCode::Tab => asked = Some((account + 1) % accounts.len()),
            KeyCode::Up => (picked, asked) = (picked.saturating_sub(1), None),
            KeyCode::Down => (picked, asked) = (picked + 1, None),
            KeyCode::Backspace => {
                words.pop();
                (picked, asked) = (0, None);
            }
            KeyCode::Char(letter) => {
                words.push(letter);
                (picked, asked, button) = (0, None, None);
            }
            _ => {}
        }
    }
}

/// The folders sessions were in, the latest first, each with its account.
fn used(accounts: &[Account], rules: &[Rule]) -> Result<Vec<Folder>, Box<dyn Error>> {
    let mut latest: HashMap<PathBuf, (SystemTime, String)> = HashMap::new();
    for account in accounts {
        for transcript in session::transcripts(&account.folder)? {
            let Some(path) = session::beginning(&transcript)?.filter(|path| path.is_dir()) else {
                continue;
            };
            let at = fs::metadata(&transcript)?.modified()?;
            let known = latest.entry(path).or_insert((at, account.name.clone()));
            if at > known.0 {
                *known = (at, account.name.clone());
            }
        }
    }

    let mut folders: Vec<Folder> = latest
        .into_iter()
        .map(|(path, (at, last))| Folder {
            account: by_rule(rules, &path).map_or(last, str::to_owned),
            used: Some(at),
            is_new: false,
            path,
        })
        .collect();
    folders.sort_by_key(|folder| std::cmp::Reverse(folder.used));

    Ok(folders)
}

/// The closest rule above the folder.
pub fn by_rule<'rules>(rules: &'rules [Rule], folder: &Path) -> Option<&'rules str> {
    rules
        .iter()
        .filter(|rule| folder.starts_with(&rule.path))
        .max_by_key(|rule| rule.path.components().count())
        .map(|rule| rule.account.as_str())
}

/// Folders with every word in their path. A path typed whole (`~/new`, `/work/new`) is offered too.
fn matching<'folders>(
    folders: &'folders [Folder],
    words: &str,
    rules: &[Rule],
) -> Vec<std::borrow::Cow<'folders, Folder>> {
    use std::borrow::Cow;

    let typed = match words.strip_prefix('~') {
        Some(rest) => env::home_dir()
            .unwrap_or_default()
            .join(rest.trim_start_matches('/')),
        None => PathBuf::from(words),
    };
    // Only the last folder of a path is made: a slip higher up would make a whole tree
    let is_new =
        !typed.exists() && typed.file_name().is_some() && typed.parent().is_some_and(Path::is_dir);
    if typed.is_absolute() && (typed.is_dir() || is_new) {
        if let Some(known) = folders.iter().find(|folder| folder.path == typed) {
            return vec![Cow::Borrowed(known)];
        }
        let account = by_rule(rules, &typed).unwrap_or("main").to_owned();
        return vec![Cow::Owned(Folder {
            path: typed,
            account,
            used: None,
            is_new,
        })];
    }

    let words: Vec<String> = words.split_whitespace().map(str::to_lowercase).collect();
    let has = |folder: &&Folder| {
        let path = folder.path.to_string_lossy().to_lowercase();
        words.iter().all(|word| path.contains(word.as_str()))
    };

    folders.iter().filter(has).map(Cow::Borrowed).collect()
}

impl Clone for Folder {
    fn clone(&self) -> Self {
        Self {
            path: self.path.clone(),
            account: self.account.clone(),
            used: self.used,
            is_new: self.is_new,
        }
    }
}

fn draw(
    frame: &mut Frame,
    (words, note): (&str, Option<&str>),
    folders: &[std::borrow::Cow<Folder>],
    (picked, account, button): (usize, usize, Option<usize>),
    accounts: &[Account],
    limits: &[(Account, Limits)],
    texts: &Texts,
) {
    let [top, middle, bottom] = screen(frame, 4);
    let mut head = vec![look::asking("+", words, texts.which_folder)];
    head.extend(note.map(|note| Line::styled(format!("  {note}"), bold(HONEY))));
    frame.render_widget(Paragraph::new(head), top);
    let names = [texts.on_the_disk, texts.make_new].map(str::to_owned);
    let mut line = vec![Span::raw("  ")];
    line.extend(look::buttons(&names, button));
    let row = Rect {
        y: top.y + 2,
        height: 1,
        ..top
    };
    frame.render_widget(Line::from(line), row);
    input::buttons(frame, row.x + 2, row.y, &names, &BUTTONS);

    let who: Vec<Line> = accounts
        .iter()
        .enumerate()
        .map(|(at, one)| {
            let mark = Span::styled(if at == account { "▌ " } else { "  " }, color(SKIN));
            let known = limits.iter().find(|(account, _)| account.name == one.name);
            let mut spans = vec![mark];
            match known {
                Some((_, limits)) => spans.extend(limits_row(&one.label, limits, &texts.weekdays)),
                None => spans.push(Span::styled(one.label.clone(), bold(CREAM))),
            }
            look::picked(Line::from(spans), at == account)
        })
        .collect();
    let rows = u16::try_from(accounts.len())
        .unwrap_or(u16::MAX)
        .saturating_add(2);
    let [list, below] =
        Layout::vertical([Constraint::Fill(1), Constraint::Length(rows)]).areas(middle);
    let width = usize::from(list.width);
    let fit = usize::from(list.height.saturating_sub(2)).max(1);
    let from = picked.saturating_sub(fit - 1);
    let label = |name: &str| {
        let account = accounts.iter().find(|account| account.name == name);
        account.map_or_else(|| name.to_owned(), |account| account.label.clone())
    };
    let list_rows = folders.iter().enumerate().skip(from).take(fit);
    let list_rows = list_rows.map(|(at, folder)| {
        in_list(
            folder,
            &label(&folder.account),
            at == picked && button.is_none(),
            texts,
            look::inside(width),
        )
    });
    let name = texts.new_session.trim_start_matches("N ").to_uppercase();
    let card = look::card(
        &name,
        SKIN,
        &folders.len().to_string(),
        list_rows.collect(),
        width,
    );
    frame.render_widget(Paragraph::new(card), list);
    frame.render_widget(
        Paragraph::new(look::card(texts.account, SKIN, "", who, width)),
        below,
    );

    let keys = [
        "↑↓ ",
        &format!("Tab {}", texts.account.to_lowercase()),
        texts.open,
        texts.back,
    ];
    let shown = (from..folders.len())
        .take(fit)
        .map(|at| Some(Input::Pick(at)));
    input::rows(frame, list, shown);
    input::rows(
        frame,
        below,
        (0..accounts.len()).map(|at| Some(Input::PickOther(at))),
    );
    input::keys(frame, bottom, &keys);
}

/// `~/shop` for a folder of the user's home.
pub fn shortly(folder: &Path) -> String {
    let home = env::home_dir().unwrap_or_default();

    match folder.strip_prefix(&home) {
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => folder.display().to_string(),
    }
}

fn in_list(
    folder: &Folder,
    whose: &str,
    is_picked: bool,
    texts: &Texts,
    width: usize,
) -> Line<'static> {
    let name = folder
        .path
        .file_name()
        .unwrap_or(folder.path.as_os_str())
        .to_string_lossy()
        .into_owned();
    let path = shortly(&folder.path);
    if folder.is_new {
        let left = vec![
            Span::styled(if is_picked { "▌ " } else { "  " }, color(SKIN)),
            Span::styled(format!("+ {}: {path}", texts.make_new), bold(MINT)),
        ];
        return look::spread(
            left,
            Span::styled(whose.to_owned(), color(DUST)),
            width,
            is_picked,
        );
    }
    let used = folder
        .used
        .and_then(|at| jiff::Timestamp::try_from(at).ok());
    let used = used
        .map(|at| time::human(at, jiff::Timestamp::now(), texts))
        .unwrap_or_default();
    let left = vec![
        Span::styled(if is_picked { "▌ " } else { "  " }, color(SKIN)),
        Span::styled(look::column(&name, 22), bold(look::project(&name))),
        Span::styled(look::column(whose, 11), color(DUST)),
        Span::styled(path, color(if is_picked { CREAM } else { DUST })),
    ];

    look::spread(left, Span::styled(used, color(DUST)), width, is_picked)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{Folder, Rule, by_rule, matching};

    fn rules() -> Vec<Rule> {
        [("/work", "main"), ("/work/office", "work")]
            .map(|(path, account)| Rule {
                path: PathBuf::from(path),
                account: account.to_owned(),
            })
            .to_vec()
    }

    #[test]
    fn the_closest_rule_decides() {
        let rules = rules();

        assert_eq!(by_rule(&rules, Path::new("/work/shop")), Some("main"));
        assert_eq!(
            by_rule(&rules, Path::new("/work/office/portal")),
            Some("work")
        );
        assert_eq!(
            by_rule(&rules, Path::new("/work/officers")),
            Some("main"),
            "a folder, not letters"
        );
        assert_eq!(by_rule(&rules, Path::new("/home")), None);
    }

    #[test]
    fn folders_are_found_by_words_and_by_a_whole_path() {
        let folder = |path: &str| Folder {
            path: path.into(),
            account: "main".to_owned(),
            used: None,
            is_new: false,
        };
        let folders = [folder("/work/shop"), folder("/work/office/portal")];
        let found = |words| {
            let found = matching(&folders, words, &rules());
            found
                .iter()
                .map(|folder| folder.path.display().to_string())
                .collect::<Vec<_>>()
        };

        assert_eq!(found("").len(), 2);
        assert_eq!(found("Office work"), ["/work/office/portal"]);
        assert_eq!(found("/tmp"), ["/tmp"]);
        let inner = [folder("/tmp/shop"), folder("/tmp")];
        assert_eq!(
            matching(&inner, "/tmp", &[]).len(),
            1,
            "the folder itself, not what is in it"
        );
        assert!(found("nowhere").is_empty());

        let typed = |words| {
            matching(&folders, words, &[])
                .iter()
                .map(|folder| folder.is_new)
                .collect::<Vec<_>>()
        };
        assert_eq!(typed("/tmp/okto-is-not-here"), [true]);
        assert_eq!(typed("/tmp"), [false]);
        assert!(
            typed("/tmp/okto-is-not-here/nor-here").is_empty(),
            "one folder, not a tree of them"
        );
    }
}
