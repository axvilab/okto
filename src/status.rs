//! The line under Claude Code: whose account it is, what is left of it, and how full the talk is. In English, as all
//! that stands around it there.

use std::error::Error;
use std::io::{self, Read};

use jiff::Timestamp;
use jiff::tz::TimeZone;
use ratatui::style::Color;
use ratatui::text::{Line, Span};
use serde::Deserialize;

use crate::account::Account;
use crate::day::limits_row;
use crate::limits::{self, Limit, Limits};
use crate::look::{self, ALARM, CREAM, DUST, HONEY, LINE, MINT, WATER, bold, color};
use crate::memory::Memory;

/// What Claude Code tells: code.claude.com/docs/en/statusline. Anything may be missing.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Told {
    model: Model,
    effort: Option<Effort>,
    context_window: Context,
    rate_limits: Option<Rates>,
    prompt_cache: Option<Cache>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Model {
    display_name: String,
}

#[derive(Deserialize)]
struct Effort {
    level: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Context {
    used_percentage: Option<f64>,
}

/// While it is warm the next message reads the talk from it, for a small part of the price.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Cache {
    warm: bool,
    expires_at: Option<i64>,
}

#[derive(Deserialize)]
struct Rates {
    five_hour: Option<Rate>,
    seven_day: Option<Rate>,
}

#[derive(Deserialize)]
struct Rate {
    used_percentage: f64,
    resets_at: i64,
}

pub const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

/// Under the talks Okto has opened.
pub const WAY_BACK: &str = "Ctrl+Z: back to Okto · Shift+Tab: mode · /effort: thinking · ?: keys";

pub fn line(accounts: &[Account]) -> Result<Line<'static>, Box<dyn Error>> {
    let mut told = String::new();
    io::stdin().read_to_string(&mut told)?;
    let told: Told = serde_json::from_str(&told)?;
    // Claude Code runs this with the folder of its own account
    let folder = std::env::var_os("CLAUDE_CONFIG_DIR");
    let account = accounts.iter().find(|account| match &folder {
        Some(folder) => account.folder.as_os_str() == folder,
        None => account.is_main(),
    });

    let path = limits::path(&Memory::path("personal"));
    let mut known = account.and_then(|account| limits::known(&path).remove(&account.name));
    if let (Some(account), Some(rates)) = (account, &told.rate_limits) {
        let fresh = rates.limits(&TimeZone::system());
        // The day screen has them from here, without asking
        limits::note(&path, &account.name, &fresh)?;
        known = Some(fresh);
    }

    Ok(drawn(
        &told,
        account.map(|account| account.label.as_str()),
        known.as_ref(),
    ))
}

impl Cache {
    /// `47m` left, or `cold`: then the next message reads the whole talk anew.
    fn told(&self, now: Timestamp) -> Option<(String, Color)> {
        const SOON: i64 = 10;

        let left = self.expires_at? - now.as_second();
        if !self.warm || left <= 0 {
            return Some(("cold".to_owned(), WATER));
        }
        let minutes = (left + 59) / 60;

        Some((
            format!("{minutes}m"),
            if minutes <= SOON { HONEY } else { MINT },
        ))
    }
}

impl Rates {
    fn limits(&self, zone: &TimeZone) -> Limits {
        let limit = |rate: &Option<Rate>| {
            let rate = rate.as_ref()?;
            let resets = Timestamp::from_second(rate.resets_at)
                .ok()?
                .to_zoned(zone.clone());
            Some(Limit {
                percent: percent(rate.used_percentage),
                resets: resets.strftime("%b %-d, %-I:%M%P").to_string(),
            })
        };

        Limits {
            at: Timestamp::now(),
            session: limit(&self.five_hour),
            week: limit(&self.seven_day),
        }
    }
}

fn drawn(told: &Told, account: Option<&str>, limits: Option<&Limits>) -> Line<'static> {
    let mut spans = match (account, limits) {
        (Some(account), Some(limits)) => limits_row(account, limits, &WEEKDAYS),
        (Some(account), None) => vec![Span::styled(account.to_owned(), bold(CREAM))],
        (None, _) => Vec::new(),
    };
    if let Some(used) = told.context_window.used_percentage.map(percent) {
        let tone = match used {
            0..60 => MINT,
            60..85 => HONEY,
            _ => ALARM,
        };
        let (full, rest) = look::bar(used.into(), 100, 8);
        spans.extend([
            Span::styled("   context ", color(DUST)),
            Span::styled(full, bold(tone)),
            Span::styled(rest, color(LINE)),
            Span::styled(format!(" {used}%"), bold(tone)),
        ]);
    }
    if let Some((text, tone)) = told
        .prompt_cache
        .as_ref()
        .and_then(|cache| cache.told(Timestamp::now()))
    {
        spans.push(Span::styled("   cache ", color(DUST)));
        spans.push(Span::styled(text, bold(tone)));
    }
    let effort = told
        .effort
        .as_ref()
        .map(|effort| format!(" · {}", effort.level))
        .unwrap_or_default();
    spans.push(Span::styled(
        format!("   {}{effort}", told.model.display_name),
        color(DUST),
    ));

    Line::from(spans)
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "held between 0 and 100"
)]
fn percent(number: f64) -> u8 {
    number.round().clamp(0.0, 100.0) as u8
}

#[cfg(test)]
mod tests {
    use jiff::tz::TimeZone;

    use super::{Cache, Told, drawn};

    #[test]
    fn the_line_tells_the_account_and_what_is_left() {
        let told: Told = serde_json::from_str(
            r#"{"model":{"id":"x","display_name":"Opus"},"effort":{"level":"high"},"context_window":{"used_percentage":33.6},
                "rate_limits":{"five_hour":{"used_percentage":8.2,"resets_at":1797961800},"seven_day":null},"new":1}"#,
        )
        .unwrap();
        let limits = told
            .rate_limits
            .as_ref()
            .unwrap()
            .limits(&TimeZone::get("Europe/Kyiv").unwrap());
        assert_eq!(limits.session.as_ref().unwrap().resets, "Dec 22, 7:50pm");
        assert!(limits.week.is_none());

        let line = drawn(&told, Some("Work"), Some(&limits)).to_string();
        assert!(
            line.starts_with("Work") && line.contains("8%") && line.contains("34%"),
            "{line}"
        );
        assert!(line.ends_with("Opus · high"), "{line}");
    }

    #[test]
    fn the_cache_tells_how_long_it_stays_warm() {
        let now = "2026-12-22T15:00:00Z".parse::<jiff::Timestamp>().unwrap();
        let told = |warm: bool, left: i64| {
            let cache = Cache {
                warm,
                expires_at: Some(now.as_second() + left),
            };
            cache.told(now).unwrap().0
        };

        assert_eq!(told(true, 47 * 60), "47m");
        assert_eq!(told(true, 20), "1m");
        assert_eq!(told(true, -5), "cold", "nobody told Okto that it had ended");
        assert_eq!(told(false, 600), "cold");
        assert!(Cache::default().told(now).is_none());
    }

    #[test]
    fn little_is_enough() {
        let line = drawn(&serde_json::from_str("{}").unwrap(), None, None);

        assert_eq!(line.to_string().trim(), "");
    }
}
