//! How much of each account is spent. Claude Code tells it itself, `claude -p /usage`, for no tokens at all.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;
use std::{io, thread};

use jiff::civil::Date;
use jiff::{Timestamp, Zoned};
use ratatui::text::Span;
use regex_lite::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::account::Account;
use crate::claude;
use crate::files;
use crate::look::{self, CREAM, DUST, LINE, bold, color};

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
    pub resets: Option<Timestamp>,
}

impl Limit {
    /// `19:50`: the five hours never reach beyond tomorrow.
    fn resets_at(&self, now: &Zoned) -> String {
        self.in_zone(now)
            .map(|at| at.strftime("%H:%M").to_string())
            .unwrap_or_default()
    }

    /// `Tue 18:00`: in a week the day matters as much as the hour. Seven days ahead is a date, not to be taken for today.
    fn resets_on(&self, now: &Zoned, weekdays: &[&str; 7]) -> String {
        let Some(at) = self.in_zone(now) else {
            return String::new();
        };
        let day = weekdays[usize::try_from(at.weekday().to_monday_zero_offset()).unwrap_or(0)];
        if at.date() != now.date() && at.weekday() == now.weekday() {
            return at.strftime("%d.%m").to_string();
        }

        format!("{day} {}", at.strftime("%H:%M"))
    }

    fn in_zone(&self, now: &Zoned) -> Option<Zoned> {
        Some(self.resets?.to_zoned(now.time_zone().clone()))
    }
}

impl Limits {
    /// Both limits with their names, and when each starts anew.
    pub fn told(&self, now: &Zoned, weekdays: &[&str; 7]) -> Vec<(&'static str, u8, String)> {
        let session = self.session.as_ref();
        let week = self.week.as_ref();

        [
            session.map(|limit| ("5h", limit.percent, limit.resets_at(now))),
            week.map(|limit| ("7d", limit.percent, limit.resets_on(now, weekdays))),
        ]
        .into_iter()
        .flatten()
        .collect()
    }
}

/// `main   5h ━━━━━━━━   2% → 19:50   7d ━━━━━━━━   8% → Tue 18:00`, every column in its place.
pub fn row(name: &str, limits: &Limits, weekdays: &[&str; 7]) -> Vec<Span<'static>> {
    let mut spans = vec![Span::styled(look::column(name, 10), bold(CREAM))];
    for (label, percent, resets) in limits.told(&Zoned::now(), weekdays) {
        let tone = look::tone(percent);
        let (full, rest) = look::bar(percent.into(), 100, 8);
        let columns = if label == "5h" { 5 } else { 9 };
        spans.extend([
            Span::styled(format!("  {label} "), color(DUST)),
            Span::styled(full, bold(tone)),
            Span::styled(rest, color(LINE)),
            Span::styled(format!("{percent:>4}%"), bold(tone)),
            Span::styled(
                format!(" → {}", look::column(&resets, columns)),
                color(DUST),
            ),
        ]);
    }

    spans
}

/// What Claude Code says: `Dec 22, 7:50pm`, or `6pm` for today.
fn moment(text: &str, now: &Zoned) -> Option<Timestamp> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];

    let when = Regex::new(r"^(?:([A-Z][a-z]{2}) (\d+)(?:,| at) )?(\d+)(?::(\d+))?([ap]m)").ok()?;
    let when = when.captures(text)?;
    let hour = when[3].parse::<i8>().ok()? % 12 + if &when[5] == "pm" { 12 } else { 0 };
    let minute = when
        .get(4)
        .map_or(Some(0), |minute| minute.as_str().parse().ok())?;
    let today = now.date();
    let mut date = today;
    if let (Some(month), Some(day)) = (when.get(1), when.get(2)) {
        let month =
            i8::try_from(MONTHS.iter().position(|name| *name == month.as_str())? + 1).ok()?;
        // In December a reset may be in January
        let year = today.year() + i16::from(month < today.month());
        date = Date::new(year, month, day.as_str().parse().ok()?).ok()?;
    }

    let at = date
        .at(hour, minute, 0, 0)
        .to_zoned(now.time_zone().clone());

    Some(at.ok()?.timestamp())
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
            let _ = files::write_whole(&self.path, bytes);
        }
    }
}

