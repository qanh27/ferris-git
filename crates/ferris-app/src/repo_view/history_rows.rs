//! The history list's rows: ref pills, graph cells and the row layout.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum PillKind {
    /// The checked-out branch sorts first.
    Head,
    Local,
    Remote,
    Tag,
}

#[derive(Debug, Clone)]
pub(super) struct Pill {
    kind: PillKind,
    label: SharedString,
}

/// Ref pills by the commit they point at.
pub(super) fn pills(refs: &[RefInfo], head_branch: Option<&str>) -> HashMap<Oid, Vec<Pill>> {
    let mut by_commit: HashMap<Oid, Vec<Pill>> = HashMap::new();
    for r in refs {
        let kind = match &r.kind {
            RefKind::LocalBranch if Some(r.short_name.as_str()) == head_branch => PillKind::Head,
            RefKind::LocalBranch => PillKind::Local,
            // `origin/HEAD` only repeats the remote's default branch.
            RefKind::RemoteBranch { .. } if r.short_name.ends_with("/HEAD") => continue,
            RefKind::RemoteBranch { .. } => PillKind::Remote,
            RefKind::Tag => PillKind::Tag,
            RefKind::Stash | RefKind::Head => continue,
        };
        by_commit.entry(r.target).or_default().push(Pill {
            kind,
            label: r.short_name.clone().into(),
        });
    }
    for pills in by_commit.values_mut() {
        pills.sort_by(|a, b| (a.kind, &a.label).cmp(&(b.kind, &b.label)));
    }
    by_commit
}

/// What the history rows draw from. Rebuilt when history, refs or HEAD change.
pub(super) struct Rows {
    pub(super) history: Arc<HistorySnapshot>,
    /// Author, date and summary, read on demand.
    pub(super) texts: RowTexts,
    pub(super) pills: HashMap<Oid, Vec<Pill>>,
    pub(super) head: Option<Oid>,
    /// Colour of the checked-out branch's line.
    pub(super) current: Option<ColorId>,
    /// Layouts for a window of rows around the screen: `(first row, layouts)`.
    pub(super) cache: RefCell<(usize, Vec<RowLayout>)>,
    /// Opens the commit menu for a row at a point.
    pub(super) menu: Option<RowMenu>,
    /// The second commit of a comparison, marked as chosen too.
    pub(super) compare: Option<Oid>,
}

type RowMenu = Rc<dyn Fn(usize, Point<Pixels>, &mut Window, &mut App)>;

impl Rows {
    fn layout(&self, ix: usize) -> Option<RowLayout> {
        let mut cache = self.cache.borrow_mut();
        let (start, rows) = &*cache;
        if let Some(l) = ix.checked_sub(*start).and_then(|i| rows.get(i)) {
            return Some(l.clone());
        }
        // Replay a screenful or two at once: rows are drawn one by one, and
        // replaying from a checkpoint per row would repeat the work 40 times.
        let first = ix.saturating_sub(64);
        *cache = (first, self.history.layout(first..ix + 128));
        cache.1.get(ix - first).cloned()
    }

    /// The row's text, or `None` while it is read. A miss asks for the
    /// rows around it in one block; rows already asked for are skipped, so
    /// the other misses on screen add no work.
    fn text(&self, ix: usize, id: &Oid) -> Option<RowText> {
        let text = self.texts.get(id);
        if text.is_none() {
            let block = ix.saturating_sub(TEXT_BEHIND)..ix + TEXT_AHEAD;
            self.texts
                .request(block.filter_map(|r| self.history.row(r).map(|v| v.id)));
        }
        text
    }
}

/// Rows read per block when text is missing: a screen or two each way,
/// more ahead since the next miss is usually further down.
const TEXT_BEHIND: usize = 64;
const TEXT_AHEAD: usize = 192;

