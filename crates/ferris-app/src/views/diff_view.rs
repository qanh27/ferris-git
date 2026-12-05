//! `DiffView`: one file's unified diff with line numbers, add/delete tints and
//! syntax colours. Rows are virtualised, so a 20k-line diff costs only the
//! rows on screen; highlighting runs off the UI thread and is cached by blob
//! id.
//!
//! Read-only in History. In File Status it is stageable: hunk buttons, a line
//! selection and a selection bar, which emit patches as [`DiffEvent`]s.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use ferris_core::{ApplyTarget, FileDiff, LineKind, Oid, Patch};
use ferris_diff::{Rule, Selection, build_patch, changed_words};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::actions::{
    ClearSelection, DIFF_CONTEXT, ExtendNext, ExtendPrev, SelectNext, SelectPrev, ToggleStage,
};
use crate::fonts;
use crate::format::thousands;
use crate::theme::{self, Theme, fonts as type_scale, metrics};
use crate::views::details::{display_path, tag};
use crate::views::highlight::{self, BlobSpans};

/// Diffs with more lines than this show a "Show anyway" note first.
pub const LARGE_LINES: usize = 5_000;
const HEADER_HEIGHT: Pixels = px(36.);
const NUMBER_W: Pixels = px(44.);
const SIGN_W: Pixels = px(16.);

pub type BlobReader = Arc<dyn Fn(Oid) -> ferris_core::Result<Vec<u8>> + Send + Sync>;

/// Which list a stageable diff belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageSide {
    /// HEAD → index: lines can be unstaged.
    Staged,
    /// Index → working tree: lines can be staged or discarded.
    Unstaged,
}

/// What a stageable diff asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffEvent {
    /// Apply to the index (stage, or unstage when reversed).
    Apply { patch: Patch, target: ApplyTarget },
    /// Discard these lines from the working tree (backed up first).
    DiscardLines(Patch),
}

impl EventEmitter<DiffEvent> for DiffView {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Act {
    /// Stage on the unstaged side, unstage on the staged side.
    Move,
    Discard,
}

/// A changed line, as `(hunk, line)` indexes into the file diff.
type At = (usize, usize);

#[derive(Debug, Clone)]
enum Row {
    Hunk {
        header: SharedString,
        hunk: usize,
    },
    Line {
        kind: LineKind,
        old_no: Option<u32>,
        new_no: Option<u32>,
        text: SharedString,
        at: At,
        /// Byte ranges of `text` that changed against the paired line.
        words: Vec<Range<usize>>,
    },
}

impl Row {
    /// The line's position, if it is a changed line (the selectable ones).
    fn changed(&self) -> Option<At> {
        match self {
            Row::Line { kind, at, .. } if *kind != LineKind::Context => Some(*at),
            _ => None,
        }
    }
}

/// What VoiceOver reads for a row: the hunk header, or the line with its
/// number and whether it was added or deleted ("Added line 12: let x = 1;").
fn spoken(row: &Row) -> String {
    match row {
        Row::Hunk { header, .. } => header.to_string(),
        Row::Line {
            kind,
            old_no,
            new_no,
            text,
            ..
        } => {
            let (what, no) = match kind {
                LineKind::Add => ("Added line", *new_no),
                LineKind::Delete => ("Deleted line", *old_no),
                LineKind::Context => ("Line", new_no.or(*old_no)),
            };
            let text = text.trim_end();
            match no {
                Some(n) if text.is_empty() => format!("{what} {n}, blank"),
                Some(n) => format!("{what} {n}: {text}"),
                None => format!("{what}: {text}"),
            }
        }
    }
}

/// The changed lines between rows `a` and `b`, both included, either order.
fn span(rows: &[Row], a: usize, b: usize) -> BTreeSet<At> {
    let (lo, hi) = (a.min(b), a.max(b).min(rows.len().saturating_sub(1)));
    rows.get(lo..=hi)
        .unwrap_or_default()
        .iter()
        .filter_map(Row::changed)
        .collect()
}

/// Changed-word ranges for each line of a hunk: in a run of deleted lines
/// followed by added lines, the n-th deleted line pairs with the n-th added.
fn word_marks(kinds: &[LineKind], texts: &[String]) -> Vec<Vec<Range<usize>>> {
    let mut marks = vec![Vec::new(); texts.len()];
    let mut i = 0;
    while i < kinds.len() {
        if kinds[i] != LineKind::Delete {
            i += 1;
            continue;
        }
        let dels = i;
        while i < kinds.len() && kinds[i] == LineKind::Delete {
            i += 1;
        }
        let adds = i;
        while i < kinds.len() && kinds[i] == LineKind::Add {
            i += 1;
        }
        for (d, a) in (dels..adds).zip(adds..i) {
            if let Some((old, new)) = changed_words(&texts[d], &texts[a]) {
                marks[d] = old;
                marks[a] = new;
            }
        }
    }
    marks
}

fn rows(file: &FileDiff, words: bool) -> Vec<Row> {
    let mut out = Vec::with_capacity(file.hunks.iter().map(|h| h.lines.len() + 1).sum());
    for (hunk, h) in file.hunks.iter().enumerate() {
        let texts: Vec<String> = h.lines.iter().map(|l| l.text().into_owned()).collect();
        let kinds: Vec<LineKind> = h.lines.iter().map(|l| l.kind).collect();
        let mut marks = if words {
            word_marks(&kinds, &texts)
        } else {
            vec![Vec::new(); texts.len()]
        };
        out.push(Row::Hunk {
            header: format!(
                "@@ -{},{} +{},{} @@",
                h.old_start, h.old_lines, h.new_start, h.new_lines
            )
            .into(),
            hunk,
        });
        out.extend(
            h.lines
                .iter()
                .zip(texts)
                .enumerate()
                .map(|(i, (l, text))| Row::Line {
                    kind: l.kind,
                    old_no: l.old_no,
                    new_no: l.new_no,
                    text: text.into(),
                    at: (hunk, i),
                    words: std::mem::take(&mut marks[i]),
                }),
        );
    }
    out
}

/// Highlighted blobs kept for flipping between files. Each holds a span
/// list per line, so a long session must not keep them all.
const SPANS_KEPT: usize = 32;

/// Past `SPANS_KEPT`, keep only the open file's blobs.
/// A blob's highlighted lines, from the top.
#[derive(Clone)]
struct Highlighted {
    spans: BlobSpans,
    /// Every line of the blob, not just the first ones a diff needed.
    whole: bool,
}

impl Highlighted {
    fn covers(&self, lines: usize) -> bool {
        self.whole || self.spans.len() >= lines
    }
}

/// The last line each side of `file` shows (1-based, so a count of lines to
/// highlight): nothing below it is drawn, so it needn't be highlighted.
fn last_shown_lines(file: &FileDiff) -> (usize, usize) {
    file.hunks.iter().fold((0, 0), |(old, new), h| {
        (
            old.max((h.old_start + h.old_lines) as usize),
            new.max((h.new_start + h.new_lines) as usize),
        )
    })
}

fn evict<V>(spans: &mut HashMap<(Oid, PathBuf), V>, open: &[Option<Oid>]) {
    if spans.len() > SPANS_KEPT {
        spans.retain(|(id, _), _| open.contains(&Some(*id)));
    }
}

pub struct DiffView {
    pub(crate) file: Option<Arc<FileDiff>>,
    rows: Arc<Vec<Row>>,
    /// The user chose "Show anyway" for this large file.
    show_large: bool,
    /// Highlighted blobs; `None` when a blob cannot be highlighted.
    /// By blob and path: the grammar comes from the path, so the same
    /// content as `a.txt` and as `a.rs` is highlighted twice.
    spans: HashMap<(Oid, PathBuf), Option<Highlighted>>,
    pending: HashSet<(Oid, PathBuf)>,
    read_blob: BlobReader,
    scroll: UniformListScrollHandle,
    /// `Some` makes the diff stageable.
    stage: Option<StageSide>,
    selection: BTreeSet<At>,
    /// The row shift-click and drags extend from.
    anchor: Option<usize>,
    /// The diff lines were staged, unstaged or discarded from, until a new
    /// one replaces it. Acting on it again would build a patch from stale
    /// lines, which `git apply` can land on an identical block elsewhere.
    /// Kept by identity, so showing another file and coming back to the
    /// same (stale) diff still refuses.
    acted: Option<Arc<FileDiff>>,
    /// The row the keys move from: the last line pressed or moved to.
    cursor: Option<usize>,
    dragging: bool,
    pub(crate) focus: FocusHandle,
    /// The settings that shape the rows, as last applied.
    words: bool,
    /// The file was given while whitespace was ignored: its hunks don't
    /// apply, even after the setting goes off and until the plain diff comes.
    file_ignores_whitespace: bool,
    _settings: Subscription,
}

impl DiffView {
    pub fn new(read_blob: BlobReader, cx: &mut Context<Self>) -> Self {
        let settings = cx.observe_global::<crate::settings::Settings>(|this: &mut Self, cx| {
            let words = crate::settings::get(cx).diff.highlight_words;
            if words != this.words {
                this.words = words;
                this.rows = Arc::new(
                    this.file
                        .as_deref()
                        .map(|f| rows(f, words))
                        .unwrap_or_default(),
                );
            }
            if !this.stageable(cx) {
                this.clear_selection(cx);
            }
            cx.notify();
        });
        Self {
            words: crate::settings::get(cx).diff.highlight_words,
            file_ignores_whitespace: crate::settings::get(cx).diff.ignore_whitespace,
            _settings: settings,
            stage: None,
            selection: BTreeSet::new(),
            anchor: None,
            acted: None,
            cursor: None,
            dragging: false,
            focus: cx.focus_handle(),
            file: None,
            rows: Arc::default(),
            show_large: dev_show_large(),
            spans: HashMap::new(),
            pending: HashSet::new(),
            read_blob,
            scroll: UniformListScrollHandle::new(),
        }
    }

