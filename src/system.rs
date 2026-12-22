//! What Okto asks the operating system itself. Everything that only works on Linux is here.

use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::{env, fs, io};

pub fn is_running(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

/// When a process began, in the ticks the system counts. None when it has ended, even if its parent hasn't noticed yet.
pub fn started(pid: u32) -> Option<String> {
    let about = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The name in brackets may have spaces of its own
    let mut about = about.rsplit_once(')')?.1.split_whitespace();
    if about.next() == Some("Z") {
        return None;
    }

    about.nth(18).map(str::to_owned)
}

/// The id of this run of the computer: another one means that it was restarted.
pub fn boot() -> io::Result<String> {
    let id = fs::read_to_string("/proc/sys/kernel/random/boot_id")?;

    Ok(id.trim().to_owned())
}

pub fn is_on_battery() -> bool {
    let supplies = fs::read_dir("/sys/class/power_supply")
        .into_iter()
        .flatten()
        .flatten();
    let is = |path: PathBuf, value: &str| {
        fs::read_to_string(path).is_ok_and(|text| text.trim() == value)
    };

    supplies.into_iter().any(|supply| {
        is(supply.path().join("type"), "Mains") && is(supply.path().join("online"), "0")
    })
}

/// Okto's own file. Once a newer one has taken its place, Linux adds a word to the path of the one that runs.
pub fn own_program() -> io::Result<PathBuf> {
    let path = env::current_exe()?;
    let path = path.to_string_lossy();

    Ok(PathBuf::from(path.trim_end_matches(" (deleted)")))
}

/// Starts Okto with these arguments in a new window, whatever terminal the user has. False when none is found.
pub fn open_window(arguments: &[&str]) -> io::Result<bool> {
    const TERMINALS: [(&str, &[&str]); 7] = [
        ("xdg-terminal-exec", &[]),
        ("gnome-terminal", &["--"]),
        ("ptyxis", &["--"]),
        ("konsole", &["-e"]),
        ("kitty", &[]),
        ("alacritty", &["-e"]),
        ("x-terminal-emulator", &["-e"]),
    ];

    let own = own_program()?;
    for (terminal, before) in TERMINALS {
        let started = Command::new(terminal)
            .args(before)
            .arg(&own)
            .args(arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn();
        match started {
            Ok(_) => return Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }

    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::started;

    #[test]
    fn a_process_that_has_ended_has_no_beginning() {
        assert!(started(std::process::id()).is_some_and(|ticks| ticks.parse::<u64>().is_ok()));

        let mut child = std::process::Command::new("true").spawn().unwrap();
        while started(child.id()).is_some() {
            std::thread::yield_now();
        }
        child.wait().unwrap();
    }
}
