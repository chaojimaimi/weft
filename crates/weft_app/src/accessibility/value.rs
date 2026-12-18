//! v1.20.22 (P0-2, PLAN_v12022 §2): terminal content assembly for the AX
//! value channel.
//!
//! The old channel fed the TextArea from the LAYOUT pipeline
//! (`compute_block_view_rows_for` — viewport+overscan clipped, then re-
//! clipped on the AX side): structurally unable to produce anything outside
//! the current viewport, and empty whenever the tracker had no blocks yet
//! (the startup race — PLAN §6.1 diagnosis: the content vacuum; the
//! `lock_terminal`/compute-None early-returns never fired in any evidence
//! run). The replacement assembles the FULL session directly from the state
//! source:
//!
//! - block rows: `block_tracker().session_blocks()` per-block `command` +
//!   `output` joined as LOGICAL lines (no layout soft-wrap — AX reads
//!   logical text; a declared semantic difference from the painted rows);
//!   folded blocks' output IS included (VO users have no fold interaction,
//!   review P2-3) — hence `fold_hash` is gone from the key;
//! - non-block rows: the live prompt editor lines + the in-flight block's
//!   command/output (the value contains in-flight content — declared
//!   honestly per review P1; a residual gap vs the painted layout state is
//!   reported in the delivery notes);
//! - grid branch (non-block view): same truncation policy (review P3 —
//!   policy consistency).
//!
//! Source-side truncation: the tail 256KiB, line-boundary aligned,
//! drop-from-head (newest kept), `[truncated] ` marker at the head —
//! truncation happens line-by-line during assembly, capped at O(cap).
//!
//! The rebuild key (`TerminalValueKey`) is O(blocks): per-block
//! `(BlockId, output_byte_len)` identity + the prompt/live byte-length &
//! content-fingerprint duties (`editor_hash`, `live_output_len` retained
//! from the old `BlockTextKey`; `scroll` and `fold_hash` removed — value
//! is scroll-independent and fold-inclusive).

use crate::accessibility_model::{selected_state, stable_id, AccessibilityNode};
use crate::layout::Rect;
use crate::scene::{SemanticNode, SemanticRole};
use crate::App;
use weft_core::blocks::{Block, BlockId};

/// Source-side cap: the assembled value keeps the NEWEST 256KiB (line
/// aligned) — bounded work AND bounded AX payload (audit P2-12).
pub(crate) const TERMINAL_VALUE_CAP_BYTES: usize = 256 * 1024;

/// Empty-state fallback (PLAN_v12022 §2.4): when the assembled value is
/// empty (the startup window before the first block finalizes, or a truly
/// blank terminal) the AX value carries this label instead of "" — the
/// diagnosed race root cause, fixed by construction + honest empty state.
pub(crate) const EMPTY_TERMINAL_VALUE: &str = "(no output yet)";

/// Head marker prepended when assembly dropped older lines.
const TRUNCATED_MARKER: &str = "[truncated] ";

/// One block's contribution to the assembled value (borrowing view so the
/// pure assembler needs no Terminal guard).
pub(crate) struct BlockValueView<'a> {
    pub(crate) command: &'a str,
    pub(crate) output: &'a str,
}

impl<'a> BlockValueView<'a> {
    pub(crate) fn from_block(block: &'a Block) -> Self {
        Self {
            command: &block.command,
            output: &block.output,
        }
    }
}

/// The assembled value plus its caret anchor: the line index (within the
/// FULL value) where the prompt editor lines begin — `None` when the state
/// has no editor prompt (blank single-line editor or none), so no insertion
/// point is exposed (P1-5: the caret line number is a FULL-value index, not
/// a grid row).
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct AssembledValue {
    pub(crate) text: String,
    pub(crate) prompt_line_start: Option<usize>,
}

