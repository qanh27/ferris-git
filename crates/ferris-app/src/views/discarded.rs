//! "Recently discarded": the backups made before discards, with Restore.

use std::path::Path;

use ferris_core::Backup;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::fonts;
use crate::format::{now_secs, relative_date};
use crate::state::Discarded;
use crate::theme::{Theme, fonts as type_scale, metrics};

/// Every remembered backup, newest first (from the app state).
#[derive(Debug, Clone, Default)]
pub struct DiscardedFiles(pub Vec<Discarded>);

impl Global for DiscardedFiles {}

/// `repo`'s backups, newest first.
pub fn for_repo(cx: &App, repo: &Path) -> Vec<Backup> {
    cx.try_global::<DiscardedFiles>()
        .map(|d| {
            d.0.iter()
                .filter(|d| d.repo == repo)
                .map(|d| d.backup.clone())
                .collect()
        })
        .unwrap_or_default()
}

/// The screen. `restore` is called with the row's backup.
pub fn screen(
    t: &Theme,
    scroll: &ScrollHandle,
    backups: Vec<Backup>,
    restore: impl Fn(Backup, &mut App) + Clone + 'static,
) -> Div {
    let now = now_secs();
    let rows = backups.into_iter().enumerate().map(|(ix, b)| {
        let restore = restore.clone();
        let backup = b.clone();
        div()
            .h(px(44.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(16.))
            .border_b_1()
            .border_color(t.rule)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .gap(px(12.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font(fonts::mono())
                                    .text_size(px(type_scale::SMALL_SIZE))
                                    .text_color(t.text)
                                    .child(b.path.display().to_string()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(type_scale::SMALL_SIZE))
                                    .text_color(t.faint)
                                    .child(relative_date(b.saved_at as i64, 0, now)),
                            ),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(type_scale::SMALL_SIZE))
                            .text_color(t.muted)
                            .child(b.reason.clone()),
                    ),
            )
            .child(
                div()
                    .id(("restore", ix))
                    .tab_index(0)
                    .h(px(26.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .rounded(metrics::RADIUS)
                    .border_2()
                    .border_color(transparent_black())
                    .focus_visible(|s| s.border_color(t.cobalt))
                    .text_color(t.link)
                    .font_weight(FontWeight::SEMIBOLD)
                    .cursor_pointer()
                    .hover(|s| s.bg(t.raised))
                    .active(|s| s.bg(t.rule))
                    .child("Restore")
                    .on_click(move |_, _, cx| restore(backup.clone(), cx)),
            )
    });
    let rows: Vec<_> = rows.collect();
    let empty = rows.is_empty();
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(
            div()
                .h(px(44.))
                .flex_none()
                .flex()
                .items_center()
                .px(px(16.))
                .border_b_1()
                .border_color(t.rule)
                .child(div().text_color(t.text).child("Recently discarded"))
                .child(div().flex_1())
                .child(
                    div()
                        .text_color(t.faint)
                        .child("Kept until git gc prunes them"),
                ),
        )
        .child(
            div()
                .id("discarded-rows")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(scroll)
                .flex()
                .flex_col()
                .when(empty, |d| {
                    d.items_center().justify_center().child(
                        div().max_w(px(420.)).text_center().text_color(t.muted).child(
                            "Nothing discarded yet. Discarded files and lines are kept here so you can put them back.",
                        ),
                    )
                })
                .children(rows)
                .child(crate::widgets::controls::scrollbar(t, scroll)),
        )
}
