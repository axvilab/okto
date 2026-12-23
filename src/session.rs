//! Reads Claude Code's own files: which sessions there are, what each one last said, which run now.

use std::collections::HashMap;
use std::error::Error;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::num::NonZero;
use std::panic::resume_unwind;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, SystemTime};

use serde::Deserialize;
use serde_json::Value;

use crate::account::Account;
use crate::files;
use crate::system;

/// A transcript grows to hundreds of megabytes; its last part says how it stands.
const TAIL: u64 = 3_000_000;

/// As much of it as a screen may hold.
const LATELY: usize = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Open, and Claude is at work.
    Working,
    /// Open, and Claude needs an answer or a permission.
    Asking,
    /// Open, and Claude has stopped.
    Open,
    Closed,
}

#[derive(Clone, Debug)]
pub struct Session {
    pub id: String,
    pub account: Account,
    /// None until Claude has named it.
    pub title: Option<String>,
    /// Where it began: Claude Code finds it only from there, wherever it went since.
    pub cwd: PathBuf,
    pub state: State,
    /// Kept by Claude Code itself, not by a window: it can be entered and left.
    pub is_background: bool,
    /// Open when the computer went down, and not opened since.
    pub is_cut: bool,
    pub changed: SystemTime,
    pub said: Said,
    /// The agents at work for it.
    pub helpers: Vec<Helper>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Helper {
    pub asked: String,
    pub step: Option<String>,
}

/// One thing that happened in a talk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Asked(String),
    Said(String),
    Step(String),
}

/// What the end of a transcript tells.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Said {
    pub title: Option<String>,
    /// The question Claude ended with, while nobody has answered it.
    pub question: Option<String>,
    /// The last step taken since the user spoke: `Run the tests`, `Edit main.rs`.
    pub step: Option<String>,
    /// The end of the talk, the newest last.
    pub lately: Vec<Event>,
}

impl Session {
    pub fn project(&self) -> String {
        let name = self.cwd.file_name().unwrap_or(self.cwd.as_os_str());
        name.to_string_lossy().into_owned()
    }

    pub fn is_waiting(&self) -> bool {
        match self.state {
            State::Working => false,
            State::Asking => true,
            State::Open | State::Closed => self.said.question.is_some(),
        }
    }
}

#[derive(Deserialize)]
struct Running {
    pid: u32,
    #[serde(rename = "sessionId")]
    session_id: String,
    status: Option<String>,
    kind: Option<String>,
    #[serde(rename = "procStart")]
    proc_start: Option<String>,
}

/// What the transcripts said when they were read the last time: one that has not changed is not read again.
#[derive(Default)]
pub struct Transcripts(HashMap<PathBuf, Transcript>);

struct Transcript {
    length: u64,
    changed: SystemTime,
    said: Said,
    cwd: PathBuf,
}

impl Transcripts {
    /// Reads those that have changed. There may be dozens of megabytes of them, so all processor cores help.
    fn renew(&mut self, paths: &[PathBuf]) -> io::Result<()> {
        let mut changed = Vec::new();
        for path in paths {
            let file = fs::metadata(path)?;
            let now = (file.len(), file.modified()?);
            let known = self.0.get(path).map(|known| (known.length, known.changed));
            if known != Some(now) {
                changed.push((path, now));
            }
        }

        let cores = thread::available_parallelism().map_or(1, NonZero::get);
        let share = changed.len().div_ceil(cores).max(1);
        let read = thread::scope(|scope| {
            let shares: Vec<_> = changed
                .chunks(share)
                .map(|share| scope.spawn(|| share.iter().map(Transcript::read).collect()))
                .collect();
            shares
                .into_iter()
                .map(|share| share.join().unwrap_or_else(|panic| resume_unwind(panic)))
                .collect::<io::Result<Vec<Vec<_>>>>()
        })?;
        self.0.extend(read.into_iter().flatten());

        Ok(())
    }
}

impl Transcript {
    fn read(
        (path, (length, changed)): &(&PathBuf, (u64, SystemTime)),
    ) -> io::Result<(PathBuf, Self)> {
        let read = Self {
            length: *length,
            changed: *changed,
            said: said(&tail(path, TAIL)?),
            cwd: beginning(path)?.unwrap_or_default(),
        };

        Ok(((*path).clone(), read))
    }
}

