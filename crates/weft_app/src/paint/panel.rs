//! History panel vertex builder extracted from renderer.rs (A5).

use crate::paint::primitives::{color_to_normalized, push_quad};
use crate::paint::ui_helpers::{
    block_duration_str, panel_display_from_indices, strip_prompt_prefix, truncate_str,
};
use crate::renderer::MetalRenderer;
use weft_core::blocks::continuation::{classify_exit, ExitClass};
use weft_core::blocks::{Block, BlockId};

/// What the sidebar history panel should draw. Built by the app only when the
/// panel is open and passed to [`crate::renderer::MetalRenderer::draw`].
pub struct PanelDrawParams<'a> {
    /// Finished blocks (oldest-first; the renderer shows newest first).
    pub blocks: &'a [Block],
    /// v1.15.3 P2 (PLAN_v1153 §4): the panel's filtered-index cache — the
    /// per-frame double O(n) query scan (count + display) collapses to one
    /// scan per (blocks.len(), last_block_id, query) change.
    pub filtered_cache: &'a std::cell::RefCell<crate::paint::ui_helpers::PanelFilteredCache>,
    /// Panel width in physical pixels.
    pub width_px: f32,
    /// Live search filter (matches command or output, case-insensitive).
    pub query: &'a str,
    /// v1.20.21: in-word caret — BYTE offset into `query` (the
    /// `panel_query` module's model). Drives the edge-follow truncation
    /// window and the caret/preedit x (prefix-derived).
    pub query_cursor: usize,
    /// v1.13.18 P3: LIST-space index of the selected row within the
    /// newest-first filtered list (0 = newest; the paint loop maps it to
    /// viewport row `scroll_offset + i`). Only `hovered_row` below is
    /// viewport-space (mouse geometry).
    pub selection: usize,
    /// v1.13.17 S2: mouse-hovered row (topmost visible = 0, the same space
    /// the paint loop's `i` iterates). Drawn only when it isn't the selected
    /// row (selection wins, command-surface row-state order).
    pub hovered_row: Option<usize>,
    /// Id of the block whose output is expanded inline (None = all collapsed).
    pub expanded_id: Option<BlockId>,
    /// v0.9 fix: whether the search box has keyboard focus (draws accent
    /// underline so the user knows typing will go to the filter).
    pub search_focused: bool,
    /// v1.12.26 (P1-03): active IME composition for the search box, rendered
    /// inline after the query (palette/find precedent).
    pub panel_ime_preedit: &'a str,
    /// F3-4: Block-level scroll offset (number of filtered blocks skipped
    /// from the newest end). 0 = newest visible.
    pub scroll_offset: usize,
    /// v1.15.0 (T3): one-shot footer feedback — shown in place of the
    /// static FOOTER_LABEL for 3s after a load-older action; expiry rides
    /// the 1 Hz tick. `None` = the plain label.
    pub footer_feedback: Option<(&'a str, std::time::Instant)>,
    /// v1.15.0 (T3): the tracker ruled "no older history" — the footer
    /// label paints one notch dimmer (muted) but stays visible and
    /// hit-testable; the dim state is permanent until an eviction resets it.
    pub footer_exhausted: bool,
}

/// v1.20.20: Compact 抽屉（panel）外框 rect 纯函数（物理 px，顶左原点）——
/// draw 与玻璃域 rect 发布共用的唯一几何源（原 build_panel_vertices 内联
/// :69-71 的抽函数，几何逐值不变：左缘 x0=0，顶=chrome_top，右=width_px，
/// 底=视口底）。
pub(crate) fn panel_drawer_rect(chrome_top: f32, width_px: f32, vp_h: f32) -> crate::layout::Rect {
    [0.0, chrome_top, width_px, vp_h]
}

