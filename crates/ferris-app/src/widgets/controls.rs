//! Small controls shared by the screens: buttons, the segmented control,
//! checkboxes and the scrollbar.

use gpui_kit::assets::IconName;
use gpui_kit::component::scroll::{Scrollbar, ScrollbarHandle, ScrollbarMode};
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

/// A text button: role and label for VoiceOver, and the focus ring. With
/// `focus` it tracks that handle (dialogs check which button has focus);
/// without, it is a plain Tab stop. Callers set its colours.
pub fn button(
    t: &Theme,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    focus: Option<&FocusHandle>,
) -> Stateful<Div> {
    let label = label.into();
    let ring = t.cobalt;
    let d = div().id(id).role(Role::Button).aria_label(label.clone());
    match focus {
        Some(f) => d.track_focus(f),
        None => d.tab_index(0),
    }
    .h(px(28.))
    .px(px(14.))
    .flex()
    .items_center()
    .rounded(metrics::RADIUS)
    .border_2()
    .border_color(transparent_black())
    .focus_visible(move |s| s.border_color(ring))
    .cursor_pointer()
    .child(label)
}

/// Keep Tab and Shift-Tab inside a dialog. GPUI's Tab order runs through
/// the whole window, so from a dialog's last button Tab would otherwise move
/// to the screen behind the scrim. `root` is tracked on the dialog and is not
/// a Tab stop itself.
pub fn trap_tab(d: Stateful<Div>, root: &FocusHandle) -> Stateful<Div> {
    let (next, prev) = (root.clone(), root.clone());
    d.track_focus(root)
        .on_action(move |_: &crate::actions::FocusNext, window, cx| cycle(&next, true, window, cx))
        .on_action(move |_: &crate::actions::FocusPrev, window, cx| cycle(&prev, false, window, cx))
}

/// Step focus until it lands inside `root` again. Bounded, so a dialog with
/// no Tab stops can't spin.
fn cycle(root: &FocusHandle, forward: bool, window: &mut Window, cx: &mut App) {
    for _ in 0..256 {
        if forward {
            window.focus_next(cx);
        } else {
            window.focus_prev(cx);
        }
        if root.contains_focused(window, cx) {
            return;
        }
    }
}

/// What Enter does in a dialog, by what has focus.
pub enum Enter {
    /// A text field, the action button or the dialog itself: run it.
    Run,
    /// The Cancel button.
    Cancel,
    /// Any other control (an option, a suggestion): its own handler.
    Pass,
}

/// Enter presses the focused button, as in `ConfirmDialog`: it used to run
/// the dialog's action from anywhere, Cancel included.
pub fn enter(
    window: &Window,
    fields: &[FocusHandle],
    root: &FocusHandle,
    ok: &FocusHandle,
    cancel: &FocusHandle,
) -> Enter {
    if cancel.is_focused(window) {
        Enter::Cancel
    } else if root.is_focused(window)
        || ok.is_focused(window)
        || fields.iter().any(|f| f.is_focused(window))
    {
        Enter::Run
    } else {
        Enter::Pass
    }
}