/// Gives what was written to a transcript since the byte `from`, line by line, and tells where to begin the next time.
/// The last line may still be on its way: it waits.
pub fn new_lines(
    path: &Path,
    from: u64,
    mut take: impl FnMut(&[u8]) -> Result<(), Box<dyn Error>>,
) -> Result<u64, Box<dyn Error>> {
    let mut reader = BufReader::with_capacity(1 << 20, File::open(path)?);
    reader.seek(SeekFrom::Start(from))?;
    let mut read_to = from;
    let mut line = Vec::new();
    while reader.read_until(b'\n', &mut line)? > 0 && line.last() == Some(&b'\n') {
        read_to += line.len() as u64;
        take(&line)?;
        line.clear();
    }

    Ok(read_to)
}

/// The sessions of an account (`~/.claude`) changed within `age`, the latest first.
pub fn recent(
    account: &Account,
    age: Duration,
    known: &mut Transcripts,
) -> io::Result<Vec<Session>> {
    let running = running(&account.folder);
    let mut paths = Vec::new();
    for path in transcripts(&account.folder)? {
        // One that is open is there however long nobody spoke in it
        let is_open = path
            .file_stem()
            .is_some_and(|id| running.contains_key(&*id.to_string_lossy()));
        if is_open
            || fs::metadata(&path)?
                .modified()?
                .elapsed()
                .unwrap_or_default()
                <= age
        {
            paths.push(path);
        }
    }
    known.renew(&paths)?;

    let mut sessions: Vec<_> = paths
        .iter()
        .map(|path| session(path, &known.0[path], account, &running))
        .collect();
    sessions.sort_by_key(|session| std::cmp::Reverse(session.changed));

    Ok(sessions)
}

fn session(
    path: &Path,
    transcript: &Transcript,
    account: &Account,
    running: &HashMap<String, (State, bool)>,
) -> Session {
    let mut said = transcript.said.clone();
    let id = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();

    let (state, is_background) = running.get(&id).copied().unwrap_or((State::Closed, false));

    // They may be at work while Claude himself waits for them
    let helpers = if state == State::Closed {
        Vec::new()
    } else {
        helpers(path)
    };

    if state == State::Asking {
        said.question = asked_for(account, &id).or(said.question);
    }

    Session {
        title: said.title.clone().or_else(|| first_words(&said)),
        cwd: transcript.cwd.clone(),
        state,
        is_background,
        is_cut: false,
        helpers,
        changed: transcript.changed,
        account: account.clone(),
        id,
        said,
    }
}

/// What a talk of the background waits for, in Claude Code's words: `approve Bash: mkdir photos`.
fn asked_for(account: &Account, id: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct Job {
        needs: Option<String>,
    }
    let state = account
        .folder
        .join("jobs")
        .join(id.get(..8)?)
        .join("state.json");
    let job: Job = files::read_json(&state)?;

    job.needs.filter(|needs| !needs.is_empty())
}

/// Until Claude names a talk, what it began with tells it from others.
fn first_words(said: &Said) -> Option<String> {
    let asked = said.lately.iter().find_map(|event| {
        if let Event::Asked(text) = event {
            Some(text)
        } else {
            None
        }
    })?;
    let line = asked.lines().map(str::trim).find(|line| !line.is_empty())?;

    Some(line.chars().take(60).collect())
}

/// One session of an account, however old.
pub fn one(account: &Account, id: &str) -> io::Result<Option<Session>> {
    let Some(path) = transcript(account, id)? else {
        return Ok(None);
    };
    let mut known = Transcripts::default();
    known.renew(std::slice::from_ref(&path))?;

    Ok(Some(session(
        &path,
        &known.0[&path],
        account,
        &running(&account.folder),
    )))
}

/// A talk in somebody else's window can't be entered a second time.
pub fn can_enter(session: &Session) -> bool {
    session.state == State::Closed || session.is_background
}

/// Where a talk is written down.
pub fn transcript(account: &Account, id: &str) -> io::Result<Option<PathBuf>> {
    let mut files = transcripts(&account.folder)?.into_iter();

    Ok(files.find(|path| path.file_stem().is_some_and(|name| name == id)))
}

pub fn length(account: &Account, id: &str) -> io::Result<u64> {
    transcript(account, id)?.map_or(Ok(0), |path| Ok(fs::metadata(path)?.len()))
}

