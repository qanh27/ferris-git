//! Design tokens for the Midnight Transit theme. The only place in the app
//! that holds colour values; views read everything from [`Theme`].

use gpui_kit::{App, Global, Pixels, Rgba, px, rgb, rgba};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Appearance {
    Midnight,
    Porcelain,
}

/// One branch-line ink, with a variant for each job: line, pill fill, pill text.
#[derive(Debug, Clone, Copy)]
pub struct Ink {
    /// Graph lines and sidebar legend swatches.
    pub line: Rgba,
    /// Filled ref pill background.
    pub pill: Rgba,
    /// Text drawn on the pill.
    pub pill_text: Rgba,
}

/// File-state tag text colours (small bold text, contrast-checked).
#[derive(Debug, Clone, Copy)]
pub struct StateTags {
    pub modified: Rgba,
    pub added: Rgba,
    pub deleted: Rgba,
    pub untracked: Rgba,
}

/// Syntax colours for diff code.
#[derive(Debug, Clone, Copy)]
pub struct SyntaxInks {
    pub keyword: Rgba,
    pub string: Rgba,
    pub number: Rgba,
    pub type_name: Rgba,
    pub comment: Rgba,
}

#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub appearance: Appearance,
    // Surfaces
    pub bg: Rgba,
    pub chrome: Rgba,
    pub side: Rgba,
    pub panel: Rgba,
    pub raised: Rgba,
    pub rule: Rgba,
    // Text
    pub text: Rgba,
    pub muted: Rgba,
    pub faint: Rgba,
    pub code: Rgba,
    // Interaction
    pub selection: Rgba,
    pub line_pick: Rgba,
    pub primary_bg: Rgba,
    pub primary_fg: Rgba,
    pub cobalt: Rgba,
    /// Text and checkmarks drawn on cobalt.
    pub on_cobalt: Rgba,
    /// Fill of destructive buttons (Discard); `on_cobalt` text on it.
    pub danger: Rgba,
    /// Links (parent SHAs), on panel.
    pub link: Rgba,
    pub station: Rgba,
    // Diff
    pub add_bg: Rgba,
    pub add_fg: Rgba,
    pub del_bg: Rgba,
    pub del_fg: Rgba,
    /// Behind changed words, over the add / delete row tint.
    pub add_word: Rgba,
    pub del_word: Rgba,
    pub syntax: SyntaxInks,
    // Line inks, in lane order.
    pub inks: [Ink; 3],
    pub tags: StateTags,
    /// Opacity of lines that are not the current branch.
    pub other_line_alpha: f32,
}

impl Global for Theme {}

/// The app's current theme (Midnight until one is set).
pub fn current(cx: &App) -> Theme {
    cx.try_global::<Theme>()
        .copied()
        .unwrap_or_else(Theme::midnight)
}

/// Layout metrics shared by every view.
pub mod metrics {
    use super::*;
    pub const ROW_HEIGHT: Pixels = px(30.);
    pub const TOOLBAR_HEIGHT: Pixels = px(60.);
    pub const TOOLBAR_BUTTON: Pixels = px(46.);
    pub const TITLEBAR_HEIGHT: Pixels = px(40.);
    pub const STATUSBAR_HEIGHT: Pixels = px(30.);
    pub const SIDEBAR_WIDTH: Pixels = px(232.);
    pub const RADIUS: Pixels = px(4.);
    pub const PILL_RADIUS: Pixels = px(3.);
    pub const GRAPH_LINE_WIDTH: Pixels = px(4.);
    pub const GRAPH_LANE_SPACING: Pixels = px(15.);
    pub const STATION_RADIUS: Pixels = px(4.5);
    pub const MERGE_RING_RADIUS: Pixels = px(7.);
    pub const HEAD_RING_RADIUS: Pixels = px(8.5);
}

/// Font families. Bundled in assets (OFL).
pub mod fonts {
    pub const UI: &str = "Barlow";
    pub const HEADING: &str = "Barlow Semi Condensed";
    pub const MONO: &str = "JetBrains Mono";
    pub const BASE_SIZE: f32 = 13.5;
    pub const SMALL_SIZE: f32 = 12.;
}

const PILL_SCARLET: u32 = 0xD11A29;
const PILL_AMBER: u32 = 0xFFC20E;
const PILL_GREEN: u32 = 0x22B14C;
const ON_DARK: u32 = 0xF4F3EE;
const ON_LIGHT: u32 = 0x0B1230;

impl Theme {
    pub fn new(appearance: Appearance) -> Self {
        match appearance {
            Appearance::Midnight => Self::midnight(),
            Appearance::Porcelain => Self::porcelain(),
        }
    }

