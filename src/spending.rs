//! What the talks would cost at API prices. The numbers stay after Claude Code deletes a transcript; no words are kept.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;

use crate::account::Account;
use crate::{memory, session};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub struct Spending {
    connection: Connection,
}

/// The time beside Claude in one project, and the session that was there last.
pub struct Worked {
    pub project: String,
    pub time: Duration,
    pub account: String,
    pub session: String,
}

/// One answer of a model.
pub struct Spent {
    pub day: Date,
    pub account: String,
    pub project: String,
    pub model: String,
    /// None for a model without a known price.
    pub dollars: Option<f64>,
    pub tokens: Tokens,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Tokens {
    input: i64,
    pub output: i64,
    write_5m: i64,
    write_1h: i64,
    /// Taken from the cache.
    pub read: i64,
}

impl Tokens {
    /// Read by the model for the first time, whether it went to the cache then or not.
    pub fn fresh(self) -> i64 {
        self.input + self.write_5m + self.write_1h
    }
}

impl std::iter::Sum for Tokens {
    fn sum<I: Iterator<Item = Self>>(tokens: I) -> Self {
        tokens.fold(Self::default(), |sum, one| Self {
            input: sum.input + one.input,
            output: sum.output + one.output,
            write_5m: sum.write_5m + one.write_5m,
            write_1h: sum.write_1h + one.write_1h,
            read: sum.read + one.read,
        })
    }
}

impl Spending {
    pub fn open(path: &Path) -> Result<Self> {
        /// Before it nothing was kept that couldn't be read anew. From it on a table is altered, never dropped: the
        /// transcripts of old answers are gone.
        const VERSION: i32 = 2;

        let connection = memory::database(path)?;
        let version: i32 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version < VERSION {
            connection.execute_batch(&format!(
                "BEGIN; DROP TABLE IF EXISTS read_files; DROP TABLE IF EXISTS answers; PRAGMA user_version = {VERSION}; COMMIT;"
            ))?;
        }
        // One answer is written on several lines with the same id: it is counted once
        connection.execute_batch(
            "CREATE TABLE IF NOT EXISTS read_files (path TEXT PRIMARY KEY, read_to INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS answers (
                 id TEXT PRIMARY KEY, at INTEGER NOT NULL, account TEXT NOT NULL, session TEXT NOT NULL,
                 project TEXT NOT NULL,
                 model TEXT NOT NULL, input INTEGER NOT NULL, output INTEGER NOT NULL,
                 write_5m INTEGER NOT NULL, write_1h INTEGER NOT NULL, read INTEGER NOT NULL
             ) WITHOUT ROWID;
             CREATE INDEX IF NOT EXISTS answers_by_time ON answers (at);
             CREATE INDEX IF NOT EXISTS answers_of_a_session ON answers (session, at);",
        )?;

        Ok(Self { connection })
    }

    /// Takes in what is new since the last time, the helpers' own transcripts too.
    pub fn learn(&mut self, accounts: &[Account]) -> Result<()> {
        for account in accounts {
            let mut files = Vec::new();
            transcripts(&account.folder.join("projects"), &mut files);
            for file in files {
                self.learn_from(&file, &account.name)?;
            }
        }

        Ok(())
    }