/// Whether the user's words are written down after a place in the file: taken at once, or waiting for Claude to be done.
pub fn was_told(account: &Account, id: &str, after: u64, words: &str) -> io::Result<bool> {
    let Some(path) = transcript(account, id)? else {
        return Ok(false);
    };
    let written = tail(&path, fs::metadata(&path)?.len().saturating_sub(after))?;
    let mut entries = written
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok());

    Ok(entries.any(|entry| {
        let told = match entry["type"].as_str() {
            Some("user") => text(&entry["message"]["content"]),
            Some("queue-operation") => text(&entry["content"]),
            _ => None,
        };
        told.is_some_and(|told| told.trim() == words.trim())
    }))
}

/// The files of an account's sessions, in every project.
pub fn transcripts(account: &Path) -> io::Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    for project in fs::read_dir(account.join("projects"))?.flatten() {
        let files = fs::read_dir(project.path()).into_iter().flatten().flatten();
        let files = files.map(|file| file.path());
        paths.extend(files.filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "jsonl")
        }));
    }

    Ok(paths)
}

fn running(account: &Path) -> HashMap<String, (State, bool)> {
    let states = processes(account).into_iter().map(|session| {
        let state = match session.status.as_deref() {
            Some("busy") => State::Working,
            Some("waiting") => State::Asking,
            _ => State::Open,
        };
        let is_background = session
            .kind
            .as_deref()
            .is_some_and(|kind| kind != "interactive");
        (session.session_id, (state, is_background))
    });

    states.collect()
}

/// The sessions of an account whose process is alive.
fn processes(account: &Path) -> Vec<Running> {
    let files = fs::read_dir(account.join("sessions"))
        .into_iter()
        .flatten()
        .flatten();
    let files = files.map(|file| file.path()).filter(|path| {
        path.extension()
            .is_some_and(|extension| extension == "json")
    });

    files
        .filter_map(|path| files::read_json::<Running>(&path))
        .filter(|session| system::is_running(session.pid))
        .collect()
}

/// The process that holds a talk in a window and does nothing now. None when Claude or an agent of his is at work
/// there, and when the number went to another program since.
pub fn idle_window(account: &Account, id: &str) -> Option<u32> {
    if !helpers(&transcript(account, id).ok()??).is_empty() {
        return None;
    }
    let is_it = |session: &Running| {
        session.session_id == id
            && session.kind.as_deref() == Some("interactive")
            && !matches!(session.status.as_deref(), Some("busy" | "waiting"))
            && session.proc_start.is_some()
            && session.proc_start == system::started(session.pid)
    };

    processes(&account.folder)
        .into_iter()
        .find(is_it)
        .map(|session| session.pid)
}

/// The folder on the first line that names one.
pub fn beginning(path: &Path) -> io::Result<Option<PathBuf>> {
    for line in BufReader::new(File::open(path)?).lines() {
        let entry: Value = serde_json::from_str(&line?).unwrap_or_default();
        if let Some(cwd) = entry["cwd"].as_str() {
            return Ok(Some(PathBuf::from(cwd)));
        }
    }

    Ok(None)
}

fn tail(path: &Path, bytes_from_the_end: u64) -> io::Result<String> {
    let mut file = File::open(path)?;
    let length = file.metadata()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(bytes_from_the_end)))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;

    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// What was said in a talk, without the steps between. Of a very long one the end, some hundreds of screens.
pub fn told(account: &Account, id: &str) -> io::Result<Vec<Event>> {
    const MUCH: u64 = 12_000_000;

    let Some(path) = transcript(account, id)? else {
        return Ok(Vec::new());
    };
    let entries = tail(&path, MUCH)?;
    let entries = entries
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok());

    Ok(entries
        .filter_map(|entry| spoken(&entry))
        .map(|(is_mine, text)| {
            if is_mine {
                Event::Asked(text)
            } else {
                Event::Said(text)
            }
        })
        .collect())
}

/// A line cut in half by the tail isn't JSON and is passed over, as anything unknown is.
pub fn said(transcript: &str) -> Said {
    let mut said = Said::default();

    for line in transcript.lines() {
        let Ok(entry) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if is_aside(&entry) {
            continue;
        }
        let kind = entry["type"].as_str();
        match kind {
            Some("ai-title") => said.title = entry["aiTitle"].as_str().map(str::to_owned),
            Some("custom-title") => said.title = entry["customTitle"].as_str().map(str::to_owned),
            _ => {}
        }
        match spoken(&entry) {
            Some((true, text)) => {
                // What was said while Claude was at work changes nothing in what he does
                if kind == Some("user") {
                    said.question = None;
                    said.step = None;
                }
                said.lately.push(Event::Asked(text));
            }
            Some((false, text)) => {
                said.question = question(&text);
                said.lately.push(Event::Said(text));
            }
            None => {}
        }
        if kind == Some("assistant")
            && let Some(step) = step(&entry["message"]["content"])
        {
            said.lately.push(Event::Step(step.clone()));
            said.step = Some(step);
        }
    }
    said.lately
        .drain(..said.lately.len().saturating_sub(LATELY));

    said
}

