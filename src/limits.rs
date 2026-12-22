//! How much of each account is spent. Claude Code tells it itself, `claude -p /usage`, for no tokens at all.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;
use std::{fs, io, thread};

use jiff::Timestamp;
use jiff::civil::{Date, DateTime};
use regex_lite::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::account::Account;
use crate::claude;

/// Each asking starts Claude Code for a few seconds, so it isn't done often.
const FRESH: Duration = Duration::from_secs(10 * 60);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Limits {
    pub at: Timestamp,
    /// The five hours.
    pub session: Option<Limit>,
    pub week: Option<Limit>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limit {
    pub percent: u8,
    /// As Claude Code says it: `Dec 22, 7:50pm`.
    pub resets: String,
}

impl Limit {
    /// `19:50`: the five hours never reach beyond tomorrow.
    pub fn resets_at(&self, today: Date) -> String {
        self.moment(today)
            .map(|at| at.strftime("%H:%M").to_string())
            .unwrap_or_default()
    }

    /// `Tue 18:00`: in a week the day matters as much as the hour. Seven days ahead is a date, not to be taken for today.
    pub fn resets_on(&self, today: Date, weekdays: &[&str; 7]) -> String {
        let Some(at) = self.moment(today) else {
            return String::new();
        };
        let day = weekdays[usize::try_from(at.weekday().to_monday_zero_offset()).unwrap_or(0)];
        if at.date() != today && at.weekday() == today.weekday() {
            return at.strftime("%d.%m").to_string();
        }

        format!("{day} {}", at.strftime("%H:%M"))
    }

    /// `Dec 22, 7:50pm`, or `6pm` for today.
    fn moment(&self, today: Date) -> Option<DateTime> {
        const MONTHS: [&str; 12] = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];

        let when =
            Regex::new(r"^(?:([A-Z][a-z]{2}) (\d+)(?:,| at) )?(\d+)(?::(\d+))?([ap]m)").ok()?;
        let when = when.captures(&self.resets)?;
        let hour = when[3].parse::<i8>().ok()? % 12 + if &when[5] == "pm" { 12 } else { 0 };
        let minute = when
            .get(4)
            .map_or(Some(0), |minute| minute.as_str().parse().ok())?;
        let mut date = today;
        if let (Some(month), Some(day)) = (when.get(1), when.get(2)) {
            let month =
                i8::try_from(MONTHS.iter().position(|name| *name == month.as_str())? + 1).ok()?;
            // In December a reset may be in January
            let year = today.year() + i16::from(month < today.month());
            date = Date::new(year, month, day.as_str().parse().ok()?).ok()?;
        }

        Some(date.at(hour, minute, 0, 0))
    }
}

/// What is known, by the account's name, and the newer that is on its way.
pub struct Watch {
    path: PathBuf,
    pub known: HashMap<String, Limits>,
    coming: Receiver<(String, Limits)>,
}

impl Watch {
    /// The last known at once; whatever is old is asked for beside.
    pub fn start(path: PathBuf, accounts: &[Account]) -> Self {
        let known = known(&path);
        let (sender, coming) = mpsc::channel();

        for account in accounts.iter().cloned() {
            let age = known
                .get(&account.name)
                .map(|limits| Timestamp::now().duration_since(limits.at));
            if age.is_some_and(|age| age.unsigned_abs() < FRESH) {
                continue;
            }
            let sender = sender.clone();
            thread::spawn(move || {
                if let Ok(limits) = ask(&account) {
                    let _ = sender.send((account.name, limits));
                }
            });
        }

        Self {
            path,
            known,
            coming,
        }
    }

    /// Takes in what has come since.
    pub fn look(&mut self) {
        let mut is_new = false;
        while let Ok((name, limits)) = self.coming.try_recv() {
            self.known.insert(name, limits);
            is_new = true;
        }
        if is_new && let Ok(bytes) = serde_json::to_vec_pretty(&self.known) {
            let _ = fs::write(&self.path, bytes);
        }
    }
}