/// Rebuild fingerprint of the value channel (PLAN_v12022 §2.3): O(blocks)
/// identity — content changes flip the key, layout does not.
///
/// - `blocks`: per-block `(BlockId, output_byte_len)` — a finalized block's
///   content is append-only until finish, so (id, len) pins it;
/// - `live_output_len`: the in-flight block's output byte length (streaming
///   appends change the key — the old `BlockTextKey` duty retained);
/// - `editor_hash`: `stable_id` of the prompt editor text (in-line typing
///   with unchanged line COUNT must still change the key — a pure byte
///   length cannot see same-length edits);
/// - `show_block_view`: the branch identity (grid vs block sources).
///
/// REMOVED vs the old key: `scroll` (value is viewport-independent) and
/// `fold_hash` (folded output is included, P2-3), plus `cwd_hash` /
/// `git_branch_hash` / width/height bits (none of them participate in the
/// value's content anymore; the sticky header is computed fresh per build).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TerminalValueKey {
    pub(crate) session_id: u64,
    pub(crate) show_block_view: bool,
    pub(crate) blocks: Vec<(u64, usize)>,
    pub(crate) live_output_len: usize,
    pub(crate) editor_hash: u64,
}

impl TerminalValueKey {
    /// Collect from the guard-held terminal state. O(blocks).
    pub(crate) fn collect(
        session_id: u64,
        show_block_view: bool,
        blocks: &[Block],
        live_output_len: usize,
        editor_text: &str,
    ) -> Self {
        Self {
            session_id,
            show_block_view,
            blocks: blocks.iter().map(|b| (b.id.0, b.output.len())).collect(),
            live_output_len,
            editor_hash: stable_id(editor_text),
        }
    }
}

/// Assemble the full terminal value (pure). Order: finished blocks (oldest
/// first) → the in-flight block's command + partial output → the prompt
/// editor lines. A blank single-line prompt adds no value noise (the caret
/// anchor resolves to None — no insertion point for an empty editor).
///
/// Truncation: newest `cap` bytes at line boundaries, drop-from-head, with
/// the `[truncated] ` marker — the M2 mutation (drop-from-TAIL) is the
/// pinned-wrong direction. The collection walks NEWEST-FIRST and stops at
/// the cap: assembly cost is O(cap + boundary-segment overshoot), never
/// O(whole session) (rust-reviewer H-3).
pub(crate) fn assemble_terminal_value(
    blocks: &[BlockValueView<'_>],
    prompt_lines: &[String],
    live_command: Option<&str>,
    live_output: Option<&str>,
    cap: usize,
) -> AssembledValue {
    // Prompt segment size for the anchor contract: a blank single-line
    // prompt contributes no lines and no anchor.
    let blank_prompt = prompt_lines.len() == 1 && prompt_lines[0].is_empty();
    let prompt_count = if blank_prompt { 0 } else { prompt_lines.len() };
    let collected = collect_tail_lines(
        newest_first_lines(blocks, prompt_lines, live_command, live_output),
        cap,
        prompt_count,
    );

    let kept_total = collected.kept_rev.len();
    let mut kept: Vec<String> = match &collected.collapsed_tail {
        // A single newer-than-cap line: keep its char-boundary tail so real
        // content always survives (the marker still notes the truncation).
        Some(tail) => vec![tail.clone()],
        None => {
            let mut kept = collected.kept_rev;
            kept.reverse(); // newest-first → oldest-first value order
            kept
        }
    };
    if collected.truncated {
        kept.insert(0, TRUNCATED_MARKER.trim_end().into());
    }
    let mut text = kept.join("\n");
    if text.is_empty() {
        text = EMPTY_TERMINAL_VALUE.into();
    }
    // H-2 (rust-reviewer): the anchor is the post-truncation index of the
    // prompt segment head. Valid only when EVERY prompt line survived the
    // budget (a partially-kept prompt would misplace the caret → None).
    let prompt_line_start = if prompt_count > 0 && collected.prompt_remaining == 0 {
        Some(usize::from(collected.truncated) + kept_total - prompt_count)
    } else {
        None
    };
    AssembledValue {
        text,
        prompt_line_start,
    }
}

/// Split an output string into its logical lines NEWEST-first, lazily (an
/// `rsplit` walk — the tail collector never scans past its budget, so a
/// huge old block's bytes are never touched unless it is the boundary
/// segment). CR stripped from line ends; a trailing newline produces no
/// trailing empty line (the artifact piece is skipped exactly once — the
/// `pop`-once twin of the forward split); empty output adds nothing.
struct RevOutputLines<'a> {
    rest: &'a str,
    /// The output ends with `\n` → the first yielded piece is the empty
    /// artifact; skip it (mirrors the forward path's `pop`).
    skip_first: bool,
}