pub(super) fn history_rows(data: Rc<Rows>) -> RowRenderer {
    Rc::new(move |ix, selected, _window, cx| {
        let t = theme::current(cx);
        let (Some(row), Some(layout)) = (data.history.row(ix), data.layout(ix)) else {
            return div().into_any_element();
        };
        let is_head = data.head == Some(row.id);
        let station = if is_head {
            Station::Head
        } else if row.parents.len() > 1 {
            Station::Merge
        } else {
            Station::Commit
        };
        let ink = t.lane_ink(layout.node_color as usize);
        let pills = data.pills.get(&row.id).cloned().unwrap_or_default();
        let width = graph::column_width(data.history.max_width());
        let sha: String = row.id.to_hex_with_len(7).to_string();
        let menu = data.menu.clone();
        let compared = data.compare == Some(row.id);
        let text = data.text(ix, &row.id);
        div()
            .when(compared, |d| {
                d.relative()
                    .bg(Rgba {
                        a: t.selection.a * 0.5,
                        ..t.selection
                    })
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .bottom_0()
                            .w(px(4.))
                            .bg(t.cobalt),
                    )
            })
            .when_some(menu, |d, menu| {
                let control_click = menu.clone();
                d.on_mouse_down(MouseButton::Right, move |e: &MouseDownEvent, window, cx| {
                    menu(ix, e.position, window, cx)
                })
                .on_mouse_down(
                    MouseButton::Left,
                    move |e: &MouseDownEvent, window, cx| {
                        if e.modifiers.control {
                            cx.stop_propagation();
                            control_click(ix, e.position, window, cx)
                        }
                    },
                )
            })
            .size_full()
            .flex()
            .items_center()
            .pr(px(16.))
            .child(graph::graph_cell(layout, station, data.current, width, t))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .overflow_hidden()
                    .children(pills.iter().map(|p| pill(p, ink, &t)))
                    .child(match &text {
                        Some(text) => div()
                            .min_w_0()
                            .truncate()
                            .text_color(t.text)
                            .when(is_head || selected, |d| d.font_weight(FontWeight::SEMIBOLD))
                            .child(SharedString::from(text.summary.clone())),
                        // Varied by row like the Loading skeleton (38-62%).
                        None => placeholder(&t, relative(0.38 + 0.08 * (ix % 4) as f32)),
                    }),
            )
            .child(match &text {
                Some(text) => {
                    cell(AUTHOR_W, t.muted).child(SharedString::from(text.author.clone()))
                }
                None => cell(AUTHOR_W, t.muted).child(placeholder(&t, relative(0.6))),
            })
            .child(match &text {
                Some(text) if !text.readable => cell(DATE_W, t.muted),
                Some(text) => {
                    cell(DATE_W, t.muted).child(relative_date(text.time, text.offset, now_secs()))
                }
                None => cell(DATE_W, t.muted).child(placeholder(&t, relative(0.5))),
            })
            .child(
                cell(SHA_W, t.muted)
                    .font(fonts::mono())
                    .text_size(px(type_scale::SMALL_SIZE))
                    .child(sha),
            )
            .into_any_element()
    })
}

/// Local branches are filled in their line's ink; remotes (cobalt) and tags
/// (muted) are outlined, so a hue is never the only cue.
fn pill(p: &Pill, ink: theme::Ink, t: &Theme) -> Div {
    let base = div()
        .flex_none()
        .h(px(19.))
        .px(px(7.))
        .flex()
        .items_center()
        .rounded(metrics::PILL_RADIUS)
        .border_1()
        .text_size(px(type_scale::SMALL_SIZE))
        .font_weight(FontWeight::SEMIBOLD)
        .child(p.label.clone());
    match p.kind {
        PillKind::Head | PillKind::Local => base
            .bg(ink.pill)
            .border_color(ink.pill)
            .text_color(ink.pill_text),
        PillKind::Remote => base.border_color(t.cobalt).text_color(t.text),
        PillKind::Tag => base.border_color(t.muted).text_color(t.text),
    }
}

/// A skeleton bar standing in for text not read yet, like the Loading
/// state's rows.
fn placeholder(t: &Theme, width: DefiniteLength) -> Div {
    div()
        .flex_none()
        .w(width)
        .h(px(10.))
        .rounded(px(3.))
        .bg(t.raised)
}

fn cell(width: f32, color: Rgba) -> Div {
    div().w(px(width)).flex_none().truncate().text_color(color)
}