    /// Show `file`, or nothing.
    pub fn set_file(&mut self, file: Option<Arc<FileDiff>>, cx: &mut Context<Self>) {
        // Content equal to a plain diff's is a plain diff, so this is set
        // before the same-content return below.
        self.file_ignores_whitespace = crate::settings::get(cx).diff.ignore_whitespace;
        // A reload with the same content keeps the scroll and selection.
        let same = match (&self.file, &file) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a == b,
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        let words = self.words;
        self.rows = Arc::new(file.as_deref().map(|f| rows(f, words)).unwrap_or_default());
        self.file = file;
        self.clear_selection(cx);
        if let (Some(_), Some((a, b))) = (self.stage, dev_select()) {
            self.selection = span(&self.rows, a, b);
            if std::env::var_os("FERRIS_SNAPSHOT_CONFIRM").is_some() {
                self.act_on_selection(Act::Discard, cx);
            }
        }
        self.show_large = dev_show_large();
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.request_highlights(cx);
        cx.notify();
    }

    /// Whether lines and hunks can be staged now: not while whitespace is
    /// ignored, since those hunks don't apply as patches, nor for a file
    /// that became a symlink (or back), staged only whole.
    fn stageable(&self, cx: &App) -> bool {
        self.stage.is_some()
            && self.file.as_ref().is_none_or(|f| f.line_stageable())
            && !self.file_ignores_whitespace
            && !crate::settings::get(cx).diff.ignore_whitespace
    }

    /// Make the diff stageable for `side`, or read-only.
    pub fn set_stage(&mut self, side: Option<StageSide>, cx: &mut Context<Self>) {
        if self.stage != side {
            self.stage = side;
            self.clear_selection(cx);
            cx.notify();
        }
    }

    fn clear_selection(&mut self, cx: &mut Context<Self>) {
        self.anchor = None;
        self.cursor = None;
        self.dragging = false;
        if !std::mem::take(&mut self.selection).is_empty() {
            cx.notify();
        }
    }

    /// A mouse press on row `ix`.
    fn press(
        &mut self,
        ix: usize,
        modifiers: Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        let Some(at) = self.rows.get(ix).and_then(Row::changed) else {
            return;
        };
        self.cursor = Some(ix);
        if modifiers.shift
            && let Some(anchor) = self.anchor
        {
            self.selection = span(&self.rows, anchor, ix);
            self.dragging = true;
        } else if modifiers.platform {
            if !self.selection.remove(&at) {
                self.selection.insert(at);
            }
            self.anchor = Some(ix);
        } else {
            self.selection = BTreeSet::from([at]);
            self.anchor = Some(ix);
            self.dragging = true;
        }
        cx.notify();
    }

    /// The mouse moved onto row `ix` with the button held.
    fn drag_to(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let (true, Some(anchor)) = (self.dragging, self.anchor) {
            let span = span(&self.rows, anchor, ix);
            if self.rows.get(ix).and_then(Row::changed).is_some() {
                self.cursor = Some(ix);
            }
            if span != self.selection {
                self.selection = span;
                cx.notify();
            }
        }
    }