/// One segment of a segmented control (History's "Show", File Status's view).
pub fn segment(
    t: &Theme,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    chosen: bool,
) -> Stateful<Div> {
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
        .child(label.into())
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

/// A radio: the checkbox's 16px box, round, with a dot when chosen.
pub fn radio_mark(t: &Theme, chosen: bool) -> Div {
    div()
        .size(px(16.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .border_1()
        .when(chosen, |d| {
            d.bg(t.cobalt)
                .border_color(t.cobalt)
                .child(div().size(px(6.)).rounded_full().bg(t.on_cobalt))
        })
        .when(!chosen, |d| d.bg(t.raised).border_color(t.rule))
}

/// A radio or checkbox row; `role` and `on` say which, and whether it is set.
pub fn option_row(
    t: &Theme,
    id: impl Into<ElementId>,
    (role, on): (Role, bool),
    mark: Div,
    label: String,
) -> Stateful<Div> {
    div()
        .id(id)
        .role(role)
        .aria_label(label.clone())
        .aria_toggled(if on { Toggled::True } else { Toggled::False })
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(2.))
        .rounded(metrics::RADIUS)
        .border_2()
        .border_color(transparent_black())
        .tab_index(0)
        .cursor_pointer()
        .focus_visible(|s| s.border_color(t.cobalt))
        .text_color(t.text)
        .child(mark)
        .child(label)
}

/// The vertical scrollbar every scrolling area shows. It is there whenever the
/// area overflows, not only while scrolling, so the position in a long list
/// can be read at a glance. It paints over the right edge of the bounds
/// `handle` tracks, wherever it sits, so it can go inside the scrolling area
/// itself.
///
/// It sits in a zero-size holder because the scrollbar element asks for its
/// parent's full size: inside a padded scroll area that alone would overflow
/// the area and show a thumb with nothing to scroll.
#[track_caller]
pub fn scrollbar<H: ScrollbarHandle + Clone>(t: &Theme, handle: &H) -> Div {
    let (rest, hot) = (Hsla::from(t.faint), Hsla::from(t.muted));
    div().absolute().top_0().left_0().size_0().child(
        Scrollbar::vertical(handle)
            .mode(ScrollbarMode::Always)
            .styles(|s| {
                s.track(|k| k.bg(transparent_black()).border_color(transparent_black()))
                    .thumb(|k| k.bg(rest).width(px(6.)).inset(px(3.)).radius(px(3.)))
                    .thumb_hover(|k| k.bg(hot).width(px(8.)).radius(px(4.)))
                    .thumb_active(|k| k.bg(hot).width(px(8.)).radius(px(4.)))
            }),
    )
}

#[cfg(test)]
mod tests {
    use super::trap_tab;
    use crate::actions::bind_keys;
    // Not a glob: gpui_kit's `test` macro would shadow `#[test]`.
    use gpui_kit::{
        Context, FocusHandle, InteractiveElement, IntoElement, ParentElement, Render, Styled,
        TestAppContext, Window, div, px,
    };

    struct Host {
        outside: FocusHandle,
        root: FocusHandle,
        inside: [FocusHandle; 2],
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .child(div().size(px(10.)).track_focus(&self.outside))
                .child(
                    trap_tab(div().id("dialog"), &self.root)
                        .child(div().size(px(10.)).track_focus(&self.inside[0]))
                        .child(div().size(px(10.)).track_focus(&self.inside[1])),
                )
        }
    }

    #[gpui_kit::test]
    fn tab_stays_inside_a_dialog(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let (host, cx) = cx.add_window_view(|window, cx| {
            let stop = |cx: &mut Context<Host>| cx.focus_handle().tab_index(0).tab_stop(true);
            let host = Host {
                outside: stop(cx),
                root: cx.focus_handle(),
                inside: [stop(cx), stop(cx)],
            };
            window.focus(&host.inside[0], cx);
            host
        });
        let (outside, inside) = host.read_with(cx, |h, _| (h.outside.clone(), h.inside.clone()));
        // Step as the trap does; the action wiring around it is two lines.
        let press = |cx: &mut gpui_kit::VisualTestContext, root: &FocusHandle, forward: bool| {
            cx.update(|window, cx| super::cycle(root, forward, window, cx));
        };
        let root = host.read_with(cx, |h, _| h.root.clone());
        for forward in [true, true, true, false, false, false] {
            press(cx, &root, forward);
            assert!(
                !cx.update(|window, _| outside.is_focused(window)),
                "Tab (forward: {forward}) left the dialog"
            );
        }
        let at = cx.update(|window, _| inside.iter().position(|h| h.is_focused(window)));
        assert!(at.is_some(), "focus is on one of the dialog's stops");
    }
}
