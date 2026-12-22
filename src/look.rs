//! How Okto looks: his colours, and rows that fill the width they are given.

use std::ops::Range;

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;

use crate::memory::Piece;

pub const SKIN: Color = Color::Rgb(180, 160, 255);
pub const MINT: Color = Color::Rgb(104, 232, 164);
pub const HONEY: Color = Color::Rgb(255, 198, 88);
pub const WATER: Color = Color::Rgb(98, 208, 255);
/// A button stands out on a picked row and on an empty screen alike.
const BUTTON: Color = Color::Rgb(104, 92, 168);
pub const ALARM: Color = Color::Rgb(255, 108, 122);
pub const CREAM: Color = Color::Rgb(246, 244, 255);
pub const DUST: Color = Color::Rgb(154, 150, 182);
pub const LINE: Color = Color::Rgb(80, 74, 114);
const PICKED: Color = Color::Rgb(64, 55, 106);

/// Calm tones, one for each project: the same project keeps its own everywhere.
const PROJECTS: [Color; 7] = [
    Color::Rgb(255, 150, 120),
    Color::Rgb(110, 200, 255),
    Color::Rgb(200, 160, 255),
    Color::Rgb(90, 230, 195),
    Color::Rgb(255, 208, 100),
    Color::Rgb(255, 140, 200),
    Color::Rgb(180, 232, 104),
];

pub fn project(name: &str) -> Color {
    let sum = name.bytes().fold(7_usize, |sum, byte| {
        sum.wrapping_mul(31).wrapping_add(byte.into())
    });

    PROJECTS[sum % PROJECTS.len()]
}

pub fn color(color: Color) -> Style {
    Style::new().fg(color)
}

pub fn bold(color: Color) -> Style {
    Style::new().fg(color).add_modifier(Modifier::BOLD)
}

/// A card with round corners: its name in the upper edge, `aside` at the other end of it.
pub fn card(
    name: &str,
    tone: Color,
    aside: &str,
    rows: Vec<Line<'static>>,
    width: usize,
) -> Vec<Line<'static>> {
    let name = if name.is_empty() {
        String::new()
    } else {
        format!(" {name} ")
    };
    let aside = if aside.is_empty() {
        String::new()
    } else {
        format!(" {aside} ")
    };
    let edge = color(LINE);
    let rule = "─".repeat(width.saturating_sub(4 + wide(&name) + wide(&aside)));

    let mut card = vec![Line::from(vec![
        Span::styled("╭─", edge),
        Span::styled(name, bold(tone)),
        Span::styled(rule, edge),
        Span::styled(aside, bold(tone)),
        Span::styled("─╮", edge),
    ])];
    card.extend(rows.into_iter().map(|row| {
        let rest = inside(width).saturating_sub(row.width());
        let style = row.style;
        let mut spans = vec![Span::styled("│", edge), Span::styled(" ", style)];
        // What a span says of itself, such as a button, stands over the row
        spans.extend(
            row.spans
                .into_iter()
                .map(|span| Span::styled(span.content, style.patch(span.style))),
        );
        spans.extend([
            Span::styled(" ".repeat(rest + 1), style),
            Span::styled("│", edge),
        ]);
        Line::from(spans)
    }));
    card.push(Line::from(Span::styled(
        format!("╰{}╯", "─".repeat(width.saturating_sub(2))),
        edge,
    )));

    card
}

/// The width left for the rows of a card.
pub fn inside(width: usize) -> usize {
    width.saturating_sub(4)
}

/// `left` at the start, `right` at the very end; the last span of `left` gives way when they don't fit.
pub fn spread(
    mut left: Vec<Span<'static>>,
    mut right: Span<'static>,
    width: usize,
    is_picked: bool,
) -> Line<'static> {
    let room = width.saturating_sub(right.width() + 2);
    let before: usize = left.iter().rev().skip(1).map(Span::width).sum();
    if let Some(last) = left.last_mut() {
        last.content = fit(&last.content, room.saturating_sub(before)).into();
    }
    let used: usize = left.iter().map(Span::width).sum();
    // On a narrow screen even that is not enough
    right.content = fit(&right.content, width.saturating_sub(used)).into();
    let gap = width.saturating_sub(used + right.width());
    left.extend([Span::raw(" ".repeat(gap)), right]);

    picked(Line::from(left), is_picked)
}

/// `left` at the start and `right` at the end; `right` is dropped when both don't fit.
pub fn between(
    mut left: Vec<Span<'static>>,
    right: Vec<Span<'static>>,
    width: usize,
) -> Line<'static> {
    let used: usize = left.iter().map(Span::width).sum();
    let needed: usize = right.iter().map(Span::width).sum();
    if needed > 0 && used + needed + 2 <= width {
        left.push(Span::raw(" ".repeat(width - used - needed)));
        left.extend(right);
    }

    Line::from(left)
}

