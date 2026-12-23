//! What the user chose, kept in `~/.config/okto/settings.json`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::{fs, io};

use jiff::{Timestamp, ToSpan};
use serde::{Deserialize, Serialize};

use crate::account::Account;
use crate::files;
use crate::session::Session;
use crate::whose::Rule;

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// "uk"; none follows the system.
    pub language: Option<String>,
    /// Whose the folders are.
    pub rules: Option<Vec<Rule>>,
    /// Days Okto remembers what was said; none is for ever.
    pub remember: Option<u32>,
    /// Whether a newer version is left unmentioned, and GitHub unasked.
    pub is_quiet_about_versions: bool,
    /// What the user calls an account, by its own name.
    pub names: HashMap<String, String>,
    /// What the user calls a talk, by its id.
    pub titles: HashMap<String, String>,
}

impl Settings {
    pub fn path() -> PathBuf {
        files::config("settings.json")
    }

    /// No file yet means nothing was chosen; a file that can't be read is an error, not a reason to lose it.
    pub fn read(path: &Path) -> io::Result<Self> {
        match fs::read(path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    /// Calls the accounts as the user does.
    pub fn name(&self, accounts: &mut [Account]) {
        for account in accounts {
            if let Some(label) = self.names.get(&account.name) {
                account.label.clone_from(label);
            }
        }
    }

    /// Calls the talks as the user does.
    pub fn title(&self, sessions: &mut [Session]) {
        for session in sessions {
            if let Some(title) = self.titles.get(&session.id) {
                session.title = Some(title.clone());
            }
        }
    }

    /// What was said before this moment is forgotten.
    pub fn forgets_before(&self) -> Option<Timestamp> {
        let hours = i64::from(self.remember?) * 24;

        Timestamp::now().checked_sub(hours.hours()).ok()
    }

    pub fn write(&self, path: &Path) -> io::Result<()> {
        if let Some(folder) = path.parent() {
            // The names of talks and folders are nobody else's business
            files::private_folder(folder)?;
        }

        files::write_whole(path, serde_json::to_vec_pretty(self)?)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::Settings;

    #[test]
    fn a_choice_is_kept() {
        let path = std::env::temp_dir().join(format!("okto-{}/settings.json", std::process::id()));
        assert_eq!(Settings::read(&path).unwrap(), Settings::default());

        let chosen = Settings {
            language: Some("uk".to_owned()),
            rules: None,
            is_quiet_about_versions: true,
            remember: None,
            names: HashMap::new(),
            titles: HashMap::new(),
        };
        chosen.write(&path).unwrap();
        assert_eq!(Settings::read(&path).unwrap(), chosen);

        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