/// The last numbers, as old as they are.
pub fn known(path: &Path) -> HashMap<String, Limits> {
    let known = fs::read(path).ok();

    known
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Keeps newer numbers of one account.
pub fn note(path: &Path, account: &str, limits: &Limits) -> io::Result<()> {
    let mut known = known(path);
    known.insert(account.to_owned(), limits.clone());
    // Several Claude Codes may write at once: each its own file, then whole in place
    let new = path.with_extension(format!("{}.new", std::process::id()));
    fs::write(&new, serde_json::to_vec_pretty(&known)?)?;

    fs::rename(new, path)
}

fn ask(account: &Account) -> io::Result<Limits> {
    let output = claude::command(account)?
        .args([
            "-p",
            "/usage",
            "--output-format",
            "json",
            "--no-session-persistence",
        ])
        .current_dir(std::env::temp_dir())
        .output()?;
    let answer: Value = serde_json::from_slice(&output.stdout)?;
    let limits = told(answer["result"].as_str().unwrap_or_default());
    if limits.session.is_none() && limits.week.is_none() {
        return Err(io::Error::other("the answer says nothing about limits"));
    }

    Ok(limits)
}

/// `Current session: 2% used · 19m of 5h · resets Dec 22, 7:50pm (Europe/Kyiv)`
fn told(answer: &str) -> Limits {
    let limit = |name: &str| {
        let line = answer.lines().find(|line| line.starts_with(name))?;
        let line = Regex::new(r"(\d+)% used(?:.*resets ([^(]+))?")
            .ok()?
            .captures(line)?;

        Some(Limit {
            percent: line[1].parse().ok()?,
            resets: line
                .get(2)
                .map(|when| when.as_str().trim().to_owned())
                .unwrap_or_default(),
        })
    };

    Limits {
        at: Timestamp::now(),
        session: limit("Current session"),
        week: limit("Current week (all models)").or_else(|| limit("Current week")),
    }
}

pub fn path(data: &Path) -> PathBuf {
    data.with_file_name("limits.json")
}

#[cfg(test)]
mod tests {
    use super::{Limit, told};

    #[test]
    fn the_limits_are_read_from_the_answer() {
        let limits = told(
            "You are currently using your subscription\n\n\
             Current session: 2% used · 19m of 5h · resets Dec 22, 7:50pm (Europe/Kyiv)\n\
             Current week (all models): 8% used · day 7 of 7 · resets Dec 22, 6pm (Europe/Kyiv)\n\
             Current week (Fable): 0% used · resets Dec 22, 6pm (Europe/Kyiv)",
        );

        let session = Limit {
            percent: 2,
            resets: "Dec 22, 7:50pm".to_owned(),
        };
        assert_eq!(limits.session, Some(session));
        assert_eq!(limits.week.map(|week| week.percent), Some(8));
    }

    #[test]
    fn the_reset_is_told_shortly() {
        const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
        let limit = |when: &str| Limit {
            percent: 0,
            resets: when.to_owned(),
        };
        let today = "2026-12-22".parse().unwrap();

        assert_eq!(limit("Dec 22, 7:50pm").resets_at(today), "19:50");
        assert_eq!(limit("Dec 22, 12am").resets_at(today), "00:00");
        assert_eq!(limit("6pm").resets_at(today), "18:00");
        assert_eq!(limit("some day").resets_at(today), "");
        assert_eq!(limit("Dec 22, 6pm").resets_on(today, &DAYS), "Tue 18:00");
        assert_eq!(limit("Dec 25, 2am").resets_on(today, &DAYS), "Fri 02:00");
        assert_eq!(
            limit("Dec 29, 6pm").resets_on(today, &DAYS),
            "29.12",
            "not today"
        );
        assert_eq!(
            limit("Jan 2, 6pm").resets_on("2026-12-28".parse().unwrap(), &DAYS),
            "Sat 18:00"
        );
    }

    #[test]
    fn an_answer_without_limits_has_none() {
        assert_eq!(told("Not logged in").session, None);
    }
}
