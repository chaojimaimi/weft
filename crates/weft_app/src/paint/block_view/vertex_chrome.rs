//! `build_block_view_vertices`'s paint-loop + chrome segments (v1.20.23
//! governance batch 5 B-class, plan §1 batch 5), moved verbatim out of
//! `paint/block_view.rs` — segment bodies unchanged, wiring newly written.
//! Slices, in original program order:
//! - [`MetalRenderer::paint_rows`] (:402-574) — `RowPaintCtx` assembly +
//!   the per-row paint dispatch loop + the overlay-chrome loop; returns the
//!   three `&mut`-sink locals (`first_live_line` / `last_live_line` /
//!   `caret_painted`) that the original body read after the ctx dropped;
//! - [`log_preedit_diag`] (:576-625) — the PREEDIT_DIAG emission;
//! - [`MetalRenderer::paint_sticky_header`] (:627-693) and
//!   [`MetalRenderer::paint_panel_highlight`] (:695-758).
//!
//! The frame/layout/selection preparation halves live in `vertex_build.rs`.
//! Cross-segment state rides parameters and return values (the
//! pump_process.rs precedent); the segment helpers the bodies reach
//! (`row_paint` / `output_paint` / `overlay` / `rows` / `layout_pass` /
//! `find`) are module paths imported here unchanged.

use std::collections::HashMap;
use std::sync::Arc;

use crate::selection::SelectionDocSource;
use weft_core::blocks::{Block, BlockId, StyledOutput};
use weft_core::grid::Color;
use weft_core::selection::SelectionInterval;

use super::actions::{push_block_header_actions, BlockHeaderActionPaint};
use super::find::FindHighlightCanvas;
use super::layout_pass::LaidRow;
use super::output_paint;
use super::overlay::{self, OverlayChromeRow};
use super::row_paint;
use super::rows;
use super::vertex_build::FrameArtifacts;
use crate::paint::primitives::{color_to_normalized, push_quad, snap_physical_rect};
use crate::paint::ui_helpers::abbreviate_path;

/// The owning-segment key of a structural row (:179-190 verbatim; used by
/// the Separator arms below).
/// v1.10.26: the owning segment key of a structural row. A Separator
/// follows its block's Header (or the live header), so its association is
/// the PRECEDING row's key. LiveCommand/LiveHeader/Separator → live segment.
fn row_block_key(row: &LaidRow<'_>) -> Option<u64> {
    match row {
        LaidRow::Output { block_id, .. } => block_id.map(|b| b.0),
        LaidRow::Command { block_id, .. } => Some(block_id.0),
        LaidRow::Header { block_id, .. } => Some(block_id.0),
        LaidRow::DiagnosePanel { block_id, .. } => Some(block_id.0),
        _ => None,
    }
}

/// Former `build_block_view_vertices` :576-625 verbatim — the
/// PREEDIT_DIAG emission, fed the three sink locals returned by
/// [`MetalRenderer::paint_rows`].
pub(super) fn log_preedit_diag(
    tui_preedit: Option<(&str, Option<(usize, usize)>)>,
    tui_cursor: Option<(usize, usize)>,
    is_alt: bool,
    first_live_line: Option<usize>,
    last_live_line: Option<usize>,
    caret_painted: bool,
) {
    // v1.10.26 (FIX_IME_PREEDIT): B-path diagnostic — emitted once per
    // frame while a BlockView-mode TUI preedit is active. The NORMAL
    // drawn path ("B") stays debug to avoid hot-path noise; the abnormal
    // "active but not painted" paths are promoted to info so a recurrence
    // under the default log level leaves evidence without users needing
    // `RUST_LOG=weft_app=debug`. "empty-text" is a macOS-internal marked-
    // text lifecycle event, not a bug — keep it quiet.
    // v1.20.0: moved after the overlay emission loop so the three
    // RowPaintCtx &mut sinks (first/last_live_line, caret_painted) are
    // released before these reads — order is log-only, zero render impact.
    if let Some((preedit, _)) = tui_preedit {
        let empty = preedit.is_empty();
        let path = if empty {
            "empty-text"
        } else if tui_cursor.is_none() {
            "B-suppressed-none"
        } else if !caret_painted {
            "B-no-match"
        } else {
            "B"
        };
        let abnormal = !empty && (tui_cursor.is_none() || !caret_painted);
        if abnormal {
            tracing::info!(
                show_block_view = true,
                is_alt,
                cursor_col = tui_cursor.map(|c| c.1),
                preedit_len = preedit.chars().count(),
                expected_cursor_line = tui_cursor.map(|c| c.0),
                first_live_line,
                last_live_line,
                caret_painted,
                path,
                "PREEDIT_DIAG"
            );
        } else {
            tracing::debug!(
                show_block_view = true,
                is_alt,
                cursor_col = tui_cursor.map(|c| c.1),
                preedit_len = preedit.chars().count(),
                expected_cursor_line = tui_cursor.map(|c| c.0),
                first_live_line,
                last_live_line,
                caret_painted,
                path,
                "PREEDIT_DIAG"
            );
        }
    }
}

