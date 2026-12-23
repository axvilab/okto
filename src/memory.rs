//! What Okto remembers: every word said in the sessions, of all accounts in one SQLite file that never leaves this machine.

use std::collections::{HashMap, VecDeque};
use std::error::Error;
use std::fs::{self, File, Permissions};
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use jiff::Timestamp;
use regex_lite::Regex;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::Value;

use crate::account::Account;
use crate::files;
use crate::session;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub struct Memory {
    connection: Connection,
}

#[derive(Clone, Debug)]
pub struct Found {
    /// The account's own name.
    pub account: String,
    pub session: String,
    pub at: Timestamp,
    pub project: String,
    /// What the user had asked, when it was Claude who said the words.
    pub asked: Option<String>,
    pub text: String,
    stems: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Piece {
    pub text: String,
    /// A word that was looked for.
    pub is_found: bool,
}

impl Found {
    /// The part of the text that has the words.
    pub fn gist(&self) -> Vec<Piece> {
        self.marked(&best_line(&self.text, &self.stems))
    }

    pub fn marked(&self, line: &str) -> Vec<Piece> {
        marked(line, &self.stems)
    }

    fn answers(&self, question: &Self) -> bool {
        question.asked.is_none()
            && self.session == question.session
            && self.asked.as_ref() == Some(&question.text)
    }
}

/// Where both a question and its answer were found, the answer is enough: it stands with its question, in the better
/// of the two places.
fn without_answered(found: Vec<Found>) -> Vec<Found> {
    let mut rest = VecDeque::from(found);
    let mut kept: Vec<Found> = Vec::new();
    while let Some(one) = rest.pop_front() {
        if kept.iter().any(|known| known.answers(&one)) {
            continue;
        }
        let answer = rest.iter().position(|other| other.answers(&one));
        kept.push(answer.and_then(|at| rest.remove(at)).unwrap_or(one));
    }

    kept
}

/// Raised when what is kept changes: the memory is then learned anew from the transcripts.
const VERSION: i32 = 5;

impl Memory {
    /// One for all accounts.
    pub fn path() -> PathBuf {
        files::data("personal.db")
    }

    pub fn open(path: &Path) -> Result<Self> {
        let connection = database(path)?;
        let version: i32 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version != VERSION {
            connection.execute_batch(&format!(
                "BEGIN;
                 DROP TRIGGER IF EXISTS remember;
                 DROP TABLE IF EXISTS words;
                 DROP TABLE IF EXISTS messages;
                 DROP TABLE IF EXISTS transcripts;
                 CREATE TABLE transcripts (
                     account TEXT NOT NULL, session TEXT NOT NULL, read_to INTEGER NOT NULL, PRIMARY KEY (account, session)
                 );
                 CREATE TABLE messages (
                     id INTEGER PRIMARY KEY, account TEXT NOT NULL, session TEXT NOT NULL, project TEXT NOT NULL,
                     at TEXT NOT NULL, is_mine INTEGER NOT NULL, text TEXT NOT NULL
                 );
                 CREATE INDEX messages_in_a_session ON messages (session, id);
                 CREATE INDEX messages_at_a_time ON messages (session, at);
                 CREATE VIRTUAL TABLE words USING fts5(sound, content = '');
                 PRAGMA user_version = {VERSION};
                 COMMIT;"
            ))?;
        }
        // By session and time, not by the message's number: it stays when the messages are learned anew
        connection.execute_batch(
            "CREATE TABLE IF NOT EXISTS meanings (
                 session TEXT NOT NULL, at TEXT NOT NULL, numbers BLOB NOT NULL, PRIMARY KEY (session, at)
             ) WITHOUT ROWID;
             CREATE INDEX IF NOT EXISTS messages_by_time ON messages (at);",
        )?;

        Ok(Self { connection })
    }

    /// Takes in what was said since the last time. A transcript only grows, so each is read from where it was left.
    pub fn learn(&mut self, accounts: &[Account]) -> Result<usize> {
        let mut learned = 0;
        for account in accounts {
            for path in session::transcripts(&account.folder)? {
                learned += self.learn_from(&path, &account.name)?;
            }
        }

        Ok(learned)
    }