/// The line one types in: ` + okto▏`, or what may be typed while it is empty.
pub fn asking(mark: &str, words: &str, hint: &'static str) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("  {mark} "), bold(SKIN)),
        Span::styled(words.to_owned(), bold(CREAM)),
        Span::styled("▏", color(SKIN)),
        Span::styled(if words.is_empty() { hint } else { "" }, color(DUST)),
    ])
}

pub fn picked(line: Line<'static>, is_picked: bool) -> Line<'static> {
    if is_picked {
        line.style(Style::new().bg(PICKED))
    } else {
        line
    }
}

pub fn is_button(background: Color) -> bool {
    [BUTTON, SKIN].contains(&background)
}

/// ` Go in   Stop `: words to press, the chosen one bright.
pub fn buttons(names: &[String], chosen: Option<usize>) -> Vec<Span<'static>> {
    let one = |(at, name): (usize, &String)| {
        let style = if chosen == Some(at) {
            Style::new()
                .fg(Color::Rgb(24, 20, 44))
                .bg(SKIN)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(CREAM).bg(BUTTON)
        };
        [Span::styled(format!(" {name} "), style), Span::raw("  ")]
    };

    names.iter().enumerate().flat_map(one).collect()
}

/// Which buttons stand together in a row, when they don't all fit in one.
pub fn button_rows(names: &[String], width: usize) -> Vec<Range<usize>> {
    let mut rows = Vec::new();
    let (mut from, mut used) = (0, 0);
    for (at, name) in names.iter().enumerate() {
        let one = wide(name) + 4;
        // The gap after the last one needs no room
        if used > 0 && used + one - 2 > width {
            rows.push(from..at);
            (from, used) = (at, 0);
        }
        used += one;
    }
    if from < names.len() {
        rows.push(from..names.len());
    }

    rows
}

/// ` Enter  open   S  settings`: the key stands out, what it does is quiet.
pub fn keys(keys: &[&str]) -> Line<'static> {
    let mut spans = vec![Span::raw(" ")];
    for key in keys {
        let (name, does) = key.split_once(' ').unwrap_or((key, ""));
        spans.push(Span::styled(
            format!(" {name} "),
            Style::new().fg(CREAM).bg(LINE),
        ));
        spans.push(Span::styled(format!(" {does}   "), color(DUST)));
    }

    Line::from(spans)
}

/// `━━━` full and `━━` left, never empty for something that is there.
pub fn bar(part: usize, of: usize, length: usize) -> (String, String) {
    let of = of.max(1);
    let full = ((part * length + of / 2) / of).clamp(usize::from(part > 0), length);

    ("━".repeat(full), "━".repeat(length - full))
}

/// Bars two rows high, one for each part, `of` being the full height. An empty one is a low quiet line.
pub fn bars(parts: &[u64], of: u64, tone: Color) -> [Vec<Span<'static>>; 2] {
    const STEPS: [char; 9] = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

    let steps = |part: u64| {
        usize::try_from((part * 16).div_ceil(of.max(1)))
            .unwrap_or(16)
            .min(16)
    };
    let upper = parts.iter().map(|part| {
        Span::styled(
            STEPS[steps(*part).saturating_sub(8)].to_string(),
            color(tone),
        )
    });
    let lower = parts.iter().map(|part| match steps(*part) {
        0 => Span::styled("▁", color(LINE)),
        steps => Span::styled(STEPS[steps.min(8)].to_string(), color(tone)),
    });

    [upper.collect(), lower.collect()]
}

pub fn wide(text: &str) -> usize {
    Span::raw(text).width()
}

/// Cuts to the columns there are: Chinese and Japanese letters take two each.
pub fn fit(text: &str, width: usize) -> String {
    if wide(text) <= width {
        return text.to_owned();
    }
    let mut cut = String::new();
    let mut used = 1;
    for letter in text.chars() {
        used += letter.width().unwrap_or(0);
        if used > width {
            break;
        }
        cut.push(letter);
    }
    if width > 0 {
        cut.push('…');
    }

    cut
}

/// The same, with spaces up to the width.
pub fn column(text: &str, width: usize) -> String {
    let text = fit(text, width);
    let rest = width - wide(&text);

    text + &" ".repeat(rest)
}

/// A line without the marks of Markdown, which only a page would show as they are meant.
pub fn plain(line: &str) -> String {
    line.trim_start_matches('#')
        .replace("**", "")
        .replace('`', "")
        .replace('\t', "    ")
}

