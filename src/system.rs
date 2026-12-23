//! What Okto asks the operating system itself: the only code that knows on which one it runs.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "linux")]
pub use linux::*;
#[cfg(target_os = "macos")]
pub use macos::*;

#[cfg(test)]
mod tests {
    use super::{is_running, started};

    #[test]
    fn a_process_that_has_ended_has_no_beginning() {
        assert!(started(std::process::id()).is_some_and(|began| !began.is_empty()));
        assert!(is_running(std::process::id()));

        let mut child = std::process::Command::new("true").spawn().unwrap();
        while started(child.id()).is_some() {
            std::thread::yield_now();
        }
        child.wait().unwrap();
    }
}