impl<'a> RevOutputLines<'a> {
    fn new(output: &'a str) -> Self {
        Self {
            rest: output,
            skip_first: output.ends_with('\n'),
        }
    }
}

impl<'a> Iterator for RevOutputLines<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        loop {
            if self.rest.is_empty() {
                return None;
            }
            let (line, rest) = match self.rest.rfind('\n') {
                Some(pos) => (&self.rest[pos + 1..], &self.rest[..pos]),
                None => (self.rest, ""),
            };
            self.rest = rest;
            if self.skip_first {
                self.skip_first = false;
                continue;
            }
            return Some(line.trim_end_matches('\r'));
        }
    }
}

/// The whole session's logical lines, NEWEST-first, lazily: prompt lines →
/// in-flight output → `$ live command` → per block (newest block first):
/// output lines → `$ command`. Prompt lines are borrowed straight from the
/// editor buffer (small); block/live outputs stream through
/// [`RevOutputLines`] so bytes outside the tail budget are never scanned.
fn newest_first_lines<'a>(
    blocks: &'a [BlockValueView<'a>],
    prompt_lines: &'a [String],
    live_command: Option<&'a str>,
    live_output: Option<&'a str>,
) -> impl Iterator<Item = String> + 'a {
    let blank_prompt = prompt_lines.len() == 1 && prompt_lines[0].is_empty();
    let prompt: Box<dyn Iterator<Item = String>> = if blank_prompt {
        Box::new(std::iter::empty())
    } else {
        Box::new(prompt_lines.iter().rev().cloned())
    };
    let live: Box<dyn Iterator<Item = String>> = Box::new(
        RevOutputLines::new(live_output.unwrap_or(""))
            .map(str::to_string)
            .chain(live_command.map(|c| format!("$ {c}"))),
    );
    let blocks_iter: Box<dyn Iterator<Item = String>> =
        Box::new(blocks.iter().rev().flat_map(|block| {
            RevOutputLines::new(block.output)
                .map(str::to_string)
                .chain(std::iter::once(format!("$ {}", block.command)))
        }));
    prompt.chain(live).chain(blocks_iter)
}

/// The tail collector's outcome (H-2/H-3 metadata).
struct TailCollect {
    /// Kept lines in NEWEST-first order (reversed to value order by the
    /// caller).
    kept_rev: Vec<String>,
    /// Prompt lines that passed the budget gate.
    prompt_remaining: usize,
    /// Some(char-boundary tail) when the single newest line alone exceeded
    /// `cap` (⑤ corner semantics preserved).
    collapsed_tail: Option<String>,
    /// A line existed that did not fit (→ the `[truncated]` marker).
    truncated: bool,
}

/// Walk `lines` (newest-first) accumulating the byte budget, STOP at the
/// first non-fitting line (everything older is dropped). Cost is
/// O(kept bytes + the boundary line) — the lazy source never materializes
/// the full session (H-3).
fn collect_tail_lines(
    lines: impl Iterator<Item = String>,
    cap: usize,
    prompt_count: usize,
) -> TailCollect {
    let mut kept_rev = Vec::new();
    let mut budget = cap;
    let mut prompt_remaining = prompt_count;
    let mut collapsed_tail = None;
    let mut truncated = false;
    if cap == 0 {
        return TailCollect {
            kept_rev,
            prompt_remaining: 0,
            collapsed_tail: None,
            truncated: false,
        };
    }
    for line in lines {
        let cost = line.len() + 1; // + join newline
        if cost > budget {
            truncated = true;
            if kept_rev.is_empty() {
                // ⑤ corner: one giant line still yields content (its tail).
                collapsed_tail = Some(tail_by_bytes(&line, cap));
            }
            break;
        }
        budget -= cost;
        prompt_remaining = prompt_remaining.saturating_sub(1);
        kept_rev.push(line);
    }
    TailCollect {
        kept_rev,
        prompt_remaining,
        collapsed_tail,
        truncated,
    }
}