    pub fn midnight() -> Self {
        Self {
            appearance: Appearance::Midnight,
            bg: rgb(0x0B1230),
            chrome: rgb(0x091027),
            side: rgb(0x0D1636),
            panel: rgb(0x101A3C),
            raised: rgb(0x18244D),
            rule: rgb(0x24325E),
            text: rgb(0xF4F3EE),
            muted: rgb(0xA9B3CC),
            faint: rgb(0x919CB8),
            code: rgb(0xDDE1EA),
            selection: rgba(0x1E5BFF4D),
            line_pick: rgba(0x1E5BFF61),
            primary_bg: rgb(0xF4F3EE),
            primary_fg: rgb(0x0B1230),
            cobalt: rgb(0x1E5BFF),
            on_cobalt: rgb(0xF4F3EE),
            danger: rgb(PILL_SCARLET),
            link: rgb(0x7FA3FF),
            station: rgb(0xF4F3EE),
            add_bg: rgba(0x22B14C29),
            add_fg: rgb(0x8FE0A8),
            del_bg: rgba(0xE21D2D33),
            del_fg: rgb(0xFFA39C),
            // Deeper than the row tint: light code stays readable on them.
            add_word: rgb(0x0F2E18),
            del_word: rgb(0x5A1015),
            syntax: SyntaxInks {
                keyword: rgb(0x8FB4FF),
                string: rgb(0xE6C07B),
                number: rgb(0xF2A2C0),
                type_name: rgb(0x6FD3E0),
                comment: rgb(0x8E99B5),
            },
            inks: [
                ink(0xE21D2D, PILL_SCARLET, ON_DARK),
                ink(0xFFC20E, PILL_AMBER, ON_LIGHT),
                ink(0x22B14C, PILL_GREEN, ON_LIGHT),
            ],
            tags: StateTags {
                modified: rgb(0xFFC20E),
                added: rgb(0x22B14C),
                deleted: rgb(0xFF5A5F),
                untracked: rgb(0xA9B3CC),
            },
            other_line_alpha: 0.7,
        }
    }

    pub fn porcelain() -> Self {
        Self {
            appearance: Appearance::Porcelain,
            bg: rgb(0xF4F3EE),
            chrome: rgb(0xE9E8E1),
            side: rgb(0xECEBE4),
            panel: rgb(0xFBFAF6),
            raised: rgb(0xE6E5DD),
            rule: rgb(0xD3D2C8),
            text: rgb(0x0B1230),
            muted: rgb(0x3F4A66),
            faint: rgb(0x56617D),
            code: rgb(0x1A2340),
            selection: rgba(0x1E5BFF24),
            line_pick: rgba(0x1E5BFF38),
            primary_bg: rgb(0x0B1230),
            primary_fg: rgb(0xF4F3EE),
            cobalt: rgb(0x1E5BFF),
            on_cobalt: rgb(0xF4F3EE),
            danger: rgb(PILL_SCARLET),
            link: rgb(0x1B54EE),
            // Midnight ink by day: a panel-coloured tick would vanish off the lines.
            station: rgb(0x0B1230),
            add_bg: rgba(0x22B14C24),
            add_fg: rgb(0x146B2E),
            del_bg: rgba(0xE21D2D1A),
            del_fg: rgb(0xA3121F),
            add_word: rgb(0xC6EFD1),
            del_word: rgb(0xFED7DA),
            syntax: SyntaxInks {
                keyword: rgb(0x1E4FD6),
                string: rgb(0x7A5200),
                number: rgb(0xA31E5B),
                type_name: rgb(0x0B6E7A),
                comment: rgb(0x56617D),
            },
            inks: [
                ink(0xD11A29, PILL_SCARLET, ON_DARK),
                ink(0x946A00, PILL_AMBER, ON_LIGHT),
                ink(0x137A33, PILL_GREEN, ON_LIGHT),
            ],
            tags: StateTags {
                modified: rgb(0x946A00),
                added: rgb(0x137A33),
                deleted: rgb(0xD11A29),
                untracked: rgb(0x3F4A66),
            },
            other_line_alpha: 0.7,
        }
    }

    /// Ink for a graph lane. Lanes cycle through the inks.
    pub fn lane_ink(&self, lane: usize) -> Ink {
        self.inks[lane % self.inks.len()]
    }
}

