//! Plain `claude` leads here: Okto picks the account a folder belongs to and steps aside.

use std::env;
use std::ffi::OsString;
use std::io::{self, IsTerminal};
use std::os::unix::process::CommandExt;
use std::process::Command;

use crate::account::{self, Account};
use crate::settings::Settings;
use crate::{claude, limits, session, status, whose};

/// `claude` as it was typed, on the account the folder belongs to. This process becomes it, so its keys, signals and
/// exit code are its own. Returns only when it can't start.
pub fn become_claude(arguments: Vec<OsString>) -> io::Error {
    // An account chosen by hand stays, and whatever of Okto's own can't be read never stands in the way
    let is_chosen = env::var_os("CLAUDE_CONFIG_DIR").is_some();
    let account = match if is_chosen {
        Whose::Unknown
    } else {
        account_for(&arguments)
    } {
        Whose::Known(account) => Some(account),
        // Started by hand, nothing more said: there is somebody to ask
        Whose::NoRule(accounts, mut settings)
            if arguments.is_empty()
                && accounts.len() > 1
                && io::stdin().is_terminal()
                && io::stdout().is_terminal() =>
        {
            let folder = env::current_dir().unwrap_or_default();
            match whose::ask(&accounts, &folder, &mut settings) {
                Ok(Some(account)) => Some(account.clone()),
                Ok(None) => std::process::exit(0),
                Err(_) => None,
            }
        }
        Whose::NoRule(..) | Whose::Unknown => None,
    };
    if let Some(account) = &account
        && arguments.is_empty()
        && io::stderr().is_terminal()
        && let Some(warning) = nearly_spent(&account.name)
    {
        eprintln!("{warning}");
    }

    let command = match &account {
        Some(account) => claude::command(account),
        None => claude::real().map(Command::new),
    };
    match command {
        Ok(mut command) => command.args(arguments).exec(),
        Err(error) => error,
    }
}

enum Whose {
    Known(Account),
    NoRule(Vec<Account>, Settings),
    /// The account is chosen already, or Okto's own files can't be read.
    Unknown,
}

/// The account that has the session to resume, or else the one the folder belongs to.
fn account_for(arguments: &[OsString]) -> Whose {
    let accounts = env::home_dir().and_then(|home| account::all(&home).ok());
    let settings = Settings::read(&Settings::path()).inspect_err(|error| {
        eprintln!("okto: no rules of accounts, the main one is taken: {error}")
    });
    let (Some(mut accounts), Ok(settings)) = (accounts, settings) else {
        return Whose::Unknown;
    };
    settings.name(&mut accounts);

    let resumed = arguments
        .iter()
        .position(|argument| argument == "--resume" || argument == "-r");
    if let Some(id) = resumed.and_then(|at| arguments.get(at + 1)?.to_str()) {
        let has = |account: &&Account| {
            session::transcript(account, id).is_ok_and(|transcript| transcript.is_some())
        };
        if let Some(account) = accounts.iter().find(has) {
            return Whose::Known(account.clone());
        }
    }

    let rules = settings.rules.as_deref().unwrap_or_default();
    let name = env::current_dir()
        .ok()
        .and_then(|folder| whose::by_rule(rules, &folder));
    match name.and_then(|name| accounts.iter().find(|account| account.name == name)) {
        Some(account) => Whose::Known(account.clone()),
        None => Whose::NoRule(accounts, settings),
    }
}

/// `main: 5h 92% → 19:50`, when little is left by the last known numbers.
fn nearly_spent(account: &str) -> Option<String> {
    const LITTLE_LEFT: u8 = 85;

    let limits = limits::known(&limits::path()).remove(account)?;
    let limits = limits.told(&jiff::Zoned::now(), &status::WEEKDAYS);
    let spent: Vec<String> = limits
        .into_iter()
        .filter(|(_, percent, _)| *percent >= LITTLE_LEFT)
        .map(|(name, percent, resets)| format!("{name} {percent}% → {resets}"))
        .collect();

    (!spent.is_empty()).then(|| format!("{account}: {}", spent.join(" · ")))
}