    fn learn_from(&mut self, path: &Path, account: &str) -> Result<usize> {
        let session = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        if fs::metadata(path)?.len() <= read_to(&self.connection, account, &session)? {
            return Ok(0);
        }

        let folder = session::beginning(path)?.unwrap_or_default();
        let project = folder
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        // Another Okto, or the thread beside the screen, may learn the same talk right now: the place is asked for again
        // once nobody else writes
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut at = read_to(&transaction, account, &session)?;
        let mut reader = BufReader::new(File::open(path)?);
        reader.seek(SeekFrom::Start(at))?;
        let mut learned = 0;
        let mut line = Vec::new();

        while reader.read_until(b'\n', &mut line)? > 0 {
            // The last line may still be on its way: it waits for the next time
            if line.last() != Some(&b'\n') {
                break;
            }
            at += line.len() as u64;
            if let Some((said_at, is_mine, text)) = message(&line) {
                // A talk carried over to another account says the same there once more
                let is_new = transaction.execute(
                    "INSERT INTO messages (account, session, project, at, is_mine, text)
                     SELECT ?1, ?2, ?3, ?4, ?5, ?6 WHERE NOT EXISTS (
                         SELECT 1 FROM messages WHERE session = ?2 AND at = ?4 AND text = ?6 AND account != ?1
                     )",
                    params![account, session, project, said_at, is_mine, text],
                )?;
                if is_new == 0 {
                    line.clear();
                    continue;
                }
                transaction.execute(
                    "INSERT INTO words (rowid, sound) VALUES (last_insert_rowid(), ?1)",
                    [sound(&text)],
                )?;
                learned += 1;
            }
            line.clear();
        }
        transaction.execute(
            "INSERT INTO transcripts VALUES (?1, ?2, ?3) ON CONFLICT (account, session) DO UPDATE SET read_to = ?3",
            params![account, session, i64::try_from(at)?],
        )?;
        transaction.commit()?;

        Ok(learned)
    }

