use crate::paint::block_view_model::BlockViewPaintModel;
use crate::renderer::MetalRenderer;

mod actions;
#[cfg(test)]
mod bench;
// v1.14.2 (A1): crate-visible — paint/text.rs's clipped text emitters reuse
// the shared crop kernels. Items inside keep their own visibility.
pub(crate) mod clip;
mod find;
// v1.13.11: crate-visible so the renderer's warmup can reuse the shared
// layout-pass height bounds (the visible-window computation's source of
// truth). Items inside keep their own visibility.
pub(crate) mod layout_pass;
// v1.20.0 (PLAN_v1200 §4 D1): screen-space completed-block chrome carrier.
// crate-visible: surfaces.rs types its `overlay_rows` param against it.
mod output_paint;
pub(crate) mod overlay;
mod row_paint;
mod rows;
// v1.20.0 (D8): crate-visible hit-test tuple (laid rows + clip band + chrome).
pub(crate) use rows::BlockViewHitRows;
mod style;
mod surfaces;
// v1.20.23 governance batch 5 (B-class): build_block_view_vertices split —
// prep halves in vertex_build.rs, paint-loop/chrome halves in
// vertex_chrome.rs (whole-body moves; declared wiring in each header).
mod vertex_build;
mod vertex_chrome;

#[cfg(test)]
#[path = "block_view/streaming_bench.rs"]
mod streaming_bench;

pub(crate) use actions::block_header_action_rects;
// v1.13.11: the warmup computes the same header band height as the paint
// (block_view.rs:94 同式) so the window's header-depth term cannot drift.
pub(crate) use actions::block_header_band_height;
pub(crate) use rows::sticky_block_id;
pub(crate) use rows::sticky_cover_bottom;

#[cfg(test)]
#[path = "block_view/b_path_tests.rs"]
mod b_path_tests;

// v1.20.26: the DECTCEM caret-visibility gate scene — own #[path] file
// (b_path_tests / golden_underlines precedent; golden_tests.rs sits at the
// module-size gate).
#[cfg(test)]
#[path = "block_view/tui_caret_visibility_tests.rs"]
mod tui_caret_visibility_tests;

impl MetalRenderer {
    pub(crate) fn build_block_view_vertices(
        &self,
        model: BlockViewPaintModel<'_>,
        selection: &mut weft_core::selection::SelectionHandler,
    ) -> (
        Vec<f32>,
        Vec<crate::overlay::HitRegion>,
        Vec<weft_core::selection::BlockViewRow>,
    ) {
        let BlockViewPaintModel {
            blocks,
            live_head_lines,
            region_bottom_y,
            cwd,
            git_branch,
            live,
            block_scroll,
            viewport_rows,
            block_hovered,
            block_selected,
            block_action_hovered,
            spinner_phase,
            find_block_highlight,
            find_block_all,
            palette,
            cache_namespace,
            block_diagnose_state,
            ai_configured,
            tui_cursor,
            tui_cursor_visible,
            tui_preedit,
            cursor_blink_on: _,
            is_alt,
            now,
            region,
        } = model;
        let mut verts = Vec::new();
        let mut hit_regions: Vec<crate::overlay::HitRegion> = Vec::new();
        let bv_rows: Vec<weft_core::selection::BlockViewRow> = Vec::new();
        let cw = self.cell_width() as f32;
        let ch = self.cell_height() as f32;
        let vp_w = self.viewport.0;
        let vp_h = self.viewport.1;
        if cw <= 0.0 || ch <= 0.0 || vp_w <= 0.0 || vp_h <= 0.0 {
            return (verts, hit_regions, bv_rows);
        }

        // v1.20.23 governance batch 5 (B-class block-type segment split, plan
        // §1 batch 5): the seven-segment body moved verbatim to
        // `block_view/vertex_build.rs` (frame/layout/surfaces prep) and
        // `block_view/vertex_chrome.rs` (paint loops + chrome); this
        // orchestrator keeps the destructure, the dims guard and the calls in
        // the ORIGINAL program order, threading cross-segment locals through
        // parameters and return values. Two declared borrow wirings: the
        // `block_layout_cache` read guard now lives HERE (so the laid rows
        // can borrow it across the `run_layout_pass` return), and the pane
        // field borrows (`panel_*`) ride `&mut`/`&` parameters where the
        // inline body relied on in-body field splitting. `block_selected`
        // feeds `surfaces::push_block_surfaces` inside `prepare_surfaces`.
        let frame =
            self.build_view_frame(cwd, git_branch, &live, &region, region_bottom_y, &mut verts);
        self.sync_block_layout_cache(blocks, &live, block_scroll, viewport_rows, frame.cols);
        // v1.19.0 (PLAN_v1190 §4 P1-1): sync the region snapshot (internal
        // RefCell) before borrowing it — the Ref feeds the layout pass.
        // (v1.20.23 batch 5 wiring: hoisted next to the cache guard so the
        // `Ref` outlives `run_layout_pass`'s returned laid rows.)
        if let Some(region) = &region {
            self.region_live_cache
                .sync(cache_namespace, region, frame.cols);
        }
        let region_state = self.region_live_cache.state(cache_namespace);
        let cache = self.block_layout_cache.borrow();
        let laid = self.run_layout_pass(
            &cache,
            &frame,
            blocks,
            live,
            palette,
            cache_namespace,
            cwd,
            git_branch,
            block_scroll,
            viewport_rows,
            now,
            block_diagnose_state,
            region,
            region_state.as_deref(),
            Some(&self.styled_lookup_counter),
        );
        let vertex_build::LaidFrame {
            rows,
            row_data,
            overlay_rows,
            live_styled,
            live_output_for_source,
            palette_fp,
            render_generation,
        } = laid;
        let prep = self.prepare_surfaces(
            selection,
            &mut verts,
            &frame,
            blocks,
            live_head_lines,
            live_output_for_source,
            &rows,
            &row_data,
            &overlay_rows,
            block_scroll,
            block_hovered,
            block_selected,
            cw,
            ch,
        );
        let vertex_build::PreparedSurfaces {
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
        } = prep;
        let (first_live_line, last_live_line, caret_painted) = self.paint_rows(
            &mut verts,
            &mut hit_regions,
            &frame,
            &rows,
            &row_data,
            &overlay_rows,
            cw,
            ch,
            selection_bg,
            selection_painted,
            find_hl_bg,
            find_canvas,
            find_canvas_all,
            &sel_interval,
            &doc_source,
            &block_canvases,
            scroll_px,
            clip_top,
            clip_bottom,
            blocks,
            palette,
            cache_namespace,
            ai_configured,
            block_hovered,
            block_action_hovered,
            spinner_phase,
            find_block_highlight,
            find_block_all,
            tui_cursor,
            tui_cursor_visible,
            tui_preedit,
            &live_styled,
            palette_fp,
            render_generation,
        );
        vertex_chrome::log_preedit_diag(
            tui_preedit,
            tui_cursor,
            is_alt,
            first_live_line,
            last_live_line,
            caret_painted,
        );
        self.paint_sticky_header(
            &mut verts,
            &mut hit_regions,
            &bv_rows,
            blocks,
            &frame,
            clip_top,
            clip_bottom,
            cw,
            ch,
            block_hovered,
            block_action_hovered,
            ai_configured,
        );
        self.paint_panel_highlight(
            &mut verts,
            &rows,
            &row_data,
            &frame,
            scroll_px,
            clip_top,
            clip_bottom,
        );
        (verts, hit_regions, bv_rows)
    }
}