impl crate::renderer::MetalRenderer {
    /// Former `build_block_view_vertices` :402-574 verbatim — `RowPaintCtx`
    /// assembly + the per-row paint dispatch + the overlay-chrome loop. The
    /// frame bundle is destructured at the head under the original local
    /// names; the selection/canvas prep values arrive as parameters (they
    /// were locals at :291-400). Declared body delta: none — the
    /// `&mut`-sink locals are returned because the original read them after
    /// the ctx dropped, and the ctx now drops inside this call.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn paint_rows<'m>(
        &self,
        verts: &mut Vec<f32>,
        hit_regions: &mut Vec<crate::overlay::HitRegion>,
        frame: &FrameArtifacts,
        rows: &[f32],
        row_data: &[LaidRow<'_>],
        overlay_rows: &[OverlayChromeRow],
        cw: f32,
        ch: f32,
        selection_bg: [f32; 4],
        selection_painted: [f32; 4],
        find_hl_bg: [f32; 4],
        find_canvas: FindHighlightCanvas,
        find_canvas_all: FindHighlightCanvas,
        sel_interval: &'m Option<SelectionInterval>,
        doc_source: &'m SelectionDocSource<'m>,
        block_canvases: &'m HashMap<BlockId, [f32; 4]>,
        scroll_px: f32,
        clip_top: f32,
        clip_bottom: f32,
        blocks: &'m [Block],
        palette: &'m [Color; 256],
        cache_namespace: u64,
        ai_configured: bool,
        block_hovered: Option<BlockId>,
        block_action_hovered: Option<crate::block_component::BlockHeaderAction>,
        spinner_phase: f32,
        find_block_highlight: Option<(u64, usize, bool, usize, usize)>,
        find_block_all: Option<&'m crate::paint::overlays::find_draw_state::BlockMatchBuckets>,
        tui_cursor: Option<(usize, usize)>,
        // v1.20.26: whether the caret QUAD is drawn (DECTCEM + preedit
        // override); the anchor and the IME caret area publish regardless.
        tui_cursor_visible: bool,
        tui_preedit: Option<(&'m str, Option<(usize, usize)>)>,
        live_styled: &'m Option<Arc<StyledOutput>>,
        palette_fp: u64,
        render_generation: u64,
    ) -> (Option<usize>, Option<usize>, bool) {
        let FrameArtifacts {
            pitch,
            header_height,
            left,
            right,
            frame_left,
            frame_right,
            cols,
            content_bottom_y,
            bg_uv,
            theme_bg,
            fg,
            accent,
            output_fg,
            prompt_c,
            separator,
            ..
        } = *frame;
        // v1.10.26 (FIX_IME_PREEDIT): B-path PREEDIT_DIAG tracking. Only
        // populated while a preedit is active, so the hot path is untouched
        // on the common (no-IME) frames. `first/last_live_line` record the
        // visible LIVE row span (block_id None, content line present) the
        // caret-matching loop actually iterated; `caret_painted` flips when
        // a live row matched `tui_caret_row_matches` and drew the preedit.
        let preedit_track = tui_preedit.map(|(p, _)| p);
        let mut first_live_line: Option<usize> = None;
        let mut last_live_line: Option<usize> = None;
        let mut caret_painted = false;

        // v1.11.6 (PLAN_v1116 M4/D-j): per-row painters share one ctx. The
        // ctx holds every cross-arm value (F17); its borrows end at the
        // loop's last use, so the post-loop reads of `caret_painted` /
        // `first_live_line` / `last_live_line` and the `verts` return below
        // stay valid.
        let mut pctx = row_paint::RowPaintCtx {
            verts,
            hit_regions,
            cw,
            ch,
            pitch,
            header_height,
            left,
            right,
            frame_left,
            frame_right,
            cols,
            clip_top,
            clip_bottom,
            bg_uv,
            theme_bg,
            fg,
            accent,
            output_fg,
            prompt_c,
            separator,
            selection_bg,
            selection_painted,
            find_hl_bg,
            find_canvas,
            find_canvas_all,
            find_block_all,
            preedit_track,
            first_live_line: &mut first_live_line,
            last_live_line: &mut last_live_line,
            caret_painted: &mut caret_painted,
            blocks,
            palette,
            cache_namespace,
            ai_configured,
            block_hovered,
            block_action_hovered,
            spinner_phase,
            find_block_highlight,
            tui_cursor,
            tui_cursor_visible,
            tui_preedit,
            live_styled,
            palette_fp,
            render_generation,
            block_canvases,
            sel_interval,
            doc_source,
            renderer: self,
        };

        self.paint_row_stream(
            &mut pctx,
            rows,
            row_data,
            overlay_rows,
            content_bottom_y,
            scroll_px,
            clip_top,
            clip_bottom,
            pitch,
            header_height,
        );

        (first_live_line, last_live_line, caret_painted)
    }

    /// The per-row paint dispatch loop + the overlay-chrome loop
    /// (:468-574 verbatim), split out of `paint_rows` so each function stays
    /// within the ≤200-line budget; `pctx`'s `&mut` sinks stay owned by
    /// `paint_rows` (the PREEDIT_DIAG reads after the loop unchanged).
    #[allow(clippy::too_many_arguments)]
    fn paint_row_stream(
        &self,
        pctx: &mut row_paint::RowPaintCtx<'_>,
        rows: &[f32],
        row_data: &[LaidRow<'_>],
        overlay_rows: &[OverlayChromeRow],
        content_bottom_y: f32,
        scroll_px: f32,
        clip_top: f32,
        clip_bottom: f32,
        pitch: f32,
        header_height: f32,
    ) {
        for (i, &dist) in rows.iter().enumerate() {
            let row_top_y = content_bottom_y - dist + scroll_px;
            // M5-b: Output entries are per-visual-row — their band sits
            // `chunk_idx` pitches below the pushed (line-top) dist, exactly
            // the legacy `y + ci * pitch` expression.
            let (row_top_y, row_height) = match &row_data[i] {
                LaidRow::Output { chunk_idx, .. } => (row_top_y + *chunk_idx as f32 * pitch, pitch),
                LaidRow::Header { .. } => (row_top_y, header_height),
                _ => (row_top_y, pitch),
            };
            let row_bottom_y = row_top_y + row_height;

            if row_bottom_y < clip_top || row_top_y > clip_bottom {
                continue;
            }

            let y = row_top_y;

            match &row_data[i] {
                LaidRow::Output { block_id, .. } => {
                    output_paint::paint_output_row(pctx, &row_data[i], y);
                    // v1.13.11 N1.4: collect the visible finished-block ids
                    // for the background-pane warm window. The sink is set
                    // ONLY by `build_background_pane_content` while it
                    // rebuilds a background block pane — the shared paint
                    // loop never lets the active pane write into
                    // `bg_visible_blocks`. Live rows carry block_id None.
                    if let Some(id) = block_id {
                        if let Some((_, sink)) = self.bg_visible_blocks_sink.borrow_mut().as_mut() {
                            sink.push(*id);
                        }
                    }
                }
                LaidRow::Command {
                    command,
                    chunks,
                    collapsed,
                    foldable,
                    block_id,
                } => row_paint::paint_command(
                    pctx, command, chunks, *collapsed, *foldable, *block_id, y,
                ),
                LaidRow::Header {
                    cwd,
                    duration,
                    status,
                    tone,
                    block_id,
                } => row_paint::paint_header(pctx, cwd, duration, status, *tone, *block_id, y),
                LaidRow::LiveHeader { text } => row_paint::paint_live_header(pctx, text, y),
                LaidRow::Separator => {
                    let key = if i == 0 {
                        None
                    } else {
                        row_block_key(&row_data[i - 1])
                    };
                    row_paint::paint_separator(pctx, key, y);
                }
                LaidRow::LiveCommand { command, chunks } => {
                    row_paint::paint_live_command(pctx, command, chunks, y)
                }
                LaidRow::Blank => row_paint::paint_blank(pctx),
                LaidRow::DiagnosePanel {
                    text,
                    block_id,
                    is_first,
                    is_last,
                    is_error,
                } => row_paint::paint_diagnose_panel(
                    pctx, text, *block_id, *is_first, *is_last, *is_error, y,
                ),
            }
        }
        // Under the overlay flag the gap/Header/Separator LaidRows are
        // absent from the stream; their painters run here, after the content
        // rows and before the sticky header (layer order: content < overlay
        // < sticky < panel). Same painters, same arguments as the flag-OFF
        // stream arms above, so a flag toggle is paint-identical (P1). Gap
        // rows are vertex-free placeholders (the gap paints nothing — same
        // as LaidRow::Blank's no-op).
        for chrome in overlay_rows {
            let y = content_bottom_y - chrome.dist_px + scroll_px;
            let chrome_bottom = y + chrome.height_px;
            if chrome_bottom < clip_top || y > clip_bottom {
                continue;
            }
            match chrome.kind {
                overlay::OverlayChromeKind::Gap => {}
                overlay::OverlayChromeKind::Header => {
                    if let (Some(params), Some(id)) = (&chrome.header, chrome.block_id) {
                        row_paint::paint_header(
                            pctx,
                            &params.cwd,
                            &params.duration,
                            &params.status,
                            params.tone,
                            id,
                            y,
                        );
                    }
                }
                overlay::OverlayChromeKind::Separator => {
                    let key = chrome.block_id.map(|id| id.0);
                    row_paint::paint_separator(pctx, key, y);
                }
            }
        }
    }

    /// Former `build_block_view_vertices` :627-693 verbatim — the sticky
    /// header band + its Copy/Fold action hit regions.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn paint_sticky_header(
        &self,
        verts: &mut Vec<f32>,
        hit_regions: &mut Vec<crate::overlay::HitRegion>,
        bv_rows: &[weft_core::selection::BlockViewRow],
        blocks: &[Block],
        frame: &FrameArtifacts,
        clip_top: f32,
        clip_bottom: f32,
        cw: f32,
        ch: f32,
        block_hovered: Option<BlockId>,
        block_action_hovered: Option<crate::block_component::BlockHeaderAction>,
        ai_configured: bool,
    ) {
        let FrameArtifacts {
            layout,
            pitch,
            left,
            right,
            frame_left,
            frame_right,
            cols,
            bg_uv,
            theme_bg,
            separator,
            cwd_c,
            prompt_c,
            fg,
            ..
        } = *frame;
        let sticky_block = rows::sticky_block_id(bv_rows, clip_top, clip_bottom);
        if let Some(block) = sticky_block.and_then(|id| blocks.iter().find(|b| b.id == id)) {
            let cmd = &block.command;
            let block_cwd = block
                .cwd
                .as_deref()
                .map(abbreviate_path)
                .unwrap_or_default();
            let sticky_y = layout.clip_top;
            let header_rows = rows::sticky_header_rows(!block_cwd.is_empty());
            // FIX_STICKY_PARTIAL_ROW: extend the cover past fractional-scroll
            // misalignment so no straddling content row pokes out as a
            // half-height sliver under the sticky band (see rows.rs).
            let sticky_bottom =
                rows::sticky_cover_bottom(bv_rows, sticky_y, sticky_y + header_rows as f32 * pitch);
            let sticky_bg = crate::paint::color_math::lighten_to_white(theme_bg, 0.08);
            push_quad(
                verts,
                [frame_left, sticky_y, frame_right, sticky_bottom],
                bg_uv,
                [0.0; 4],
                sticky_bg,
            );
            push_quad(
                verts,
                {
                    let (y0, y1) = snap_physical_rect(sticky_bottom, sticky_bottom + 1.0);
                    [frame_left, y0, frame_right, y1]
                },
                bg_uv,
                [0.0; 4],
                separator,
            );
            let command_y = if block_cwd.is_empty() {
                sticky_y
            } else {
                self.push_text(verts, left, sticky_y, &block_cwd, cwd_c, cols);
                sticky_y + pitch
            };
            self.push_text(verts, left, command_y, "> ", prompt_c, cols);
            let cmd_x = left + 2.0 * cw;
            let avail = cols.saturating_sub(2).max(1);
            let cmd_color = color_to_normalized(self.theme.foreground);
            self.push_text(verts, cmd_x, command_y, cmd, cmd_color, avail);

            push_block_header_actions(
                self,
                verts,
                hit_regions,
                blocks,
                BlockHeaderActionPaint {
                    block_id: block.id,
                    block_hovered,
                    action_hovered: block_action_hovered,
                    y: sticky_y,
                    pitch,
                    right,
                    cell_width: cw,
                    cell_height: ch,
                    foreground: fg,
                    ai_configured,
                },
            );
        }
    }

    /// Former `build_block_view_vertices` :695-758 verbatim — the panel
    /// highlight accent border.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn paint_panel_highlight(
        &self,
        verts: &mut Vec<f32>,
        rows: &[f32],
        row_data: &[LaidRow<'_>],
        frame: &FrameArtifacts,
        scroll_px: f32,
        clip_top: f32,
        clip_bottom: f32,
    ) {
        let FrameArtifacts {
            pitch,
            content_bottom_y,
            left,
            right,
            bg_uv,
            ..
        } = *frame;
        if let Some(hl_id) = self.panel_highlight {
            let mut hl_top: Option<f32> = None;
            let mut hl_bottom: Option<f32> = None;
            for (i, &dist) in rows.iter().enumerate() {
                let row_top_y = content_bottom_y - dist + scroll_px;
                let row_bottom_y = row_top_y
                    + match &row_data[i] {
                        LaidRow::Command { chunks, .. } => chunks.len().max(1) as f32 * pitch,
                        _ => pitch,
                    };
                let belongs = match &row_data[i] {
                    LaidRow::Output { block_id, .. } => *block_id == Some(hl_id),
                    LaidRow::Command { block_id, .. } => *block_id == hl_id,
                    _ => false,
                };
                if belongs {
                    hl_top = Some(match hl_top {
                        Some(t) => t.min(row_top_y),
                        None => row_top_y,
                    });
                    hl_bottom = Some(match hl_bottom {
                        Some(b) => b.max(row_bottom_y),
                        None => row_bottom_y,
                    });
                }
            }
            if let (Some(top), Some(bottom)) = (hl_top, hl_bottom) {
                let y0 = top.max(clip_top);
                let y1 = bottom.min(clip_bottom);
                if y1 > y0 {
                    let accent = color_to_normalized(self.theme.accent);
                    let accent_alpha = [accent[0], accent[1], accent[2], 0.85];
                    let border_w = 2.0 * self.scale as f32;
                    push_quad(
                        verts,
                        [left - border_w, y0, right + border_w, y0 + border_w],
                        bg_uv,
                        [0.0; 4],
                        accent_alpha,
                    );
                    push_quad(
                        verts,
                        [left - border_w, y1 - border_w, right + border_w, y1],
                        bg_uv,
                        [0.0; 4],
                        accent_alpha,
                    );
                    push_quad(
                        verts,
                        [left - border_w, y0, left, y1],
                        bg_uv,
                        [0.0; 4],
                        accent_alpha,
                    );
                    push_quad(
                        verts,
                        [right, y0, right + border_w, y1],
                        bg_uv,
                        [0.0; 4],
                        accent_alpha,
                    );
                }
            }
        }
    }
}