/// What was said on a line of a transcript, and whether the user said it. None for what a program wrote.
pub fn spoken(entry: &Value) -> Option<(bool, String)> {
    if is_aside(entry) {
        return None;
    }
    let (content, origin) = match entry["type"].as_str()? {
        "assistant" => return Some((false, text(&entry["message"]["content"])?)),
        "user" => (&entry["message"]["content"], &entry["origin"]),
        // Said while Claude was at work
        "attachment" if entry["attachment"]["type"] == "queued_command" => (
            &entry["attachment"]["prompt"],
            &entry["attachment"]["origin"],
        ),
        _ => return None,
    };
    let text = text(content)?;
    // An older Claude Code doesn't tell who wrote it, but what a program writes begins with its mark
    let is_mine = match origin["kind"].as_str() {
        Some(kind) => kind == "human",
        None => !text.starts_with('<'),
    };

    is_mine.then_some((true, text))
}

/// Not a part of the talk itself: an agent's own, a note of the program, or the summary of a talk grown too long.
fn is_aside(entry: &Value) -> bool {
    ["isSidechain", "isMeta", "isCompactSummary"]
        .iter()
        .any(|mark| entry[mark] == true)
}

/// What Claude calls the step itself, or the tool with the file it takes.
fn step(content: &Value) -> Option<String> {
    let tool = content
        .as_array()?
        .iter()
        .rfind(|block| block["type"] == "tool_use")?;
    let input = &tool["input"];
    if let Some(description) = input["description"].as_str() {
        return Some(description.to_owned());
    }
    let name = tool["name"].as_str()?;
    let name = name.rsplit("__").next().unwrap_or(name);
    let file = input["file_path"]
        .as_str()
        .and_then(|path| Path::new(path).file_name());

    Some(file.map_or_else(
        || name.to_owned(),
        |file| format!("{name} {}", file.to_string_lossy()),
    ))
}

/// Agents that haven't finished. One that wrote nothing for long was cut off with its session.
fn helpers(transcript: &Path) -> Vec<Helper> {
    #[derive(Deserialize)]
    struct About {
        description: Option<String>,
        #[serde(default)]
        finished: bool,
    }
    const SILENT: Duration = Duration::from_secs(10 * 60);

    let files = fs::read_dir(transcript.with_extension("").join("subagents"));
    let mut helpers = Vec::new();
    for file in files.into_iter().flatten().flatten() {
        let path = file.path();
        let name = file.file_name().to_string_lossy().into_owned();
        let Some(id) = name.strip_suffix(".meta.json") else {
            continue;
        };
        let own = path.with_file_name(format!("{id}.jsonl"));
        let written = fs::metadata(&own).and_then(|file| file.modified());
        if !written.is_ok_and(|at| at.elapsed().unwrap_or_default() < SILENT) {
            continue;
        }
        let helper = files::read_json::<About>(&path);
        if let Some(helper) = helper.filter(|helper| !helper.finished) {
            helpers.push(Helper {
                asked: helper.description.unwrap_or_else(|| id.to_owned()),
                step: last_step(&own),
            });
        }
    }
    helpers.sort();

    helpers
}

/// An agent's own last step.
fn last_step(transcript: &Path) -> Option<String> {
    /// Its end is enough, and it is read every few seconds.
    const END: u64 = 200_000;

    let end = tail(transcript, END).ok()?;
    let mut entries = end
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok());

    entries.find_map(|entry| step(&entry["message"]["content"]))
}

fn text(content: &Value) -> Option<String> {
    if let Some(text) = content.as_str() {
        return Some(text.to_owned());
    }
    let blocks: Vec<&str> = content
        .as_array()?
        .iter()
        .filter(|block| block["type"] == "text")
        .filter_map(|block| block["text"].as_str())
        .collect();

    (!blocks.is_empty()).then(|| blocks.join("\n"))
}