    /// The talks with the words; the latest ones when there are none to look for.
    pub fn recall(&self, words: &str, limit: u32) -> Result<Vec<Found>> {
        let stems = stems(words);
        if !stems.is_empty() {
            let query: Vec<String> = stems.iter().map(|stem| format!("\"{stem}\"*")).collect();
            // Twice as many, for a question and its answer become one
            let found = self.found(
                "FROM words JOIN messages ON messages.id = words.rowid
                 WHERE words MATCH ?1 ORDER BY bm25(words), at DESC LIMIT ?2",
                params![query.join(" "), limit.saturating_mul(2)],
                &stems,
            )?;
            return Ok(without_answered(found)
                .into_iter()
                .take(limit as usize)
                .collect());
        }
        if !words.trim().is_empty() {
            return Ok(Vec::new());
        }

        // What Claude said last before each new question: how that talk ended
        self.found(
            "FROM messages WHERE NOT is_mine AND length(text) > 80 AND (
                 SELECT next.is_mine FROM messages AS next
                 WHERE next.session = messages.session AND next.id > messages.id ORDER BY next.id LIMIT 1
             ) ORDER BY at DESC LIMIT ?1",
            params![limit],
            &stems,
        )
    }

    fn found(
        &self,
        which: &str,
        values: impl rusqlite::Params,
        stems: &[String],
    ) -> Result<Vec<Found>> {
        let mut statement = self.connection.prepare(&format!(
            "SELECT messages.account, session, at, project, text,
                    CASE WHEN is_mine THEN NULL ELSE (
                        SELECT text FROM messages AS asked
                        WHERE asked.session = messages.session AND asked.id < messages.id AND asked.is_mine
                        ORDER BY asked.id DESC LIMIT 1
                    ) END
             {which}"
        ))?;
        let found = statement.query_map(values, |row| {
            Ok(Found {
                account: row.get(0)?,
                session: row.get(1)?,
                at: row
                    .get::<_, String>(2)?
                    .parse()
                    .unwrap_or(Timestamp::UNIX_EPOCH),
                project: row.get(3)?,
                text: row.get(4)?,
                asked: row.get(5)?,
                stems: stems.to_vec(),
            })
        })?;

        Ok(found.collect::<std::result::Result<_, _>>()?)
    }

    /// By words and by meaning together: what both lists have, or one of them has high, comes first.
    pub fn recall_near(&self, words: &str, numbers: &[f32], limit: u32) -> Result<Vec<Found>> {
        /// The usual one for joining two rankings: it keeps the very first places from deciding alone.
        const EVEN: f64 = 60.0;

        let mut ranked: Vec<(f64, Found)> = Vec::new();
        let by_words = self.recall(words, limit)?;
        let by_meaning = self.near(numbers, limit, &stems(words))?;
        for list in [by_words, by_meaning] {
            for (place, found) in (1_u32..).zip(list) {
                let score = 1.0 / (EVEN + f64::from(place));
                let known = ranked
                    .iter_mut()
                    .find(|(_, one)| one.at == found.at && one.session == found.session);
                match known {
                    Some(known) => known.0 += score,
                    None => ranked.push((score, found)),
                }
            }
        }
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0));

        let found = ranked.into_iter().map(|(_, found)| found).collect();

        Ok(without_answered(found)
            .into_iter()
            .take(limit as usize)
            .collect())
    }

    fn near(&self, asked: &[f32], limit: u32, stems: &[String]) -> Result<Vec<Found>> {
        let mut statement = self
            .connection
            .prepare("SELECT session, at, numbers FROM meanings")?;
        let mut talks = statement
            .query_map([], |row| {
                let numbers: Vec<u8> = row.get(2)?;
                let numbers = numbers
                    .as_chunks()
                    .0
                    .iter()
                    .map(|bytes| f32::from_le_bytes(*bytes));
                let nearness: f32 = numbers.zip(asked).map(|(one, two)| one * two).sum();
                Ok((nearness, row.get(0)?, row.get(1)?))
            })?
            .collect::<std::result::Result<Vec<(f32, String, String)>, _>>()?;
        talks.sort_by(|a, b| b.0.total_cmp(&a.0));

        let mut found = Vec::new();
        for (_, session, at) in talks.into_iter().take(limit as usize) {
            let which = "FROM messages WHERE session = ?1 AND at = ?2 AND NOT is_mine LIMIT 1";
            found.extend(self.found(which, params![session, at], stems)?);
        }

        Ok(found)
    }

    /// The number of the last message: the same one means that nothing was said since.
    pub fn newest(&self) -> Result<Option<i64>> {
        let newest = self
            .connection
            .query_row("SELECT max(id) FROM messages", [], |row| row.get(0))?;

        Ok(newest)
    }

    /// Talks whose meaning isn't kept yet, the latest first. The one still going on waits for the next question.
    pub fn unread_talks(&self) -> Result<Vec<Talk>> {
        let mut statement = self.connection.prepare(
            "SELECT session, at, is_mine, text FROM messages
             WHERE session IN (
                 SELECT session FROM messages GROUP BY session
                 HAVING max(at) > coalesce((SELECT max(at) FROM meanings WHERE meanings.session = messages.session), '')
             ) ORDER BY session, id",
        )?;
        let messages = statement.query_map([], Message::from_row)?;
        let talks = talks(messages.collect::<std::result::Result<_, _>>()?);
        let mut is_kept = self
            .connection
            .prepare("SELECT 1 FROM meanings WHERE session = ?1 AND at = ?2")?;
        let mut unread = Vec::new();
        for talk in talks {
            if !is_kept.exists(params![talk.session, talk.at])? {
                unread.push(talk);
            }
        }
        unread.sort_by(|a, b| b.at.cmp(&a.at));

        Ok(unread)
    }

    /// Every talk since a moment, with the time it was asked, the latest first; the one still going on is among them.
    pub fn since(&self, from: Timestamp) -> Result<Vec<(Timestamp, Found)>> {
        let mut statement = self.connection.prepare(
            "SELECT session, at, is_mine, text, project, account FROM messages WHERE at >= ?1 ORDER BY session, id",
        )?;
        let mut places = HashMap::new();
        let mut messages: Vec<Message> = Vec::new();
        for message in statement.query_map([from.to_string()], |row| {
            Ok((Message::from_row(row)?, (row.get(4)?, row.get(5)?)))
        })? {
            let (message, whose): (Message, (String, String)) = message?;
            if let Some(last) = messages
                .last()
                .filter(|last| last.session != message.session)
            {
                messages.push(Message::end_of(last));
            }
            places.insert(message.session.clone(), whose);
            messages.push(message);
        }
        if let Some(last) = messages.last() {
            messages.push(Message::end_of(last));
        }

        let time = |at: &str| at.parse().unwrap_or(Timestamp::UNIX_EPOCH);
        let mut found: Vec<(Timestamp, Found)> = talks(messages)
            .into_iter()
            .map(|talk| {
                let (project, account) = places.get(&talk.session).cloned().unwrap_or_default();
                let found = Found {
                    account,
                    at: time(&talk.at),
                    project,
                    session: talk.session,
                    asked: Some(talk.asked),
                    text: talk.said,
                    stems: Vec::new(),
                };
                (time(&talk.asked_at), found)
            })
            .collect();
        found.sort_by_key(|(_, found)| std::cmp::Reverse(found.at));

        Ok(found)
    }

    /// How many of the messages were said before a moment, and how many there are.
    pub fn count_before(&self, moment: Timestamp) -> Result<(i64, i64)> {
        let count = "SELECT count(*) FILTER (WHERE at < ?1), count(*) FROM messages";

        Ok(self
            .connection
            .query_row(count, [moment.to_string()], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?)
    }

    /// Forgets what was said before a moment, for good.
    pub fn forget_before(&mut self, moment: Timestamp) -> Result<usize> {
        let moment = moment.to_string();
        let transaction = self.connection.transaction()?;
        let old: Vec<(i64, String)> = {
            let mut old = transaction.prepare("SELECT id, text FROM messages WHERE at < ?1")?;
            let old = old.query_map([&moment], |row| Ok((row.get(0)?, row.get(1)?)))?;
            old.collect::<std::result::Result<_, _>>()?
        };
        for (id, text) in &old {
            // The index keeps no text of its own, so it is told what to take out
            transaction.execute(
                "INSERT INTO words (words, rowid, sound) VALUES ('delete', ?1, ?2)",
                params![id, sound(text)],
            )?;
        }
        transaction.execute("DELETE FROM messages WHERE at < ?1", [&moment])?;
        transaction.execute("DELETE FROM meanings WHERE at < ?1", [&moment])?;
        transaction.commit()?;

        Ok(old.len())
    }

    /// The project of a talk, and the whole of it as a text to read. None when nothing of it is remembered.
    pub fn record(&self, session: &str) -> Result<Option<(String, String)>> {
        let mut statement = self.connection.prepare(
            "SELECT at, is_mine, text, project FROM messages WHERE session = ?1 ORDER BY id",
        )?;
        let mut record = String::new();
        let mut project = String::new();
        let messages = statement.query_map([session], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, bool>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        for message in messages {
            let (at, is_mine, text, from) = message?;
            project = from;
            let who = if is_mine { "User" } else { "Claude" };
            record += &format!("## {who}, {}\n\n{text}\n\n", at.get(..16).unwrap_or(&at));
        }

        Ok((!record.is_empty()).then_some((project, record)))
    }

    pub fn keep_meaning(&self, talk: &Talk, numbers: &[f32]) -> Result<()> {
        let numbers: Vec<u8> = numbers
            .iter()
            .flat_map(|number| number.to_le_bytes())
            .collect();
        self.connection.execute(
            "INSERT OR REPLACE INTO meanings (session, at, numbers) VALUES (?1, ?2, ?3)",
            params![talk.session, talk.at, numbers],
        )?;

        Ok(())
    }
}

/// A question with what was answered in the end.
pub struct Talk {
    session: String,
    asked_at: String,
    /// When the answer was given.
    at: String,
    pub asked: String,
    pub said: String,
}

struct Message {
    session: String,
    at: String,
    is_mine: bool,
    text: String,
}

impl Message {
    /// As if the user spoke again: the talk before it is over.
    fn end_of(last: &Self) -> Self {
        Self {
            session: last.session.clone(),
            at: last.at.clone(),
            is_mine: true,
            text: String::new(),
        }
    }

    fn from_row(row: &rusqlite::Row) -> rusqlite::Result<Self> {
        Ok(Self {
            session: row.get(0)?,

            at: row.get(1)?,
            is_mine: row.get(2)?,
            text: row.get(3)?,
        })
    }
}

/// The messages of a session stand together, in their order.
fn talks(messages: Vec<Message>) -> Vec<Talk> {
    /// The answer is among the last words; before them Claude only tells what it is doing.
    const LAST: usize = 3;

    let mut talks = Vec::new();
    let mut asked = String::new();
    let mut asked_at = String::new();
    let mut said: Vec<Message> = Vec::new();

    for message in messages {
        if said
            .first()
            .is_some_and(|first| first.session != message.session)
        {
            // The session's last talk may still go on
            said.clear();
            asked.clear();
        }
        if !message.is_mine {
            said.push(message);
            continue;
        }
        let last = said.drain(..).rev().take(LAST).collect::<Vec<_>>();
        if let Some(answer) = last
            .into_iter()
            .rev()
            .max_by_key(|message| message.text.len())
        {
            if !asked.is_empty() {
                talks.push(Talk {
                    session: answer.session,
                    asked_at: asked_at.clone(),
                    at: answer.at,
                    asked: std::mem::take(&mut asked),
                    said: answer.text,
                });
            }
            asked.clear();
        }
        if asked.is_empty() {
            asked_at.clone_from(&message.at);
        } else {
            asked.push(' ');
        }
        asked.push_str(&message.text);
    }

    talks
}

/// How far a transcript was read.
fn read_to(connection: &Connection, account: &str, session: &str) -> Result<u64> {
    let known: Option<i64> = connection
        .query_row(
            "SELECT read_to FROM transcripts WHERE account = ?1 AND session = ?2",
            [account, session],
            |row| row.get(0),
        )
        .optional()?;

    Ok(u64::try_from(known.unwrap_or(0))?)
}

/// A SQLite file of Okto's own, for nobody else to read.
pub fn database(path: &Path) -> Result<Connection> {
    if let Some(folder) = path.parent() {
        files::private_folder(folder)?;
    }
    let connection = Connection::open(path)?;
    fs::set_permissions(path, Permissions::from_mode(0o600))?;
    connection.execute_batch("PRAGMA journal_mode = WAL; PRAGMA busy_timeout = 5000;")?;

    Ok(connection)
}

/// When, whether the user said it, and the words. Anything a program wrote is None.
fn message(line: &[u8]) -> Option<(String, bool, String)> {
    let entry: Value = serde_json::from_slice(line).ok()?;
    let (is_mine, text) = session::spoken(&entry)?;
    let text = plain(&text);
    if text.is_empty() {
        return None;
    }

    Some((
        entry["timestamp"].as_str()?.to_owned(),
        is_mine,
        without_secrets(&text),
    ))
}

/// Keys and passwords are cut out before anything is written down.
fn without_secrets(text: &str) -> String {
    static SECRETS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
        [
            r"-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?(-----END [A-Z ]*PRIVATE KEY-----|$)",
            r"\b(gh[opsur]_|github_pat_|glpat-|sk-|xox[abprs]-|AKIA|AIza|cio)[A-Za-z0-9_-]{12,}",
            r"\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]+",
            r"\b[0-9]{8,10}:AA[A-Za-z0-9_-]{30,}",
            r"(?i)\b(password|passwd|secret|token|api_?key|пароль)(\s*[:=]\s*)[^\s,;]{6,}",
        ]
        .into_iter()
        .map(|secret| Regex::new(secret).expect("the pattern is a constant"))
        .collect()
    });

    SECRETS.iter().fold(text.to_owned(), |text, secret| {
        secret.replace_all(&text, "•••").into_owned()
    })
}

