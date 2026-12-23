//! Whose a folder is: the rules, and the question about a folder no rule speaks of. Asked once, it is kept among them.

use std::error::Error;
use std::path::{Path, PathBuf};

use ratatui::DefaultTerminal;
use ratatui::crossterm::event::KeyCode;
use ratatui::text::{Line, Span};
use serde::{Deserialize, Serialize};

use crate::account::Account;
use crate::input::{self, Input};
use crate::language::Texts;
use crate::limits;
use crate::look::{self, CREAM, HONEY, MINT, SKIN, bold, color};
use crate::settings::Settings;
use crate::start;
use crate::{WAIT, screen, scrolled};

/// Sessions under `path` belong to `account`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub path: PathBuf,
    pub account: String,
}

/// The closest rule above the folder.
pub fn by_rule<'rules>(rules: &'rules [Rule], folder: &Path) -> Option<&'rules str> {
    rules
        .iter()
        .filter(|rule| folder.starts_with(&rule.path))
        .max_by_key(|rule| rule.path.components().count())
        .map(|rule| rule.account.as_str())
}

/// None when the user went back.
pub fn ask<'accounts>(
    accounts: &'accounts [Account],
    folder: &Path,
    settings: &mut Settings,
) -> Result<Option<&'accounts Account>, Box<dyn Error>> {
    let mut terminal = input::open_screen()?;
    let texts = Texts::of(settings.language.as_deref());
    let asked = Asked {
        about: &start::shortly(folder),
        question: texts.whose_folder,
        hint: texts.whose_hint,
        here: None,
    };
    let chosen = choose(&mut terminal, accounts, &asked, 0, texts);
    input::close_screen();
    let Some(account) = chosen?.and_then(|at| accounts.get(at)) else {
        return Ok(None);
    };
    keep(folder, account, settings)?;

    Ok(Some(account))
}

/// From now on the folder is this account's, unless a rule speaks of it already.
pub fn keep(
    folder: &Path,
    account: &Account,
    settings: &mut Settings,
) -> Result<(), Box<dyn Error>> {
    let rules = settings.rules.get_or_insert_default();
    if by_rule(rules, folder).is_none() {
        rules.push(Rule {
            path: folder.to_owned(),
            account: account.name.clone(),
        });
        settings.write(&Settings::path())?;
    }

    Ok(())
}

/// What stands above the accounts.
pub struct Asked<'screen> {
    pub question: &'static str,
    pub about: &'screen str,
    pub hint: &'static str,
    /// The account it is on now.
    pub here: Option<usize>,
}

/// One of the accounts, each with what is left of its limits.
pub fn choose(
    terminal: &mut DefaultTerminal,
    accounts: &[Account],
    asked: &Asked,
    mut picked: usize,
    texts: &Texts,
) -> Result<Option<usize>, Box<dyn Error>> {
    let known = limits::known(&limits::path());

    loop {
        terminal.draw(|frame| {
            let [top, middle, bottom] = screen(frame, 3);
            let question = Line::from(vec![
                Span::styled(format!("  {}  ", asked.question), bold(HONEY)),
                Span::styled(asked.about.to_owned(), bold(CREAM)),
            ]);
            let hint = Line::styled(format!("  {}", asked.hint), color(CREAM));
            frame.render_widget(ratatui::widgets::Paragraph::new(vec![question, hint]), top);

            let width = usize::from(middle.width);
            let rows = accounts.iter().enumerate().map(|(at, account)| {
                let mark = look::mark(at == picked);
                let mut left = vec![mark];
                match known.get(&account.name) {
                    Some(limits) => {
                        left.extend(limits::row(&account.label, limits, &texts.weekdays))
                    }
                    None => left.push(Span::styled(account.label.clone(), bold(CREAM))),
                }
                let here = if asked.here == Some(at) {
                    texts.it_is_here
                } else {
                    ""
                };
                look::spread(
                    left,
                    Span::styled(here, color(MINT)),
                    look::inside(width),
                    at == picked,
                )
            });
            let lines = look::card(texts.accounts, SKIN, "", rows.collect(), width);
            let clicks = (0..accounts.len()).map(|at| Some(Input::Pick(at)));
            let clicks: Vec<_> = std::iter::once(None).chain(clicks).chain([None]).collect();
            scrolled(frame, middle, lines, &clicks, 0);
            input::keys(frame, bottom, &["↑↓", "Enter ", texts.back]);
        })?;

        match input::next(WAIT)? {
            Some(Input::Pick(at) | Input::PickOther(at)) => return Ok(Some(at)),
            Some(Input::Key(KeyCode::Enter) | Input::Press(KeyCode::Enter)) => {
                return Ok(Some(picked));
            }
            Some(Input::Key(KeyCode::Esc) | Input::Press(KeyCode::Esc)) => return Ok(None),
            Some(Input::Key(KeyCode::Up)) => picked = picked.saturating_sub(1),
            Some(Input::Key(KeyCode::Down)) => picked = (picked + 1).min(accounts.len() - 1),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{Rule, by_rule};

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
}