    fn learn_from(&mut self, path: &Path, account: &str) -> Result<()> {
        let name = path.to_string_lossy();
        let known: Option<i64> = self
            .connection
            .query_row(
                "SELECT read_to FROM read_files WHERE path = ?1",
                [&name],
                |row| row.get(0),
            )
            .optional()?;
        let mut at = u64::try_from(known.unwrap_or(0))?;
        if fs::metadata(path)?.len() <= at {
            return Ok(());
        }

        let start = session::beginning(path)?.unwrap_or_default();
        let session = session_of(path);
        let mut projects = HashMap::new();
        let mut reader = BufReader::with_capacity(1 << 20, File::open(path)?);
        reader.seek(SeekFrom::Start(at))?;
        let transaction = self.connection.transaction()?;
        let mut line = Vec::new();

        while reader.read_until(b'\n', &mut line)? > 0 {
            // The last line may still be on its way: it waits for the next time
            if line.last() != Some(&b'\n') {
                break;
            }
            at += line.len() as u64;
            if let Some(answer) = answer(&line) {
                let folder = answer.cwd.unwrap_or_else(|| start.clone());
                let project = projects
                    .entry(folder)
                    .or_insert_with_key(|folder| project(folder, &start));
                let tokens = answer.tokens;
                transaction.execute(
                    "INSERT INTO answers VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                     ON CONFLICT (id) DO UPDATE SET output = max(output, excluded.output)",
                    params![
                        answer.id,
                        answer.at.as_second(),
                        account,
                        session,
                        &*project,
                        answer.model,
                        tokens.input,
                        tokens.output,
                        tokens.write_5m,
                        tokens.write_1h,
                        tokens.read
                    ],
                )?;
            }
            line.clear();
        }
        transaction.execute(
            "INSERT INTO read_files VALUES (?1, ?2) ON CONFLICT (path) DO UPDATE SET read_to = excluded.read_to",
            params![name, i64::try_from(at)?],
        )?;
        transaction.commit()?;

        Ok(())
    }

    /// The time spent beside Claude on a day, by project, the longest first.
    pub fn time_of(&self, day: Date, zone: &TimeZone) -> Result<Vec<Worked>> {
        let from = day.to_zoned(zone.clone())?.timestamp().as_second();
        let mut statement = self
            .connection
            .prepare("SELECT at, project FROM answers WHERE at >= ?1 ORDER BY at")?;
        let answers = statement.query_map([from], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let time = between(
            answers
                .collect::<std::result::Result<Vec<_>, _>>()?
                .into_iter(),
        );

        // With max() SQLite gives the other columns of the same row
        let mut statement = self.connection.prepare(
            "SELECT account, session, max(at) FROM answers WHERE at >= ?1 AND project = ?2",
        )?;
        let mut worked = Vec::new();
        for (project, time) in time {
            let (account, session) = statement
                .query_row(params![from, project], |row| Ok((row.get(0)?, row.get(1)?)))?;
            worked.push(Worked {
                project,
                time,
                account,
                session,
            });
        }

        Ok(worked)
    }

    /// Minutes beside Claude in each hour of a day.
    pub fn hours_of(&self, day: Date, zone: &TimeZone) -> Result<[u64; 24]> {
        let from = day.to_zoned(zone.clone())?.timestamp().as_second();
        let mut statement = self
            .connection
            .prepare("SELECT at FROM answers WHERE at >= ?1 ORDER BY at")?;
        let answers = statement.query_map([from], |row| row.get(0))?;
        let answers = answers
            .collect::<std::result::Result<Vec<i64>, _>>()?
            .into_iter()
            .map(|at| {
                let hour =
                    Timestamp::from_second(at).map_or(0, |at| at.to_zoned(zone.clone()).hour());
                (at, hour.to_string())
            });
        let mut hours = [0; 24];
        for (hour, time) in between(answers) {
            hours[hour.parse::<usize>()?] = time.as_secs() / 60;
        }

        Ok(hours)
    }

    /// Whether a session worked on a project between two moments.
    pub fn was_at(
        &self,
        session: &str,
        project: &str,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<bool> {
        let mut statement = self.connection.prepare_cached(
            "SELECT 1 FROM answers WHERE session = ?1 AND at BETWEEN ?2 AND ?3 AND project = ?4",
        )?;

        Ok(statement.exists(params![session, from.as_second(), to.as_second(), project])?)
    }

    /// Everything of the last `days`, today among them, by the user's own midnights.
    pub fn last(&self, days: i32, today: Date, zone: &TimeZone) -> Result<Vec<Spent>> {
        let from = today
            .checked_sub((days - 1).days())?
            .to_zoned(zone.clone())?
            .timestamp();
        let mut statement = self.connection.prepare(
            "SELECT at, account, project, model, input, output, write_5m, write_1h, read FROM answers WHERE at >= ?1",
        )?;
        let spent = statement.query_map([from.as_second()], |row| {
            let model: String = row.get(3)?;
            let tokens = Tokens {
                input: row.get(4)?,
                output: row.get(5)?,
                write_5m: row.get(6)?,
                write_1h: row.get(7)?,
                read: row.get(8)?,
            };
            let at = Timestamp::from_second(row.get(0)?).unwrap_or(from);
            Ok(Spent {
                day: at.to_zoned(zone.clone()).date(),
                account: row.get(1)?,
                project: row.get(2)?,
                dollars: dollars(&model, tokens),
                tokens,
                model,
            })
        })?;

        Ok(spent.collect::<std::result::Result<_, _>>()?)
    }
}

/// It is what lies between two answers, whoever gave them: several sessions at once don't make a day longer. A longer
/// silence is a break.
fn between(answers: impl Iterator<Item = (i64, String)>) -> Vec<(String, Duration)> {
    const BREAK: i64 = 10 * 60;
    const LITTLE: Duration = Duration::from_secs(60);

    let mut sums: HashMap<String, Duration> = HashMap::new();
    let mut before = None;
    for (at, project) in answers {
        let passed = before.map_or(0, |before| at - before);
        if passed <= BREAK {
            *sums.entry(project).or_default() += Duration::from_secs(passed.unsigned_abs());
        }
        before = Some(at);
    }
    let mut sums: Vec<_> = sums
        .into_iter()
        .filter(|(_, time)| *time >= LITTLE)
        .collect();
    sums.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    sums
}

/// Dollars by a name of each, the dearest first.
pub fn by<'spent>(
    spent: impl Iterator<Item = &'spent Spent>,
    name: impl Fn(&Spent) -> &str,
) -> Vec<(String, f64)> {
    let mut sums: HashMap<String, f64> = HashMap::new();
    for one in spent {
        *sums.entry(name(one).to_owned()).or_default() += one.dollars.unwrap_or(0.0);
    }
    let mut sums: Vec<_> = sums.into_iter().collect();
    sums.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    sums
}

/// Dollars for a million tokens: input and output. Writing to the cache costs 1.25 of the input for five minutes and
/// 2 for an hour; reading has its own share. From platform.claude.com/docs/en/about-claude/pricing, 2026-12-22.
fn price(model: &str, prompt: i64) -> Option<(f64, f64, f64)> {
    let has = |name: &str| {
        model
            .strip_prefix(name)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with("-20"))
    };