/// The talk without its Markdown: no code, no tables' rules, no stars.
fn plain(text: &str) -> String {
    let mut is_code = false;
    let mut lines = Vec::new();

    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            is_code = !is_code;
            continue;
        }
        let is_rule = line.contains("---") && line.chars().all(|letter| "|-: ".contains(letter));
        // A search typed in a terminal would find itself
        let is_own = line.contains("$ okto ");
        if is_code || is_rule || is_own {
            continue;
        }
        let line = line
            .trim()
            .trim_start_matches(['#', '>', '-', '|', ' '])
            .trim_end_matches(['|', ' ']);
        let line = line.replace(['*', '`'], "").replace(" | ", " · ");
        if !line.is_empty() {
            lines.push(line);
        }
    }

    lines.join("\n")
}

/// Words by their sound, so that `реддит`, `Реддіт` and `Reddit` are one.
fn sound(text: &str) -> String {
    let mut sound = String::with_capacity(text.len());
    for letter in text.chars().flat_map(char::to_lowercase) {
        let letters = match letter {
            'а' => "a",
            'б' => "b",
            'в' => "v",
            'г' | 'ґ' => "g",
            'д' => "d",
            'е' | 'є' | 'э' | 'ё' => "e",
            'ж' => "zh",
            'з' => "z",
            'и' | 'і' | 'ї' | 'й' | 'ы' => "i",
            'к' => "k",
            'л' => "l",
            'м' => "m",
            'н' => "n",
            'о' => "o",
            'п' => "p",
            'р' => "r",
            'с' => "s",
            'т' => "t",
            'у' => "u",
            'ф' => "f",
            'х' => "h",
            'ц' => "c",
            'ч' => "ch",
            'ш' => "sh",
            'щ' => "sch",
            'ю' => "iu",
            'я' => "ia",
            'ь' | 'ъ' | '\'' | '’' => "",
            other => {
                sound.push(other);
                continue;
            }
        };
        sound.push_str(letters);
    }

    sound
}

