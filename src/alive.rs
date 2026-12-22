//! Which talks were open, so that after a power cut they can be opened again all at once.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::files;
use crate::session::{Session, State};

pub fn path() -> PathBuf {
    files::data("alive.json")
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Alive {
    /// The boot id of the computer when this was written. Another one means that all of them have ended since.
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
        let before: Self = files::read_json(path).unwrap_or_default();
        let open = sessions
            .iter()
            .filter(|session| session.state != State::Closed)
            .map(|session| Known {
                account: session.account.name.clone(),
                id: session.id.clone(),
            });
        let now = before.next(boot, open.collect());
        if now != before {
            files::write_whole(path, serde_json::to_vec(&now)?)?;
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

        files::write_whole(path, serde_json::to_vec(&now)?)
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
