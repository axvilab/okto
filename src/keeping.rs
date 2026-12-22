//! How long Claude Code keeps an account's talks before it deletes them: `cleanupPeriodDays` in its own settings.

use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{fs, io};

use serde_json::{Map, Value};

use crate::account::Account;
use crate::session;

/// A month is what Claude Code does by itself.
pub const PERIODS: [u32; 4] = [30, 90, 365, 3650];

pub fn days(account: &Account) -> io::Result<u32> {
    let days = read(&path(account))?
        .get("cleanupPeriodDays")
        .and_then(Value::as_u64);

    Ok(days
        .and_then(|days| u32::try_from(days).ok())
        .unwrap_or(PERIODS[0]))
}

pub fn longer(days: u32) -> Option<u32> {
    PERIODS.into_iter().find(|period| *period > days)
}

pub fn shorter(days: u32) -> Option<u32> {
    PERIODS.into_iter().rfind(|period| *period < days)
}

/// How long Okto himself may remember; after the last one comes for ever.
const REMEMBERED: [u32; 4] = [90, 365, 1825, 3650];

/// None is for ever.
pub fn remember_longer(days: u32) -> Option<u32> {
    REMEMBERED.into_iter().find(|period| *period > days)
}

pub fn remember_shorter(days: Option<u32>) -> Option<u32> {
    REMEMBERED
        .into_iter()
        .rfind(|period| days.is_none_or(|days| *period < days))
}

/// How many talks are older than that: Claude Code deletes them when it starts next.
pub fn older(account: &Account, days: u32) -> io::Result<usize> {
    let age = Duration::from_secs(u64::from(days) * 24 * 60 * 60);
    let files = session::transcripts(&account.folder)?;
    let is_older = |path: &&PathBuf| {
        let changed = fs::metadata(path).and_then(|file| file.modified());
        changed.is_ok_and(|at| at.elapsed().unwrap_or_default() > age)
    };

    Ok(files.iter().filter(is_older).count())
}

/// Everything else in the file stays as it was, and in its order.
pub fn keep(account: &Account, days: u32) -> io::Result<()> {
    let path = path(account);
    let mut settings = read(&path)?;
    settings.insert("cleanupPeriodDays".to_owned(), days.into());
    let mut text = serde_json::to_string_pretty(&settings)?;
    text.push('\n');

    // Whole or not at all, with the rights the file had; where the path is a link, the file behind it changes
    let path = fs::canonicalize(&path).unwrap_or(path);
    let new = path.with_extension("okto-new");
    fs::write(&new, text)?;
    if let Ok(known) = fs::metadata(&path) {
        fs::set_permissions(&new, known.permissions())?;
    }
    fs::rename(new, path)
}

fn path(account: &Account) -> PathBuf {
    account.folder.join("settings.json")
}

/// A file that can't be read is an error: writing over it would lose what is there.
fn read(path: &Path) -> io::Result<Map<String, Value>> {
    match fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Map::new()),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{days, keep, longer, shorter};
    use crate::account::Account;

    #[test]
    fn only_the_period_changes_in_the_settings() {
        let folder = std::env::temp_dir().join(format!("okto-keeping-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let account = Account {
            name: "main".to_owned(),
            label: "main".to_owned(),
            folder: folder.clone(),
        };
        let file = folder.join("settings.json");
        assert_eq!(days(&account).unwrap(), 30, "no settings yet");

        fs::write(
            &file,
            r#"{"zoom": 1, "hooks": {"b": [], "a": []}, "cleanupPeriodDays": 90}"#,
        )
        .unwrap();
        keep(&account, longer(days(&account).unwrap()).unwrap()).unwrap();
        let text = fs::read_to_string(&file).unwrap();
        assert_eq!(days(&account).unwrap(), 365);
        assert!(text.find("zoom").unwrap() < text.find("hooks").unwrap());
        assert!(text.find("\"b\"").unwrap() < text.find("\"a\"").unwrap());

        fs::write(&file, "{broken").unwrap();
        assert!(keep(&account, 30).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "{broken");
        assert_eq!(
            (longer(3650), shorter(30)),
            (None, None),
            "it never jumps from one end to the other"
        );
        assert_eq!(shorter(3650), Some(365));

        fs::remove_dir_all(folder).unwrap();
    }
}