/// Words of a question that say nothing about what is looked for.
const EMPTY: [&str; 44] = [
    "чому",
    "чого",
    "що",
    "шо",
    "як",
    "коли",
    "де",
    "хто",
    "ми",
    "ти",
    "я",
    "не",
    "на",
    "про",
    "та",
    "це",
    "був",
    "була",
    "почему",
    "что",
    "как",
    "когда",
    "где",
    "кто",
    "мы",
    "это",
    "про",
    "и",
    "в",
    "why",
    "what",
    "how",
    "when",
    "where",
    "who",
    "we",
    "did",
    "do",
    "the",
    "is",
    "was",
    "to",
    "of",
    "about",
];

/// What each word begins with in any of its endings: `розмови` finds `розмов` and `розмовами`.
fn stems(words: &str) -> Vec<String> {
    let words: Vec<String> = words
        .split(|letter: char| !letter.is_alphanumeric() && letter != '\'' && letter != '’')
        .filter(|word| word.chars().count() > 1)
        .map(str::to_lowercase)
        .collect();
    let telling: Vec<&String> = words
        .iter()
        .filter(|word| !EMPTY.contains(&word.as_str()))
        .collect();
    let words = if telling.is_empty() {
        words.iter().collect()
    } else {
        telling
    };

    words
        .into_iter()
        .map(|word| {
            let length = word.chars().count();
            let ending = if word.is_ascii() || length < 5 {
                0
            } else {
                (length / 3).min(3)
            };
            sound(&word.chars().take(length - ending).collect::<String>())
        })
        .filter(|stem| !stem.is_empty())
        .collect()
}

