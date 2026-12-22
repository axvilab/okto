//! Okto's own files: where they are, and how one is written so that nothing is ever half there.

use std::fs::{self, Permissions};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::{env, process};

use serde::de::DeserializeOwned;

/// `~/.local/share/okto/<name>`
pub fn data(name: &str) -> PathBuf {
    folder("XDG_DATA_HOME", ".local/share").join(name)
}

/// `~/.config/okto/<name>`
pub fn config(name: &str) -> PathBuf {
    folder("XDG_CONFIG_HOME", ".config").join(name)
}

fn folder(variable: &str, usual: &str) -> PathBuf {
    env::var_os(variable)
        .map_or_else(
            || env::home_dir().unwrap_or_default().join(usual),
            PathBuf::from,
        )
        .join("okto")
}

/// Makes a folder nobody else may look into.
pub fn private_folder(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)?;

    fs::set_permissions(path, Permissions::from_mode(0o700))
}

/// Writes a file whole or not at all, should the power go out half way. It keeps the rights it had; a new one is for
/// the user only.
pub fn write_whole(path: &Path, bytes: impl AsRef<[u8]>) -> io::Result<()> {
    // Several Oktos may write at once, each beside the file under a name of its own
    let new = path.with_extension(format!("{}.new", process::id()));
    fs::write(&new, bytes)?;
    let rights = fs::metadata(path).map_or_else(
        |_| Permissions::from_mode(0o600),
        |known| known.permissions(),
    );
    fs::set_permissions(&new, rights)?;

    fs::rename(new, path)
}

/// None when there is no such file, or it holds something else.
pub fn read_json<T: DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use std::fs::{self, Permissions};
    use std::os::unix::fs::PermissionsExt;

    use super::{private_folder, read_json, write_whole};

    #[test]
    fn a_file_is_private_unless_it_had_other_rights() {
        let folder = std::env::temp_dir().join(format!("okto-files-{}", std::process::id()));
        let path = folder.join("one.json");
        let rights = || fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        private_folder(&folder).unwrap();

        write_whole(&path, "[1]").unwrap();
        assert_eq!(rights(), 0o600);
        fs::set_permissions(&path, Permissions::from_mode(0o644)).unwrap();
        write_whole(&path, "[1, 2]").unwrap();
        assert_eq!(rights(), 0o644);
        assert_eq!(read_json::<Vec<u8>>(&path), Some(vec![1, 2]));
        assert_eq!(
            fs::read_dir(&folder).unwrap().count(),
            1,
            "nothing beside it"
        );

        fs::remove_dir_all(folder).unwrap();
    }
}
