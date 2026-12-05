//! ferris-git › About ferris-git: version, license, and links to the source
//! and the third-party notices shipped in the app bundle.

use std::path::{Path, PathBuf};

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::*;

use crate::actions::{Cancel, CloseTab, SETTINGS_CONTEXT};
use crate::fonts;
use crate::theme::{self, Theme, metrics};

const SOURCE_URL: &str = "https://github.com/qanh27/ferris-git";
const NOTICES: &str = "THIRD-PARTY-NOTICES.html";

/// Where the packaged app keeps the notices: `<app>/Contents/Resources`,
/// next to `Contents/MacOS/<exe>`.
fn notices_for(exe: &Path) -> Option<PathBuf> {
    Some(exe.parent()?.parent()?.join("Resources").join(NOTICES))
}

/// The notices page, when this build has one (a build run from source
/// doesn't).
fn notices() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    notices_for(&exe).filter(|p| p.is_file())
}

pub struct AboutWindow {
    first: FocusHandle,
    notices: Option<PathBuf>,
}

struct OpenWindow(Option<AnyWindowHandle>);
impl Global for OpenWindow {}

/// Open About, or bring the open one to the front.
pub fn open(cx: &mut App) {
    if let Some(handle) = cx.try_global::<OpenWindow>().and_then(|o| o.0)
        && handle
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(360.), px(230.)),
            cx,
        ))),
        titlebar: Some(TitlebarOptions {
            title: Some("About ferris-git".into()),
            ..Default::default()
        }),
        is_resizable: false,
        ..Default::default()
    };
    match open_window(options, cx, |window, cx| {
        cx.new(|cx| {
            let first = cx.focus_handle();
            window.focus(&first, cx);
            AboutWindow {
                first,
                notices: notices(),
            }
        })
    }) {
        Ok((handle, _)) => {
            cx.set_global(OpenWindow(Some(handle)));
            cx.activate(true);
        }
        Err(err) => tracing::warn!("could not open About: {err:#}"),
    }
}

fn link(t: &Theme, id: &'static str, label: &'static str, enabled: bool) -> Stateful<Div> {
    let d = div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .h(px(26.))
        .px(px(8.))
        .flex()
        .items_center()
        .rounded(metrics::RADIUS)
        .font_weight(FontWeight::SEMIBOLD)
        .child(label);
    if enabled {
        crate::widgets::controls::focus_ring(d, t)
            .text_color(t.link)
            .cursor_pointer()
            .hover(|s| s.bg(t.raised))
    } else {
        d.text_color(t.faint)
            .border_2()
            .border_color(transparent_black())
    }
}

impl Render for AboutWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme::current(cx);
        let notices = self.notices.clone();
        div()
            .id("about")
            .role(Role::Dialog)
            .aria_label("About ferris-git")
            .key_context(SETTINGS_CONTEXT)
            .on_action(|_: &Cancel, window, _| window.remove_window())
            .on_action(|_: &CloseTab, window, _| window.remove_window())
            .size_full()
            .bg(t.bg)
            .font(fonts::ui(FontWeight::NORMAL))
            .text_size(px(13.))
            .text_color(t.muted)
            .p(px(24.))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .font(fonts::heading())
                    .text_size(px(20.))
                    .text_color(t.text)
                    .child("ferris-git"),
            )
            .child(format!("Version {}", env!("CARGO_PKG_VERSION")))
            .child("A Git client for macOS.")
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(t.faint)
                    .child("Licensed MIT OR Apache-2.0."),
            )
            .child(
                div()
                    .mt(px(10.))
                    .flex()
                    .gap(px(8.))
                    .child(
                        link(&t, "about-source", "Source code", true)
                            .track_focus(&self.first)
                            .on_click(|_, _, cx| cx.open_url(SOURCE_URL)),
                    )
                    .child(match notices {
                        Some(path) => link(&t, "about-notices", "Third-party notices", true)
                            .on_click(move |_, _, cx| cx.open_with_system(&path)),
                        None => link(&t, "about-notices", "Third-party notices", false)
                            .aria_description("Only in the packaged app")
                            .tooltip(|window, cx| {
                                Tooltip::new("Only in the packaged app").build(window, cx)
                            }),
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui_kit's `test` macro would shadow `#[test]`.
    use super::notices_for;
    use std::path::{Path, PathBuf};

    #[test]
    fn notices_sit_in_the_bundle_resources() {
        assert_eq!(
            notices_for(Path::new(
                "/Applications/ferris-git.app/Contents/MacOS/ferris-git"
            )),
            Some(PathBuf::from(
                "/Applications/ferris-git.app/Contents/Resources/THIRD-PARTY-NOTICES.html"
            ))
        );
    }
}