/// Keep the newest lines that fit `cap` bytes (line-boundary aligned,
/// drop-from-head). When even one line exceeds `cap`, keep that newest
/// line's char-boundary-safe tail so real content always survives (the
/// marker still notes the truncation). Returned text gets the marker when
/// anything was dropped.
pub(crate) fn keep_newest_lines(lines: Vec<String>, cap: usize) -> String {
    let collected = collect_tail_lines(lines.into_iter().rev(), cap, 0);
    let mut kept: Vec<String> = match &collected.collapsed_tail {
        Some(tail) => vec![tail.clone()],
        None => {
            let mut kept = collected.kept_rev;
            kept.reverse();
            kept
        }
    };
    if collected.truncated {
        kept.insert(0, TRUNCATED_MARKER.trim_end().into());
    }
    kept.join("\n")
}

/// Char-boundary-safe byte tail of `s` (at most `cap` bytes).
fn tail_by_bytes(s: &str, cap: usize) -> String {
    if s.len() <= cap {
        return s.to_string();
    }
    let mut start = s.len() - cap;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    s[start..].to_string()
}

/// v1.20.22 (P1-4, PLAN_v12022 §3.2): the Find bar's match-count state —
/// previously canvas-only (paint/overlays/find.rs), invisible to AX.
/// Three states: empty query → no state; no matches → "no matches";
/// otherwise "N of T" (N = the current match, 1-based).
pub(crate) fn find_count_state(query_empty: bool, total: usize, index: usize) -> String {
    if query_empty {
        return String::new();
    }
    if total == 0 {
        return "no matches".into();
    }
    let current = index.min(total.saturating_sub(1)) + 1;
    format!("{current} of {total}")
}

/// H-1 (rust-reviewer): the find-scene decoration contract, as ONE pure
/// function so the query/count split cannot regress. The query TextField
/// ([0]) carries the QUERY TEXT (its AXValue channel); the match COUNT
/// belongs to the find/dialog GROUP node (its valueDescription channel) —
/// the count is RETURNED for the caller to write there, never written into
/// the query field (the original draft overwrote `[0]` twice, wiping the
/// query text from AX). The two toggle buttons get their on-state.
pub(crate) fn decorate_find_scene(
    scene: &mut crate::scene::Scene<crate::find_component::FindTarget>,
    query: &str,
    query_empty: bool,
    total: usize,
    index: usize,
    case_sensitive: bool,
    regex_mode: bool,
) -> String {
    if let Some(query_node) = scene.semantics.first_mut() {
        query_node.state = query.to_string();
    }
    for node in scene.semantics.iter_mut() {
        if node.role == SemanticRole::Button {
            let on = match node.label.as_str() {
                "Match case" => case_sensitive,
                "Regular expression" => regex_mode,
                _ => continue,
            };
            node.state = selected_state(on);
        }
    }
    find_count_state(query_empty, total, index)
}