    /// The next changed row after `from` (or before it), skipping context
    /// lines and hunk headers. With no `from`, the first (or last) one.
    fn step(&self, from: Option<usize>, down: bool) -> Option<usize> {
        let changed = |&ix: &usize| self.rows[ix].changed().is_some();
        match (from, down) {
            (None, true) => (0..self.rows.len()).find(changed),
            (None, false) => (0..self.rows.len()).rev().find(changed),
            (Some(ix), true) => (ix + 1..self.rows.len()).find(changed),
            (Some(ix), false) => (0..ix.min(self.rows.len())).rev().find(changed),
        }
    }

    /// Move the line cursor one changed line; `extend` grows the selection
    /// from its anchor instead of replacing it.
    fn move_cursor(&mut self, down: bool, extend: bool, cx: &mut Context<Self>) {
        if self.stage.is_none() || self.is_held_back() {
            return;
        }
        let Some(ix) = self.step(self.cursor, down).or(self.cursor) else {
            return;
        };
        let Some(at) = self.rows[ix].changed() else {
            return;
        };
        self.cursor = Some(ix);
        match self.anchor.filter(|_| extend) {
            Some(anchor) => self.selection = span(&self.rows, anchor, ix),
            None => {
                self.selection = BTreeSet::from([at]);
                self.anchor = Some(ix);
            }
        }
        self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        cx.notify();
    }

    /// Space: stage (or unstage) the selected lines, as "Stage lines" does.
    fn stage_selected(&mut self, cx: &mut Context<Self>) {
        if !self.selection.is_empty() {
            self.act_on_selection(Act::Move, cx);
        }
    }

    /// Stage, unstage or discard `lines`, then clear the selection.
    fn act(&mut self, act: Act, lines: Selection, cx: &mut Context<Self>) {
        let (Some(file), Some(side)) = (self.file.clone(), self.stage) else {
            return;
        };
        if self.acted.as_ref().is_some_and(|a| Arc::ptr_eq(a, &file)) {
            return;
        }
        let event = match (side, act) {
            (StageSide::Unstaged, Act::Move) => build_patch(&file, &lines, Rule::KeepUnselectedOld)
                .map(|patch| DiffEvent::Apply {
                    patch,
                    target: ApplyTarget::Index,
                }),
            (StageSide::Staged, Act::Move) => build_patch(&file, &lines, Rule::KeepUnselectedNew)
                .map(|patch| DiffEvent::Apply {
                    patch,
                    target: ApplyTarget::IndexReverse,
                }),
            (StageSide::Unstaged, Act::Discard) => {
                build_patch(&file, &lines, Rule::KeepUnselectedNew).map(DiffEvent::DiscardLines)
            }
            (StageSide::Staged, Act::Discard) => return,
        };
        match event {
            Ok(event) => {
                // Wait for the new diff. (A discard asks first; cancelling
                // it calls `op_failed`.)
                self.acted = Some(file);
                cx.emit(event)
            }
            Err(e) => tracing::warn!("no patch: {e}"),
        }
        self.clear_selection(cx);
    }

    /// The op from the last action failed, so this diff is still current.
    pub fn op_failed(&mut self) {
        self.acted = None;
    }

    fn act_on_selection(&mut self, act: Act, cx: &mut Context<Self>) {
        let lines = self
            .selection
            .iter()
            .fold(Selection::new(), |s, &(h, l)| s.with_line(h, l));
        self.act(act, lines, cx);
    }

    fn act_on_hunk(&mut self, act: Act, hunk: usize, cx: &mut Context<Self>) {
        if let Some(file) = self.file.clone() {
            self.act(act, Selection::hunk(&file, hunk), cx);
        }
    }

    fn line_count(&self) -> usize {
        self.rows
            .iter()
            .filter(|r| matches!(r, Row::Line { .. }))
            .count()
    }

    fn is_held_back(&self) -> bool {
        !self.show_large && self.line_count() > LARGE_LINES
    }

    fn show_anyway(&mut self, cx: &mut Context<Self>) {
        self.show_large = true;
        self.request_highlights(cx);
        cx.notify();
    }

