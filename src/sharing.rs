//! What the accounts have in common: an account that shares a thing has a link to the main account's one.
//!
//! Plugins are not among these. Claude Code keeps a record of them with whole paths in each account, so they stay
//! each account's own.

use std::path::{Path, PathBuf};
use std::{fs, io};

use crate::account::Account;
use crate::carry;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Thing {
    Skills,
    Instructions,
    Agents,
    Commands,
}

pub const THINGS: [Thing; 4] = [
    Thing::Skills,
    Thing::Instructions,
    Thing::Agents,
    Thing::Commands,
];

impl Thing {
    fn file(self) -> &'static str {
        match self {
            Self::Skills => "skills",
            Self::Instructions => "CLAUDE.md",
            Self::Agents => "agents",
            Self::Commands => "commands",
        }
    }

    fn of(self, account: &Account) -> PathBuf {
        account.folder.join(self.file())
    }

    /// Where an account's own one waits while it shares.
    fn aside(self, account: &Account) -> PathBuf {
        account.folder.join(format!("{}.okto-own", self.file()))
    }

    fn is_shared_by(self, account: &Account, main: &Account) -> bool {
        let there = fs::canonicalize(self.of(main));

        self.of(account).is_symlink()
            && there
                .is_ok_and(|there| fs::canonicalize(self.of(account)).is_ok_and(|own| own == there))
    }
}

/// How many of the other accounts share it with the main one, and how many there are.
pub fn shared(thing: Thing, accounts: &[Account]) -> (usize, usize) {
    let Some((main, others)) = accounts.split_first() else {
        return (0, 0);
    };

    (
        others
            .iter()
            .filter(|account| thing.is_shared_by(account, main))
            .count(),
        others.len(),
    )
}

/// Every account takes the main one's. What an account had of its own is set aside, not lost.
pub fn share(thing: Thing, accounts: &[Account]) -> io::Result<()> {
    let Some((main, others)) = accounts.split_first() else {
        return Ok(());
    };
    let source = thing.of(main);
    if !source.exists() {
        if thing == Thing::Instructions {
            fs::write(&source, "")?
        } else {
            fs::create_dir_all(&source)?
        }
    }
    for account in others
        .iter()
        .filter(|account| !thing.is_shared_by(account, main))
    {
        let own = thing.of(account);
        if own.is_symlink() || own.exists() {
            let aside = thing.aside(account);
            if aside.exists() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    aside.display().to_string(),
                ));
            }
            fs::rename(&own, aside)?;
        }
        link(&source, &own)?;
    }

    Ok(())
}

/// Every account gets its own back, or else a copy of what was shared.
pub fn separate(thing: Thing, accounts: &[Account]) -> io::Result<()> {
    let Some((main, others)) = accounts.split_first() else {
        return Ok(());
    };
    let source = thing.of(main);
    for account in others
        .iter()
        .filter(|account| thing.is_shared_by(account, main))
    {
        let (own, aside) = (thing.of(account), thing.aside(account));
        // Only the link goes, never what it leads to
        fs::remove_file(&own)?;
        if aside.is_symlink() || aside.exists() {
            fs::rename(aside, own)?;
        } else if source.is_dir() {
            fs::create_dir_all(&own)?;
            carry::copy_all(&source, &own)?;
        } else {
            fs::copy(&source, own)?;
        }
    }

    Ok(())
}

fn link(to: &Path, at: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(to, at)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{Thing, separate, share, shared};
    use crate::account::Account;

    #[test]
    fn nothing_is_lost_on_the_way_there_and_back() {
        let home = std::env::temp_dir().join(format!("okto-sharing-{}", std::process::id()));
        let accounts = ["main", "work", "spare"].map(|name| {
            let folder = home.join(name);
            fs::create_dir_all(&folder).unwrap();
            Account {
                name: name.to_owned(),
                label: name.to_owned(),
                folder,
            }
        });
        let skill = |account: usize, name: &str| {
            accounts[account]
                .folder
                .join("skills")
                .join(name)
                .join("SKILL.md")
        };
        for (account, name) in [(0, "deploy"), (1, "report")] {
            fs::create_dir_all(skill(account, name).parent().unwrap()).unwrap();
            fs::write(skill(account, name), name).unwrap();
        }

        assert_eq!(shared(Thing::Skills, &accounts), (0, 2));
        share(Thing::Skills, &accounts).unwrap();
        share(Thing::Skills, &accounts).unwrap();
        assert_eq!(shared(Thing::Skills, &accounts), (2, 2));
        assert!(skill(1, "deploy").exists() && skill(2, "deploy").exists());
        assert!(!skill(1, "report").exists());

        separate(Thing::Skills, &accounts).unwrap();
        assert_eq!(shared(Thing::Skills, &accounts), (0, 2));
        assert!(skill(1, "report").exists(), "its own came back");
        assert!(!skill(1, "deploy").exists());
        assert!(
            skill(2, "deploy").exists(),
            "it had none, so it keeps a copy"
        );
        assert!(skill(0, "deploy").exists(), "the main one is never touched");

        share(Thing::Instructions, &accounts).unwrap();
        fs::write(accounts[2].folder.join("CLAUDE.md"), "be brief").unwrap();
        assert_eq!(
            fs::read_to_string(accounts[0].folder.join("CLAUDE.md")).unwrap(),
            "be brief"
        );
        separate(Thing::Instructions, &accounts).unwrap();
        assert_eq!(
            fs::read_to_string(accounts[1].folder.join("CLAUDE.md")).unwrap(),
            "be brief"
        );

        fs::remove_dir_all(home).unwrap();
    }
}
