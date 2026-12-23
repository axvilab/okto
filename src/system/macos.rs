//! macOS is asked through its own programs, the ones every Mac has.

use std::path::PathBuf;
use std::process::Command;
use std::{env, io};

use rustix::io::Errno;
use rustix::process::{Pid, test_kill_process};

pub fn is_running(pid: u32) -> bool {
    let pid = i32::try_from(pid).ok().and_then(Pid::from_raw);

    // Somebody else's process may not be touched, but it is there
    pid.is_some_and(|pid| matches!(test_kill_process(pid), Ok(()) | Err(Errno::PERM)))
}

/// When a process began, as `ps` tells it. None when it has ended, even if its parent hasn't noticed yet.
pub fn started(pid: u32) -> Option<String> {
    let about = told("ps", &["-o", "stat=,lstart=", "-p", &pid.to_string()]).ok()?;
    let (state, began) = about.split_once(char::is_whitespace)?;

    (!state.starts_with('Z')).then(|| began.trim().to_owned())
}

/// The id of this run of the computer: another one means that it was restarted.
pub fn boot() -> io::Result<String> {
    told("sysctl", &["-n", "kern.bootsessionuuid"])
}

pub fn is_on_battery() -> bool {
    told("pmset", &["-g", "batt"]).is_ok_and(|text| text.contains("'Battery Power'"))
}

/// Okto's own file.
pub fn own_program() -> io::Result<PathBuf> {
    env::current_exe()
}

/// Starts Okto with these arguments in a new window of Terminal. False when macOS doesn't let it.
pub fn open_window(arguments: &[&str]) -> io::Result<bool> {
    const SCRIPT: &str = "on run argv
        tell application \"Terminal\"
            activate
            do script (item 1 of argv)
        end tell
    end run";

    let own = own_program()?.to_string_lossy().into_owned();
    let words: Vec<String> = [own.as_str()]
        .iter()
        .chain(arguments)
        .map(|word| quoted(word))
        .collect();
    let command = format!("exec {}", words.join(" "));

    Ok(Command::new("osascript")
        .args(["-e", SCRIPT, &command])
        .output()?
        .status
        .success())
}

/// A word the shell takes as it is.
fn quoted(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

fn told(program: &str, arguments: &[&str]) -> io::Result<String> {
    let output = Command::new(program)
        .args(arguments)
        .env("LC_ALL", "C")
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!("{program} has no answer")));
    }

    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::{boot, quoted};

    #[test]
    fn a_run_of_the_computer_has_an_id() {
        assert_eq!(boot().unwrap(), boot().unwrap());
        assert!(!boot().unwrap().is_empty());
    }

    #[test]
    fn a_word_goes_through_the_shell_whole() {
        let word = "it's $HOME";
        let echo = format!("printf %s {}", quoted(word));
        let output = std::process::Command::new("sh")
            .args(["-c", &echo])
            .output()
            .unwrap();

        assert_eq!(String::from_utf8(output.stdout).unwrap(), word);
    }
}