    Some(match model {
        _ if has("claude-fable-5-2") => (8.0, 40.0, 0.025),
        _ if has("claude-fable-5-1") => (10.0, 50.0, 0.025),
        _ if has("claude-fable-5") => (10.0, 50.0, 0.1),
        _ if has("claude-opus-5-6") || has("claude-opus-5-5") => (4.0, 20.0, 0.05),
        _ if [
            "claude-opus-5",
            "claude-opus-4-8",
            "claude-opus-4-7",
            "claude-opus-4-6",
            "claude-opus-4-5",
        ]
        .into_iter()
        .any(has) =>
        {
            (5.0, 25.0, 0.1)
        }
        _ if has("claude-sonnet-5-6") || has("claude-sonnet-5-5") => (2.0, 10.0, 0.05),
        _ if has("claude-sonnet-5") => (2.0, 10.0, 0.1),
        _ if has("claude-sonnet-4-6") || has("claude-sonnet-4-5") => (3.0, 15.0, 0.1),
        _ if has("claude-haiku-5-5") && prompt > 100_000 => (0.5, 2.5, 0.1),
        _ if has("claude-haiku-5-5") => (0.1, 0.5, 0.1),
        _ if has("claude-haiku-4-5") => (1.0, 5.0, 0.1),
        _ => return None,
    })
}

#[expect(
    clippy::cast_precision_loss,
    reason = "tokens of one answer are far below 2^52"
)]
fn dollars(model: &str, tokens: Tokens) -> Option<f64> {
    let prompt = tokens.input + tokens.write_5m + tokens.write_1h + tokens.read;
    let (input, output, read) = price(model, prompt)?;
    let sum = input
        * (tokens.input as f64
            + tokens.write_5m as f64 * 1.25
            + tokens.write_1h as f64 * 2.0
            + tokens.read as f64 * read)
        + output * tokens.output as f64;

    Some(sum / 1_000_000.0)
}