impl App {
    /// v1.20.22 (P1-7): the paste toast / config status hint as read-only
    /// nodes — previously paint-only (audit P1 #7). The toast node carries
    /// the raw (untruncated) text as its label so VO reads the whole
    /// message; bounds mirror the painted band (bottom strip, left for the
    /// hint, right half for the toast).
    pub(super) fn append_status_nodes(&mut self, semantics: &mut Vec<AccessibilityNode>) {
        use crate::scene::SemanticNode;
        let Some(renderer) = self.renderer.as_ref() else {
            return;
        };
        let Some(ctx) = renderer.layout_ctx else {
            return;
        };
        let ch = renderer.cell_height() as f32;
        let cw = renderer.cell_width() as f32;
        if ch <= 0.0 || cw <= 0.0 {
            return;
        }
        // Mutual exclusion mirrors the paint contract: the config error
        // badge wins, the toast is suppressed for that frame.
        if let Some(hint) = renderer.config_status_hint.as_deref() {
            let band: crate::layout::Rect =
                [ctx.left(), ctx.bottom() - ch, ctx.right(), ctx.bottom()];
            let semantic = SemanticNode {
                role: SemanticRole::ListItem,
                label: hint.to_string(),
                bounds: band,
                focus: None,
                state: "status hint".into(),
            };
            let node = AccessibilityNode::from_semantic("status/hint", None, &semantic, false);
            semantics.push(node);
            return;
        }
        if let Some((toast, _)) = renderer.paste_toast.as_ref() {
            let band: crate::layout::Rect = [
                (ctx.left() + ctx.right()) / 2.0,
                ctx.bottom() - ch,
                ctx.right(),
                ctx.bottom(),
            ];
            let semantic = SemanticNode {
                role: SemanticRole::ListItem,
                label: toast.clone(),
                bounds: band,
                focus: None,
                state: "toast".into(),
            };
            let node = AccessibilityNode::from_semantic("status/toast", None, &semantic, false);
            semantics.push(node);
        }
    }
}