    /// Highlight both sides' blobs in the background, unless cached.
    fn request_highlights(&mut self, cx: &mut Context<Self>) {
        let Some(file) = self.file.clone() else {
            return;
        };
        if file.binary || file.hunks.is_empty() || self.is_held_back() {
            return;
        }
        let ids = [file.old_id, file.new_id];
        evict(&mut self.spans, &ids);
        let path: PathBuf = file.path().cloned().unwrap_or_default();
        let (need_old, need_new) = last_shown_lines(&file);
        for (id, upto) in [(file.old_id, need_old), (file.new_id, need_new)] {
            let Some(id) = id else { continue };
            let key = (id, path.clone());
            let done = match self.spans.get(&key) {
                Some(Some(h)) => h.covers(upto),
                Some(None) => true, // can't be highlighted
                None => false,
            };
            if done || !self.pending.insert(key.clone()) {
                continue;
            }
            let read = self.read_blob.clone();
            let path = path.clone();
            let job = cx.background_executor().spawn(async move {
                let started = std::time::Instant::now();
                let blob = read(id).ok()?;
                let _log = Log(id, started);
                let first = highlight::lines(&blob[..blob.len().min(512)]);
                let syntax = highlight::syntax_for(&path, first.first().map_or("", |s| s))?;
                let spans = highlight::highlight(&blob, syntax, upto)?;
                Some(Highlighted {
                    whole: spans.len() < upto,
                    spans: Arc::new(spans),
                })
            });
            cx.spawn(async move |this, cx| {
                let spans = job.await;
                this.update(cx, |this, cx| {
                    this.pending.remove(&key);
                    this.spans.insert(key, spans);
                    // The file shown may have changed meanwhile and need
                    // more of this blob, or the other one.
                    this.request_highlights(cx);
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    fn header(&self, file: &FileDiff, t: &Theme, whitespace_ignored: bool) -> Div {
        let (letter, ink) = tag(&file.status, t);
        let change = ferris_core::FileChange {
            path: file.path().cloned().unwrap_or_default(),
            status: file.status.clone(),
        };
        div()
            .h(HEADER_HEIGHT)
            .flex_none()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(14.))
            .border_b_1()
            .border_color(t.rule)
            .child(
                div()
                    .size(px(18.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(metrics::PILL_RADIUS)
                    .border_1()
                    .border_color(ink)
                    .text_color(ink)
                    .text_size(px(11.))
                    .font_weight(FontWeight::BOLD)
                    .child(letter),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font(fonts::mono())
                    .text_size(px(type_scale::SMALL_SIZE))
                    .text_color(t.text)
                    .child(display_path(&change)),
            )
            .when(!file.binary, |d| {
                d.child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .font(fonts::mono())
                        .text_size(px(type_scale::SMALL_SIZE))
                        .child(
                            div()
                                .text_color(t.add_fg)
                                .child(format!("+{}", file.additions())),
                        )
                        .child(
                            div()
                                .text_color(t.del_fg)
                                .child(format!("−{}", file.deletions())),
                        )
                        .when(whitespace_ignored, |d| {
                            d.child(
                                div()
                                    .font(fonts::ui(FontWeight::NORMAL))
                                    .text_color(t.faint)
                                    .child("Whitespace ignored"),
                            )
                        }),
                )
            })
    }

    fn note(&self, file: &FileDiff, t: &Theme, cx: &mut Context<Self>) -> Option<Div> {
        let centred = || {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(12.))
                .text_color(t.muted)
        };
        if file.binary {
            return Some(centred().child("Binary file. Not shown."));
        }
        if file.hunks.is_empty() {
            let mode = match (file.old_mode, file.new_mode) {
                (Some(a), Some(b)) if a != b => Some(format!("Mode {a:o} → {b:o}")),
                _ => None,
            };
            return Some(
                centred()
                    .child("No content changes.")
                    .when_some(mode, |d, m| d.child(div().font(fonts::mono()).child(m))),
            );
        }
        if self.is_held_back() {
            let lines = self.line_count();
            return Some(
                centred()
                    .child(format!("Large diff: {} lines.", thousands(lines)))
                    .child(
                        div()
                            .id("show-anyway")
                            .tab_index(0)
                            .h(px(28.))
                            .px(px(12.))
                            .flex()
                            .items_center()
                            .rounded(metrics::RADIUS)
                            .bg(t.raised)
                            .border_1()
                            .border_color(t.rule)
                            .text_color(t.text)
                            .cursor_pointer()
                            .hover(|s| s.bg(t.rule))
                            .focus_visible(|s| s.border_color(t.cobalt))
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| this.show_anyway(cx)),
                            )
                            .child("Show anyway"),
                    ),
            );
        }
        None
    }

    fn selection_bar(&self, t: &Theme, cx: &mut Context<Self>) -> Option<Div> {
        let side = self.stage.filter(|_| self.stageable(cx))?;
        let n = self.selection.len();
        if n == 0 {
            return None;
        }
        let act = |act: Act| {
            cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                this.act_on_selection(act, cx)
            })
        };
        Some(
            div()
                .h(px(40.))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(14.))
                .bg(t.raised)
                .border_b_1()
                .border_color(t.rule)
                .child(div().text_color(t.muted).child(match n {
                    1 => "1 line selected".to_owned(),
                    n => format!("{n} lines selected"),
                }))
                .child(div().flex_1())
                .child(
                    bar_button(t, "clear-lines", "Clear", t.muted, false).on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.clear_selection(cx)),
                    ),
                )
                .when(side == StageSide::Unstaged, |d| {
                    d.child(
                        bar_button(t, "discard-lines", "Discard lines", t.del_fg, false)
                            .on_click(act(Act::Discard)),
                    )
                })
                .child(
                    bar_button(
                        t,
                        "move-lines",
                        match side {
                            StageSide::Unstaged => "Stage lines",
                            StageSide::Staged => "Unstage lines",
                        },
                        t.on_cobalt,
                        true,
                    )
                    .on_click(act(Act::Move)),
                ),
        )
    }

    fn body(&self, file: &FileDiff, t: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.rows.clone();
        let stage = self.stage.filter(|_| self.stageable(cx));
        let settings = crate::settings::get(cx);
        let height = px(settings.diff_row_height());
        let code_size = px(f32::from(settings.code_size));
        let selection = Rc::new(self.selection.clone());
        let view = cx.entity().downgrade();
        // The key `request_highlights` used.
        let path: PathBuf = file.path().cloned().unwrap_or_default();
        let old = file
            .old_id
            .and_then(|id| self.spans.get(&(id, path.clone())).cloned().flatten())
            .map(|h| h.spans);
        let new = file
            .new_id
            .and_then(|id| self.spans.get(&(id, path.clone())).cloned().flatten())
            .map(|h| h.spans);
        let list = uniform_list("diff-rows", rows.len(), move |range, _, _| {
            range
                .map(|ix| {
                    let r = &rows[ix];
                    let selected = r.changed().is_some_and(|at| selection.contains(&at));
                    let el = row(r, old.as_ref(), new.as_ref(), &t, selected, height)
                        .id(("diff-row", ix))
                        .role(match r {
                            Row::Hunk { .. } => Role::Heading,
                            Row::Line { .. } => Role::ListItem,
                        })
                        .aria_label(spoken(r))
                        .when(r.changed().is_some(), |d| d.aria_selected(selected));
                    let Some(side) = stage else {
                        return el.into_any_element();
                    };
                    match r {
                        Row::Hunk { hunk, .. } => {
                            let hunk = *hunk;
                            let on = |act: Act| {
                                let view = view.clone();
                                move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                                    view.update(cx, |this, cx| this.act_on_hunk(act, hunk, cx))
                                        .ok();
                                }
                            };
                            let (label, id) = match side {
                                StageSide::Unstaged => ("Stage hunk", "stage-hunk"),
                                StageSide::Staged => ("Unstage hunk", "unstage-hunk"),
                            };
                            el.when(side == StageSide::Unstaged, |d| {
                                d.child(
                                    hunk_button(&t, "discard-hunk", hunk, "Discard hunk", t.del_fg)
                                        .on_click(on(Act::Discard)),
                                )
                            })
                            .child(
                                hunk_button(&t, id, hunk, label, t.muted).on_click(on(Act::Move)),
                            )
                            .into_any_element()
                        }
                        Row::Line { .. } => {
                            let down = view.clone();
                            let moved = view.clone();
                            el.on_mouse_down(MouseButton::Left, move |e, window, cx| {
                                down.update(cx, |this, cx| this.press(ix, e.modifiers, window, cx))
                                    .ok();
                            })
                            .on_mouse_move(move |e, _, cx| {
                                if e.pressed_button == Some(MouseButton::Left) {
                                    moved.update(cx, |this, cx| this.drag_to(ix, cx)).ok();
                                }
                            })
                            .into_any_element()
                        }
                    }
                })
                .collect()
        })
        .track_scroll(&self.scroll)
        .size_full()
        .font(fonts::mono())
        .text_size(code_size);
        let stop = |this: &mut Self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>| {
            this.dragging = false
        };
        div()
            .id("diff")
            .role(Role::List)
            .aria_label(format!(
                "Changes in {}",
                file.path()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default()
            ))
            .flex_1()
            .min_h_0()
            .on_mouse_up(MouseButton::Left, cx.listener(stop))
            .on_mouse_up_out(MouseButton::Left, cx.listener(stop))
            .child(list)
            .child(crate::widgets::controls::scrollbar(&t, &self.scroll))
    }
}

