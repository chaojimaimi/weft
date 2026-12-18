//! `build_block_view_vertices`'s frame/layout/selection preparation
//! segments (v1.20.23 governance batch 5 B-class, plan §1 batch 5), moved
//! verbatim out of `paint/block_view.rs` — segment bodies unchanged, wiring
//! newly written. Slices, in original program order:
//! - [`MetalRenderer::build_view_frame`] (:94-175) — theme colors, layout,
//!   background quad, fixed-CWD band; returns the shared [`FrameArtifacts`]
//!   bundle (Copy — each later segment destructures it at its head under the
//!   original local names);
//! - [`MetalRenderer::sync_block_layout_cache`] (:192-235) — the
//!   `borrow_mut` sync/pump block, self-contained;
//! - [`MetalRenderer::run_layout_pass`] (:236-289) — counters, live
//!   snapshots, region sync, the layout pass over the CALLER's
//!   `block_layout_cache` guard (the `Ref` stays in the orchestrator so the
//!   laid rows can outlive this call; the in-body `let cache = …borrow()`
//!   became the `cache: &BlockLayoutCache` parameter — the only body delta
//!   in this segment), returning [`LaidFrame`];
//! - [`MetalRenderer::prepare_surfaces`] (:291-400) — selection
//!   fingerprint/interval, bv_rows, find canvases, block surfaces; returns
//!   the [`PreparedSurfaces`] bundle.
//!
//! The paint loops, preedit diagnostic, sticky header and panel highlight
//! (:402-758) live in `vertex_chrome.rs`. No early return existed in these
//! segments (beyond the orchestrator's dims guard, which stayed), so no
//! signal-enum wiring was needed.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::SystemTime;

use weft_core::blocks::{Block, BlockId, InFlightBlock, StyledOutput};
use weft_core::grid::Color;

use super::actions::block_header_band_height;
use super::find;
use super::find::FindHighlightCanvas;
use super::layout_pass::{compute_block_layout_pass, LayoutPassInput, LayoutPassOutput};
use super::overlay::OverlayChromeRow;
use super::rows;
use super::surfaces;
use crate::app_state::BlockDiagnoseState;
use crate::layout::BlockViewLayout;
use crate::paint::grid_cache::BandSync;
use crate::paint::primitives::{
    color_to_normalized, push_quad, scale_color_alpha, snap_physical_rect,
};
use crate::paint::region_cache::RegionSource;
use crate::paint::ui_helpers::abbreviate_path;
use weft_core::selection::SelectionInterval;

/// The frame-level paint bundle computed once per build (:94-175 locals).
/// `Copy`: later segments destructure `*frame` at their heads under the
/// original local names, so the moved bodies stay verbatim.
#[derive(Clone, Copy)]
pub(super) struct FrameArtifacts {
    pub(super) theme_bg: [f32; 4],
    pub(super) fg: [f32; 4],
    pub(super) accent: [f32; 4],
    pub(super) output_fg: [f32; 4],
    pub(super) prompt_c: [f32; 4],
    pub(super) cwd_c: [f32; 4],
    pub(super) separator: [f32; 4],
    pub(super) bg_uv: [f32; 4],
    pub(super) layout: BlockViewLayout,
    pub(super) pitch: f32,
    pub(super) header_height: f32,
    pub(super) left: f32,
    pub(super) right: f32,
    pub(super) frame_left: f32,
    pub(super) frame_right: f32,
    pub(super) cols: usize,
    pub(super) content_bottom_y: f32,
}

/// The layout-pass output plus the pre-move live snapshots and the styled
/// cache fingerprints (:236-289 locals) — returned to the orchestrator so
/// the paint loops (vertex_chrome.rs) receive them under their original
/// names.
pub(super) struct LaidFrame<'a> {
    pub(super) rows: Vec<f32>,
    pub(super) row_data: Vec<super::layout_pass::LaidRow<'a>>,
    pub(super) overlay_rows: Vec<OverlayChromeRow>,
    pub(super) live_styled: Option<Arc<StyledOutput>>,
    pub(super) live_output_for_source: Option<&'a str>,
    pub(super) palette_fp: u64,
    pub(super) render_generation: u64,
}

