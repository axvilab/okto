//! The day screen: what waits for the user, what works, what is done, and what there was before.

use std::collections::HashMap;
use std::error::Error;
use std::time::Duration;

use ratatui::text::{Line, Span};

use crate::account::Account;
use crate::alive::{self, Alive};
use crate::emblem::{self, Mood};
use crate::language::Texts;
use crate::limits::Limits;
use crate::look::{self, ALARM, CREAM, DUST, HONEY, LINE, MINT, SKIN, WATER, bold, color};
use crate::memory::Memory;
use crate::session::{self, Session, State, Transcripts};
use crate::spending::{Spending, Worked};
use crate::time;
use crate::work::Changes;

const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const WEEK: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// How many closed sessions are shown.
const EARLIER: usize = 6;

pub struct Day {
    /// In the order of the screen, so that the arrows walk them as they stand.
    pub sessions: Vec<Session>,
    /// Empty until it is counted: the first time takes seconds.
    pub worked: Vec<Worked>,
    /// Minutes in each hour of today.
    hours: [u64; 24],
    /// What was done last in a project, by its name.
    last: HashMap<String, String>,
    /// More than one, so each session says whose it is.
    has_accounts: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    /// Cut off by a restart.
    Cut,
    Waiting,
    Working,
    /// Open, with nothing going on.
    Open,
    Earlier,
}

fn part(session: &Session) -> Part {
    if session.is_cut {
        Part::Cut
    } else if session.is_waiting() {
        Part::Waiting
    } else if session.state == State::Working {
        Part::Working
    } else if session.state == State::Closed {
        Part::Earlier
    } else {
        Part::Open
    }
}

/// The mark of the picked talk and the air after it.
pub const BEFORE_BUTTONS: usize = 4;

/// What stays between two readings of the day, so that only what changed is read again.
#[derive(Default)]
pub struct Known {
    transcripts: Transcripts,
    changes: Changes,
}

impl Day {
    pub fn read(accounts: &[Account], known: &mut Known) -> Result<Self, Box<dyn Error>> {
        let mut sessions = Vec::new();
        for account in accounts {
            sessions.extend(session::recent(account, WEEK, &mut known.transcripts)?);
        }
        sessions.sort_by_key(|session| std::cmp::Reverse(session.changed));
        let folders = sessions
            .iter()
            .filter(|session| session.changed.elapsed().unwrap_or_default() < DAY)
            .map(|session| session.cwd.clone())
            .collect();
        let mut last = HashMap::new();
        for session in &sessions {
            // The latest of a project comes first
            if let Some(title) = &session.title {
                last.entry(session.project())
                    .or_insert_with(|| title.clone());
            }
        }
        // A change that was kept says more than what the talk is called
        last.extend(known.changes.last(folders).clone());

        // A day without this is still a day
        let cut = Alive::note(&alive::path(), &sessions).unwrap_or_default();
        for session in &mut sessions {
            session.is_cut = cut
                .iter()
                .any(|known| known.id == session.id && known.account == session.account.name);
        }
        sessions.sort_by_key(|session| (part(session), std::cmp::Reverse(session.changed)));
        let earlier = sessions.partition_point(|session| part(session) < Part::Earlier);
        sessions.truncate(earlier + EARLIER);

        Ok(Self {
            sessions,
            worked: Vec::new(),
            hours: [0; 24],
            last,
            has_accounts: accounts.len() > 1,
        })
    }

    /// With the time spent on each project today.
    pub fn read_whole(accounts: &[Account], known: &mut Known) -> Result<Self, Box<dyn Error>> {
        let mut day = Self::read(accounts, known)?;
        let mut spending = Spending::open(&Memory::path("spending"))?;
        spending.learn(accounts)?;
        let now = jiff::Zoned::now();
        day.worked = spending.time_of(now.date(), now.time_zone())?;
        day.hours = spending.hours_of(now.date(), now.time_zone())?;

        Ok(day)
    }