fn ink(line: u32, pill: u32, pill_text: u32) -> Ink {
    Ink {
        line: rgb(line),
        pill: rgb(pill),
        pill_text: rgb(pill_text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(c: Rgba) -> f32 {
        let f = |v: f32| {
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * f(c.r) + 0.7152 * f(c.g) + 0.0722 * f(c.b)
    }

    fn contrast(a: Rgba, b: Rgba) -> f32 {
        let (la, lb) = (luminance(a), luminance(b));
        let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    }

    /// Station ticks and rings are graphics: at least 3:1 on the panel (WCAG 1.4.11).
    #[test]
    fn stations_are_visible_in_both_themes() {
        for t in [Theme::midnight(), Theme::porcelain()] {
            let ratio = contrast(t.station, t.panel);
            assert!(ratio >= 3.0, "{:?} station: {ratio:.2} < 3", t.appearance);
        }
    }

    /// `fg` with alpha laid over an opaque `bg`.
    fn over(fg: Rgba, bg: Rgba) -> Rgba {
        let mix = |f: f32, b: f32| f * fg.a + b * (1. - fg.a);
        Rgba {
            r: mix(fg.r, bg.r),
            g: mix(fg.g, bg.g),
            b: mix(fg.b, bg.b),
            a: 1.,
        }
    }

    /// Diff text (code, syntax, line numbers, signs) passes AA on context,
    /// added and deleted rows.
    #[test]
    fn diff_text_passes_aa_on_every_row_tint() {
        for t in [Theme::midnight(), Theme::porcelain()] {
            let s = t.syntax;
            let add = over(t.add_bg, t.panel);
            let del = over(t.del_bg, t.panel);
            let grounds = [
                ("panel", t.panel),
                ("add", add),
                ("del", del),
                // Changed words: their tint over the row's.
                ("add word", over(t.add_word, add)),
                ("del word", over(t.del_word, del)),
            ];
            let inks = [
                ("code", t.code),
                ("keyword", s.keyword),
                ("string", s.string),
                ("number", s.number),
                ("type", s.type_name),
                ("comment", s.comment),
                ("line no", t.faint),
                ("add sign", t.add_fg),
                ("del sign", t.del_fg),
            ];
            for (g, bg) in grounds {
                for (name, fg) in inks {
                    let ratio = contrast(fg, bg);
                    assert!(
                        ratio >= 4.5,
                        "{:?} {name} on {g}: {ratio:.2} < 4.5",
                        t.appearance
                    );
                }
            }
        }
    }

    /// Every text pairing must pass WCAG AA (4.5:1) in both themes.
    #[test]
    fn text_pairs_pass_aa_in_both_themes() {
        for t in [Theme::midnight(), Theme::porcelain()] {
            let mut pairs = vec![
                ("text/panel", t.text, t.panel),
                ("muted/panel", t.muted, t.panel),
                ("faint/panel", t.faint, t.panel),
                ("faint/raised", t.faint, t.raised),
                ("muted/side", t.muted, t.side),
                ("primary", t.primary_fg, t.primary_bg),
                ("on cobalt", t.on_cobalt, t.cobalt),
                ("link/panel", t.link, t.panel),
                ("tag M", t.tags.modified, t.panel),
                ("tag A", t.tags.added, t.panel),
                ("tag D", t.tags.deleted, t.panel),
                ("tag ?", t.tags.untracked, t.panel),
                // Fields, cards, menus and hovered rows.
                ("text/raised", t.text, t.raised),
                ("muted/raised", t.muted, t.raised),
                // Sidebar and toolbar.
                ("text/side", t.text, t.side),
                ("faint/side", t.faint, t.side),
                ("text/chrome", t.text, t.chrome),
                ("muted/chrome", t.muted, t.chrome),
                // A selected row keeps its inks.
                ("text/selection", t.text, over(t.selection, t.panel)),
                ("muted/selection", t.muted, over(t.selection, t.panel)),
                ("faint/selection", t.faint, over(t.selection, t.panel)),
                // Problems, counts and links written as text. `danger` and
                // `cobalt` are fills and rings; their text forms are `del_fg`
                // and `link`.
                ("del/panel", t.del_fg, t.panel),
                ("del/raised", t.del_fg, t.raised),
                ("add/panel", t.add_fg, t.panel),
                ("link/raised", t.link, t.raised),
                ("link/side", t.link, t.side),
                ("link/chrome", t.link, t.chrome),
                ("link/selection", t.link, over(t.selection, t.panel)),
            ];
            for (i, ink) in t.inks.iter().enumerate() {
                pairs.push((["pill 0", "pill 1", "pill 2"][i], ink.pill_text, ink.pill));
            }
            let failing: Vec<String> = pairs
                .into_iter()
                .map(|(name, fg, bg)| (name, contrast(fg, bg)))
                .filter(|(_, ratio)| *ratio < 4.5)
                .map(|(name, ratio)| format!("{name} {ratio:.2}"))
                .collect();
            assert!(
                failing.is_empty(),
                "{:?} below 4.5: {failing:?}",
                t.appearance
            );
        }
    }
}
