//! Which talks were open, so that after a power cut they can be opened again all at once.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::memory::Memory;
use crate::session::{Session, State};

pub fn path() -> PathBuf {
    Memory::path("alive").with_extension("json")
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Alive {
    /// The run of the computer they were open in. A new one means that all of them have ended with the old.
    boot: String,
    sessions: Vec<Known>,
    /// Cut off by the last restart and not opened since.
    cut: Vec<Known>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Known {
    pub account: String,
    pub id: String,
}

impl Alive {
    /// Notes what is open now, and gives what the last restart has cut off.
    pub fn note(path: &Path, sessions: &[Session]) -> io::Result<Vec<Known>> {
        let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id")?
            .trim()
            .to_owned();
        let before: Self = fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let open = sessions
            .iter()
            .filter(|session| session.state != State::Closed)
            .map(|session| Known {
                account: session.account.name.clone(),
                id: session.id.clone(),
            });
        let now = before.next(boot, open.collect());
        if now != before {
            let new = path.with_extension("new");
            fs::write(&new, serde_json::to_vec(&now)?)?;
            fs::rename(new, path)?;
        }

        Ok(now.cut)
    }

    fn next(&self, boot: String, open: Vec<Known>) -> Self {
        let is_restarted = !self.boot.is_empty() && self.boot != boot;
        let mut cut = if is_restarted {
            self.sessions.clone()
        } else {
            self.cut.clone()
        };
        cut.retain(|known| !open.contains(known));

        Self {
            boot,
            sessions: open,
            cut,
        }
    }

    /// The user doesn't want them back.
    pub fn forget(path: &Path) -> io::Result<()> {
        let mut now: Self = serde_json::from_slice(&fs::read(path)?)?;
        now.cut.clear();

        fs::write(path, serde_json::to_vec(&now)?)
    }
}

#[cfg(test)]
mod tests {
    use super::{Alive, Known};

    #[test]
    fn a_restart_cuts_off_what_was_open_until_it_is_opened_again() {
        let known = |id: &str| Known {
            account: "main".to_owned(),
            id: id.to_owned(),
        };
        let first = Alive::default().next("one".to_owned(), vec![known("a"), known("b")]);
        assert!(first.cut.is_empty(), "the first run knows of no restart");

        let closed = first.next("one".to_owned(), vec![known("a")]);
        assert!(closed.cut.is_empty(), "closed by the user");

        let restarted = first.next("two".to_owned(), Vec::new());
        assert_eq!(restarted.cut, [known("a"), known("b")]);
        let opened = restarted.next("two".to_owned(), vec![known("a")]);
        assert_eq!(opened.cut, [known("b")], "still waits");
    }
}