    pub fn is_cut(&self) -> bool {
        self.count(Part::Cut) > 0
    }

    pub fn is_working(&self) -> bool {
        self.count(Part::Working) > 0
    }

    fn mood(&self) -> Mood {
        match self.sessions.first().map(part) {
            Some(Part::Cut | Part::Waiting) => Mood::Waiting,
            Some(Part::Working) => Mood::Working,
            _ => Mood::Asleep,
        }
    }

    /// Okto, what he says, and a card with the accounts.
    pub fn heading(
        &self,
        beat: usize,
        limits: &[(Account, Limits)],
        newer: Option<&str>,
        texts: &Texts,
        width: usize,
    ) -> Vec<Line<'static>> {
        let now = jiff::Zoned::now().strftime("%d.%m · %H:%M").to_string();
        let waiting = self.count(Part::Waiting);
        let (says, tone) = if self.is_cut() {
            (format!("{} · {}", texts.cut, self.count(Part::Cut)), ALARM)
        } else if waiting > 0 {
            (format!("{} · {waiting}", texts.waiting), HONEY)
        } else if self.is_working() {
            (
                format!("{} · {}", texts.working, self.count(Part::Working)),
                WATER,
            )
        } else {
            (texts.nothing_waits.to_owned(), DUST)
        };
        let mut rows = emblem::rows(self.mood(), beat / BLINK);
        rows[2].push(Span::styled("Okto", bold(CREAM)));
        if let Some(newer) = newer {
            rows[2].push(Span::styled(
                format!("   ↑ {newer} · okto update"),
                color(DUST),
            ));
        }
        rows[3].push(Span::styled(says, color(tone)));

        let accounts: Vec<_> = limits
            .iter()
            .map(|(account, limits)| {
                Line::from(limits_row(&account.label, limits, &texts.weekdays))
            })
            .collect();
        let card = if accounts.is_empty() {
            vec![Line::styled(now, color(DUST))]
        } else {
            let inner = accounts.iter().map(Line::width).max().unwrap_or(0);
            look::card("", SKIN, &now, accounts, inner + 4)
        };

        // The hours of the day stand between, where there is room for them
        let beside = card.iter().map(Line::width).max().unwrap_or(0);
        let own = rows
            .iter()
            .map(|row| row.iter().map(Span::width).sum())
            .max()
            .unwrap_or(0);
        let start = own.max(HOURS_FROM);
        if !self.worked.is_empty() && start + self.hours.len() + beside + 4 <= width {
            let [upper, lower] = look::bars(&self.hours, 60, MINT);
            let names = Span::styled("0     6     12    18    ", color(DUST));
            for (row, bars) in rows[2..5].iter_mut().zip([upper, lower, vec![names]]) {
                let used: usize = row.iter().map(Span::width).sum();
                row.push(Span::raw(" ".repeat(start - used)));
                row.extend(bars);
            }
        }

