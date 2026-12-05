//! The one virtualized list: fixed-height rows, keyboard navigation, single
//! selection and a focus ring. History, file lists and the sidebar all use it
//! with their own row renderer.

use std::rc::Rc;

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::actions::{
    Activate, LIST_CONTEXT, SelectFirst, SelectLast, SelectNext, SelectPageDown, SelectPageUp,
    SelectPrev,
};
use crate::theme::{self, metrics};

/// Draws the content of row `ix`. The list draws the row box, selection and
/// hover; the renderer only fills it.
pub type RowRenderer = Rc<dyn Fn(usize, bool, &mut Window, &mut App) -> AnyElement>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListEvent {
    /// The selected row changed (keyboard or click).
    Selected(usize),
    /// Enter or a double-click on a row.
    Activated(usize),
    /// ⌘-click on a row, in a list that takes a second row
    /// ([`VirtualList::extendable`]). The selection stays.
    Extend(usize),
}

/// The context menu of row `ix`, read when it is right-clicked; empty for
/// none (a folder row, say).
pub type RowMenu = Rc<dyn Fn(usize, &App) -> Vec<crate::menus::side_menu::Entry>>;

pub struct VirtualList {
    id: SharedString,
    len: usize,
    selected: Option<usize>,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    render_row: RowRenderer,
    extendable: bool,
    menu: Option<RowMenu>,
    /// What VoiceOver calls the list, and each row ("Unstaged files";
    /// "hello.py, modified").
    a11y_label: SharedString,
    row_label: Option<RowLabel>,
}

/// The spoken text of row `ix`.
pub type RowLabel = Rc<dyn Fn(usize) -> SharedString>;

impl EventEmitter<ListEvent> for VirtualList {}

impl Focusable for VirtualList {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl VirtualList {
    pub fn new(
        id: impl Into<SharedString>,
        render_row: RowRenderer,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            id: id.into(),
            len: 0,
            selected: None,
            scroll: UniformListScrollHandle::new(),
            // A Tab stop: arrows, Space and Enter work once it has focus.
            focus: cx.focus_handle().tab_index(0).tab_stop(true),
            render_row,
            extendable: false,
            menu: None,
            a11y_label: SharedString::default(),
            row_label: None,
        }
    }

    /// ⌘-click sends `ListEvent::Extend` instead of selecting the row.
    pub fn extendable(mut self) -> Self {
        self.extendable = true;
        self
    }

    /// Right-click (or control-click) on a row selects it and opens the
    /// native menu `menu` gives for it, at the pointer.
    pub fn with_menu(mut self, menu: RowMenu) -> Self {
        self.menu = Some(menu);
        self
    }

    /// Select `ix` and show its menu.
    fn open_menu(
        &mut self,
        ix: usize,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        self.select(ix, cx);
        let entries = self
            .menu
            .as_ref()
            .map(|menu| menu(ix, cx))
            .unwrap_or_default();
        if !entries.is_empty() {
            crate::menus::side_menu::show_entries(entries, at, window, cx);
        }
    }

    #[allow(dead_code)] // For the details pane (M1-18).
    pub fn len(&self) -> usize {
        self.len
    }

    #[allow(dead_code)] // For the details pane (M1-18).
    pub fn selected(&self) -> Option<usize> {
        self.selected
    }

    /// Change the row count (rows stream in). A selection past the end is cleared.
    pub fn set_len(&mut self, len: usize, cx: &mut Context<Self>) {
        self.len = len;
        if self.selected.is_some_and(|s| s >= len) {
            self.selected = None;
        }
        cx.notify();
    }

    /// Name the list and its rows for assistive technology.
    pub fn set_a11y(&mut self, label: impl Into<SharedString>, row_label: RowLabel) {
        self.a11y_label = label.into();
        self.row_label = Some(row_label);
    }

    pub fn set_renderer(&mut self, render_row: RowRenderer, cx: &mut Context<Self>) {
        self.render_row = render_row;
        cx.notify();
    }

    /// Drop the selection without emitting (another list took it).
    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        if self.selected.take().is_some() {
            cx.notify();
        }
    }

    /// Move the highlight without emitting, when the rows under it changed
    /// (new commits arrived above) but the selected item did not.
    pub fn keep_selection_at(&mut self, ix: Option<usize>, cx: &mut Context<Self>) {
        let ix = ix.filter(|&i| i < self.len);
        if self.selected != ix {
            self.selected = ix;
            cx.notify();
        }
    }

    /// Select `ix` (clamped), scroll it into view and emit `Selected` if it changed.
    pub fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.len == 0 {
            return;
        }
        let ix = ix.min(self.len - 1);
        self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        if self.selected != Some(ix) {
            self.selected = Some(ix);
            cx.emit(ListEvent::Selected(ix));
        }
        cx.notify();
    }

    fn move_by(&mut self, delta: isize, cx: &mut Context<Self>) {
        let ix = match self.selected {
            Some(s) => s.saturating_add_signed(delta),
            // Nothing selected yet: any movement starts at the top.
            None => 0,
        };
        self.select(ix, cx);
    }

    /// Rows that fit in the viewport, for Page Up / Page Down.
    fn page_rows(&self) -> isize {
        let height = self.scroll.0.borrow().base_handle.bounds().size.height;
        ((height / metrics::ROW_HEIGHT).floor() as isize - 1).max(1)
    }

    fn activate(&mut self, cx: &mut Context<Self>) {
        if let Some(ix) = self.selected {
            cx.emit(ListEvent::Activated(ix));
        }
    }
}

