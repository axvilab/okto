//! Okto himself, an octopus, and who lives beside him: a fish for a session at work, a starfish for an agent.
//! Drawn in pixels, two to a letter.

use ratatui::style::{Color, Style};
use ratatui::text::Span;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mood {
    Asleep,
    Working,
    Waiting,
}

pub const HEIGHT: usize = 6;
/// The pixels across, and the empty columns beside them.
const WIDTH: usize = 14;

const HEAD: [&str; 4] = [
    "....PPPPPP....",
    "..PPPPPPPPPP..",
    ".PPLLPPPPPPPP.",
    ".PLLPPPPPPPPP.",
];
const AWAKE: [&str; 4] = [
    "..PPDDPPDDPP..",
    ".PPPDDPPDDPPP.",
    ".PKPPPPPPPPKP.",
    ".PPPPPDDPPPPP.",
];
const LEFT: [&str; 4] = [
    "..PDDPPDDPPP..",
    ".PPDDPPDDPPPP.",
    ".PKPPPPPPPPKP.",
    ".PPPPDDPPPPPP.",
];
const RIGHT: [&str; 4] = [
    "..PPPDDPPDDP..",
    ".PPPPDDPPDDPP.",
    ".PKPPPPPPPPKP.",
    ".PPPPPPDDPPPP.",
];
const CLOSED: [&str; 4] = [
    "..PPPPPPPPPP..",
    ".PPDDDPPDDDPP.",
    ".PKPPPPPPPPKP.",
    ".PPPPPDDPPPPP.",
];
/// Wide awake: someone has to answer.
const AMAZED: [&str; 4] = [
    ".PPDWPPPPDWPP.",
    ".PPDDPPPPDDPP.",
    ".PKPPPDDPPPKP.",
    ".PPPPPDDPPPPP.",
];
const ARMS: [[&str; 4]; 2] = [
    [
        "..PPPPPPPPPP..",
        ".PPPPSPPSPPPP.",
        "PPS.PP..PP.SPP",
        "PP..PP..PP..PP",
    ],
    [
        "..PPPPPPPPPP..",
        ".PPPPSPPSPPPP.",
        ".PP.PP..PP.PP.",
        ".PP..PP..PP.PP",
    ],
];

/// Rows of the same width, to stand left of the heading. `beat` counts the redraws: he blinks and moves.
pub fn rows(mood: Mood, beat: usize) -> [Vec<Span<'static>>; HEIGHT] {
    let is_blinking = beat % 11 == 10;
    let face = match mood {
        Mood::Asleep => CLOSED,
        _ if is_blinking => CLOSED,
        Mood::Waiting => AMAZED,
        Mood::Working => [AWAKE, LEFT, AWAKE, RIGHT][beat / 4 % 4],
    };
    let arms = match mood {
        Mood::Asleep => ARMS[0],
        Mood::Working => ARMS[beat % 2],
        Mood::Waiting => ARMS[beat / 3 % 2],
    };
    let pixels: Vec<&str> = [HEAD, face, arms].concat();

    std::array::from_fn(|row| {
        let (top, bottom) = (pixels[row * 2].as_bytes(), pixels[row * 2 + 1].as_bytes());
        let mut spans = vec![Span::raw(" ")];
        spans.extend((0..WIDTH).map(|at| pair(color(top[at]), color(bottom[at]))));
        spans.push(Span::raw("   "));
        spans
    })
}