impl App {
    /// The terminal TextArea node + the sticky-header ListItem and its
    /// Copy/Fold buttons for the active tab. The value assembly moved here
    /// from `accessibility.rs` (P0-2 rework): value from the full-session
    /// source, viewport rows only still feed the sticky header band.
    ///
    /// Guard discipline (T10 P1 / D9 rule 2): the terminal guard scope
    /// never re-enters locking helpers and never mutates `self` — the cache
    /// write is deferred past the guard (the original `block_cache_update`
    /// pattern); `sticky_action_nodes` reads the fold state in its OWN
    /// guard after this one returns.
    pub(super) fn append_terminal_surface_nodes(&mut self, semantics: &mut Vec<AccessibilityNode>) {
        let Some(renderer) = self.renderer.as_ref() else {
            return;
        };
        let Some(ctx) = renderer.layout_ctx else {
            return;
        };
        let scale = renderer.scale();
        let Some(layout) = self.terminal_layout() else {
            return;
        };
        let Some(tab) = self.sessions.active() else {
            return;
        };
        let content: Rect = [
            layout.content.left as f32,
            layout.content.top as f32,
            layout.content.right as f32,
            layout.content.bottom as f32,
        ];

        // Guard scope: value + sticky band capture. Yields owned data only
        // (text, sticky band triple, deferred cache write, deferred anchor
        // update). `self` is only immutably borrowed inside — the same
        // shape the original snapshot body used; the anchor/cache writes
        // land post-guard (rust-reviewer M-1: EVERY non-block outcome
        // invalidates the anchor, not just the block cache-miss path).
        let mut block_cache_update: Option<(TerminalValueKey, String)> = None;
        let mut anchor_update: Option<Option<usize>> = None;
        let mut sticky_header: Option<(String, [f32; 4], BlockId)> = None;
        let text = match tab.lock_terminal() {
            None => {
                // v1.20.22 (PLAN_v12022 §6.1): startup-race diagnosis —
                // this early-return yields an empty AX value with no
                // trace; log it so probe runs can attribute which of the
                // three vacuums produced an empty value.
                tracing::debug!(
                    session = tab.session_id,
                    "ax terminal value: lock_terminal unavailable"
                );
                // M-2 (rust-reviewer): same empty-state contract as every
                // other vacuum — the honest label, never a bare "".
                anchor_update = Some(None);
                EMPTY_TERMINAL_VALUE.to_string()
            }
            Some(terminal) => {
                let show_block_view = terminal.show_block_view();
                let editor_text = terminal.editor().buffer.text();
                let live_output_len = terminal
                    .block_tracker()
                    .in_flight()
                    .map_or(0, |live| live.output.len());
                if !show_block_view {
                    // Grid branch (non-block view): same truncation policy
                    // as the block branch (review P3 consistency). The grid
                    // holds only the live viewport rows, so the cap is a
                    // pathological-input guard, but it applies identically.
                    // M-1: the cached prompt anchor describes the BLOCK
                    // value's line space — a grid value has none → clear it.
                    let lines: Vec<String> = (0..terminal.grid().num_rows)
                        .map(|row| terminal.grid().displayed_row_text(row))
                        .collect();
                    let mut text = keep_newest_lines(lines, TERMINAL_VALUE_CAP_BYTES);
                    if text.is_empty() {
                        text = EMPTY_TERMINAL_VALUE.into();
                    }
                    anchor_update = Some(None);
                    text
                } else {
                    let blocks = terminal.block_tracker().session_blocks();
                    let key = TerminalValueKey::collect(
                        tab.session_id,
                        show_block_view,
                        blocks,
                        live_output_len,
                        &editor_text,
                    );
                    let text = if self.accessibility.block_text_key.as_ref() == Some(&key) {
                        // Cache hit: text AND anchor stay as a pair.
                        self.accessibility.block_text.clone()
                    } else {
                        // P0-2: value = FULL session assembly (no viewport
                        // clip). Logical block lines + live block + prompt.
                        let views: Vec<BlockValueView<'_>> =
                            blocks.iter().map(BlockValueView::from_block).collect();
                        let prompt_lines = terminal.editor().buffer.lines.clone();
                        let (live_command, live_output) = terminal
                            .block_tracker()
                            .in_flight()
                            .map(|live| {
                                (
                                    Some(live.command.to_string()),
                                    Some(live.output.to_string()),
                                )
                            })
                            .unwrap_or((None, None));
                        let assembled = assemble_terminal_value(
                            &views,
                            &prompt_lines,
                            live_command.as_deref(),
                            live_output.as_deref(),
                            TERMINAL_VALUE_CAP_BYTES,
                        );
                        block_cache_update = Some((key, assembled.text.clone()));
                        anchor_update = Some(assembled.prompt_line_start);
                        assembled.text.clone()
                    };
                    // Sticky header (painted band mirror): still derived
                    // from the viewport rows — recomputed on EVERY snapshot
                    // build so the cache-hit path can no longer drop the
                    // header nodes (the old early-return flicker), and
                    // scrolling keeps refreshing the band through the 50ms
                    // build cadence.
                    if let Some((rows, _, _, _)) = self.compute_block_view_rows_for(tab, &terminal)
                    {
                        let clip_top = content[1];
                        let clip_bottom = content[3];
                        if let Some(sid) =
                            crate::paint::block_view::sticky_block_id(&rows, clip_top, clip_bottom)
                        {
                            if let Some(block) = blocks.iter().find(|b| b.id == sid) {
                                // Mirror the painted band exactly (v1.20.8):
                                // base = 2 rows (CWD + command), grown past
                                // any row straddling the fractional-scroll
                                // edge via the same fn block_view.rs draws
                                // with. Rows were just clipped to the
                                // viewport, which contains the band, so the
                                // intersection rows are all present.
                                let sticky_bottom = crate::paint::block_view::sticky_cover_bottom(
                                    &rows,
                                    clip_top,
                                    clip_top + layout.cell_height as f32 * 2.0,
                                );
                                sticky_header = Some((
                                    format!("Header: {}", block.command),
                                    [content[0], clip_top, content[2], sticky_bottom],
                                    sid,
                                ));
                            }
                        }
                    }
                    text
                }
            }
        };
        // Deferred writes (post-guard — the original pattern). The text
        // cache and the caret anchor move as a PAIR: a stale anchor against
        // a rebuilt (truncation-shifted) value is the H-2 failure shape.
        if let Some(anchor) = anchor_update {
            self.accessibility.prompt_line_start = anchor;
        }
        if let Some((key, value_text)) = block_cache_update {
            self.accessibility.block_text_key = Some(key);
            self.accessibility.block_text = value_text;
        }
        let prompt_line_start = self.accessibility.prompt_line_start;

        let terminal_semantic = SemanticNode {
            role: SemanticRole::TextArea,
            label: "Terminal".into(),
            bounds: content,
            focus: None,
            state: text,
        };
        let mut node =
            AccessibilityNode::from_semantic("terminal", None, &terminal_semantic, false);
        // P1-5: caret line (a FULL-value index — the editor caret mapped
        // into the assembled line space) + selected text.
        node.insertion_line = prompt_line_start.map(|start| {
            tab.with_terminal(|terminal| {
                let editor = terminal.editor();
                let mode = terminal.effective_input_mode();
                (mode == weft_core::input::InputMode::Editor)
                    .then_some(start + editor.buffer.cursor.0)
            })
            .flatten()
            .unwrap_or(start)
        });
        node.selected_text = selected_text_for_ax(tab);
        semantics.push(node);

        // R2-3 Phase 1: expose the sticky header as a ListItem so screen
        // readers announce the pinned command. Batch 5 Step 3: Button
        // semantics for the copy/fold actions, computed with the same
        // geometry as the paint path (block_header_action_rects) — the
        // PressPoint falls through to the existing BlockActionCopy/Fold
        // hit regions.
        if let Some((label, bounds, block_id)) = sticky_header {
            let header_semantic = SemanticNode {
                role: SemanticRole::ListItem,
                label,
                bounds,
                focus: None,
                state: String::new(),
            };
            semantics.push(AccessibilityNode::from_semantic(
                "sticky-header",
                None,
                &header_semantic,
                false,
            ));
            let (copy_rect, fold_rect) = crate::paint::block_view::block_header_action_rects(
                crate::layout::block_content_x_bounds(&ctx).1,
                content[1],
                layout.cell_height as f32,
                layout.cell_width as f32,
                scale,
            );
            semantics.extend(sticky_action_nodes(self, block_id, copy_rect, fold_rect));
        }
    }
}