struct Answer {
    id: String,
    at: Timestamp,
    model: String,
    cwd: Option<PathBuf>,
    tokens: Tokens,
}

fn answer(line: &[u8]) -> Option<Answer> {
    #[derive(Deserialize)]
    struct Entry {
        r#type: String,
        timestamp: Timestamp,
        cwd: Option<PathBuf>,
        message: Message,
    }
    #[derive(Deserialize)]
    struct Message {
        id: String,
        model: String,
        usage: Usage,
    }
    #[derive(Deserialize)]
    struct Usage {
        #[serde(default)]
        input_tokens: i64,
        #[serde(default)]
        output_tokens: i64,
        cache_read_input_tokens: Option<i64>,
        cache_creation_input_tokens: Option<i64>,
        cache_creation: Option<Written>,
    }
    #[derive(Deserialize)]
    struct Written {
        #[serde(default)]
        ephemeral_1h_input_tokens: i64,
    }

    // Most lines are results of tools, some of them huge
    if !line.windows(8).any(|part| part == b"\"usage\":") {
        return None;
    }
    let entry: Entry = serde_json::from_slice(line).ok()?;
    let message = entry.message;
    if entry.r#type != "assistant" || message.model == "<synthetic>" {
        return None;
    }
    let usage = message.usage;
    let written = usage.cache_creation_input_tokens.unwrap_or(0);
    let write_1h = usage
        .cache_creation
        .map_or(0, |written| written.ephemeral_1h_input_tokens);

    Some(Answer {
        id: message.id,
        at: entry.timestamp,
        model: message.model,
        cwd: entry.cwd,
        tokens: Tokens {
            input: usage.input_tokens,
            output: usage.output_tokens,
            write_5m: (written - write_1h).max(0),
            write_1h,
            read: usage.cache_read_input_tokens.unwrap_or(0),
        },
    })
}

