//! New versions: once a day GitHub is asked for the number of the newest one, and `okto update` takes it.

use std::error::Error;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::{fs, thread};

use jiff::{Timestamp, ToSpan};
use serde::{Deserialize, Serialize};

use crate::memory::Memory;

const NEWEST: &str = "https://github.com/axvilab/okto/releases/latest";
const INSTALL: &str = "https://raw.githubusercontent.com/axvilab/okto/main/install.sh";
const OWN: &str = env!("CARGO_PKG_VERSION");

/// What GitHub said the last time.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct Told {
    at: Timestamp,
    version: String,
}

fn path() -> PathBuf {
    Memory::path("personal").with_file_name("newest.json")
}

fn told(path: &Path) -> Told {
    let told = fs::read(path).ok();

    told.and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// The newest version, when it is newer than this one.
pub fn newer() -> Option<String> {
    let version = told(&path()).version;

    (numbers(&version) > numbers(OWN)).then_some(version)
}

/// Asks at most once a day, beside everything else: nobody waits for it, and without a network nothing happens.
pub fn ask_once_a_day() {
    let path = path();
    let was = told(&path);
    let is_asked = Timestamp::now()
        .checked_sub(24.hours())
        .is_ok_and(|day_ago| was.at > day_ago);
    if is_asked {
        return;
    }

    // Written down before the answer, so that nobody asks twice meanwhile
    keep(&path, was.version);
    thread::spawn(move || {
        if let Ok(Some(version)) = ask() {
            keep(&path, version);
        }
    });
}

/// A file that can't be written only means that the question comes again.
fn keep(path: &Path, version: String) {
    let at = Timestamp::now();
    if let Ok(bytes) = serde_json::to_vec(&Told { at, version }) {
        let _ = fs::write(path, bytes);
    }
}

/// GitHub leads from "latest" to the page of that release, and its address ends with the version.
fn ask() -> Result<Option<String>, Box<dyn Error>> {
    let address = curl(&[
        "--head",
        "--output",
        "/dev/null",
        "--write-out",
        "%{url_effective}",
        NEWEST,
    ])?;

    Ok(version_in(&address))
}

fn version_in(address: &str) -> Option<String> {
    let (_, version) = address.trim().rsplit_once("/tag/v")?;

    numbers(version).map(|_| version.to_owned())
}

/// `okto update`
pub fn update() -> Result<(), Box<dyn Error>> {
    let newest = ask()?.ok_or("GitHub didn't tell the newest version")?;
    if numbers(&newest) <= numbers(OWN) {
        println!("okto {OWN} is the newest version");
        return Ok(());
    }

    let own = std::env::current_exe()?;
    let script = curl(&[INSTALL])?;
    let mut shell = Command::new("sh")
        .args(["-s", "--", &newest])
        .env("OKTO_DIR", own.parent().ok_or("okto has no folder")?)
        .stdin(Stdio::piped())
        .spawn()?;
    // Closed right after, so that the shell sees the end
    shell
        .stdin
        .take()
        .ok_or("the shell doesn't listen")?
        .write_all(script.as_bytes())?;
    if !shell.wait()?.success() {
        return Err("the new version was not installed, this one stays".into());
    }

    Ok(())
}

fn curl(arguments: &[&str]) -> Result<String, Box<dyn Error>> {
    let output = Command::new("curl")
        .args([
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--proto",
            "=https",
        ])
        .args(["--max-time", "20"])
        .args(arguments)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("curl didn't start: {error}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().into());
    }

    Ok(String::from_utf8(output.stdout)?)
}

/// `0.12.3`, and nothing else: what comes from outside must not be more than a version.
fn numbers(version: &str) -> Option<[u32; 3]> {
    let numbers: Vec<u32> = version
        .split('.')
        .map(|number| number.parse().ok())
        .collect::<Option<_>>()?;

    numbers.try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::{numbers, version_in};

    #[test]
    fn the_address_of_a_release_tells_its_version() {
        let of = |end| version_in(&format!("https://github.com/axvilab/okto/releases{end}"));

        assert_eq!(of("/tag/v0.12.3"), Some("0.12.3".to_owned()));
        assert_eq!(of(""), None, "no release yet");
        assert_eq!(of("/tag/v0.1.0; rm -r x"), None, "not a version");
    }

    #[test]
    fn the_tenth_is_newer_than_the_ninth() {
        assert!(numbers("0.10.0") > numbers("0.9.9"));
        assert!(numbers("") < numbers("0.0.1"), "nothing was told yet");
    }
}
