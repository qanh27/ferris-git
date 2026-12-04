//! Bundled fonts (all SIL OFL 1.1; licenses in `assets/fonts/`).

use std::borrow::Cow;

use gpui_kit::{App, Font, FontFeatures, FontWeight, SharedString};

use crate::theme::fonts::{HEADING, MONO, UI};

macro_rules! font_bytes {
    ($file:literal) => {
        Cow::Borrowed(include_bytes!(concat!("../assets/fonts/", $file)).as_slice())
    };
}

/// Register the bundled fonts with GPUI. Call once at startup.
pub fn load(cx: &App) -> anyhow::Result<()> {
    cx.text_system().add_fonts(vec![
        font_bytes!("Barlow-Regular.ttf"),
        font_bytes!("Barlow-Medium.ttf"),
        font_bytes!("Barlow-SemiBold.ttf"),
        font_bytes!("Barlow-Bold.ttf"),
        font_bytes!("BarlowSemiCondensed-SemiBold.ttf"),
        font_bytes!("BarlowSemiCondensed-Bold.ttf"),
        font_bytes!("JetBrainsMono-Regular.ttf"),
        font_bytes!("JetBrainsMono-Medium.ttf"),
    ])
}

fn with_tabular(family: &'static str, weight: FontWeight) -> Font {
    Font {
        family: SharedString::new_static(family),
        // Tabular figures so counts, dates and SHAs never jitter.
        features: FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)])),
        fallbacks: None,
        weight,
        style: Default::default(),
    }
}

/// Barlow, the UI face.
pub fn ui(weight: FontWeight) -> Font {
    with_tabular(UI, weight)
}

/// The UI face for text that may hold commands to type (`--flags`): with
/// ligatures off, so `--` stays two hyphens instead of becoming a dash.
pub fn ui_literal(weight: FontWeight) -> Font {
    let mut font = ui(weight);
    font.features = FontFeatures(std::sync::Arc::new(vec![
        ("tnum".into(), 1),
        ("calt".into(), 0),
        ("liga".into(), 0),
    ]));
    font
}

/// Barlow Semi Condensed, for caps section heads only.
pub fn heading() -> Font {
    with_tabular(HEADING, FontWeight::BOLD)
}

/// JetBrains Mono, for code, paths and SHAs only.
pub fn mono() -> Font {
    with_tabular(MONO, FontWeight::NORMAL)
}
