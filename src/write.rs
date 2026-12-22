//! Writes to a talk that no window holds: enters it unseen, types the words, sees that they came, and leaves it.

use std::error::Error;
use std::io::{Read, Write};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use portable_pty::{PtySize, native_pty_system};

use crate::claude;
use crate::session::{self, Session, State, can_enter};

const SIZE: PtySize = PtySize {
    rows: 30,
    cols: 100,
    pixel_width: 0,
    pixel_height: 0,
};
/// What Claude Code draws where one types.
const PROMPT: &str = "❯";

/// Whether the words came. Nothing is typed when Claude waits for a permission: Enter would give it.
pub fn send(session: &Session, text: &str) -> Result<bool, Box<dyn Error>> {
    // It may have changed since the screen was drawn
    let Some(now) = session::one(&session.account, &session.id)? else {
        return Ok(false);
    };
    if !can_enter(&now) || now.state == State::Asking {
        return Ok(false);
    }
    let before = session::length(&session.account, &session.id)?;
    if !claude::is_kept(session) {
        claude::resume_with(session, text)?;
        return came(session, text, before);
    }

    let pty = native_pty_system().openpty(SIZE)?;
    let mut child = pty
        .slave
        .spawn_command(claude::attaching(&session.account, claude::short(session))?)?;
    let mut keys = pty.master.take_writer()?;
    let screen = read_beside(pty.master.try_clone_reader()?);
    let is_ready = wait_for(&screen, PROMPT, Duration::from_secs(15));
    let mut is_there = false;
    if is_ready {
        // As pasted, so that a new line in it doesn't send the half of it
        let text = text.replace('\u{1b}', "");
        keys.write_all(format!("\u{1b}[200~{text}\u{1b}[201~").as_bytes())?;
        keys.flush()?;
        thread::sleep(Duration::from_millis(300));
        keys.write_all(b"\r")?;
        keys.flush()?;
        is_there = came(session, &text, before)?;
        // Ctrl+Z leaves it to go on by itself
        keys.write_all(&[0x1a])?;
        keys.flush()?;
        thread::sleep(Duration::from_millis(300));
    }
    // Only the window onto the talk ends here, and it may have ended already
    let _ = child.kill();
    child.wait()?;

    Ok(is_there)
}

fn came(session: &Session, text: &str, before: u64) -> Result<bool, Box<dyn Error>> {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(8) {
        if session::was_told(&session.account, &session.id, before, text)? {
            return Ok(true);
        }
        thread::sleep(Duration::from_millis(200));
    }

    Ok(false)
}

fn read_beside(mut from: Box<dyn Read + Send>) -> Receiver<Vec<u8>> {
    let (sender, screen) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = [0; 8192];
        while let Ok(count @ 1..) = from.read(&mut bytes) {
            // Read on even when nobody looks any more: a full terminal would stop the talk's window
            let _ = sender.send(bytes[..count].to_vec());
        }
    });

    screen
}

fn wait_for(screen: &Receiver<Vec<u8>>, sign: &str, time: Duration) -> bool {
    let started = Instant::now();
    let mut seen = Vec::new();
    while let Some(left) = time.checked_sub(started.elapsed()) {
        let Ok(more) = screen.recv_timeout(left) else {
            return false;
        };
        seen.extend(more);
        if seen.windows(sign.len()).any(|part| part == sign.as_bytes()) {
            return true;
        }
    }

    false
}