/// The repository the answer was given in, or the folder the session began in.
fn project(folder: &Path, start: &Path) -> String {
    let repository = folder
        .ancestors()
        .find(|folder| folder.join(".git").is_dir());

    repository
        .unwrap_or(start)
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// `…/projects/<folder>/<id>.jsonl`, and what its agents wrote under `…/<id>/`.
fn session_of(path: &Path) -> String {
    let mut parts = path.iter().skip_while(|part| *part != "projects").skip(2);
    let name = parts.next().unwrap_or_default().to_string_lossy();

    name.trim_end_matches(".jsonl").to_owned()
}

fn transcripts(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            transcripts(&path, found);
        } else if path
            .extension()
            .is_some_and(|extension| extension == "jsonl")
        {
            found.push(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use jiff::tz::TimeZone;

    use super::{Spending, Tokens, between, by, dollars};
    use crate::account::Account;

    fn near(one: Option<f64>, two: f64) -> bool {
        one.is_some_and(|one| (one - two).abs() < 1e-9)
    }

    #[test]
    fn an_answer_costs_what_the_price_list_says() {
        let million = 1_000_000;
        let tokens = Tokens {
            input: million,
            output: million,
            write_5m: million,
            write_1h: million,
            read: million,
        };

        assert!(near(
            dollars("claude-opus-5-6", tokens),
            4.0 + 20.0 + 5.0 + 8.0 + 0.2
        ));
        assert!(near(
            dollars("claude-fable-5-2", tokens),
            8.0 + 40.0 + 10.0 + 16.0 + 0.2
        ));
        assert!(near(
            dollars("claude-haiku-4-5-20251001", tokens),
            1.0 + 5.0 + 1.25 + 2.0 + 0.1
        ));
        let short = Tokens {
            input: 100_000,
            ..Tokens::default()
        };
        assert!(near(dollars("claude-haiku-5-5", short), 0.01));
        let long = Tokens {
            input: 200_000,
            ..Tokens::default()
        };
        assert!(near(dollars("claude-haiku-5-5", long), 0.1));
        assert_eq!(dollars("claude-opus-9", tokens), None);
    }

    #[test]
    fn an_answer_is_counted_once_and_on_the_users_day() {
        let home = std::env::temp_dir().join(format!("okto-spending-{}", std::process::id()));
        let folder = home.join("account/projects/-work-shop");
        fs::create_dir_all(folder.join("s1/subagents")).unwrap();
        let line = |id: &str, at: &str| {
            format!(
                r#"{{"type":"assistant","timestamp":"{at}","cwd":"/work/shop","message":{{"id":"{id}","model":"claude-opus-5-6","usage":{{"input_tokens":1000000,"output_tokens":0}}}}}}"#
            ) + "\n"
        };
        let first = line("a", "2026-12-21T21:30:00Z");
        fs::write(
            folder.join("s1.jsonl"),
            format!("{first}{first}{{\"type\":\"user\"}}\n"),
        )
        .unwrap();
        fs::write(
            folder.join("s1/subagents/h.jsonl"),
            line("b", "2026-12-21T22:30:00Z"),
        )
        .unwrap();
        let accounts = [Account {
            name: "main".to_owned(),
            label: "main".to_owned(),
            folder: home.join("account"),
        }];

        let mut spending = Spending::open(&home.join("spending.db")).unwrap();
        spending.learn(&accounts).unwrap();
        spending.learn(&accounts).unwrap();

        let zone = TimeZone::get("Europe/Kyiv").unwrap();
        let today = "2026-12-22".parse().unwrap();
        let sum = |days| {
            by(spending.last(days, today, &zone).unwrap().iter(), |one| {
                &one.project
            })
        };
        assert_eq!(sum(1), [("shop".to_owned(), 4.0)], "after midnight in Kyiv");
        assert_eq!(sum(2), [("shop".to_owned(), 8.0)]);
        let sessions = spending.connection.query_row(
            "SELECT count(DISTINCT session), min(session) FROM answers",
            [],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
        );
        assert_eq!(
            sessions.unwrap(),
            (1, "s1".to_owned()),
            "an agent's answers are its session's"
        );

        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_break_is_not_work_and_two_at_once_are_not_twice() {
        let minutes = [
            (0, "shop"),
            (5, "shop"),
            (6, "site"),
            (8, "shop"),
            (60, "shop"),
            (61, "shop"),
        ];
        let time = between(
            minutes
                .into_iter()
                .map(|(at, project)| (at * 60, project.to_owned())),
        );
        let time: Vec<_> = time
            .iter()
            .map(|(project, time)| (project.as_str(), time.as_secs() / 60))
            .collect();

        assert_eq!(time, [("shop", 8), ("site", 1)]);
    }

    #[test]
    fn a_talk_carried_to_another_account_is_not_counted_twice() {
        let home = std::env::temp_dir().join(format!("okto-twice-{}", std::process::id()));
        let line = |id: &str| {
            format!(
                r#"{{"type":"assistant","timestamp":"2026-12-22T10:00:00Z","cwd":"/work/shop","message":{{"id":"{id}","model":"claude-opus-5-6","usage":{{"input_tokens":1000000}}}}}}"#
            ) + "\n"
        };
        let accounts = ["main", "work"].map(|name| {
            let folder = home.join(name);
            fs::create_dir_all(folder.join("projects/-work-shop")).unwrap();
            Account {
                name: name.to_owned(),
                label: name.to_owned(),
                folder,
            }
        });
        let write = |account: &Account, text: String| {
            fs::write(account.folder.join("projects/-work-shop/s1.jsonl"), text).unwrap()
        };
        write(&accounts[0], line("a"));
        // The copy, and one answer more that was given there
        write(&accounts[1], line("a") + &line("b"));

        let mut spending = Spending::open(&home.join("spending.db")).unwrap();
        spending.learn(&accounts).unwrap();
        let spent = spending
            .last(1, "2026-12-22".parse().unwrap(), &TimeZone::UTC)
            .unwrap();
        let by_account = by(spent.iter(), |one| &one.account);
        assert_eq!(
            by_account,
            [("main".to_owned(), 4.0), ("work".to_owned(), 4.0)]
        );

        fs::remove_dir_all(home).unwrap();
    }
}