/// A line shorter than this is a heading: what it is about comes with it.
const HEADING: usize = 48;

/// The line with the most of the words.
fn best_line(text: &str, stems: &[String]) -> String {
    let count = |line: &str| {
        let line = sound(line);
        let words: Vec<&str> = line
            .split(|letter: char| !letter.is_alphanumeric())
            .collect();
        stems
            .iter()
            .filter(|stem| words.iter().any(|word| word.starts_with(*stem)))
            .count()
    };
    let lines: Vec<&str> = text.lines().collect();
    // The first of equals: a talk says the main thing first
    let Some(at) = (0..lines.len()).rev().max_by_key(|at| count(lines[*at])) else {
        return String::new();
    };

    match lines.get(at + 1) {
        Some(next) if lines[at].chars().count() < HEADING => format!("{} {next}", lines[at]),
        _ => lines[at].to_owned(),
    }
}

fn marked(line: &str, stems: &[String]) -> Vec<Piece> {
    let mut pieces: Vec<Piece> = Vec::new();
    for word in line.split_inclusive(|letter: char| !letter.is_alphanumeric()) {
        let is_found = stems.iter().any(|stem| sound(word).starts_with(stem));
        match pieces.last_mut() {
            Some(piece) if piece.is_found == is_found => piece.text.push_str(word),
            _ => pieces.push(Piece {
                text: word.to_owned(),
                is_found,
            }),
        }
    }

    pieces
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Write;

    use rusqlite::params;

    use crate::account::Account;

    use super::{Memory, plain, sound, without_secrets};

    fn line(who: &str, text: &str) -> String {
        format!(
            r#"{{"type":"{who}","cwd":"/work/shop","timestamp":"2026-12-22T10:00:00Z","message":{{"content":"{text}"}}}}"#
        ) + "\n"
    }

    #[test]
    fn what_was_said_is_found_in_any_ending_and_learned_once() {
        let home = std::env::temp_dir().join(format!("okto-memory-{}", std::process::id()));
        let project = home.join("account/projects/-work-shop");
        fs::create_dir_all(&project).unwrap();
        let accounts = [Account {
            name: "work".to_owned(),
            label: "work".to_owned(),
            folder: home.join("account"),
        }];
        let transcript = project.join("one.jsonl");
        fs::write(
            &transcript,
            line("user", "чому без реддіта?") + &line("assistant", "Вирішили не вести."),
        )
        .unwrap();
        let mut memory = Memory::open(&home.join("okto/test.db")).unwrap();

        assert_eq!(memory.learn(&accounts).unwrap(), 2);
        assert_eq!(memory.learn(&accounts).unwrap(), 0);

        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(&transcript)
            .unwrap();
        let half = line("user", "Reddit не треба");
        file.write_all(&half.as_bytes()[..20]).unwrap();
        assert_eq!(memory.learn(&accounts).unwrap(), 0);
        file.write_all(&half.as_bytes()[20..]).unwrap();
        assert_eq!(memory.learn(&accounts).unwrap(), 1);
        let meanwhile = r#"{"type":"attachment","timestamp":"2026-12-22T10:01:00Z","attachment":{"type":"queued_command","prompt":"and a map too"}}"#;
        writeln!(file, "{meanwhile}").unwrap();
        assert_eq!(
            memory.learn(&accounts).unwrap(),
            1,
            "said while Claude works"
        );

        let found = memory.recall("реддіт", 5).unwrap();
        assert_eq!(found.len(), 2, "in either alphabet");
        assert_eq!(found[0].project, "shop");
        assert!(found[0].gist().iter().any(|piece| piece.is_found));
        assert_eq!(memory.recall("Reddit", 5).unwrap().len(), 2);
        let answer = memory.recall("чому не вести", 5).unwrap();
        assert_eq!(answer[0].asked.as_deref(), Some("чому без реддіта?"));
        writeln!(
            file,
            "{}",
            line("assistant", "The map is on the page").trim()
        )
        .unwrap();
        memory.learn(&accounts).unwrap();
        let both = memory.recall("map", 5).unwrap();
        assert_eq!(both.len(), 1, "a question and its answer are one");
        assert_eq!(both[0].asked.as_deref(), Some("and a map too"));
        assert!(memory.recall("*", 5).unwrap().is_empty());
        assert!(
            memory.recall("", 5).unwrap().is_empty(),
            "no long answer yet"
        );

        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn secrets_are_not_remembered() {
        let made_up = format!("ключ {}{} і password=qwerty123", "ghp_", "a".repeat(30));
        let kept = without_secrets(&made_up);

        assert_eq!(kept, "ключ ••• і •••");
        assert_eq!(
            without_secrets("password reset page"),
            "password reset page"
        );
    }

    #[test]
    fn the_talk_is_kept_without_its_marks() {
        let text = "## Done\n\n**It `works`:**\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n```bash\nsecret code\n```\n- last";

        assert_eq!(plain(text), "Done\nIt works:\na · b\n1 · 2\nlast");
    }

    #[test]
    fn three_spellings_sound_alike() {
        assert_eq!(sound("Реддіт"), "reddit");
        assert_eq!(sound("реддит"), sound("Reddit"));
    }

    #[test]
    fn talks_are_found_by_meaning_and_by_words_together() {
        let folder = std::env::temp_dir().join(format!("okto-meaning-{}", std::process::id()));
        let memory = Memory::open(&folder.join("m.db")).unwrap();
        let say = |at: &str, is_mine: bool, text: &str| {
            let values = params![
                "s",
                "shop",
                format!("2026-12-22T10:0{at}:00Z"),
                is_mine,
                text
            ];
            memory
                .connection
                .execute("INSERT INTO messages (account, session, project, at, is_mine, text) VALUES ('main', ?1, ?2, ?3, ?4, ?5)", values)
                .unwrap();
            memory
                .connection
                .execute(
                    "INSERT INTO words (rowid, sound) VALUES (last_insert_rowid(), ?1)",
                    [super::sound(text)],
                )
                .unwrap();
        };
        say("0", true, "where is the server");
        say("1", false, "Looking.");
        say("2", false, "It is rented at the hosting in France.");
        say("3", true, "and the shop");
        say("4", false, "The shop sells tea and coffee.");
        assert_eq!(
            memory.unread_talks().unwrap().len(),
            1,
            "the last one may go on"
        );
        say("5", true, "thanks");

        let talks = memory.unread_talks().unwrap();
        assert_eq!(talks[1].asked, "where is the server");
        assert_eq!(talks[1].said, "It is rented at the hosting in France.");
        memory.keep_meaning(&talks[0], &[0.0, 1.0]).unwrap();
        memory.keep_meaning(&talks[1], &[1.0, 0.0]).unwrap();
        assert!(memory.unread_talks().unwrap().is_empty());

        let first = |words, numbers: &[f32]| {
            memory
                .recall_near(words, numbers, 5)
                .unwrap()
                .remove(0)
                .text
        };
        assert!(
            first("lease", &[1.0, 0.0]).contains("France"),
            "no such word was said"
        );
        assert!(
            first("coffee", &[0.8, 0.6]).contains("coffee"),
            "a word that was said goes first"
        );

        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn the_talks_of_a_day_have_the_one_going_on() {
        let folder = std::env::temp_dir().join(format!("okto-since-{}", std::process::id()));
        let memory = Memory::open(&folder.join("m.db")).unwrap();
        let say = |session: &str, at: &str, is_mine: bool, text: &str| {
            let values = params![
                session,
                session,
                format!("2026-12-22T10:{at}:00Z"),
                is_mine,
                text
            ];
            memory
                .connection
                .execute("INSERT INTO messages (account, session, project, at, is_mine, text) VALUES ('main', ?1, ?2, ?3, ?4, ?5)", values)
                .unwrap();
        };
        say("shop", "00", true, "before");
        say("shop", "01", false, "Old.");
        say("shop", "10", true, "a price");
        say("shop", "11", false, "Ten.");
        say("site", "05", true, "a page");
        say("site", "06", false, "Made.");

        let since = memory
            .since("2026-12-22T10:05:00Z".parse().unwrap())
            .unwrap();
        let since: Vec<_> = since
            .iter()
            .map(|(_, one)| {
                (
                    one.project.as_str(),
                    one.asked.as_deref(),
                    one.text.as_str(),
                )
            })
            .collect();
        assert_eq!(
            since,
            [
                ("shop", Some("a price"), "Ten."),
                ("site", Some("a page"), "Made.")
            ]
        );

        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn what_is_forgotten_is_not_found_and_the_rest_is() {
        let home = std::env::temp_dir().join(format!("okto-forget-{}", std::process::id()));
        let project = home.join("account/projects/-work-shop");
        fs::create_dir_all(&project).unwrap();
        let line = |at: &str, text: &str| {
            format!(
                r#"{{"type":"user","cwd":"/work/shop","timestamp":"{at}","message":{{"content":"{text}"}}}}"#
            ) + "\n"
        };
        fs::write(
            project.join("one.jsonl"),
            line("2025-01-01T10:00:00Z", "old coffee")
                + &line("2026-12-22T10:00:00Z", "new coffee"),
        )
        .unwrap();
        let accounts = [Account {
            name: "main".to_owned(),
            label: "main".to_owned(),
            folder: home.join("account"),
        }];
        let mut memory = Memory::open(&home.join("okto/test.db")).unwrap();
        memory.learn(&accounts).unwrap();
        let year = "2026-01-01T00:00:00Z".parse().unwrap();

        assert_eq!(memory.count_before(year).unwrap(), (1, 2));
        assert_eq!(memory.forget_before(year).unwrap(), 1);
        memory.learn(&accounts).unwrap();
        let found: Vec<String> = memory
            .recall("coffee", 9)
            .unwrap()
            .into_iter()
            .map(|found| found.text)
            .collect();
        assert_eq!(found, ["new coffee"], "and it doesn't come back");

        fs::remove_dir_all(home).unwrap();
    }
}