/// Snapshot builds log how long each blob took to highlight.
struct Log(Oid, std::time::Instant);

impl Drop for Log {
    fn drop(&mut self) {
        if cfg!(feature = "snapshot") {
            eprintln!(
                "highlight {} {:?}",
                self.0.to_hex_with_len(7),
                self.1.elapsed()
            );
        }
    }
}

/// Dev aid (snapshot builds): `FERRIS_DIFF_SELECT=2-5` selects the changed
/// lines in rows 2 to 5 of a stageable diff, to show the selection bar.
/// With `FERRIS_SNAPSHOT_CONFIRM=1` it then asks to discard them, to show the
/// confirm dialog.
fn dev_select() -> Option<(usize, usize)> {
    if !cfg!(feature = "snapshot") {
        return None;
    }
    let v = std::env::var("FERRIS_DIFF_SELECT").ok()?;
    let (a, b) = v.split_once('-')?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

/// Dev aid (snapshot builds): `FERRIS_DIFF_SHOW_LARGE=1` skips the large-diff note.
fn dev_show_large() -> bool {
    cfg!(feature = "snapshot") && std::env::var_os("FERRIS_DIFF_SHOW_LARGE").is_some()
}

fn number(n: Option<u32>, t: &Theme) -> Div {
    div()
        .w(NUMBER_W)
        .flex_none()
        .pr(px(8.))
        .flex()
        .justify_end()
        .text_color(t.faint)
        .when_some(n, |d, n| d.child(n.to_string()))
}

/// Syntax colours and changed-word backgrounds as one sorted list of
/// non-overlapping ranges, as `StyledText` takes them.
fn merge_highlights(
    syntax: Vec<(Range<usize>, HighlightStyle)>,
    words: &[Range<usize>],
    word_bg: Hsla,
) -> Vec<(Range<usize>, HighlightStyle)> {
    if words.is_empty() {
        return syntax;
    }
    let mut cuts: Vec<usize> = syntax
        .iter()
        .map(|(r, _)| r)
        .chain(words)
        .flat_map(|r| [r.start, r.end])
        .collect();
    cuts.sort_unstable();
    cuts.dedup();
    let mut out = Vec::new();
    for pair in cuts.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let color = syntax
            .iter()
            .find(|(r, _)| r.start <= a && b <= r.end)
            .and_then(|(_, s)| s.color);
        let background_color = words
            .iter()
            .any(|r| r.start <= a && b <= r.end)
            .then_some(word_bg);
        if color.is_some() || background_color.is_some() {
            out.push((
                a..b,
                HighlightStyle {
                    color,
                    background_color,
                    ..Default::default()
                },
            ));
        }
    }
    out
}

