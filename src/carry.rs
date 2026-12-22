//! A talk goes on from another account: its transcript is copied there, the original stays where it was.

use std::fs::{self, File};
use std::io::{self, BufReader, Read};
use std::path::{Path, PathBuf};

use crate::account::Account;
use crate::session::{self, Session};

/// The session as the other account has it now.
pub fn to(session: &Session, other: &Account) -> io::Result<Option<Session>> {
    let name = format!("{}.jsonl", session.id);
    let own = session::transcripts(&session.account.folder)?
        .into_iter()
        .find(|path| path.file_name().is_some_and(|file| *file == *name));
    let Some(own) = own else { return Ok(None) };

    // Claude Code looks for a talk in the folder named after the place it began in
    let place = own.parent().and_then(Path::file_name).unwrap_or_default();
    let there = other.folder.join("projects").join(place).join(&name);
    // One that went on there already has its own end, which must not be lost
    if goes_on(&there, &own)? {
        copy(&own, &there)?;
        let agents = own.with_extension("");
        if agents.is_dir() {
            copy_all(&agents, &there.with_extension(""))?;
        }
    }

    session::one(other, &session.id)
}

/// Whether `newer` is `older` and possibly more: nothing is lost when it takes its place.
fn goes_on(older: &Path, newer: &Path) -> io::Result<bool> {
    let Ok(old) = File::open(older) else {
        return Ok(true);
    };
    let length = old.metadata()?.len();
    if length > fs::metadata(newer)?.len() {
        return Ok(false);
    }
    let mut new = BufReader::new(File::open(newer)?).bytes();
    for byte in BufReader::new(old).bytes() {
        if new.next().transpose()? != Some(byte?) {
            return Ok(false);
        }
    }

    Ok(true)
}

/// Whole or not at all: half a transcript would be a broken talk.
fn copy(from: &Path, to: &Path) -> io::Result<()> {
    if let Some(folder) = to.parent() {
        fs::create_dir_all(folder)?;
    }
    let new: PathBuf = to.with_extension("okto-new");
    fs::copy(from, &new)?;

    fs::rename(new, to)
}

pub fn copy_all(from: &Path, to: &Path) -> io::Result<()> {
    for entry in fs::read_dir(from)?.flatten() {
        let there = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_all(&entry.path(), &there)?;
        } else if !there.exists() {
            copy(&entry.path(), &there)?;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::to;
    use crate::account::Account;
    use crate::session;

    #[test]
    fn a_talk_goes_over_and_what_grew_there_is_never_lost() {
        let home = std::env::temp_dir().join(format!("okto-carry-{}", std::process::id()));
        let account = |name: &str| Account {
            name: name.to_owned(),
            label: name.to_owned(),
            folder: home.join(name),
        };
        let (main, work) = (account("main"), account("work"));
        let own = main.folder.join("projects/-work-shop/s1.jsonl");
        let there = work.folder.join("projects/-work-shop/s1.jsonl");
        fs::create_dir_all(own.with_extension("").join("subagents")).unwrap();
        fs::create_dir_all(work.folder.join("projects")).unwrap();
        fs::write(own.with_extension("").join("subagents/a.jsonl"), "{}\n").unwrap();
        fs::write(&own, "{\"cwd\":\"/work/shop\"}\n").unwrap();
        let session = session::one(&main, "s1").unwrap().unwrap();

        let carried = to(&session, &work).unwrap().unwrap();
        assert_eq!(
            (carried.account.name.as_str(), carried.id.as_str()),
            ("work", "s1")
        );
        assert!(there.with_extension("").join("subagents/a.jsonl").exists());

        fs::write(&own, "{\"cwd\":\"/work/shop\"}\n{\"n\":1}\n").unwrap();
        to(&session, &work).unwrap();
        assert_eq!(
            fs::read(&own).unwrap(),
            fs::read(&there).unwrap(),
            "what was added comes too"
        );

        fs::write(&there, "{\"cwd\":\"/work/shop\"}\n{\"n\":2}\n{\"n\":3}\n").unwrap();
        to(&session, &work).unwrap();
        assert!(
            fs::read_to_string(&there).unwrap().contains("\"n\":3"),
            "it went its own way there"
        );

        fs::remove_dir_all(home).unwrap();
    }
}