impl MetalRenderer {
    /// Build vertices for the right-side history panel overlay: a translucent
    /// background, a search box, and one row per finished block (newest first,
    /// filtered by the query), color-coded by exit code. The selected row is
    /// highlighted and, if expanded, its output is shown beneath. Drawn after
    /// the grid so it composites on top via the enabled alpha blend.
    pub(crate) fn build_panel_vertices(&self, p: &PanelDrawParams) -> Vec<f32> {
        let cw = self.cell_width() as f32;
        let ch = self.cell_height() as f32;
        let _vp_w = self.viewport.0;
        let vp_h = self.viewport.1;
        let width_px = p.width_px;
        if width_px <= 0.0 || cw <= 0.0 || ch <= 0.0 {
            return Vec::new();
        }
        // v0.9 W5: panel is now a LEFT sidebar — anchor to the left edge.
        let panel_x = 0.0;
        let panel_cols = ((width_px / cw) as usize).max(1);
        let mut vertices = Vec::new();
        // v1.0 Warp-style: opaque semantic panel surface. UiColors keeps the
        // panel in the canvas luminance family for light/custom themes so
        // status text can remain readable on both surfaces.
        let theme_bg = color_to_normalized(self.theme.background);
        let ui = crate::ui_tokens::UiColors::from_theme(&self.theme)
            .with_increase_contrast(self.increase_contrast);
        let panel_bg = color_to_normalized(ui.panel);
        let sel_bg = color_to_normalized(ui.selection);
        let selection_fg = color_to_normalized(ui.selection_text);
        let separator_color = color_to_normalized(self.theme.separator);
        let (su, sv, suw, svh) = self.space_uv();
        // V-swap to match grid rendering (CAMetalLayer flip compensation).
        let bg_uv = [su, sv + svh, su + suw, sv];
        // v0.9 W5: start the panel bg below the tab bar (chrome_top) so it
        // doesn't cover the tab bar, mirroring the content area.
        let chrome_top = self.layout_ctx.map(|c| c.chrome_top).unwrap_or(0.0);
        // v1.20.20 glass cut: Glass 模式跳过 panel bg 大 quad（背景由系统
        // 材质承担），右缘分隔线保留（区分面层的视觉锚）。
        if self.glass_backdrop(crate::glass_overlay::GlassSurface::PanelSearch)
            == crate::glass_overlay::SurfaceBackdrop::Metal
        {
            push_quad(
                &mut vertices,
                [panel_x, chrome_top, panel_x + width_px, vp_h],
                bg_uv,
                [0.0; 4],
                panel_bg,
            );
        }

        // v0.9 fix: 1px separator on the right edge (Warp-style divider)
        // so the sidebar reads as a distinct surface, not floating content.
        push_quad(
            &mut vertices,
            [
                panel_x + width_px - 1.0,
                chrome_top,
                panel_x + width_px,
                vp_h,
            ],
            bg_uv,
            [0.0; 4],
            separator_color,
        );

        let fg = color_to_normalized(ui.text_primary);
        let dim = color_to_normalized(ui.text_secondary);
        let green = color_to_normalized(ui.success);
        let red = color_to_normalized(ui.error);

        // v0.9 fix: Warp-style search input field — a distinct rounded-look
        // box with its own background and border, so it reads as an input
        // field rather than blending into the panel. When focused, the border
        // turns accent color and a blinking cursor is drawn.
        //
        // v1.2 A4: geometry now comes from the shared `layout_panel` product
        // so the renderer and mouse handler stay in sync (no duplicated magic
        // numbers).
        let panel_layout = crate::layout::layout_panel(chrome_top, cw, ch, width_px, vp_h);
        let [field_x0, field_y0, field_x1, field_y1] = panel_layout.search_field_rect;
        // v0.9 fix: add a "History" header above the search field for a
        // clearer panel identity (Warp-style section title).
        let header_y = chrome_top + ch * 0.4;
        self.push_text(
            &mut vertices,
            panel_x + cw * 0.5,
            header_y,
            "History",
            fg,
            panel_cols,
        );
        // Input field background: slightly lighter than panel bg.
        // v1.20.20 验收修③：Glass 模式下搜索框底改半透明派生（同色 alpha
        // 0.55，与 settings 侧栏底同折中）——玻璃域上保住输入框面层感同时
        // 让虚化透出；Metal 路径仍 100% 不透明（逐字节不变）。
        let panel_glass = self.glass_backdrop(crate::glass_overlay::GlassSurface::PanelSearch)
            == crate::glass_overlay::SurfaceBackdrop::Glass;
        let field_bg_alpha = if panel_glass { 0.55 } else { 1.0 };
        let field_bg = [
            panel_bg[0] + (1.0 - panel_bg[0]) * 0.08,
            panel_bg[1] + (1.0 - panel_bg[1]) * 0.08,
            panel_bg[2] + (1.0 - panel_bg[2]) * 0.08,
            field_bg_alpha,
        ];
        push_quad(
            &mut vertices,
            [field_x0, field_y0, field_x1, field_y1],
            bg_uv,
            [0.0; 4],
            field_bg,
        );
        // Border: accent when focused (was accent_dim — invisible in
        // Nord/Warp themes), separator otherwise.
        let border_color = if p.search_focused {
            color_to_normalized(self.theme.accent)
        } else {
            separator_color
        };
        let border_w = if p.search_focused { 2.0 } else { 1.0 };
        // Top border
        push_quad(
            &mut vertices,
            [field_x0, field_y0, field_x1, field_y0 + border_w],
            bg_uv,
            [0.0; 4],
            border_color,
        );
        // Bottom border
        push_quad(
            &mut vertices,
            [field_x0, field_y1 - border_w, field_x1, field_y1],
            bg_uv,
            [0.0; 4],
            border_color,
        );
        // Left border
        push_quad(
            &mut vertices,
            [field_x0, field_y0, field_x0 + border_w, field_y1],
            bg_uv,
            [0.0; 4],
            border_color,
        );
        // Right border
        push_quad(
            &mut vertices,
            [field_x1 - border_w, field_y0, field_x1, field_y1],
            bg_uv,
            [0.0; 4],
            border_color,
        );

        // F6: Focus ring — an additional accessibility indicator drawn
        // slightly outside the field bounds when the search input has
        // keyboard focus. Thickness/alpha scale with Increase Contrast.
        // v1.14.1 (F1): build_focus_ring was removed in favor of the
        // rounded-ring primitive; the panel search field is a SQUARE field
        // on a flat panel (no T5 rounded shell), so it passes radius 0 and
        // gets the primitive's byte-identical square-ring degradation path.
        if p.search_focused {
            use crate::paint::primitives::{
                focus_ring_alpha, focus_ring_thickness, push_rounded_rect_ring,
            };
            let accent = color_to_normalized(self.theme.accent);
            let ring_color = [
                accent[0],
                accent[1],
                accent[2],
                focus_ring_alpha(self.increase_contrast),
            ];
            push_rounded_rect_ring(
                &mut vertices,
                [
                    field_x0 - 2.0,
                    field_y0 - 2.0,
                    field_x1 + 2.0,
                    field_y1 + 2.0,
                ],
                0.0,
                focus_ring_thickness(self.increase_contrast),
                ring_color,
                bg_uv,
            );
        }

        // Text inside the field: show query, or placeholder "Search…" when empty.
        // v1.12.26 (P1-03): the text origin comes from PanelLayout so the
        // draw path and the panel IME anchor (`panel_ime_area`) read ONE
        // formula and cannot drift.
        let text_y = panel_layout.search_text_y;
        let text_x = panel_layout.search_text_x;
        let text_cols = ((field_x1 - text_x - cw * 0.4) / cw) as usize;
        // v1.12.27a (P1-06②): the caret/preedit x used to ride the FULL
        // query width while the drawn text is column-budgeted by push_text,
        // so an over-long query pushed the caret past the field's right
        // edge. Find-overlay `query_display` precedent (paint/overlays.rs):
        // show the query tail under a "…" prefix within a budget that
        // reserves 1 col for the caret + the active preedit, then drive the
        // caret x and the preedit budget from the SHOWN width.
        let preedit_cells = MetalRenderer::text_col_width(p.panel_ime_preedit);
        let query_budget = text_cols.saturating_sub(1).saturating_sub(preedit_cells);
        // v1.20.21: edge-follow truncation + caret column (prefix-derived —
        // the caret x follows the in-word caret, not the shown tail end).
        let (query_display, caret_cols) =
            panel_query_display(p.query, p.query_cursor, query_budget);
        let mut cursor_x = text_x + caret_cols as f32 * cw;
        if p.query.is_empty() && p.panel_ime_preedit.is_empty() {
            // v1.12.26 (P1-03): the placeholder only yields to query OR live
            // composition — an active preedit draws in its place, never
            // underneath the dim "Search…" ghost.
            self.push_text(&mut vertices, text_x, text_y, "Search…", dim, text_cols);
        } else {
            self.push_text(&mut vertices, text_x, text_y, &query_display, fg, text_cols);
        }

        // v1.12.26 (P1-03): IME preedit inline after the query (palette/
        // find precedent), accent-colored + underlined. Width math is
        // text_col_width-based (N-4 lesson: char-count math drew CJK carets
        // at half extent); over-wide compositions truncate via push_text's
        // column budget, and the caret below rides the SHOWN width.
        let accent = color_to_normalized(self.theme.accent);
        if !p.panel_ime_preedit.is_empty() {
            let preedit_max = text_cols.saturating_sub(caret_cols);
            if preedit_max > 0 {
                let shown = preedit_cells.min(preedit_max) as f32;
                self.push_text(
                    &mut vertices,
                    cursor_x,
                    text_y,
                    p.panel_ime_preedit,
                    accent,
                    preedit_max,
                );
                let underline = [
                    cursor_x,
                    text_y + ch - 1.0,
                    cursor_x + shown * cw,
                    text_y + ch,
                ];
                push_quad(&mut vertices, underline, bg_uv, [0.0; 4], accent);
                cursor_x += shown * cw;
            }
        }

        // Blinking cursor at the end of the query text when focused.
        // v1.12.26 (P1-01): the caret follows the renderer-global blink
        // phase (`cursor_blink_on`), matching palette/note — the old
        // private wall-clock phase never repainted when no redraw was
        // scheduled, freezing the caret on its last frame.
        if p.search_focused && self.cursor_blink_on {
            let cursor_w = 2.0_f32.max(cw * 0.12);
            push_quad(
                &mut vertices,
                [cursor_x, text_y, cursor_x + cursor_w, text_y + ch],
                bg_uv,
                [0.0; 4],
                fg,
            );
        }

        // Display list: newest-first, filtered by query, virtualized via
        // scroll_offset (skip + take).
        // v1.13.18 P4: the row budget AND the loop's bottom edge both come
        // from the shared PanelLayout geometry — when the「加载更早」footer
        // band is shown (tab has any block), rows end at its separator's
        // top edge instead of overrunning the button.
        let footer_shown = !p.blocks.is_empty();
        let rows_bottom = crate::layout::panel_rows_bottom(&panel_layout, vp_h, footer_shown, ch);
        let max_rows = crate::layout::panel_visible_row_budget(
            panel_layout.list_top,
            panel_layout.row_height,
            ch,
            rows_bottom,
        );
        // v1.15.3 P2 (PLAN_v1153 §4): one cached O(n) filter scan serves both
        // the count (scrollbar math) and the display window below; the scan
        // re-runs only when (blocks.len(), last_block_id, query) changes.
        // The cache lives on PanelState (lent in via PanelDrawParams) so
        // `PanelState::close()` empties it — memory does not linger.
        let (display, total_filtered, max_scroll, scroll_offset) = {
            let mut cache = p.filtered_cache.borrow_mut();
            let indices = cache.get_or_rebuild(p.blocks, p.query);
            let total_filtered = indices.len();
            let max_scroll = total_filtered.saturating_sub(max_rows);
            // Batch 5 Step 2: cache metrics for active_panel_scrollbar_layout
            // (mouse handlers). Written here once per frame; read on every
            // mouse move to avoid re-running the filter (O(n) over all
            // blocks).
            self.cached_panel_scroll_metrics
                .set(Some((total_filtered, max_rows, max_scroll)));
            let scroll_offset = p.scroll_offset.min(max_scroll);
            (
                panel_display_from_indices(p.blocks, indices, scroll_offset, max_rows),
                total_filtered,
                max_scroll,
                scroll_offset,
            )
        };
        let row_h = panel_layout.row_height;
        let mut y = panel_layout.list_top;
        let mut drawn = 0usize;

        for (i, block) in display.iter().enumerate() {
            // v1.13.18 P4: rows stop at the footer band's separator (see
            // rows_bottom above) instead of the raw viewport bottom.
            if drawn >= max_rows || y + ch > rows_bottom {
                break;
            }
            // v1.13.18 P3: list-space selection — the visible row `i` IS the
            // selected one iff its list index (`scroll_offset + i`) matches.
            // Uses the CLAMPED local `scroll_offset` above, not the raw
            // `p.scroll_offset` (a stale offset would highlight the wrong row).
            let selected = scroll_offset + i == p.selection;
            // v1.13.17 S2: hover feedback (same token as the command-surface
            // rows: 4% lift toward white). Selection wins when both hit the
            // same row (CommandSurfaceRowState branch order).
            let hovered = !selected && p.hovered_row == Some(i);
            if selected {
                push_quad(
                    &mut vertices,
                    [panel_x, y - ch * 0.1, panel_x + width_px, y + ch],
                    bg_uv,
                    [0.0; 4],
                    sel_bg,
                );
            } else if hovered {
                push_quad(
                    &mut vertices,
                    [panel_x, y - ch * 0.1, panel_x + width_px, y + ch],
                    bg_uv,
                    [0.0; 4],
                    crate::paint::color_math::lighten_to_white(theme_bg, 0.04),
                );
            }
            let cmd_color = if selected {
                selection_fg
            } else {
                // v1.13.16 (P1): consume classify_exit so Ctrl-C(130)/
                // SIGPIPE(141) stay neutral (dim) here too, matching the
                // main view; only real failures turn red.
                match classify_exit(block.exit_code) {
                    ExitClass::Success => green,
                    ExitClass::Cancelled => dim,
                    ExitClass::Failed => red,
                    ExitClass::Orphan => dim,
                }
            };
            let dur = block_duration_str(block);
            let dur_len = dur.chars().count();
            let cmd_cols = panel_cols.saturating_sub(dur_len + 2).max(1);
            // v0.9 fix: strip prompt prefix so old blocks (captured via
            // snapshot_command_line) show just the command, matching the
            // clean format of editor-submitted commands.
            let cleaned = strip_prompt_prefix(&block.command);
            let label = truncate_str(&cleaned, cmd_cols);
            self.push_text(
                &mut vertices,
                panel_x + cw * 0.5,
                y,
                &label,
                cmd_color,
                cmd_cols,
            );
            if !dur.is_empty() {
                let dur_x = panel_x + width_px - cw * 0.5 - dur_len as f32 * cw;
                let dur_color = if selected { selection_fg } else { dim };
                self.push_text(&mut vertices, dur_x, y, &dur, dur_color, dur_len + 1);
            }
            y += row_h;
            drawn += 1;

            // Expanded output for the selected block.
            if Some(block.id) == p.expanded_id {
                let out_cols = panel_cols.saturating_sub(2).max(1);
                for line in block.output.lines().take(8) {
                    if drawn >= max_rows || y + ch > rows_bottom {
                        break;
                    }
                    let rendered = truncate_str(line, out_cols);
                    self.push_text(
                        &mut vertices,
                        panel_x + cw * 1.5,
                        y,
                        &rendered,
                        dim,
                        out_cols,
                    );
                    y += row_h;
                    drawn += 1;
                }
            }
        }

        // F3-4: Scrollbar indicator on the right edge of the panel list area.
        // Only drawn when there are more filtered blocks than visible (i.e.
        // the list can scroll).
        if let Some(scrollbar) = crate::panel_scrollbar::panel_scrollbar_layout(
            panel_layout.panel_rect,
            panel_layout.list_top,
            total_filtered,
            max_rows,
            scroll_offset,
            ch * 0.8,
        ) {
            let track_x = scrollbar.track[0];
            let track_w = scrollbar.track[2] - scrollbar.track[0];
            let track_y0 = scrollbar.track[1];
            let track_y1 = scrollbar.track[3];
            // Track background (subtle).
            let track_bg = [
                theme_bg[0] * 0.5 + fg[0] * 0.1,
                theme_bg[1] * 0.5 + fg[1] * 0.1,
                theme_bg[2] * 0.5 + fg[2] * 0.1,
                0.50,
            ];
            push_quad(
                &mut vertices,
                [track_x, track_y0, track_x + track_w, track_y1],
                bg_uv,
                [0.0; 4],
                track_bg,
            );
            let thumb_color = color_to_normalized(self.theme.accent);
            push_quad(
                &mut vertices,
                scrollbar.thumb,
                bg_uv,
                [0.0; 4],
                [thumb_color[0], thumb_color[1], thumb_color[2], 0.70],
            );
            // Up arrow indicator when not at the newest.
            if scroll_offset > 0 {
                self.push_text(&mut vertices, track_x - cw * 0.5, track_y0, "▲", dim, 2);
            }
            // Down arrow indicator when not at the oldest.
            if scroll_offset < max_scroll {
                self.push_text(
                    &mut vertices,
                    track_x - cw * 0.5,
                    track_y1 - ch,
                    "▼",
                    dim,
                    2,
                );
            }
        }

        // v1.11.2 X4 (PLAN_v1112 §1.3): footer「加载更早」button — paged
        // history out of SQLite when retention has evicted older blocks.
        // Hidden entirely when the tab has no blocks (PLAN_v1112 §8: the
        // button must not render for an empty list). Shares footer_rect with
        // the scene builder so paint and hit-testing cannot drift, and the
        // footer_shown criterion with the row budget above (v1.13.18 P4).
        if footer_shown {
            let [fx0, fy0, fx1, fy1] = panel_layout.footer_rect;
            // Hairline separator above the footer so it reads as a distinct
            // action zone, not a stray row.
            push_quad(
                &mut vertices,
                [
                    panel_x + cw * 0.5,
                    fy0 - ch * 0.25,
                    panel_x + width_px - cw * 0.5,
                    fy0 - ch * 0.25 + 1.0,
                ],
                bg_uv,
                [0.0; 4],
                separator_color,
            );
            // v1.14.4 (批A): the label literal moved to the shared constant —
            // the atlas warm-up must rasterize exactly the glyphs painted here
            // (unwarmed glyphs are silently skipped by push_text).
            // v1.15.0 (T3): fresh feedback swaps the label in place for 3s;
            // an exhausted ruling dims one notch (muted) but still paints.
            // The a11y button name stays FOOTER_LABEL (panel_component) — the
            // visible text is transient state, the button semantic is not.
            let (label, footer_dim) = crate::panel_component::footer_label_and_dim(
                p.footer_feedback.map(|(text, _)| text),
                p.footer_exhausted,
            );
            let label_color = if footer_dim {
                color_to_normalized(ui.text_muted)
            } else {
                dim
            };
            // Reviewer Minor-7: CJK glyphs render at double cell width —
            // count terminal columns, not chars, or the label centers
            // ~one CJK width off to the right.
            let label_cols: usize = label
                .chars()
                .map(weft_core::grid::terminal_char_width)
                .sum();
            let label_w = label_cols as f32 * cw;
            let center_x = (fx0 + fx1) * 0.5 - label_w * 0.5;
            let center_y = (fy0 + fy1) * 0.5 - ch * 0.5;
            self.push_text(
                &mut vertices,
                center_x,
                center_y,
                label,
                label_color,
                ((fx1 - fx0) / cw) as usize,
            );
        }

        vertices
    }
}