impl Render for VirtualList {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme::current(cx);
        let selected = self.selected;
        let render_row = self.render_row.clone();
        let list = cx.entity().downgrade();
        let focused = self.focus.is_focused(window);
        let extendable = self.extendable;
        let menus = self.menu.is_some();
        let row_label = self.row_label.clone();
        let len = self.len;

        let rows = uniform_list(self.id.clone(), self.len, move |range, window, cx| {
            range
                .map(|ix| {
                    let is_selected = selected == Some(ix);
                    let list = list.clone();
                    div()
                        .id(ix)
                        .role(Role::ListItem)
                        .aria_selected(is_selected)
                        .aria_position_in_set(ix + 1)
                        .aria_size_of_set(len)
                        // VoiceOver follows the selection while focus stays
                        // on the list.
                        .when(is_selected, |d| d.aria_active_descendant())
                        .when_some(row_label.as_ref(), |d, label| d.aria_label(label(ix)))
                        .h(metrics::ROW_HEIGHT)
                        .w_full()
                        .flex()
                        .items_center()
                        .when(is_selected, |d| d.bg(t.selection))
                        .when(!is_selected, |d| {
                            d.hover(|s| s.bg(t.raised)).active(|s| s.bg(t.rule))
                        })
                        .when(menus, |d| {
                            let (right, control) = (list.clone(), list.clone());
                            d.on_mouse_down(MouseButton::Right, move |e, window, cx| {
                                right
                                    .update(cx, |this, cx| {
                                        this.open_menu(ix, e.position, window, cx)
                                    })
                                    .ok();
                                cx.stop_propagation();
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                move |e, window, cx| {
                                    if e.modifiers.control {
                                        control
                                            .update(cx, |this, cx| {
                                                this.open_menu(ix, e.position, window, cx)
                                            })
                                            .ok();
                                        cx.stop_propagation();
                                    }
                                },
                            )
                        })
                        .on_click(move |event, window, cx| {
                            // A control-click opened the menu instead.
                            if menus && event.modifiers().control {
                                return;
                            }
                            let double = event.click_count() >= 2;
                            list.update(cx, |this, cx| {
                                window.focus(&this.focus, cx);
                                if extendable && event.modifiers().platform {
                                    cx.emit(ListEvent::Extend(ix));
                                    return;
                                }
                                this.select(ix, cx);
                                if double {
                                    cx.emit(ListEvent::Activated(ix));
                                }
                            })
                            .ok();
                        })
                        .child(render_row(ix, is_selected, window, cx))
                })
                .collect::<Vec<_>>()
        })
        .track_scroll(&self.scroll)
        .size_full();

        div()
            .id(self.id.clone())
            .role(Role::List)
            .when(!self.a11y_label.is_empty(), |d| {
                d.aria_label(self.a11y_label.clone())
            })
            .key_context(LIST_CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .bg(t.panel)
            // The ring is always there (transparent when unfocused) so focusing
            // never shifts the rows.
            .border_1()
            .border_color(if focused {
                t.cobalt
            } else {
                transparent_black().into()
            })
            .on_action(cx.listener(|this, _: &SelectPrev, _, cx| this.move_by(-1, cx)))
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.move_by(1, cx)))
            .on_action(cx.listener(|this, _: &SelectFirst, _, cx| this.select(0, cx)))
            .on_action(cx.listener(|this, _: &SelectLast, _, cx| {
                this.select(this.len.saturating_sub(1), cx)
            }))
            .on_action(cx.listener(|this, _: &SelectPageUp, _, cx| {
                let page = this.page_rows();
                this.move_by(-page, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectPageDown, _, cx| {
                let page = this.page_rows();
                this.move_by(page, cx)
            }))
            .on_action(cx.listener(|this, _: &Activate, _, cx| this.activate(cx)))
            .child(rows)
            .child(crate::widgets::controls::scrollbar(&t, &self.scroll))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::{ListEvent, RowRenderer, VirtualList};
    use crate::actions::bind_keys;
    // Not a glob (here or via `super::*`): gpui_kit's `test` macro would
    // shadow `#[test]`.
    use gpui_kit::{
        AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, Subscription,
        TestAppContext, VisualTestContext, Window, div, px,
    };

    struct Host {
        list: Entity<VirtualList>,
        events: Rc<RefCell<Vec<ListEvent>>>,
        _sub: Subscription,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size(px(400.)).child(self.list.clone())
        }
    }

    fn host(cx: &mut TestAppContext, len: usize) -> (Entity<Host>, &mut VisualTestContext) {
        cx.update(bind_keys);
        cx.add_window_view(|window, cx| {
            let renderer: RowRenderer =
                Rc::new(|ix, _, _, _| div().child(format!("row {ix}")).into_any_element());
            let list = cx.new(|cx| {
                let mut l = VirtualList::new("test-list", renderer, cx);
                l.set_len(len, cx);
                l
            });
            let events = Rc::new(RefCell::new(Vec::new()));
            let sink = events.clone();
            let sub = cx.subscribe(&list, move |_, _, e: &ListEvent, _| {
                sink.borrow_mut().push(*e)
            });
            let focus = list.read(cx).focus.clone();
            window.focus(&focus, cx);
            Host {
                list,
                events,
                _sub: sub,
            }
        })
    }

    fn selected(host: &Entity<Host>, cx: &mut VisualTestContext) -> Option<usize> {
        host.read_with(cx, |h, cx| h.list.read(cx).selected())
    }

    #[gpui_kit::test]
    fn tab_reaches_the_list(cx: &mut TestAppContext) {
        let (host, cx) = host(cx, 3);
        let focus = host.read_with(cx, |h, cx| h.list.read(cx).focus.clone());
        cx.update(|window, cx| window.blur(cx));
        cx.run_until_parked();
        cx.update(|window, cx| window.focus_next(cx));
        cx.run_until_parked();
        assert!(
            cx.update(|window, _| focus.is_focused(window)),
            "a list is a Tab stop, so keyboard people can get into it"
        );
    }

    #[gpui_kit::test]
    fn arrows_home_end_and_paging_move_the_selection(cx: &mut TestAppContext) {
        let (host, cx) = host(cx, 100);
        cx.simulate_keystrokes("down");
        assert_eq!(
            selected(&host, cx),
            Some(0),
            "first move selects the top row"
        );
        cx.simulate_keystrokes("down down down up");
        assert_eq!(selected(&host, cx), Some(2));
        cx.simulate_keystrokes("end");
        assert_eq!(selected(&host, cx), Some(99));
        cx.simulate_keystrokes("down");
        assert_eq!(selected(&host, cx), Some(99), "clamped at the end");
        cx.simulate_keystrokes("cmd-up");
        assert_eq!(selected(&host, cx), Some(0));
        cx.simulate_keystrokes("pagedown");
        let page = selected(&host, cx).unwrap();
        // 400px viewport minus the 2px ring: 13 rows fit, a page moves 12.
        assert_eq!(page, 12);
        cx.simulate_keystrokes("pageup");
        assert_eq!(selected(&host, cx), Some(0));
    }

    #[gpui_kit::test]
    fn emits_selected_once_per_change_and_activated_on_enter(cx: &mut TestAppContext) {
        let (host, cx) = host(cx, 3);
        cx.simulate_keystrokes("down down up up enter");
        let events = host.read_with(cx, |h, _| h.events.borrow().clone());
        assert_eq!(
            events,
            vec![
                ListEvent::Selected(0),
                ListEvent::Selected(1),
                ListEvent::Selected(0),
                ListEvent::Activated(0),
            ],
            "the clamped `up` at row 0 emits nothing"
        );
    }

    #[gpui_kit::test]
    fn the_highlight_follows_an_item_when_rows_shift(cx: &mut TestAppContext) {
        let (host, cx) = host(cx, 3);
        cx.simulate_keystrokes("down down");
        // Two rows arrive above the selected one.
        host.update(cx, |h, cx| {
            h.list.update(cx, |l, cx| {
                l.set_len(5, cx);
                l.keep_selection_at(Some(3), cx);
            })
        });
        assert_eq!(selected(&host, cx), Some(3));
        cx.simulate_keystrokes("down");
        assert_eq!(selected(&host, cx), Some(4), "keys go on from the new row");
        let events = host.read_with(cx, |h, _| h.events.borrow().clone());
        assert_eq!(
            events,
            vec![
                ListEvent::Selected(0),
                ListEvent::Selected(1),
                ListEvent::Selected(4),
            ],
            "following the item is not a new selection"
        );
    }

    #[gpui_kit::test]
    fn select_scrolls_a_far_row_into_view(cx: &mut TestAppContext) {
        let (host, cx) = host(cx, 1000);
        host.update(cx, |h, cx| h.list.update(cx, |l, cx| l.select(800, cx)));
        cx.run_until_parked();
        let (top, height) = host.read_with(cx, |h, cx| {
            let l = h.list.read(cx);
            let base = &l.scroll.0.borrow().base_handle;
            (-base.offset().y, base.bounds().size.height)
        });
        let row = crate::theme::metrics::ROW_HEIGHT * 800.;
        assert!(
            row >= top && row + crate::theme::metrics::ROW_HEIGHT <= top + height,
            "row 800 at {row:?} is outside the view {top:?}..{:?}",
            top + height
        );
    }

    #[gpui_kit::test]
    fn shrinking_clears_a_selection_past_the_end(cx: &mut TestAppContext) {
        let (host, cx) = host(cx, 10);
        cx.simulate_keystrokes("end");
        host.update(cx, |h, cx| h.list.update(cx, |l, cx| l.set_len(5, cx)));
        assert_eq!(selected(&host, cx), None);
        cx.simulate_keystrokes("down");
        assert_eq!(selected(&host, cx), Some(0));
    }
}