/// The colour of how much is spent: calm, soon, nearly all.
pub fn tone(percent: u8) -> Color {
    match percent {
        0..60 => MINT,
        60..85 => HONEY,
        _ => ALARM,
    }
}

/// Stands before a row: the picked one is marked.
pub fn mark(is_picked: bool) -> Span<'static> {
    Span::styled(if is_picked { "▌ " } else { "  " }, color(SKIN))
}

/// The words that were looked for stand out.
pub fn found(row: Vec<Piece>) -> impl Iterator<Item = Span<'static>> {
    row.into_iter().map(|piece| {
        let style = if piece.is_found {
            bold(HONEY)
        } else {
            color(CREAM)
        };
        Span::styled(piece.text, style)
    })
}

/// Breaks a text into rows no wider than `width`, at spaces.
pub fn wrap_text(text: &str, width: usize) -> Vec<String> {
    let text = [Piece {
        text: text.to_owned(),
        is_found: false,
    }];

    wrap(&text, width)
        .into_iter()
        .map(|row| row.into_iter().map(|piece| piece.text).collect())
        .collect()
}

/// The same for a text in which some words were found.
pub fn wrap(pieces: &[Piece], width: usize) -> Vec<Vec<Piece>> {
    let mut rows: Vec<Vec<Piece>> = vec![Vec::new()];
    let mut used = 0;
    let words = pieces.iter().flat_map(|piece| {
        let words = piece.text.split_inclusive(' ');
        words.map(|word| Piece {
            text: word.to_owned(),
            is_found: piece.is_found,
        })
    });

    for word in words {
        if used > 0 && used + wide(word.text.trim_end()) > width {
            // The space at the break belongs to neither row
            if let Some(last) = rows.last_mut().and_then(|row| row.last_mut()) {
                last.text.truncate(last.text.trim_end().len());
            }
            rows.push(Vec::new());
            used = 0;
        }
        used += wide(&word.text);
        if let Some(row) = rows.last_mut() {
            row.push(word);
        }
    }

    rows
}

#[cfg(test)]
mod tests {
    use ratatui::text::Span;

    use ratatui::text::Line;

    use super::{SKIN, bar, card, column, fit, inside, spread, wide, wrap_text};

    #[test]
    fn a_row_fills_exactly_its_width() {
        for text in [
            "short",
            "a very long title that does not fit in here",
            "日本語のとても長いタイトルです",
        ] {
            let line = spread(
                vec![Span::raw("ab "), Span::raw(text)],
                Span::raw("5 min"),
                30,
                false,
            );
            assert!(
                (29..=30).contains(&line.width()),
                "{text}: {}",
                line.width()
            );
        }
    }

    #[test]
    fn wide_letters_are_counted_twice() {
        assert_eq!(fit("日本語", 6), "日本語");
        assert_eq!(fit("日本語", 5), "日本…");
        assert_eq!(wide(&column("日本語", 5)), 5);
    }

    #[test]
    fn a_little_work_still_shows() {
        assert_eq!(bar(1, 100, 4), ("━".to_owned(), "━━━".to_owned()));
        assert_eq!(
            bar(91, 100, 8).0.chars().count(),
            7,
            "full is only for all of it"
        );
        assert_eq!(bar(100, 100, 4), ("━━━━".to_owned(), String::new()));
    }

    #[test]
    fn bars_grow_from_the_lower_row() {
        let told = |parts: &[u64]| {
            super::bars(parts, 60, SKIN).map(|row| {
                row.iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
        };

        assert_eq!(told(&[0, 1, 30, 60]), ["   █", "▁▁██"]);
    }

    #[test]
    fn a_card_is_straight() {
        let rows = vec![
            Line::raw("short"),
            Line::raw("日本語"),
            Line::raw("x".repeat(inside(40))),
        ];
        for row in card("NAME", SKIN, "3", rows, 40) {
            assert_eq!(row.width(), 40, "{row}");
        }
    }

    #[test]
    fn a_wrapped_row_is_never_wider() {
        for width in 5..30 {
            for row in wrap_text("one two three four five six seven eight", width) {
                assert!(wide(&row) <= width, "{width}: `{row}`");
            }
        }
    }

    #[test]
    fn buttons_that_do_not_fit_go_to_the_next_row() {
        let names = ["Go in", "Look in", "Write"].map(str::to_owned);

        assert_eq!(super::button_rows(&names, 80), Vec::from_iter(Some(0..3)));
        assert_eq!(
            super::button_rows(&names, 18),
            [0..2, 2..3],
            "exactly as wide as two of them"
        );
        assert_eq!(super::button_rows(&names, 3), [0..1, 1..2, 2..3]);
        assert!(super::button_rows(&[], 80).is_empty());
    }
}