/// v1.12.27a (P1-06②): the panel search field's shown query text and the
/// CARET column within it. v1.20.21: the caret is in-word (a byte offset),
/// so the truncation window follows the caret with EDGE-FOLLOW semantics —
/// the shown window only shifts when the caret crosses its edge (review
/// P2-4: no per-move recenter jitter):
///
/// - everything fits → whole query, caret at its prefix width;
/// - caret inside the tail window (or at/past its left edge) → the tail
///   window under a "…" prefix; the window does NOT move while the caret
///   slides inside it (窗口内移动零平移);
/// - caret scrolled LEFT of the tail window → a window ENDING at the caret
///   (越左缘平移一格 — it shifts one grapheme per ← step back into view).
///
/// Clustering + widths come from the same grapheme segmentation the
/// `panel_query` edit model snaps to, so the caret can never point into a
/// truncated-away cluster.
fn panel_query_display(query: &str, cursor: usize, budget_cols: usize) -> (String, usize) {
    use unicode_segmentation::UnicodeSegmentation;
    let cursor = crate::panel_query::snap_grapheme_boundary(query, cursor);
    let full_w = MetalRenderer::text_col_width(query);
    if full_w <= budget_cols {
        // Everything fits — the caret rides its prefix width.
        let prefix_w = MetalRenderer::text_col_width(&query[..cursor]);
        return (query.to_string(), prefix_w);
    }
    let ellipsis_w = MetalRenderer::text_col_width("…");
    if budget_cols < ellipsis_w {
        // Degenerate budget: even the ellipsis does not fit.
        return (String::new(), 0);
    }
    // Grapheme starts with the column width BEFORE each span, plus the
    // tail boundary: (start_byte, prefix_width).
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut offset = 0usize;
    let mut width_so_far = 0usize;
    for grapheme in query.graphemes(true) {
        spans.push((offset, width_so_far));
        width_so_far += MetalRenderer::text_col_width(grapheme);
        offset += grapheme.len();
    }
    spans.push((offset, width_so_far));
    let prefix_w = MetalRenderer::text_col_width(&query[..cursor]);
    // Tail window: the FIRST (leftmost) grapheme start whose
    // ellipsis-prefixed remainder fits the budget — i.e. the WIDEST tail
    // (the spans list ends with the tail boundary, so "nothing fits"
    // degrades to the bare "…" exactly like the pre-v1.20.21 loop).
    let tail_start = spans
        .iter()
        .find(|(_, before)| ellipsis_w + (full_w - before) <= budget_cols)
        .map(|(start, _)| *start)
        .unwrap_or(offset);
    let tail_prefix_w = spans
        .iter()
        .find(|(start, _)| *start == tail_start)
        .map(|(_, before)| *before)
        .unwrap_or(0);
    if prefix_w >= tail_prefix_w {
        // Caret inside (or at the left edge of) the tail window — show it
        // unchanged; only the caret column follows the caret.
        let caret_col = ellipsis_w + (prefix_w - tail_prefix_w);
        (format!("…{}", &query[tail_start..]), caret_col)
    } else {
        // Caret scrolled left of the tail window — the window STARTS at
        // the caret (pinned right after the "…"): the widest run of
        // graphemes to the caret's right that fits. Each ←/→ step slides
        // the window exactly one grapheme (越左/越右缘平移一格); the tail
        // window above never moves while the caret is inside it, and the
        // caret column here is constant (just after the ellipsis).
        let mut end = cursor;
        for (start, before) in &spans {
            if *start <= cursor {
                continue;
            }
            if ellipsis_w + (before - prefix_w) <= budget_cols {
                end = *start;
            } else {
                break;
            }
        }
        (format!("…{}", &query[cursor..end]), ellipsis_w)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // v1.12.27a (P1-06②) + v1.20.21: the returned column is the CARET
    // column — `cursor_x = text_x + caret_col * cw` stays inside the field
    // because the call-site budget already reserves the caret col out of
    // `text_cols`, and every branch's caret col is <= that budget.
    #[test]
    fn overlong_query_tail_caret_stays_within_budget() {
        let budget = 19; // text_cols 20 minus the reserved caret col
        let ascii = "a".repeat(60);
        let tail = ascii.len();
        let (shown, caret) = panel_query_display(&ascii, tail, budget);
        assert_eq!(caret, budget, "tail truncation saturates the budget");
        assert!(shown.starts_with('…'));
        assert_eq!(MetalRenderer::text_col_width(&shown), caret);

        let cjk = "中".repeat(40);
        let (shown, caret) = panel_query_display(&cjk, cjk.len(), budget);
        assert!(caret <= budget, "CJK query never exceeds the budget");
        assert!(shown.starts_with('…'));
        assert_eq!(MetalRenderer::text_col_width(&shown), caret);
    }

    // Short queries pass through verbatim — the common path is unchanged
    // (a tail caret rides the full width).
    #[test]
    fn short_query_passes_through_verbatim() {
        let (shown, caret) = panel_query_display("vim", 3, 19);
        assert_eq!(shown, "vim");
        assert_eq!(caret, 3);
    }

    // A tail grapheme that cannot fit is dropped whole, never overpainted.
    #[test]
    fn wide_tail_grapheme_that_does_not_fit_is_dropped() {
        // NOTE: "中" is 3 bytes, so the tail caret is byte 5 (a caret at
        // byte 4 would sit INSIDE the cluster and snap back to byte 2 —
        // exactly the `panel_query` model's contract).
        let (shown, caret) = panel_query_display("ab中", 5, 3);
        assert_eq!(shown, "…中");
        assert_eq!(caret, 3);
        let (shown, caret) = panel_query_display("中", 3, 1);
        assert_eq!(shown, "…");
        assert_eq!(caret, 1);
    }

    // ── v1.20.21: edge-follow geometry truth table ─────────────────────
    // 窗口内移动零平移: two carets both inside the tail window see the
    // IDENTICAL shown text — only the caret column differs. No recenter.
    #[test]
    fn moving_inside_the_tail_window_never_shifts_the_window() {
        let query = "x".repeat(40); // 40 cols, budget 20 → tail window "…" + last ~19
        let budget = 20;
        let head_of_tail = query.len() - 19;
        let (shown_a, caret_a) = panel_query_display(&query, head_of_tail, budget);
        let (shown_b, caret_b) = panel_query_display(&query, head_of_tail + 5, budget);
        assert_eq!(
            shown_a, shown_b,
            "window frozen while the caret slides inside"
        );
        assert_eq!(caret_b - caret_a, 5, "only the caret column advances");
    }

    // 越右缘平移一格: in the caret-anchored (left-shifted) regime the shown
    // window grows by exactly one grapheme per → step once saturated.
    #[test]
    fn crossing_the_right_edge_shifts_one_grapheme() {
        let query = "abcdefghij"; // 10 one-col chars
        let budget = 5; // "…" + 4 chars per window
                        // Caret at the head: branch 2 (caret-anchored window ending at 0 →
                        // bare "…"), then each → step widens the window by one char until
                        // the budget saturates.
        let (shown0, _) = panel_query_display(query, 0, budget);
        assert_eq!(shown0, "…abcd", "widest run from the caret that fits");
        // Each → step slides the window one char (start follows the caret).
        let (shown1, caret1) = panel_query_display(query, 1, budget);
        assert_eq!(shown1, "…bcde", "one-grapheme slide per step");
        assert_eq!(caret1, 1, "caret pinned after the ellipsis");
        let (shown3, _) = panel_query_display(query, 3, budget);
        assert_eq!(shown3, "…defg");
    }

    // 越左缘平移一格: stepping ← off the tail window's left edge moves the
    // window one grapheme left (the window now ENDS at the caret).
    #[test]
    fn crossing_the_left_edge_shifts_one_grapheme() {
        let query = "abcdefghij";
        let budget = 5;
        // Tail window (caret at tail): "…" + "fghij" (5 cols), tail starts
        // at byte 5. The caret at the tail-window edge (byte 5) is INSIDE
        // (prefix 5 >= tail prefix 5).
        // Tail window at budget 5 = "…" + 4 chars: "…ghij", tail starts at
        // byte 6; the caret AT byte 6 rides just after the ellipsis.
        let (shown_edge, caret_edge) = panel_query_display(query, 6, budget);
        assert_eq!(shown_edge, "…ghij");
        assert_eq!(caret_edge, 1, "caret rides just after the ellipsis");
        // One more ←: the window STARTS at the caret — one char slides in
        // from the left ("f"), one leaves at the right ("j").
        let (shown_left, caret_left) = panel_query_display(query, 5, budget);
        assert_eq!(shown_left, "…fghi");
        assert_eq!(caret_left, 1, "caret stays pinned after the ellipsis");
        // …and continuing ← keeps the one-grapheme-per-step follow.
        let (shown_left3, _) = panel_query_display(query, 2, budget);
        assert_eq!(shown_left3, "…cdef");
    }
}