/// The last numbers, as old as they are.
pub fn known(path: &Path) -> HashMap<String, Limits> {
    files::read_json(path).unwrap_or_default()
}

/// Keeps newer numbers of one account.
pub fn note(path: &Path, account: &str, limits: &Limits) -> io::Result<()> {
    let mut known = known(path);
    known.insert(account.to_owned(), limits.clone());

    files::write_whole(path, serde_json::to_vec_pretty(&known)?)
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
    let limits = read(answer["result"].as_str().unwrap_or_default(), &Zoned::now());
    if limits.session.is_none() && limits.week.is_none() {
        return Err(io::Error::other("the answer says nothing about limits"));
    }

    Ok(limits)
}

/// `Current session: 2% used · 19m of 5h · resets Dec 22, 7:50pm (Europe/Kyiv)`
fn read(answer: &str, now: &Zoned) -> Limits {
    let limit = |name: &str| {
        let line = answer.lines().find(|line| line.starts_with(name))?;
        let line = Regex::new(r"(\d+)% used(?:.*resets ([^(]+))?")
            .ok()?
            .captures(line)?;

        Some(Limit {
            percent: line[1].parse().ok()?,
            resets: line.get(2).and_then(|when| moment(when.as_str(), now)),
        })
    };

    Limits {
        at: now.timestamp(),
        session: limit("Current session"),
        week: limit("Current week (all models)").or_else(|| limit("Current week")),
    }
}

pub fn path() -> PathBuf {
    files::data("limits.json")
}

#[cfg(test)]
mod tests {
    use jiff::Zoned;

    use super::{Limit, moment, read};

    const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

    fn on(date: &str) -> Zoned {
        format!("{date}T12:00[Europe/Kyiv]").parse().unwrap()
    }

    #[test]
    fn the_limits_are_read_from_the_answer() {
        let now = on("2026-12-22");
        let limits = read(
            "You are currently using your subscription\n\n\
             Current session: 2% used · 19m of 5h · resets Dec 22, 7:50pm (Europe/Kyiv)\n\
             Current week (all models): 8% used · day 7 of 7 · resets Dec 22, 6pm (Europe/Kyiv)\n\
             Current week (Fable): 0% used · resets Dec 22, 6pm (Europe/Kyiv)",
            &now,
        );

        assert_eq!(
            limits.told(&now, &DAYS),
            [
                ("5h", 2, "19:50".to_owned()),
                ("7d", 8, "Tue 18:00".to_owned())
            ]
        );
        assert_eq!(read("Not logged in", &now).session, None);
    }

    #[test]
    fn the_reset_is_told_shortly() {
        let now = on("2026-12-22");
        let limit = |when: &str, now: &Zoned| Limit {
            percent: 0,
            resets: moment(when, now),
        };
        let at = |when: &str| limit(when, &now).resets_at(&now);
        let day = |when: &str| limit(when, &now).resets_on(&now, &DAYS);

        assert_eq!(at("Dec 22, 12am"), "00:00");
        assert_eq!(at("6pm"), "18:00");
        assert_eq!(at("some day"), "");
        assert_eq!(day("Dec 25, 2am"), "Fri 02:00");
        assert_eq!(day("Dec 29, 6pm"), "29.12", "not today");
        let late = on("2026-12-28");
        assert_eq!(
            limit("Jan 2, 6pm", &late).resets_on(&late, &DAYS),
            "Sat 18:00"
        );
        let told_yesterday = limit("6pm", &now);
        assert_eq!(
            told_yesterday.resets_on(&on("2026-12-23"), &DAYS),
            "Tue 18:00",
            "the day it was told about, whenever it is read"
        );
    }
}