fn row(
    row: &Row,
    old: Option<&BlobSpans>,
    new: Option<&BlobSpans>,
    t: &Theme,
    selected: bool,
    height: Pixels,
) -> Div {
    match row {
        Row::Hunk { header, .. } => div()
            .w_full()
            .h(height)
            .flex()
            .items_center()
            .pl(NUMBER_W * 2. + SIGN_W)
            .pr(px(8.))
            .bg(t.raised)
            .text_color(t.faint)
            .child(div().flex_1().child(header.clone())),
        Row::Line {
            kind,
            old_no,
            new_no,
            text,
            words,
            ..
        } => {
            // Context and deleted lines come from the old blob, added lines
            // from the new one.
            let (spans, no) = match kind {
                LineKind::Add => (new, *new_no),
                _ => (old, *old_no),
            };
            let highlights: Vec<_> = spans
                .zip(no)
                .and_then(|(s, n)| s.get(n.checked_sub(1)? as usize))
                .map(|line| {
                    line.iter()
                        .filter(|(r, _)| {
                            r.end <= text.len()
                                && text.is_char_boundary(r.start)
                                && text.is_char_boundary(r.end)
                        })
                        .map(|(r, tok)| {
                            (
                                r.clone(),
                                HighlightStyle {
                                    color: Some(tok.color(t).into()),
                                    ..Default::default()
                                },
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
            let word_bg = match kind {
                LineKind::Add => t.add_word,
                _ => t.del_word,
            };
            let highlights = merge_highlights(highlights, words, word_bg.into());
            let (bg, sign, sign_color) = match kind {
                LineKind::Add => (Some(t.add_bg), "+", t.add_fg),
                LineKind::Delete => (Some(t.del_bg), "−", t.del_fg),
                LineKind::Context => (None, "", t.faint),
            };
            div()
                .w_full()
                .h(height)
                .relative()
                .flex()
                .items_center()
                .when_some(bg, |d, bg| d.bg(bg))
                .when(selected, |d| {
                    d.bg(t.selection).child(
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .bottom_0()
                            .w(px(6.))
                            .bg(t.cobalt),
                    )
                })
                .child(number(*old_no, t))
                .child(number(*new_no, t))
                .child(
                    div()
                        .w(SIGN_W)
                        .flex_none()
                        .text_color(sign_color)
                        .child(sign),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_color(t.code)
                        .child(StyledText::new(text.clone()).with_highlights(highlights)),
                )
        }
    }
}

/// A compact text button for hunk header rows.
fn hunk_button(
    t: &Theme,
    id: &'static str,
    hunk: usize,
    label: &'static str,
    ink: Rgba,
) -> Stateful<Div> {
    crate::widgets::controls::focus_ring(div().id((id, hunk)), t)
        .role(Role::Button)
        .aria_label(label)
        .h(px(18.))
        // 6px less the focus ring's reserved 2px.
        .px(px(4.))
        .flex()
        .items_center()
        .rounded(metrics::RADIUS)
        .font(fonts::ui(FontWeight::MEDIUM))
        .text_size(px(11.5))
        .text_color(ink)
        .cursor_pointer()
        .hover(|s| s.bg(t.rule))
        .child(label)
}

/// A selection-bar button; `primary` is the cobalt one.
fn bar_button(
    t: &Theme,
    id: &'static str,
    label: &'static str,
    ink: Rgba,
    primary: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .tab_index(0)
        .h(px(26.))
        .px(px(10.))
        .flex()
        .items_center()
        .rounded(metrics::RADIUS)
        .border_2()
        .border_color(transparent_black())
        .focus_visible(|s| s.border_color(t.cobalt))
        .text_size(px(type_scale::SMALL_SIZE))
        .cursor_pointer()
        .when(primary, |d| {
            d.bg(t.cobalt)
                .text_color(t.on_cobalt)
                .font_weight(FontWeight::SEMIBOLD)
        })
        .when(!primary, |d| d.text_color(ink).hover(|s| s.bg(t.rule)))
        .child(label)
}

impl Render for DiffView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme::current(cx);
        let Some(file) = self.file.clone() else {
            return div().size_full();
        };
        let note = self.note(&file, &t, cx);
        let bar = self.selection_bar(&t, cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .key_context(DIFF_CONTEXT)
            .track_focus(&self.focus)
            // The list ring: always there, transparent until focused, so
            // focusing the diff never shifts its lines.
            .border_1()
            .border_color(if self.focus.is_focused(window) {
                t.cobalt
            } else {
                transparent_black().into()
            })
            .on_action(cx.listener(|this, _: &ClearSelection, _, cx| this.clear_selection(cx)))
            .when(self.stageable(cx), |d| {
                // Only when the diff itself has focus: on a focused button
                // in the selection bar, Space must press that button.
                fn own<A: Action>(
                    f: impl Fn(&mut DiffView, &mut Context<DiffView>) + 'static,
                ) -> impl Fn(&mut DiffView, &A, &mut Window, &mut Context<DiffView>)
                {
                    move |this, _, window, cx| {
                        if this.focus.is_focused(window) {
                            f(this, cx)
                        } else {
                            cx.propagate()
                        }
                    }
                }
                d.tab_index(0)
                    .on_action(
                        cx.listener(own::<SelectNext>(|v, cx| v.move_cursor(true, false, cx))),
                    )
                    .on_action(
                        cx.listener(own::<SelectPrev>(|v, cx| v.move_cursor(false, false, cx))),
                    )
                    .on_action(
                        cx.listener(own::<ExtendNext>(|v, cx| v.move_cursor(true, true, cx))),
                    )
                    .on_action(
                        cx.listener(own::<ExtendPrev>(|v, cx| v.move_cursor(false, true, cx))),
                    )
                    .on_action(cx.listener(own::<ToggleStage>(|v, cx| v.stage_selected(cx))))
            })
            .child(self.header(&file, &t, crate::settings::get(cx).diff.ignore_whitespace))
            .children(bar)
            .map(|d| match note {
                Some(note) => d.child(note),
                None => d.child(self.body(&file, t, cx)),
            })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    #[test]
    fn only_the_lines_a_diff_shows_are_highlighted() {
        let hunk = |old_start, old_lines, new_start, new_lines| ferris_core::Hunk {
            old_start,
            old_lines,
            new_start,
            new_lines,
            lines: Vec::new(),
        };
        let mut file = super::tests::two_hunks();
        file.hunks = vec![hunk(41, 6, 41, 9), hunk(7650, 7, 7653, 7)];
        assert_eq!(super::last_shown_lines(&file), (7657, 7660));
        let h = super::Highlighted {
            spans: std::sync::Arc::new(vec![Vec::new(); 50]),
            whole: false,
        };
        assert!(h.covers(50) && !h.covers(51), "a later diff may need more");
        assert!(super::Highlighted { whole: true, ..h }.covers(10_000));
    }

    #[test]
    fn the_highlight_cache_keeps_only_the_open_file_once_full() {
        use ferris_core::Oid;
        let id = |n: u8| Oid::from_hex(format!("{n:040x}").as_bytes()).unwrap();
        let key = |n: u8| (id(n), std::path::PathBuf::from("a.rs"));
        let mut spans: std::collections::HashMap<_, ()> = (0..=super::SPANS_KEPT as u8)
            .map(|n| (key(n), ()))
            .collect();
        let open = [Some(id(3)), None];
        super::evict(&mut spans, &open);
        assert_eq!(spans.keys().cloned().collect::<Vec<_>>(), [key(3)]);
        spans.extend((10..20).map(|n| (key(n), ())));
        super::evict(&mut spans, &open);
        assert_eq!(spans.len(), 11, "under the cap, nothing goes");
    }

    // Not `super::*`: gpui_kit's `test` macro would shadow `#[test]`.
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::Arc;

    use super::{
        DiffEvent, DiffView, LARGE_LINES, Row, StageSide, merge_highlights, rows, span, word_marks,
    };
    use crate::format::thousands;
    use ferris_core::{ApplyTarget, ChangeKind, DiffLine, FileDiff, Hunk, LineKind};
    use ferris_diff::{Rule, Selection, build_patch};
    use gpui_kit::{HighlightStyle, Modifiers, TestAppContext, VisualTestContext};

    fn line(kind: LineKind, old_no: Option<u32>, new_no: Option<u32>, text: &str) -> DiffLine {
        DiffLine {
            kind,
            old_no,
            new_no,
            content: text.as_bytes().to_vec(),
            no_newline: false,
        }
    }

    /// Two hunks: rows 0 (header), 1 ctx, 2 -b, 3 +B, 4 ctx; 5 (header),
    /// 6 -x, 7 +X, 8 +Y.
    #[test]
    fn rows_read_with_their_number_and_change() {
        let spoken: Vec<String> = super::rows(&two_hunks(), false)
            .iter()
            .take(5)
            .map(super::spoken)
            .collect();
        assert!(spoken[0].starts_with("@@ -1,3 +1,3 @@"), "{}", spoken[0]);
        assert_eq!(
            spoken[1..],
            [
                "Line 1: a",
                "Deleted line 2: b",
                "Added line 2: B",
                "Line 3: c"
            ]
        );
    }

    pub(crate) fn two_hunks() -> FileDiff {
        use LineKind::*;
        FileDiff {
            old_path: Some("f.txt".into()),
            new_path: Some("f.txt".into()),
            status: ChangeKind::Modified,
            old_mode: Some(0o100644),
            new_mode: Some(0o100644),
            old_id: None,
            new_id: None,
            binary: false,
            hunks: vec![
                Hunk {
                    old_start: 1,
                    old_lines: 3,
                    new_start: 1,
                    new_lines: 3,
                    lines: vec![
                        line(Context, Some(1), Some(1), "a"),
                        line(Delete, Some(2), None, "b"),
                        line(Add, None, Some(2), "B"),
                        line(Context, Some(3), Some(3), "c"),
                    ],
                },
                Hunk {
                    old_start: 10,
                    old_lines: 1,
                    new_start: 10,
                    new_lines: 2,
                    lines: vec![
                        line(Delete, Some(10), None, "x"),
                        line(Add, None, Some(10), "X"),
                        line(Add, None, Some(11), "Y"),
                    ],
                },
            ],
        }
    }

    #[test]
    fn deleted_and_added_lines_pair_up_for_word_marks() {
        use LineKind::{Add, Context, Delete};
        let texts: Vec<String> = [
            "same",
            "let a = 1;",
            "let b = 2;",
            "let a = 10;",
            "let c = 2;",
            "same",
            "new line",
        ]
        .map(String::from)
        .to_vec();
        let kinds = [Context, Delete, Delete, Add, Add, Context, Add];
        let marks = word_marks(&kinds, &texts);
        let show =
            |i: usize| -> Vec<&str> { marks[i].iter().map(|r| &texts[i][r.clone()]).collect() };
        assert_eq!(show(1), ["1"]);
        assert_eq!(show(3), ["10"]);
        assert_eq!(show(2), ["b"]);
        assert_eq!(show(4), ["c"]);
        assert!(marks[0].is_empty() && marks[5].is_empty());
        assert!(marks[6].is_empty(), "an added line with no partner");
        let r = rows(&two_hunks(), false);
        assert!(
            r.iter()
                .all(|r| !matches!(r, Row::Line { words, .. } if !words.is_empty()))
        );
    }

    #[test]
    fn word_backgrounds_split_syntax_colours() {
        let red = HighlightStyle {
            color: Some(gpui_kit::red()),
            ..Default::default()
        };
        let blue = HighlightStyle {
            color: Some(gpui_kit::blue()),
            ..Default::default()
        };
        let bg = gpui_kit::green();
        let merged = merge_highlights(
            vec![(0..3, red), (4..8, blue)],
            std::slice::from_ref(&(2..5)),
            bg,
        );
        let got: Vec<_> = merged
            .iter()
            .map(|(r, s)| (r.clone(), s.color, s.background_color.is_some()))
            .collect();
        assert_eq!(
            got,
            [
                (0..2, red.color, false),
                (2..3, red.color, true),
                (3..4, None, true),
                (4..5, blue.color, true),
                (5..8, blue.color, false),
            ]
        );
        assert_eq!(merge_highlights(vec![(0..3, red)], &[], bg), [(0..3, red)]);
    }

    #[test]
    fn span_takes_changed_lines_in_either_direction() {
        let r = rows(&two_hunks(), true);
        let all: Vec<_> = span(&r, 0, 8).into_iter().collect();
        assert_eq!(all, [(0, 1), (0, 2), (1, 0), (1, 1), (1, 2)]);
        assert_eq!(span(&r, 7, 3), span(&r, 3, 7));
        assert!(span(&r, 4, 5).is_empty(), "context and headers only");
        assert_eq!(span(&r, 8, 99).len(), 1, "clamped to the rows");
    }

    fn view(
        cx: &mut TestAppContext,
        side: StageSide,
    ) -> (
        gpui_kit::Entity<DiffView>,
        Rc<RefCell<Vec<DiffEvent>>>,
        &mut VisualTestContext,
    ) {
        let (view, cx) = cx.add_window_view(|_, cx| {
            let mut v = DiffView::new(Arc::new(|_| Ok(Vec::new())), cx);
            v.set_stage(Some(side), cx);
            v.set_file(Some(Arc::new(two_hunks())), cx);
            v
        });
        let events = Rc::new(RefCell::new(Vec::new()));
        let sink = events.clone();
        cx.update(|_, cx| {
            cx.subscribe(&view, move |_, e: &DiffEvent, _| {
                sink.borrow_mut().push(e.clone())
            })
            .detach()
        });
        (view, events, cx)
    }

    fn press(v: &gpui_kit::Entity<DiffView>, cx: &mut VisualTestContext, row: usize, m: Modifiers) {
        cx.update(|window, cx| v.update(cx, |this, cx| this.press(row, m, window, cx)));
    }

    /// Settings changes reach an open diff at once: ignoring whitespace
    /// turns staging off (and drops the selection), and the word setting
    /// rebuilds the rows.
    #[gpui_kit::test]
    fn settings_apply_to_an_open_diff(cx: &mut TestAppContext) {
        use crate::settings::Settings;
        let (v, _, cx) = view(cx, StageSide::Unstaged);
        press(&v, cx, 2, Modifiers::default());
        v.read_with(cx, |v, cx| {
            assert!(v.stageable(cx));
            assert_eq!(v.selection.len(), 1);
            assert!(v.words);
        });
        let mut s = Settings::default();
        s.diff.ignore_whitespace = true;
        s.diff.highlight_words = false;
        cx.update(|_, cx| cx.set_global(s));
        v.read_with(cx, |v, cx| {
            assert!(!v.stageable(cx), "no staging while whitespace is ignored");
            assert!(v.selection.is_empty(), "selection dropped");
            assert!(!v.words, "rows rebuilt without word marks");
        });
        cx.update(|_, cx| cx.set_global(Settings::default()));
        v.read_with(cx, |v, cx| assert!(v.stageable(cx) && v.words));

        // A diff made while whitespace was ignored stays read-only after the
        // setting goes off, until the plain diff replaces it.
        let mut ws = Settings::default();
        ws.diff.ignore_whitespace = true;
        cx.update(|_, cx| cx.set_global(ws));
        let ignored = v.read_with(cx, |v, _| {
            let mut f = (**v.file.as_ref().unwrap()).clone();
            f.new_path = Some("other.txt".into());
            Arc::new(f)
        });
        v.update(cx, |v, cx| v.set_file(Some(ignored.clone()), cx));
        cx.update(|_, cx| cx.set_global(Settings::default()));
        v.read_with(cx, |v, cx| assert!(!v.stageable(cx), "old -w diff"));
        v.update(cx, |v, cx| v.set_file(Some(ignored), cx));
        v.read_with(cx, |v, cx| assert!(v.stageable(cx), "same content: plain"));
    }

    /// Arrows walk the changed lines only; Shift grows the span from where
    /// it started; a click moves the cursor; Space stages what is selected.
    #[gpui_kit::test]
    fn keys_select_and_stage_lines(cx: &mut TestAppContext) {
        // Rows: 0 @@, 1 a, 2 -b, 3 +B, 4 c, 5 @@, 6..=8 changed.
        let (v, events, cx) = view(cx, StageSide::Unstaged);
        let step = |cx: &mut VisualTestContext, down: bool, extend: bool| {
            v.update(cx, |v, cx| v.move_cursor(down, extend, cx));
            v.read_with(cx, |v, _| {
                (v.cursor, v.selection.iter().copied().collect::<Vec<_>>())
            })
        };
        assert_eq!(
            step(cx, true, false),
            (Some(2), vec![(0, 1)]),
            "first changed line"
        );
        assert_eq!(step(cx, true, false), (Some(3), vec![(0, 2)]));
        assert_eq!(
            step(cx, true, false),
            (Some(6), vec![(1, 0)]),
            "skips context and header"
        );
        assert_eq!(step(cx, false, true), (Some(3), vec![(0, 2), (1, 0)]));
        assert_eq!(
            step(cx, false, true),
            (Some(2), vec![(0, 1), (0, 2), (1, 0)])
        );
        assert_eq!(
            step(cx, false, true),
            (Some(2), vec![(0, 1), (0, 2), (1, 0)]),
            "stops at the first changed line"
        );

        // A click moves the cursor; keys carry on from it, and stop at the end.
        press(&v, cx, 7, Modifiers::default());
        assert_eq!(step(cx, true, false), (Some(8), vec![(1, 2)]));
        assert_eq!(step(cx, true, false), (Some(8), vec![(1, 2)]));

        // Esc forgets the cursor, so Up starts from the last changed line.
        v.update(cx, |v, cx| v.clear_selection(cx));
        assert_eq!(step(cx, false, false), (Some(8), vec![(1, 2)]));
        assert_eq!(step(cx, false, true), (Some(7), vec![(1, 1), (1, 2)]));

        // Space: the same patch "Stage lines" makes.
        v.update(cx, |v, cx| v.stage_selected(cx));
        let want = Selection::new().with_line(1, 1).with_line(1, 2);
        let got = events.borrow_mut().drain(..).collect::<Vec<_>>();
        assert!(
            got.contains(&DiffEvent::Apply {
                patch: build_patch(&two_hunks(), &want, Rule::KeepUnselectedOld).unwrap(),
                target: ApplyTarget::Index,
            }),
            "{got:?}"
        );
    }

    /// A read-only diff (History) has no line cursor.
    #[gpui_kit::test]
    fn keys_do_nothing_in_a_read_only_diff(cx: &mut TestAppContext) {
        let (v, _, cx) = view(cx, StageSide::Unstaged);
        v.update(cx, |v, cx| v.set_stage(None, cx));
        v.update(cx, |v, cx| v.move_cursor(true, false, cx));
        v.read_with(cx, |v, _| {
            assert!(v.cursor.is_none() && v.selection.is_empty())
        });
    }

    #[gpui_kit::test]
    fn selected_lines_become_the_patch(cx: &mut TestAppContext) {
        let (v, events, cx) = view(cx, StageSide::Unstaged);
        // Click -b, shift-click +X: -b +B -x +X. Then cmd-click +B off.
        press(&v, cx, 2, Modifiers::default());
        press(&v, cx, 7, Modifiers::shift());
        press(&v, cx, 3, Modifiers::command());
        // A context row selects nothing.
        press(&v, cx, 4, Modifiers::command());
        let picked = v.read_with(cx, |v, _| v.selection.clone());
        assert_eq!(
            picked.into_iter().collect::<Vec<_>>(),
            [(0, 1), (1, 0), (1, 1)]
        );
        v.update(cx, |v, cx| v.act_on_selection(super::Act::Move, cx));
        let want = Selection::new()
            .with_line(0, 1)
            .with_line(1, 0)
            .with_line(1, 1);
        let file = two_hunks();
        assert_eq!(
            events.borrow_mut().drain(..).collect::<Vec<_>>(),
            [DiffEvent::Apply {
                patch: build_patch(&file, &want, Rule::KeepUnselectedOld).unwrap(),
                target: ApplyTarget::Index,
            }]
        );
        assert!(
            v.read_with(cx, |v, _| v.selection.is_empty()),
            "cleared after"
        );
        // Until the diff is replaced it is stale: a second action is ignored.
        v.update(cx, |v, cx| v.act_on_hunk(super::Act::Move, 1, cx));
        assert!(events.borrow_mut().is_empty(), "stale diff");
        // The op failed, so the diff is still what's on disk.
        v.update(cx, |v, _| v.op_failed());

        // Discard hunk 1 from the working tree.
        v.update(cx, |v, cx| v.act_on_hunk(super::Act::Discard, 1, cx));
        assert_eq!(
            events.borrow_mut().drain(..).collect::<Vec<_>>(),
            [DiffEvent::DiscardLines(
                build_patch(&file, &Selection::hunk(&file, 1), Rule::KeepUnselectedNew).unwrap()
            )]
        );
    }

    #[gpui_kit::test]
    fn staged_lines_unstage_and_never_discard(cx: &mut TestAppContext) {
        let (v, events, cx) = view(cx, StageSide::Staged);
        press(&v, cx, 6, Modifiers::default());
        // Dragging from -x to +Y selects the three lines.
        v.update(cx, |v, cx| v.drag_to(8, cx));
        v.update(cx, |v, cx| v.act_on_selection(super::Act::Discard, cx));
        assert!(events.borrow().is_empty(), "no discarding staged lines");
        press(&v, cx, 6, Modifiers::default());
        v.update(cx, |v, cx| v.drag_to(8, cx));
        v.update(cx, |v, cx| v.act_on_selection(super::Act::Move, cx));
        let file = two_hunks();
        assert_eq!(
            events.borrow_mut().drain(..).collect::<Vec<_>>(),
            [DiffEvent::Apply {
                patch: build_patch(&file, &Selection::hunk(&file, 1), Rule::KeepUnselectedNew)
                    .unwrap(),
                target: ApplyTarget::IndexReverse,
            }]
        );
    }

    pub(crate) fn big_file(lines: usize) -> FileDiff {
        FileDiff {
            old_path: None,
            new_path: Some("big.rs".into()),
            status: ChangeKind::Added,
            old_mode: None,
            new_mode: Some(0o100644),
            old_id: None,
            new_id: None,
            binary: false,
            hunks: vec![Hunk {
                old_start: 0,
                old_lines: 0,
                new_start: 1,
                new_lines: lines as u32,
                lines: (1..=lines as u32)
                    .map(|n| DiffLine {
                        kind: LineKind::Add,
                        old_no: None,
                        new_no: Some(n),
                        content: format!("fn f{n}() {{}}").into_bytes(),
                        no_newline: false,
                    })
                    .collect(),
            }],
        }
    }

    #[test]
    fn rows_are_a_hunk_header_then_lines() {
        let r = rows(&big_file(3), true);
        assert_eq!(r.len(), 4);
        assert!(format!("{:?}", r[0]).contains("@@ -0,0 +1,3 @@"));
    }

    #[test]
    fn large_threshold_and_counts() {
        assert_eq!(
            rows(&big_file(LARGE_LINES + 1), true).len(),
            LARGE_LINES + 2
        );
        assert_eq!(thousands(20_000), "20,000");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1_234_567), "1,234,567");
    }
}