        rows.into_iter()
            .enumerate()
            .map(|(at, row)| {
                look::between(
                    row,
                    card.get(at)
                        .map(|line| line.spans.clone())
                        .unwrap_or_default(),
                    width,
                )
            })
            .collect()
    }

    /// The cards, and whose each of their lines is. `picked` is the session the arrows stand on.
    pub fn sessions(
        &self,
        (picked, names, chosen): (Option<usize>, &[String], usize),
        beat: usize,
        texts: &Texts,
        width: usize,
    ) -> (Vec<Line<'static>>, Vec<Option<usize>>) {
        let mut cards = Vec::new();
        let mut whose = Vec::new();
        let parts = [
            (Part::Cut, texts.cut, ALARM),
            (Part::Waiting, texts.waiting, HONEY),
            (Part::Working, texts.working, WATER),
            (Part::Open, texts.open_ones, MINT),
            (Part::Earlier, texts.earlier, SKIN),
        ];

        for (wanted, name, tone) in parts {
            let mut lines = Vec::new();
            // The upper edge of the card is nobody's
            let mut owners = vec![None];
            for (at, session) in self
                .sessions
                .iter()
                .enumerate()
                .filter(|(_, session)| part(session) == wanted)
            {
                // Each session swims at its own moment
                let marks = (picked == Some(at), self.has_accounts, beat + at * 5);
                row(&mut lines, session, marks, texts, look::inside(width));
                // What can be done with the picked one stands right under it
                if picked == Some(at) && !names.is_empty() {
                    let mark = Span::styled("▌ ", color(SKIN));
                    let inside = look::inside(width);
                    // Air above and under, so that they don't drown among the rows
                    let air = look::spread(vec![mark.clone()], Span::raw(""), inside, true);
                    lines.push(air.clone());
                    for some in look::button_rows(names, inside.saturating_sub(BEFORE_BUTTONS)) {
                        let mut line = vec![mark.clone(), Span::raw("  ")];
                        line.extend(look::buttons(
                            &names[some.clone()],
                            chosen.checked_sub(some.start),
                        ));
                        lines
                            .extend([look::spread(line, Span::raw(""), inside, true), air.clone()]);
                    }
                }
                owners.resize(lines.len() + 1, Some(at));
            }
            if lines.is_empty() {
                continue;
            }
            let count = self.count(wanted).to_string();
            owners.push(None);
            whose.append(&mut owners);
            cards.extend(look::card(
                name,
                tone,
                if wanted == Part::Earlier { "" } else { &count },
                lines,
                width,
            ));
        }

        (cards, whose)
    }

    /// Each project with its share of the day and what was done there last.
    ///
    /// The card, and which of the projects each of its lines is.
    pub fn day_card(
        &self,
        picked: Option<usize>,
        texts: &Texts,
        width: usize,
    ) -> (Vec<Line<'static>>, Vec<Option<usize>>) {
        let Some(most) = self.worked.first() else {
            return Default::default();
        };
        let width_inside = look::inside(width);
        let minutes = |time: Duration| usize::try_from(time.as_secs() / 60).unwrap_or(usize::MAX);
        let mut lines = Vec::new();

        let mut whose = vec![None];
        for (at, worked) in self.worked.iter().enumerate() {
            let is_picked = picked == Some(at);
            let (full, rest) = look::bar(minutes(worked.time), minutes(most.time), 8);
            let left = vec![
                Span::styled(
                    look::column(&worked.project, width_inside.saturating_sub(24)),
                    bold(look::project(&worked.project)),
                ),
                Span::styled(full, color(MINT)),
                Span::styled(rest, color(LINE)),
            ];
            let time = Span::styled(texts.time(worked.time), bold(CREAM));
            lines.push(look::spread(left, time, width_inside, is_picked));
            if let Some(last) = self.last.get(&worked.project) {
                let last = look::fit(last, width_inside.saturating_sub(2));
                let last = vec![Span::styled(format!("  {last}"), color(DUST))];
                lines.push(look::spread(last, Span::raw(""), width_inside, is_picked));
            }
            whose.resize(lines.len() + 1, Some(at));
        }
        let whole = self.worked.iter().map(|worked| worked.time).sum();

        let card = look::card(
            &texts.periods[0].to_uppercase(),
            MINT,
            &texts.time(whole),
            lines,
            width,
        );

        (card, whose)
    }

    fn count(&self, wanted: Part) -> usize {
        self.sessions
            .iter()
            .filter(|session| part(session) == wanted)
            .count()
    }
}

/// The column the hours of the day begin at.
const HOURS_FROM: usize = 46;

/// Okto himself moves slower than what turns beside a working session.
const BLINK: usize = 3;

/// Agents of one session shown by name; the others are counted.
const HELPERS: usize = 3;

