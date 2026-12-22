//! Time as people say it, the way Carbon does.

use jiff::{Timestamp, Zoned};

use crate::language::Texts;

const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

/// `just now`, `5 minutes ago`, `1 day ago`, `3 weeks ago`.
pub fn human(at: Timestamp, now: Timestamp, texts: &Texts) -> String {
    let passed = now.duration_since(at).as_secs();
    let units = [MINUTE, HOUR, DAY, 7 * DAY, 30 * DAY, 365 * DAY];

    match units.iter().rposition(|unit| passed >= *unit) {
        Some(unit) => texts.ago(passed / units[unit], unit),
        None => texts.just_now.to_owned(),
    }
}

/// `21.12.2026 17:42`, where the user is.
pub fn exact(at: Timestamp, now: &Zoned) -> String {
    let at = at.to_zoned(now.time_zone().clone());

    at.strftime("%d.%m.%Y %H:%M").to_string()
}

#[cfg(test)]
mod tests {
    use super::{exact, human};
    use crate::language::Texts;

    #[test]
    fn time_is_told_as_people_say_it() {
        let now = "2026-12-22T12:50:00Z".parse().unwrap();
        let said = |at: &str, language| human(at.parse().unwrap(), now, Texts::of(Some(language)));

        assert_eq!(said("2026-12-22T12:49:30Z", "uk"), "щойно");
        assert_eq!(said("2026-12-22T12:45:00Z", "uk"), "5 хвилин тому");
        assert_eq!(said("2026-12-22T09:45:00Z", "uk"), "3 години тому");
        assert_eq!(said("2026-12-21T12:31:00Z", "uk"), "1 день тому");
        assert_eq!(said("2026-12-01T12:47:00Z", "uk"), "3 тижні тому");
        assert_eq!(said("2026-11-01T12:47:00Z", "uk"), "1 місяць тому");
        assert_eq!(said("2024-12-01T12:47:00Z", "en"), "2 years ago");
        assert_eq!(
            said("2026-12-22T12:55:00Z", "en"),
            "just now",
            "a clock that runs ahead"
        );
    }

    #[test]
    fn the_exact_time_is_the_users() {
        let now: jiff::Zoned = "2026-12-22T14:50[Europe/Kyiv]".parse().unwrap();

        assert_eq!(
            exact("2026-12-21T15:42:00Z".parse().unwrap(), &now),
            "21.12.2026 17:42"
        );
    }
}