/// Two rows of text high.
type Picture = [&'static str; 4];

/// The columns a fish swims in, with an empty one at the end; a starfish sits in the same ones.
pub const SEA: usize = 10;

/// B is the body, T its darker side, L the lighter one.
const FISH: [Picture; 2] = [
    ["T.BB.", ".BBDB", "T.LL.", "....."],
    ["..BB.", "TBBDB", "..LL.", "....."],
];
const STARFISH: [Picture; 2] = [
    ["..B..", "BBLBB", ".B.B.", "....."],
    ["..B..", ".BLB.", "BB.BB", "....."],
];

/// A session at work, in the colour of its project: it swims to the end of its water, turns and swims back.
pub fn fish(body: Color, beat: usize) -> [Vec<Span<'static>>; 2] {
    const SLOW: usize = 3;

    let picture = FISH[beat / 2 % FISH.len()];
    let far = SEA - 1 - picture[0].len();
    let step = beat / SLOW % (2 * far);
    if step < far {
        creature(picture, body, step, false)
    } else {
        creature(picture, body, 2 * far - step, true)
    }
}

/// An agent at work, each in its own colour.
pub fn starfish(which: usize, beat: usize) -> [Vec<Span<'static>>; 2] {
    const COLORS: [Color; 4] = [
        Color::Rgb(255, 140, 120),
        Color::Rgb(255, 208, 100),
        Color::Rgb(255, 140, 200),
        Color::Rgb(120, 230, 200),
    ];

    creature(
        STARFISH[(beat / 4 + which) % STARFISH.len()],
        COLORS[which % COLORS.len()],
        2,
        false,
    )
}

fn creature(picture: Picture, body: Color, at: usize, is_turned: bool) -> [Vec<Span<'static>>; 2] {
    let paint = |pixel: u8| match pixel {
        b'B' => Some(body),
        b'T' => Some(mixed(body, Color::Rgb(20, 22, 40), 35)),
        b'L' => Some(mixed(body, Color::Rgb(255, 255, 255), 45)),
        _ => color(pixel),
    };

    std::array::from_fn(|row| {
        let (top, bottom) = (picture[row * 2].bytes(), picture[row * 2 + 1].bytes());
        let mut pixels: Vec<_> = top
            .zip(bottom)
            .map(|(top, bottom)| pair(paint(top), paint(bottom)))
            .collect();
        if is_turned {
            pixels.reverse();
        }
        let rest = SEA - at - pixels.len();
        let mut spans = vec![Span::raw(" ".repeat(at))];
        spans.append(&mut pixels);
        spans.push(Span::raw(" ".repeat(rest)));
        spans
    })
}

fn mixed(one: Color, other: Color, percent: u16) -> Color {
    let (Color::Rgb(r, g, b), Color::Rgb(to_r, to_g, to_b)) = (one, other) else {
        return one;
    };
    let mix = |one: u8, other: u8| {
        let sum = u16::from(one) * (100 - percent) + u16::from(other) * percent;
        u8::try_from(sum / 100).unwrap_or(u8::MAX)
    };

    Color::Rgb(mix(r, to_r), mix(g, to_g), mix(b, to_b))
}

/// One letter holds the pixel above and the pixel below.
fn pair(top: Option<Color>, bottom: Option<Color>) -> Span<'static> {
    match (top, bottom) {
        (Some(top), Some(bottom)) => Span::styled("▀", Style::new().fg(top).bg(bottom)),
        (Some(top), None) => Span::styled("▀", Style::new().fg(top)),
        (None, Some(bottom)) => Span::styled("▄", Style::new().fg(bottom)),
        (None, None) => Span::raw(" "),
    }
}

fn color(pixel: u8) -> Option<Color> {
    Some(match pixel {
        b'P' => crate::look::SKIN,
        b'S' => Color::Rgb(132, 116, 204),
        b'L' => Color::Rgb(200, 188, 255),
        b'D' => Color::Rgb(30, 26, 48),
        b'W' => Color::Rgb(255, 255, 255),
        b'K' => Color::Rgb(245, 154, 184),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use ratatui::style::Color;

    use super::{Mood, SEA, WIDTH, fish, rows, starfish};

    #[test]
    fn every_picture_is_whole() {
        for mood in [Mood::Asleep, Mood::Working, Mood::Waiting] {
            for row in (0..44).flat_map(|beat| rows(mood, beat)) {
                assert_eq!(
                    row.iter().map(|span| span.width()).sum::<usize>(),
                    WIDTH + 4
                );
            }
        }
    }

    #[test]
    fn who_lives_in_the_sea_keeps_to_its_columns() {
        for beat in 0..60 {
            let both = [fish(Color::Rgb(90, 200, 250), beat), starfish(beat, beat)].concat();
            for row in both {
                assert_eq!(row.iter().map(|span| span.width()).sum::<usize>(), SEA);
            }
        }
        assert_ne!(fish(Color::White, 0), fish(Color::White, 3), "it swims");
    }
}
