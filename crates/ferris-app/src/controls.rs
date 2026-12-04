//! Small controls shared by the screens: the segmented control and checkboxes.

use gpui_kit::assets::IconName;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::assets::icon;
use crate::theme::{Theme, metrics};

/// Keyboard reach and the 2px `cobalt` focus ring, with the space reserved so
/// focusing never moves anything. Enter and Space then fire the `on_click`.
pub fn focus_ring(d: Stateful<Div>, t: &Theme) -> Stateful<Div> {
    let ring = t.cobalt;
    d.tab_index(0)
        .border_2()
        .border_color(transparent_black())
        .focus_visible(move |s| s.border_color(ring))
}

/// One segment of a segmented control (History's "Show", File Status's view).
pub fn segment(t: &Theme, id: &'static str, label: &'static str, chosen: bool) -> Stateful<Div> {
    div()
        .id(id)
        .tab_index(0)
        .h(px(26.))
        .px(px(12.))
        .flex()
        .items_center()
        .text_size(px(12.5))
        .border_2()
        .border_color(transparent_black())
        .focus_visible(|s| s.border_color(t.cobalt))
        .when(chosen, |d| {
            d.bg(t.raised)
                .text_color(t.text)
                .font_weight(FontWeight::SEMIBOLD)
        })
        .when(!chosen, |d| {
            d.text_color(t.muted)
                .cursor_pointer()
                .hover(|s| s.text_color(t.text))
        })
        .child(label)
}

/// A labelled checkbox (the History filter bar).
pub fn checkbox(
    t: &Theme,
    id: &'static str,
    label: &'static str,
    checked: bool,
    enabled: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.))
        .px(px(4.))
        .rounded(metrics::RADIUS)
        .border_2()
        .border_color(transparent_black())
        .text_color(if enabled { t.muted } else { t.faint })
        .when(enabled, |d| {
            d.tab_index(0)
                .cursor_pointer()
                .focus_visible(|s| s.border_color(t.cobalt))
                .hover(|s| s.text_color(t.text))
        })
        .when(!enabled, |d| d.opacity(0.6))
        .child(check_mark(t, checked))
        .child(label)
}

/// The 16px box: `cobalt` with a check when checked, `raised` when not.
pub fn check_mark(t: &Theme, checked: bool) -> Div {
    div()
        .size(px(16.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(3.))
        .border_1()
        .when(checked, |d| {
            d.bg(t.cobalt)
                .border_color(t.cobalt)
                .child(icon(IconName::Check, 12.).text_color(t.on_cobalt))
        })
        .when(!checked, |d| d.bg(t.raised).border_color(t.rule))
}