fn row(
    lines: &mut Vec<Line<'static>>,
    session: &Session,
    (is_picked, has_accounts, beat): (bool, bool, usize),
    texts: &Texts,
    width: usize,
) {
    let project = session.project();
    let mark = if is_picked { "▌ " } else { "  " };
    let name = session
        .title
        .clone()
        .unwrap_or_else(|| texts.untitled.to_owned());
    let mut left = vec![Span::styled(mark, color(SKIN))];
    let [fish_top, fish_bottom] = emblem::fish(look::project(&project), beat);
    let is_working = session.state == State::Working;
    if is_working {
        left.extend(fish_top);
    }
    left.extend([
        Span::styled(look::column(&project, 16), bold(look::project(&project))),
        Span::styled(name, if is_picked { bold(CREAM) } else { color(CREAM) }),
    ]);
    let whose = if has_accounts && !session.account.is_main() {
        format!("{} · ", session.account.label)
    } else {
        String::new()
    };
    let place = if session.state != State::Closed && !session.is_background {
        format!("{} · ", texts.in_a_window)
    } else {
        String::new()
    };
    let when = Span::styled(
        format!("{whose}{place}{}", changed(session, texts)),
        color(DUST),
    );
    lines.push(look::spread(left, when, width, is_picked));

    if session.is_waiting()
        && let Some(question) = &session.said.question
    {
        let left = vec![
            Span::styled(mark, color(SKIN)),
            Span::styled("╰ ", color(LINE)),
            Span::styled(question.clone(), color(HONEY)),
        ];
        lines.push(look::spread(left, Span::raw(""), width, is_picked));
    }

    if is_working {
        let mut under = |creature: Vec<Span<'static>>, doing: &str, tone| {
            let mut left = vec![Span::styled(mark, color(SKIN))];
            left.extend(creature);
            left.push(Span::styled(doing.to_owned(), color(tone)));
            lines.push(look::spread(left, Span::raw(""), width, is_picked));
        };
        under(
            fish_bottom,
            session.said.step.as_deref().unwrap_or_default(),
            DUST,
        );
        for (which, helper) in session.helpers.iter().take(HELPERS).enumerate() {
            let [top, bottom] = emblem::starfish(which, beat);
            under(top, &helper.asked, CREAM);
            under(bottom, helper.step.as_deref().unwrap_or_default(), DUST);
        }
        if let Some(more) = session
            .helpers
            .len()
            .checked_sub(HELPERS)
            .filter(|more| *more > 0)
        {
            lines.push(look::spread(
                vec![Span::styled(
                    format!("  {}+{more}", " ".repeat(emblem::SEA)),
                    color(DUST),
                )],
                Span::raw(""),
                width,
                is_picked,
            ));
        }
    }
}

fn changed(session: &Session, texts: &Texts) -> String {
    let at = jiff::Timestamp::try_from(session.changed).unwrap_or_default();

    time::human(at, jiff::Timestamp::now(), texts)
}

/// `main   5h ━━━━━━━━   2% → 19:50   7d ━━━━━━━━   8% → Tue 18:00`, every column in its place.
pub fn limits_row(name: &str, limits: &Limits, weekdays: &[&str; 7]) -> Vec<Span<'static>> {
    let today = jiff::Zoned::now().date();
    let mut spans = vec![Span::styled(look::column(name, 10), bold(CREAM))];
    let session = limits
        .session
        .as_ref()
        .map(|limit| (limit, limit.resets_at(today), 5));
    let week = limits
        .week
        .as_ref()
        .map(|limit| (limit, limit.resets_on(today, weekdays), 9));
    for (label, limit) in [("5h", session), ("7d", week)] {
        let Some((limit, resets, columns)) = limit else {
            continue;
        };
        let tone = match limit.percent {
            0..60 => MINT,
            60..85 => HONEY,
            _ => ALARM,
        };
        let (full, rest) = look::bar(limit.percent.into(), 100, 8);
        spans.extend([
            Span::styled(format!("  {label} "), color(DUST)),
            Span::styled(full, bold(tone)),
            Span::styled(rest, color(LINE)),
            Span::styled(format!("{:>4}%", limit.percent), bold(tone)),
            Span::styled(
                format!(" → {}", look::column(&resets, columns)),
                color(DUST),
            ),
        ]);
    }

    spans
}
