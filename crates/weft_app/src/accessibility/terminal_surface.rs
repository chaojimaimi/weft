//! The terminal-surface AX node assembly, moved verbatim from `value.rs`
//! (v1.20.23 governance batch 5 A-class: whole-function relocation, zero
//! body rewrite). The function outgrew value.rs's file budget; only the
//! location and the imports moved — the body (including comments) is
//! byte-identical, and the two private helpers it calls
//! (`selected_text_for_ax` / `sticky_action_nodes`) stay in `value.rs`,
//! widened to `pub(super)` for this sibling module.

use super::value::{
    assemble_terminal_value, keep_newest_lines, selected_text_for_ax, sticky_action_nodes,
    BlockValueView, TerminalValueKey, EMPTY_TERMINAL_VALUE, TERMINAL_VALUE_CAP_BYTES,
};
use crate::accessibility_model::AccessibilityNode;
use crate::layout::Rect;
use crate::scene::{SemanticNode, SemanticRole};
use crate::App;
use weft_core::blocks::BlockId;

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