/// The active selection's text (P1-5) — the same funnel the Copy action
/// uses (editor drag-selection first, then block-view/grid selection), but
/// guard-free: takes an already-owned read via `with_terminal`.
fn selected_text_for_ax(tab: &crate::tab::Tab) -> Option<String> {
    tab.with_terminal(|terminal| {
        let editor_text = terminal.editor().buffer.selected_text();
        editor_text
            .filter(|text| !text.is_empty())
            .or_else(|| {
                if terminal.show_block_view() {
                    let source = crate::selection::SelectionDocSource::new(
                        terminal.block_tracker().session_blocks(),
                        terminal.block_tracker().in_flight().map(|live| live.output),
                    );
                    tab.selection_handler.block_view_text(&source)
                } else {
                    tab.selection_handler.selected_text(terminal.grid())
                }
            })
            .filter(|text| !text.is_empty())
    })
    .flatten()
}

/// The sticky header's Copy/Fold button nodes — split from the guard scope
/// so the fold-state read uses its own short guard (T10 P1: only owned data
/// escapes the closure).
fn sticky_action_nodes(
    app: &App,
    block_id: BlockId,
    copy_rect: Rect,
    fold_rect: Rect,
) -> Vec<AccessibilityNode> {
    let fold_label = app
        .sessions
        .active()
        .and_then(|tab| {
            tab.with_terminal(|terminal| {
                terminal
                    .block_tracker()
                    .session_blocks()
                    .iter()
                    .find(|b| b.id == block_id)
                    .map(|block| {
                        if block.collapsed {
                            "Expand block"
                        } else {
                            "Collapse block"
                        }
                    })
            })
            .flatten()
        })
        .unwrap_or("Toggle fold")
        .to_string();
    let copy_node = SemanticNode {
        role: SemanticRole::Button,
        label: "Copy command".to_string(),
        bounds: copy_rect,
        focus: None,
        state: String::new(),
    };
    let fold_node = SemanticNode {
        role: SemanticRole::Button,
        label: fold_label,
        bounds: fold_rect,
        focus: None,
        state: String::new(),
    };
    vec![
        AccessibilityNode::from_semantic(
            format!("sticky-header/copy/{:016x}", block_id.0),
            Some("sticky-header"),
            &copy_node,
            true,
        ),
        AccessibilityNode::from_semantic(
            format!("sticky-header/fold/{:016x}", block_id.0),
            Some("sticky-header"),
            &fold_node,
            true,
        ),
    ]
}

#[cfg(test)]
#[path = "value_tests.rs"]
mod tests;