/// The selection + canvas preparation (:291-400 locals) — consumed by the
/// paint loops via `RowPaintCtx` and by the sticky/highlight segments.
pub(super) struct PreparedSurfaces<'m> {
    pub(super) sel_interval: Option<SelectionInterval>,
    pub(super) doc_source: crate::selection::SelectionDocSource<'m>,
    pub(super) bv_rows: Vec<weft_core::selection::BlockViewRow>,
    pub(super) selection_bg: [f32; 4],
    pub(super) selection_painted: [f32; 4],
    pub(super) find_hl_bg: [f32; 4],
    pub(super) find_canvas: FindHighlightCanvas,
    pub(super) find_canvas_all: FindHighlightCanvas,
    pub(super) block_canvases: HashMap<BlockId, [f32; 4]>,
    pub(super) scroll_px: f32,
    pub(super) clip_top: f32,
    pub(super) clip_bottom: f32,
}

impl crate::renderer::MetalRenderer {
    /// Former `build_block_view_vertices` :94-175 verbatim — theme colors +
    /// layout + background quad + fixed-CWD band. The `live`/`region`
    /// parameters are shared reads (the body only asks `is_none`); `verts`
    /// receives the background quad.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn build_view_frame<'m>(
        &self,
        cwd: Option<&'m str>,
        git_branch: Option<&'m str>,
        live: &Option<InFlightBlock<'m>>,
        region: &Option<RegionSource<'m>>,
        region_bottom_y: f32,
        verts: &mut Vec<f32>,
    ) -> FrameArtifacts {
        let theme_bg = scale_color_alpha(color_to_normalized(self.theme.background), self.opacity);
        let fg = color_to_normalized(self.theme.foreground);
        let accent = color_to_normalized(self.theme.accent);
        // v1.13.12 FIX-F (D2): the block view's no-ANSI / no-semantic-hit
        // fallback fg is the SAME data flow as the live grid's Default fg
        // (output_paint.rs `fallback: ctx.output_fg`), so it must read
        // `theme.foreground` too — a custom theme with
        // `output.default ≠ foreground` used to paint the two surfaces
        // differently for the same command. After this change
        // `output_default` has zero production consumers (the config key
        // stays accepted for compatibility).
        let output_fg = color_to_normalized(self.theme.foreground);
        let prompt_c = crate::paint::color_math::mix_fg_over_bg(fg, theme_bg, 0.30);
        let cwd_c =
            crate::paint::primitives::derive_cwd_gray(color_to_normalized(self.theme.foreground));
        let separator = color_to_normalized(self.theme.separator);
        let (su, sv, suw, svh) = self.space_uv();
        let bg_uv = [su, sv + svh, su + suw, sv];

        let ctx = self.layout_ctx.expect("LayoutCtx built at draw() entry");
        // v1.20.9 R3: the fixed CWD band stays hidden on pseudo-block frames
        // (region Some + live None: the submit-to-133;B window). Its band
        // used to peek out below the editor box there, because
        // command_from_editor=Some forces Passthrough so the box is not
        // drawn to cover it — and the metrics side (runtime.rs
        // block_cwd_header_active) is Editor-gated, so it never counted the
        // band row in that window either. Keeping paint and metrics on the
        // same side of that gate restores the v1.10.34-era equivalence.
        let cwd_header_active = cwd.is_some() && live.is_none() && region.is_none();

        let layout = crate::layout::layout_block_view(&ctx, region_bottom_y, cwd_header_active);
        let pitch = layout.pitch;
        let header_height = block_header_band_height(pitch, self.scale);
        let left = layout.left;
        let right = layout.right;
        let (frame_left, frame_right) = (layout.frame_left, layout.frame_right);
        let cols = layout.cols;
        let content_bottom_y = layout.clip_bottom;

        push_quad(
            verts,
            [
                frame_left,
                layout.clip_top,
                frame_right,
                region_bottom_y.max(0.0),
            ],
            bg_uv,
            [0.0; 4],
            theme_bg,
        );

        if cwd_header_active {
            let cwd = cwd.expect("active fixed CWD has text");
            let fixed_y = layout.fixed_cwd_y;
            // v1.10.34: draw the separator INSIDE the band the layout
            // reserves for it ([clip_bottom, fixed_cwd_y) — one pitch), with
            // a gap above the CWD text. It was previously drawn at
            // [fixed_y, fixed_y+2.0] — flush against the text's top edge,
            // which read as the CWD being visually cut off by the line.
            // The gap (0.35*pitch above the text top, i.e. 0.65*pitch below
            // the band top) keeps breathing room to the text while staying
            // clear of the scrolled content above.
            let gap = 0.35 * pitch;
            let (sep_y0, sep_y1) = snap_physical_rect(fixed_y - gap - 2.0, fixed_y - gap);
            push_quad(
                verts,
                [frame_left, sep_y0, frame_right, sep_y1],
                bg_uv,
                [0.0; 4],
                separator,
            );
            let display = abbreviate_path(cwd);
            let display = if let Some(b) = git_branch {
                format!("{display} git:({b})")
            } else {
                display
            };
            if !display.is_empty() {
                self.push_text(verts, left, fixed_y, &display, cwd_c, cols);
            }
        }

        FrameArtifacts {
            theme_bg,
            fg,
            accent,
            output_fg,
            prompt_c,
            cwd_c,
            separator,
            bg_uv,
            layout,
            pitch,
            header_height,
            left,
            right,
            frame_left,
            frame_right,
            cols,
            content_bottom_y,
        }
    }

    /// Former `build_block_view_vertices` :192-235 verbatim — the
    /// `borrow_mut` layout-cache sync/pump block (freeze band included).
    pub(super) fn sync_block_layout_cache(
        &self,
        blocks: &[Block],
        live: &Option<InFlightBlock<'_>>,
        block_scroll: f32,
        viewport_rows: usize,
        cols: usize,
    ) {
        {
            let mut cache = self.block_layout_cache.borrow_mut();
            // v1.20.0 (PLAN_v1200 §4 D2e): the overlay flag joins the sync
            // state — a toggle marks the derived prefix sums dirty so the
            // next build_prefix_sum re-derives them O(n).
            cache.set_complete_block_overlay(self.complete_block_overlay);
            // M6-b B-1: same band as rows.rs; B-5 pump gate also in rows.rs.
            // F7-2 (PLAN_v1184 §2-F7-2): during the rewrap freeze (self-zoom
            // window / live-resize drag) the band is DEFER-ALL — `high_rows=0`
            // makes `fully_above` true for every block, so every cols-stale
            // entry defers and keeps serving its stale (self-consistent)
            // tables; uncached blocks still Both-build (the layout pass's
            // `get()` precondition). Settling reuses the existing machinery:
            // the freeze lifts → the next sync passes the real band →
            // in-band blocks rebuild immediately, the rest defer to the idle
            // pump. No new convergence channel.
            //
            // Budget interaction (rust-reviewer P1-1): a defer-all band
            // makes `enforce_table_budget`'s band-exempt set EMPTY (its
            // `bottom < 0` guard never holds), so a session above the
            // 256MiB table budget can degrade VISIBLE blocks during the
            // freeze window — and the degraded rebuild is itself suppressed
            // while `fully_above` holds, so the metrics shell persists for
            // the whole animation. Bounded by the freeze window (the flush
            // verdict); ~86MiB sessions never cross the budget. Revisit if
            // either the freeze semantics or the budget threshold change.
            let freeze = crate::paint::zoom_render::rewrap_freeze_active();
            let band = if freeze {
                BandSync {
                    low_rows: 0,
                    high_rows: 0,
                }
            } else {
                BandSync::for_viewport(block_scroll as usize, viewport_rows)
            };
            cache.sync_blocks(blocks, cols, band);
            // F7-2: the idle pump is ALSO frozen — pump_deferred rebuilds
            // regardless of band (the band only orders candidates), so a
            // drain here would rebuild deferred blocks at the in-flight cols
            // and defeat the freeze. One boolean read per frame.
            if !freeze && self.block_view_pump_idle(live.as_ref()) {
                cache.pump_deferred(blocks, cols, band, 1);
            }
        }
    }

    /// Former `build_block_view_vertices` :236-289 verbatim — counters,
    /// live snapshots, region sync, layout pass. Declared body delta: the
    /// in-body `let cache = self.block_layout_cache.borrow();` became the
    /// `cache` parameter (the orchestrator's guard must outlive the laid
    /// rows, which borrow it).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn run_layout_pass<'a>(
        &self,
        cache: &'a crate::paint::grid_cache::BlockLayoutCache,
        frame: &FrameArtifacts,
        blocks: &'a [Block],
        live: Option<InFlightBlock<'a>>,
        palette: &'a [Color; 256],
        cache_namespace: u64,
        cwd: Option<&'a str>,
        git_branch: Option<&'a str>,
        block_scroll: f32,
        viewport_rows: usize,
        now: SystemTime,
        block_diagnose_state: &'a HashMap<BlockId, BlockDiagnoseState>,
        region: Option<RegionSource<'a>>,
        region_state: Option<&'a crate::paint::region_cache::PaneRegionState>,
        styled_lookup_counter: Option<&'a std::cell::Cell<usize>>,
    ) -> LaidFrame<'a> {
        let FrameArtifacts {
            cols,
            layout,
            pitch,
            header_height,
            content_bottom_y,
            ..
        } = *frame;
        self.styled_lookup_counter.set(0);
        self.styled_paint_us_counter.set(0);
        let palette_fp = self.block_palette_fingerprint(palette);
        let render_generation = self.styled_cache_generation();
        // v1.10.5: live rows read styles from the in-flight block before `live` is moved.
        let live_styled = live
            .as_ref()
            .and_then(|live| live.styled_output.map(std::sync::Arc::clone));
        // v1.10.26: the live composed document (selection source) is extracted
        // BEFORE the layout pass moves `live` (its &str outlives the frame).
        let live_output_for_source = live.as_ref().map(|live| live.output);
        // M5-b: laid rows borrow from the cache (zero-copy) until `row_data`'s last read.
        let layout_out = compute_block_layout_pass(
            LayoutPassInput {
                blocks,
                live,
                pane_session_id: cache_namespace,
                cwd,
                git_branch,
                block_scroll,
                viewport_rows,
                cols,
                pitch,
                header_height,
                content_bottom_y,
                clip_top: layout.clip_top,
                clip_bottom: content_bottom_y,
                resolve_styles: true,
                styled_lookup_counter,
                // v1.20.0 (PLAN_v1200 §4 D10): renderer frame state synced
                // from the pane each redraw (redraw_controller.rs).
                complete_block_overlay: self.complete_block_overlay,
                block_diagnose_state,
                now,
                region,
                region_state,
            },
            cache,
            &mut self.live_layout_cache.borrow_mut(),
        );
        let LayoutPassOutput {
            rows,
            row_data,
            expanded_block_count,
            overlay_rows,
        } = layout_out;
        self.last_expanded_block_count.set(expanded_block_count);

        LaidFrame {
            rows,
            row_data,
            overlay_rows,
            live_styled,
            live_output_for_source,
            palette_fp,
            render_generation,
        }
    }

    /// Former `build_block_view_vertices` :291-400 verbatim — selection
    /// fingerprint/interval, bv_rows, find highlight canvases, block
    /// surfaces. `selection` is `&mut` (stale-anchor clearing).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare_surfaces<'m>(
        &self,
        selection: &mut weft_core::selection::SelectionHandler,
        verts: &mut Vec<f32>,
        frame: &FrameArtifacts,
        blocks: &'m [Block],
        live_head_lines: usize,
        live_output_for_source: Option<&'m str>,
        rows: &[f32],
        row_data: &[super::layout_pass::LaidRow<'_>],
        overlay_rows: &[OverlayChromeRow],
        block_scroll: f32,
        block_hovered: Option<BlockId>,
        block_selected: Option<BlockId>,
        cw: f32,
        ch: f32,
    ) -> PreparedSurfaces<'m> {
        let FrameArtifacts {
            layout,
            pitch,
            header_height,
            content_bottom_y,
            bg_uv,
            ..
        } = *frame;
        let scroll_px = block_scroll * pitch;
        let clip_top = layout.clip_top;
        let clip_bottom = content_bottom_y;

        // v1.10.22: shared selection color (theme.selection base + WCAG 3:1
        // adaptive guarantee, evaluated against both the raw theme bg and
        // the stripe canvas bg — see selection_color.rs). The composite
        // chain below stays; error/warning tone and hover rows sit on more
        // heavily tinted canvases and may land slightly under 3:1 there
        // (accepted boundary, still far above the pre-fix 1.27-1.75).
        // v1.11.6 (M7/D-e): also take `.painted` — the opaque C1 text
        // contrast benchmark for selected cells (grid-same source, zero
        // new computation — one cached selection_colors() call).
        let selection_colors = crate::paint::selection_color::selection_colors(&self.theme);
        let selection_bg = selection_colors.quad;
        let selection_painted = selection_colors.painted;
        // v1.10.26 (FIX_SELECTION_CONTENT_ANCHORS): the selection is
        // content-anchored — no row snapshot, no `sync_rows`, no
        // `selected_row_identities` retention. `bv_rows` culls to the pure
        // visible window again. A structural document change (split / block
        // finish / deletion — the finished-block id order differs from the
        // fingerprint recorded at selection start) makes the anchors stale,
        // so the selection is cleared right here. Streaming append to the
        // live segment is NOT part of the fingerprint and never clears.
        if selection.block_view_selection.is_some() {
            // v1.10.26 (rust-reviewer S1): the fingerprint keys on the live
            // document's HEAD length too — a preserved superseded frame
            // prepends lines into the composed document and silently shifts
            // every live-segment anchor even though the finished-block order
            // is unchanged.
            let fingerprint =
                crate::selection::block_selection_fingerprint(blocks, live_head_lines);
            if selection.block_doc_fingerprint.as_deref() != Some(fingerprint.as_slice()) {
                tracing::info!(
                    ?fingerprint,
                    "block document structure changed; cleared anchor selection"
                );
                selection.clear();
            }
        }
        let doc_source = crate::selection::SelectionDocSource::new(blocks, live_output_for_source);
        // Per-frame derived selection interval (single direction: content
        // source → highlight; never snapshot → content).
        let sel_interval = selection
            .block_view_selection
            .map(|sel| sel.interval(&doc_source));
        let bv_rows = rows::build_bv_rows(
            rows,
            row_data,
            rows::BvRowsGeometry {
                pitch,
                header_height,
                content_bottom_y,
                scroll_px,
                clip_top,
                clip_bottom,
                cull: true,
            },
        );
        let find_hl_bg = {
            let ui = crate::ui_tokens::UiColors::from_theme(&self.theme)
                .with_increase_contrast(self.increase_contrast);
            let fm = color_to_normalized(ui.find_match);
            [
                fm[0],
                fm[1],
                fm[2],
                crate::paint::overlays::find_draw_state::CURRENT_MATCH_ALPHA,
            ]
        };
        let find_canvas = find::FindHighlightCanvas {
            cell_width: cw,
            cell_height: ch,
            background_uv: bg_uv,
            color: find_hl_bg,
        };
        // v1.20.21: the all-match pass draws at the 0.20 baseline (same
        // token family; the current match's 0.50 canvas above stays).
        let find_hl_bg_all = {
            let ui = crate::ui_tokens::UiColors::from_theme(&self.theme)
                .with_increase_contrast(self.increase_contrast);
            let fm = color_to_normalized(ui.find_match);
            [
                fm[0],
                fm[1],
                fm[2],
                crate::paint::overlays::find_draw_state::ALL_MATCH_ALPHA,
            ]
        };
        let find_canvas_all = find::FindHighlightCanvas {
            cell_width: cw,
            cell_height: ch,
            background_uv: bg_uv,
            color: find_hl_bg_all,
        };

        let block_canvases = surfaces::push_block_surfaces(
            self,
            verts,
            rows,
            row_data,
            overlay_rows,
            &layout,
            surfaces::BlockSurfaceState {
                scroll_px,
                header_height,
                hovered: block_hovered,
                selected: block_selected,
            },
        );

        PreparedSurfaces {
            sel_interval,
            doc_source,
            bv_rows,
            selection_bg,
            selection_painted,
            find_hl_bg,
            find_canvas,
            find_canvas_all,
            block_canvases,
            scroll_px,
            clip_top,
            clip_bottom,
        }
    }
}
