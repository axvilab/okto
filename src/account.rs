//! The accounts on this machine: `~/.claude`, and each `~/.claude-<name>` beside it.

use std::fs::{self, Permissions};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    /// `main`, or the name after the dash.
    pub name: String,
    /// What the user calls it.
    pub label: String,
    pub folder: PathBuf,
}

impl Account {
    pub fn is_main(&self) -> bool {
        self.name == "main"
    }
}

/// The main one first, the others by name.
pub fn all(home: &Path) -> io::Result<Vec<Account>> {
    let mut accounts = Vec::new();
    for entry in fs::read_dir(home)?.flatten() {
        let folder = entry.path();
        let file = entry.file_name().to_string_lossy().into_owned();
        let name = match file.strip_prefix(".claude") {
            Some("") => "main",
            Some(rest) if rest.starts_with('-') => &rest[1..],
            _ => continue,
        };
        if folder.join("projects").is_dir() {
            accounts.push(Account {
                name: name.to_owned(),
                label: name.to_owned(),
                folder,
            });
        }
    }
    accounts.sort_by_key(|account| (!account.is_main(), account.name.clone()));

    Ok(accounts)
}

/// `~/.claude-<name>`, the name made of the label. None when nothing is left of it, or the folder is there already.
pub fn create(home: &Path, label: &str) -> io::Result<Option<Account>> {
    let letters = label.to_lowercase();
    let name: String = letters
        .split(|letter: char| !letter.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let folder = home.join(format!(".claude-{name}"));
    if name.is_empty() || name == "main" || folder.exists() {
        return Ok(None);
    }
    fs::create_dir_all(folder.join("projects"))?;
    fs::set_permissions(&folder, Permissions::from_mode(0o700))?;

    Ok(Some(Account {
        label: name.clone(),
        name,
        folder,
    }))
}

/// Takes away the folder of an account nobody signed in to. A folder with anything in it stays.
pub fn forget_empty(account: &Account) -> io::Result<()> {
    if fs::read_dir(&account.folder)?.count() == 1
        && fs::remove_dir(account.folder.join("projects")).is_ok()
    {
        fs::remove_dir(&account.folder)?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{all, create, forget_empty};

    #[test]
    fn the_main_account_comes_first() {
        let home = std::env::temp_dir().join(format!("okto-accounts-{}", std::process::id()));
        for folder in [
            ".claude-work/projects",
            ".claude/projects",
            ".claude-backup",
            ".claudette/projects",
        ] {
            fs::create_dir_all(home.join(folder)).unwrap();
        }

        let names: Vec<String> = all(&home)
            .unwrap()
            .into_iter()
            .map(|account| account.name)
            .collect();
        assert_eq!(names, ["main", "work"]);

        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn an_account_nobody_signed_in_to_leaves_nothing() {
        let home = std::env::temp_dir().join(format!("okto-account-{}", std::process::id()));
        fs::create_dir_all(&home).unwrap();

        let account = create(&home, "Second Work!").unwrap().unwrap();
        assert_eq!(account.name, "second-work");
        assert!(
            create(&home, "second work").unwrap().is_none(),
            "it is there already"
        );
        assert!(
            create(&home, "робота").unwrap().is_none(),
            "no letter a folder may have"
        );
        forget_empty(&account).unwrap();
        assert!(!account.folder.exists());

        let kept = create(&home, "kept").unwrap().unwrap();
        fs::write(kept.folder.join("settings.json"), "{}").unwrap();
        forget_empty(&kept).unwrap();
        assert!(kept.folder.join("settings.json").exists());

        fs::remove_dir_all(home).unwrap();
    }
}