/// The question stands last: one in the middle of a text was answered there.
fn question(text: &str) -> Option<String> {
    let last = text.lines().map(str::trim).rfind(|line| !line.is_empty())?;

    last.ends_with(['?', '*'])
        .then(|| last.replace(['*', '`'], ""))
        .filter(|line| line.ends_with('?'))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{Event, LATELY, beginning, helpers, said};

    const ASKED: &str = r#"{"type":"ai-title","aiTitle":"Chips"}
{"type":"assistant","cwd":"/work/shop","message":{"content":[{"type":"text","text":"Done.\n\n**Publish it?**"}]}}"#;

    #[test]
    fn a_question_at_the_end_waits() {
        let said = said(ASKED);

        assert_eq!(said.title.as_deref(), Some("Chips"));
        assert_eq!(said.question.as_deref(), Some("Publish it?"));
    }

    #[test]
    fn an_answer_ends_the_waiting() {
        let answered = format!(
            "{ASKED}\n{}",
            r#"{"type":"user","message":{"content":"yes"}}"#
        );

        assert_eq!(said(&answered).question, None);
    }

    #[test]
    fn the_last_step_is_told_until_the_user_speaks() {
        let tool = |input: &str| {
            format!(
                r#"{{"type":"assistant","message":{{"content":[{{"type":"tool_use","name":"Edit","input":{input}}}]}}}}"#
            )
        };
        let run = tool(r#"{"description":"Run the tests"}"#);
        let edit = tool(r#"{"file_path":"/work/main.rs"}"#);

        assert_eq!(said(&run).step.as_deref(), Some("Run the tests"));
        assert_eq!(
            said(&format!("{run}\n{edit}")).step.as_deref(),
            Some("Edit main.rs")
        );
        let spoken = format!(
            "{run}\n{}",
            r#"{"type":"user","message":{"content":"stop"}}"#
        );
        assert_eq!(said(&spoken).step, None);
    }

    #[test]
    fn the_end_of_the_talk_is_told_in_its_order() {
        let lines = [
            r#"{"type":"user","message":{"content":"run the tests"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Running."},{"type":"tool_use","name":"Bash","input":{"description":"Run the tests"}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"ok"}]}}"#,
            r#"{"type":"attachment","attachment":{"type":"queued_command","prompt":"and lint"}}"#,
        ];
        let told = said(&lines.join("\n"));

        let asked = |text: &str| Event::Asked(text.to_owned());
        let step = "Run the tests".to_owned();
        assert_eq!(
            told.lately,
            [
                asked("run the tests"),
                Event::Said("Running.".to_owned()),
                Event::Step(step),
                asked("and lint")
            ]
        );
        assert_eq!(
            told.step.as_deref(),
            Some("Run the tests"),
            "Claude hasn't stopped"
        );
        assert_eq!(said(&vec![lines[0]; 300].join("\n")).lately.len(), LATELY);
    }

    #[test]
    fn only_agents_still_at_work_help() {
        let folder = std::env::temp_dir().join(format!("okto-helpers-{}", std::process::id()));
        let agents = folder.join("s1/subagents");
        std::fs::create_dir_all(&agents).unwrap();
        for (id, meta) in [
            ("a", r#"{"description":"Read the docs"}"#),
            ("b", r#"{"description":"Done","finished":true}"#),
        ] {
            std::fs::write(agents.join(format!("{id}.meta.json")), meta).unwrap();
            let step = r#"{"isSidechain":true,"message":{"content":[{"type":"tool_use","name":"Bash","input":{"description":"List files"}}]}}"#;
            std::fs::write(agents.join(format!("{id}.jsonl")), step).unwrap();
        }

        let found = helpers(&folder.join("s1.jsonl"));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].asked, "Read the docs");
        assert_eq!(found[0].step.as_deref(), Some("List files"));

        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_question_inside_the_text_does_not_wait() {
        let line = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Why?\nBecause."}]}}"#;

        assert_eq!(said(line).question, None);
    }

    #[test]
    fn half_a_line_and_other_agents_are_passed_over() {
        let other = r#"{"type":"assistant","isSidechain":true,"message":{"content":[{"type":"text","text":"Mine?"}]}}"#;

        assert_eq!(said(&format!("ntent\":\"cut\"}}\n{other}")).question, None);
    }

    #[test]
    fn a_session_belongs_to_the_folder_it_began_in() {
        let path = std::env::temp_dir().join(format!("okto-{}.jsonl", std::process::id()));
        std::fs::write(
            &path,
            "{\"type\":\"mode\"}\n{\"cwd\":\"/work\"}\n{\"cwd\":\"/work/shop\"}\n",
        )
        .unwrap();

        assert_eq!(
            beginning(&path).unwrap().as_deref(),
            Some(Path::new("/work"))
        );

        std::fs::remove_file(path).unwrap();
    }
}
