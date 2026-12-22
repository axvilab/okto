//! What was changed today in the repositories the sessions ran in.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// A folder of projects, such as `work/shops/bakery`, keeps its repositories this deep.
const DEPTH: usize = 2;

/// Every repository takes two starts of git, so they are not asked more often than this.
const FRESH: Duration = Duration::from_secs(60);

/// What was changed last in each repository today, by its name, as git told it the last time.
#[derive(Default)]
pub struct Changes {
    folders: BTreeSet<PathBuf>,
    asked: Option<Instant>,
    last: HashMap<String, String>,
}

impl Changes {
    pub fn last(&mut self, folders: BTreeSet<PathBuf>) -> &HashMap<String, String> {
        let is_fresh = self.asked.is_some_and(|asked| asked.elapsed() < FRESH);
        if !is_fresh || self.folders != folders {
            self.last = last_changes(&folders);
            self.folders = folders;
            self.asked = Some(Instant::now());
        }

        &self.last
    }
}

fn last_changes(folders: &BTreeSet<PathBuf>) -> HashMap<String, String> {
    let mut found = BTreeMap::new();
    for folder in folders {
        repositories(folder, DEPTH, &mut found);
    }

    found
        .into_iter()
        .filter_map(|(path, project)| Some((project, last_change(&path)?)))
        .collect()
}

fn repositories(folder: &Path, depth: usize, found: &mut BTreeMap<PathBuf, String>) {
    if folder.join(".git").is_dir() {
        let name = folder.file_name().unwrap_or_default().to_string_lossy();
        found.insert(folder.to_owned(), name.into_owned());
        return;
    }
    if depth == 0 {
        return;
    }
    for inner in fs::read_dir(folder).into_iter().flatten().flatten() {
        if inner.path().is_dir() {
            repositories(&inner.path(), depth - 1, found);
        }
    }
}

/// Only the user's own: others work in the same repositories.
fn last_change(repository: &Path) -> Option<String> {
    let git = |arguments: &[&str]| {
        let output = Command::new("git")
            .arg("-C")
            .arg(repository)
            .args(arguments)
            .output()
            .ok()?;
        Some(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    };
    let author = format!("--author={}", git(&["config", "user.email"])?);

    git(&[
        "log",
        "-1",
        "--all",
        "--no-merges",
        "--since=midnight",
        "--format=%s",
        "--fixed-strings",
        &author,
    ])
    .filter(|subject| !subject.is_empty())
}
