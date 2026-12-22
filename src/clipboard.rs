//! Puts a text on the clipboard of the desktop.

use std::io::{self, Write};
use std::process::{Command, Stdio};

const PROGRAMS: [&[&str]; 5] = [
    &["wl-copy"],
    &["xclip", "-selection", "clipboard"],
    &["xsel", "--input", "--clipboard"],
    &["pbcopy"],
    &["clip.exe"],
];

pub fn put(text: &str) -> io::Result<()> {
    // Over SSH the clipboard is on the other side, and only the terminal reaches it
    let is_far = std::env::var_os("SSH_CONNECTION").is_some();
    if !is_far
        && PROGRAMS
            .iter()
            .any(|program| give(program, text).unwrap_or(false))
    {
        return Ok(());
    }

    let mut out = io::stdout();
    write!(out, "\x1b]52;c;{}\x07", base64(text.as_bytes()))?;
    out.flush()
}

fn give(program: &[&str], text: &str) -> io::Result<bool> {
    let mut command = Command::new(program[0]);
    let command = command
        .args(&program[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = command.spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(text.as_bytes())?;
    }

    Ok(child.wait()?.success())
}

fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for three in bytes.chunks(3) {
        let number = three
            .iter()
            .fold(0_u32, |sum, byte| sum << 8 | u32::from(*byte))
            << (8 * (3 - three.len()));
        for at in 0..4 {
            let letter = LETTERS[(number >> (18 - 6 * at) & 63) as usize];
            text.push(if at <= three.len() {
                char::from(letter)
            } else {
                '='
            });
        }
    }

    text
}

#[cfg(test)]
mod tests {
    use super::base64;

    #[test]
    fn a_text_goes_to_the_terminal_in_base64() {
        let told = ["", "f", "fo", "foo", "їжак"].map(|text| base64(text.as_bytes()));

        assert_eq!(told, ["", "Zg==", "Zm8=", "Zm9v", "0ZfQttCw0Lo="]);
    }
}
