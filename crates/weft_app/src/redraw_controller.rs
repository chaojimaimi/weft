//! Redraw processing extracted from window event dispatch.
//!
//! v1.12.25 (3-B-2 P2-02): the pump/process segment and the owned pre-draw
//! snapshot helpers moved verbatim to the `redraw/` submodule family
//! (`pump_process.rs` / `snapshots.rs`); `run_redraw` keeps the draw segment
//! and the tail, calling the phases through `PhaseOutcome`.

use super::*;
use crate::redraw::PhaseOutcome;

impl App {
    /// v1.11.10 (PLAN_v11110 M-B/D-e): the RedrawRequested entry — honors
    /// both early returns (synchronized-output suppression, route-consume).
    pub(super) fn handle_redraw_requested(&mut self) {
        self.run_redraw(false);
    }

    /// v1.11.10 (PLAN_v11110 M-B/D-d/D-e): the Resized-branch entry during a
    /// live drag — same-tick synchronous draw that bypasses the two early
    /// returns below (see the WHY comments on each gate).
    pub(super) fn handle_redraw_requested_forced(&mut self) {
        self.run_redraw(true);
    }

    fn run_redraw(&mut self, forced: bool) {
        // v1.14.0 (PLAN_v1140 T1): reveal maintenance runs before every
        // early-return — finished close tweens perform their real teardown
        // even on frames that end up suppressed, so a Closing overlay can
        // never get stuck, and finished open tweens release the tick
        // thread's live count. `frame_now` anchors this frame's reveal
        // values (Instant injected; no per-site clock reads).
        let frame_now = std::time::Instant::now();
        self.maintain_overlay_reveals(frame_now);
        // v1.14.0 (T2): sidebar width anim — the override write must
        // precede every `sidebar_width()` consumer in this frame.
        self.maintain_sidebar_width_anim();
        // v1.14.0 (T3): drop finished tab-bar tweens (paint fallback equals
        // the tween target, so the drop never jumps).
        self.maintain_tab_bar_tweens(frame_now);
        // v1.14.0 (T4): hover fade sync — one chokepoint before the
        // draw-state projection (tab_bar_state reads the registry).
        self.sync_hover_fades(frame_now);
        // v1.12.25 (3-B-2 P2-02): pump/process 段（原 :55-236）外移到
        // redraw/pump_process.rs，方法体逐字平移；段内 4 处早返回转
        // PhaseOutcome::Abort，此处 match 后原样续 return（返回时机不变）。
        // `had_output` 是跨段共享变量（原 :69 局部），经返回值显式传递。
        let (outcome, had_output) = self.redraw_pump_phase();
        match outcome {
            PhaseOutcome::Abort => return,
            PhaseOutcome::Continue => {}
        }
        let outcome = self.redraw_process_phase(forced, had_output);
        match outcome {
            PhaseOutcome::Abort => return,
            PhaseOutcome::Continue => {}
        }

        // v0.9 H1: borrow the active Tab once and access its fields
        // (terminal guard / ime_preedit / selection_handler / block scroll)
        // as disjoint borrows. `active_mut()` borrows `self.sessions`
        // mutably; `self.renderer` is a disjoint field of `App`, so
        // `(&mut self.renderer, tab.lock_terminal())` can coexist — the T10
        // guard is owned and carries no borrow of the tab. Reading
        // `prev_drawn_tab()` before `active_mut()` avoids a borrow conflict.
        let active = self.sessions.active_idx();
        // Compute the tab bar state BEFORE borrowing `self.sessions`
        // mutably below: `tab_bar_state()` reads tab labels and would
        // conflict with `active_mut()`. The returned `TabBarDrawState`
        // is owned and lives for the whole draw call.
        let tab_bar = self.tab_bar_state();
        // v1.11 audit (PLAN_audit_fix_batch3 C4): the pre-draw state the
        // overlay/settings builders need is captured as OWNED per-domain
        // snapshots while `self` is only shared-borrowed. The old inline
        // locals compiled only because every borrowed projection stayed in
        // this function body; hoisted into helpers, any `&self`-tied view
        // struct would conflict with the `&mut sessions` borrow below.
        // AiSettingsView / PaletteFormView are therefore constructed AT
        // their use point from these snapshots, never stored in a struct
        // that crosses the `active_mut()` boundary.
        let settings_is_narrow = self.settings_is_narrow();
        let terminal_owns_ime = self.overlay_input_owner().is_none();
        // v1.12.26 (P1-01): computed here beside `terminal_owns_ime` — the
        // owner probe borrows all of `&self`, which conflicts with the
        // `terminal` borrow held from :80 down to the anim_active consumer
        // below, so the result is hoisted into this owned local.
        let overlay_text_input_active = self.overlay_input_owner().is_some_and(|owner| {
            crate::input_router::OverlayInputOwner::TEXT_INPUT_HOLDERS.contains(&owner)
        });
        // C1 gating: with the settings panel closed the whole settings
        // construction chain is skipped (String collection included) — the
        // panel was the only consumer of this data (评审已核实).
        let settings_open = self.settings.open;
        let settings_ai_snap = settings_open.then(|| self.ai_settings_snapshot());
        let settings_owned_snap = settings_open.then(|| self.settings_owned_snapshot());
        let palette_snap = self.palette_snapshot();
        let prev_drawn = self.sessions.prev_drawn_tab();
        // v1.7.3-C: snapshot the bookmarked-block set before the mutable
        // `tab` borrow below. `annotation_store()` borrows `self.sessions`
        // immutably, which would conflict with `active_mut()`.
        // v1.11 audit (PLAN_audit_fix_batch3 C3): refcount bump, not a clone.
        let bookmarked_blocks = std::sync::Arc::clone(&self.bookmarked_blocks);
        // v1.12.25 (audit 3-B, P1-01): unreachable — the empty-tabs guard at
        // the top of run_redraw already returned; this arm is type-forced,
        // not a panic path.
        let Some(tab) = self.sessions.active_mut() else {
            return;
        };
        // v1.0 P0-b: when the active tab changed since the last frame,
        // the renderer's per-row grid cache is stale — force a full
        // redraw before drawing.
        let tab_changed = active != prev_drawn;
        // F2 P0-1: keep the editor cursor visible inside the clamped (30%
        // viewport) prompt box. Computed once per frame so any cursor move,
        // text edit, or resize is covered before the overlay stack is built.
        let prompt_max_rows = self
            .renderer
            .as_ref()
            .and_then(|r| r.layout_ctx)
            .map(|ctx| {
                let ch = ctx.cell_h;
                if ch <= 0.0 {
                    return 1usize;
                }
                let max_box_h = ctx.viewport.1 * 0.30;
                (((max_box_h / ch).floor() - 2.0).max(1.0) as usize).max(1)
            })
            .unwrap_or(1);
        tab.with_terminal(|terminal| {
            if terminal.effective_input_mode() == weft_core::input::InputMode::Editor {
                terminal
                    .editor_mut()
                    .buffer
                    .ensure_cursor_visible(prompt_max_rows);
            }
        });
        // v1.3 Batch 5.5 / v1.11 audit P1-1 (PLAN_audit_fix_batch3 C2):
        // compute pane layouts BEFORE the mutable `pane` borrow below. The
        // split tree is read-only structure; background panes' Terminals are
        // read-only during draw (only the active pane's selection_handler
        // mutates).
        //
        // ORDER CONTRACT (Tab::active_pane_views): the read-only
        // `split_tree().layout` walk below MUST complete before
        // `active_pane_views()` is called — the returned views hold `&mut
        // Tab` for the rest of the draw scope, so nothing else may touch
        // the tab in that window.
        let content_rect: crate::layout::Rect = match self.renderer.as_ref() {
            Some(renderer_ref) => {
                let chrome_top = renderer_ref
                    .tab_bar_height()
                    .max(renderer_ref.titlebar_height());
                let sidebar_placement = crate::ui_tokens::sidebar_placement(
                    self.panel.open,
                    renderer_ref.sidebar_width(),
                    renderer_ref.sidebar_push_width(),
                );
                [
                    renderer_ref.padding_x + sidebar_placement.terminal_push_width,
                    renderer_ref.padding_y + chrome_top,
                    renderer_ref.viewport.0 - renderer_ref.padding_x,
                    renderer_ref.viewport.1 - renderer_ref.padding_y,
                ]
            }
            None => [0.0, 0.0, 0.0, 0.0],
        };
        let pane_layouts_snapshot: Vec<(weft_core::pane_layout::PaneId, crate::layout::Rect)> =
            tab.split_tree().layout(content_rect);
        let active_pane_id = tab.active_pane_id();
        let active_pane_rect = pane_layouts_snapshot
            .iter()
            .find(|(id, _)| *id == active_pane_id)
            .map(|(_, rect)| *rect)
            .unwrap_or(content_rect);
        // v1.15.0 (T3): footer feedback snapshot BEFORE `active_pane_views()`
        // takes the exclusive `&mut Tab` borrow for the rest of the draw
        // scope (the :166-173 snapshot precedent). The message must be
        // OWNED here — the &str projection downstream borrows this frame
        // local (the feedback String lives inside `tab`, which is exclusively
        // borrowed by the pane views). A tiny clone, only while a feedback
        // is showing; the exhausted flag reads the ACTIVE pane's tracker
        // through the `with_terminal` lock (the :128 read precedent).
        let footer_feedback_snapshot: Option<(String, std::time::Instant)> = tab
            .footer_feedback
            .as_ref()
            .map(|(text, at)| (text.clone(), *at));
        // P3-3: skip the tracker lock entirely when the panel is closed.
        let footer_exhausted_snapshot = self.panel.open
            && tab
                .with_terminal(|t| t.block_tracker().footer_exhausted())
                .unwrap_or(false); // 终端锁不可用按“未穷尽”兜底（快照仅用于渲染判定）
                                   // T10 P1: the active pane's guard plus every background pane's guard
                                   // are scoped to this block — `clear_background_grid_dirty` below
                                   // re-locks the background panes, so the guards MUST drop first
                                   // (D9 rule 2: no nested locks).
        {
            let crate::tab::PaneViewSet {
                active: pane,
                backgrounds,
            } = tab.active_pane_views();
            // Pair each background view with its layout rect — the same fusion the raw-pointer
            // bridge used to do inline. Empty for single-pane tabs; renderer-None's degenerate
            // [0,0,0,0] rects are never consumed (draw is gated on `Some(renderer)` below).
            // T10 P1: `terminal: &view.terminal` reborrows the background pane's
            // owned guard — the draw is the only consumer (guard covers the frame).
            let background_panes: Vec<crate::renderer::PaneRenderInfo> = pane_layouts_snapshot
                .iter()
                .filter(|(id, _)| *id != active_pane_id)
                .filter_map(|(id, rect)| {
                    let view = backgrounds.iter().find(|b| b.pane_id == *id)?;
                    Some(crate::renderer::PaneRenderInfo {
                        rect: *rect,
                        terminal: &view.terminal,
                        block_scroll: view.block_scroll,
                        submit_on_ctrl_enter: self.config_state.config.editor.submit_on_ctrl_enter,
                        pane_session_id: view.pane_session_id,
                    })
                })
                .collect();
            tracing::debug!(
                content_rect = ?content_rect,
                active_id = ?active_pane_id,
                active_rect = ?active_pane_rect,
                pane_layouts = ?pane_layouts_snapshot,
                bg_count = background_panes.len(),
                "draw pane layouts"
            );
            // T10 P1: the active pane's terminal guard covers the whole draw.
            // `as_deref_mut` reborrow keeps the guard local (its scope ends after
            // the dirty-clear) while `terminal` behaves as `&mut Terminal`.
            let mut terminal_guard = pane.lock_terminal();
            if let Some(terminal) = terminal_guard.as_deref_mut() {
                // v1.20.23 governance batch 5 (B-class build/present
                // extraction, plan §1 batch 5): the draw segment moved
                // verbatim to redraw/build.rs + redraw/present.rs. The frame
                // bundle below is new wiring only — assembled from disjoint
                // field borrows (the `&mut sessions` tab borrow forbids a
                // `&mut self` method here), it carries exactly the values
                // the moved body read from `self.*` and the pre-borrow
                // hoisted locals; every rename is declared in the two
                // modules' headers. No early returns exist in this segment,
                // so no PhaseOutcome is involved.
                let draw_frame = crate::redraw::build::DrawFrame {
                    window: self.window.as_ref(),
                    window_runtime: &self.window_runtime,
                    interaction: &self.interaction,
                    find: &self.find,
                    note_editor: &self.note_editor,
                    palette: &self.palette,
                    settings: &self.settings,
                    ai_state: &self.ai_state,
                    ai_connection_status: &self.ai_connection_status,
                    block_diagnose_state: &self.block_diagnose_state,
                    config_state: &self.config_state,
                    gpu_completion_rx: &self.gpu_completion_rx,
                    frame_trace_enabled: self.frame_trace_enabled,
                    frame_now,
                    forced,
                    had_output,
                    tab_bar: &tab_bar,
                    tab_changed,
                    background_panes: &background_panes,
                    pane_layouts_snapshot: &pane_layouts_snapshot,
                    active_pane_rect,
                    active_pane_id,
                    footer_feedback_snapshot,
                    footer_exhausted_snapshot,
                    settings_is_narrow,
                    terminal_owns_ime,
                    overlay_text_input_active,
                    settings_ai_snap,
                    settings_owned_snap,
                    palette_snap: &palette_snap,
                };
                let renderer_ref = self.renderer.as_mut();
                if let Some(renderer) = renderer_ref {
                    // Field-level thread-through (the disjoint-field split
                    // the inline body relied on): the overlay stack borrows
                    // panel.query/ime_preedit/filtered_cache and the pane's
                    // ime fields across phases, while the highlight expiry
                    // mutably borrows two OTHER panel fields and the present
                    // call mutably borrows selection_handler.
                    let overlay_inputs =
                        crate::redraw::build::redraw_frame_prep(&draw_frame, renderer);
                    let overlays = crate::redraw::build::assemble_overlays(
                        &draw_frame,
                        &self.panel,
                        &self.panel.query,
                        &self.panel.ime_preedit,
                        &self.panel.filtered_cache,
                        renderer,
                        terminal,
                        &pane.ime_preedit,
                        pane.ime_preedit_cursor,
                        &overlay_inputs,
                    );
                    let draw_state = crate::redraw::build::prepare_draw_state(
                        &draw_frame,
                        &mut self.panel.highlight,
                        &mut self.panel.highlight_until,
                        &mut self.frame_id,
                        renderer,
                        terminal,
                        pane,
                        bookmarked_blocks,
                    );
                    crate::redraw::present::redraw_present(
                        &draw_frame,
                        &self.panel,
                        renderer,
                        terminal,
                        &mut pane.selection_handler,
                        pane.pane_session_id,
                        &overlays,
                        draw_state.blink_on,
                        draw_state.block_scroll,
                        draw_state.scroll_metrics,
                    );
                }
                // (from the former post-draw block) clear the active pane's
                // dirty rows under the same guard — unconditional exactly as
                // before the T10 migration (runs with or without a renderer).
                terminal.grid_mut().clear_all_dirty();
            }
        }
        // v1.0 P0-b: clear the grid's per-row dirty flags now that
        // the renderer has consumed them. (T10 P1: the active-pane half was
        // moved into the scoped draw block above — it clears under the same
        // guard, unconditionally exactly as before.) The next frame will
        // mark rows dirty only if new PTY output / cursor movement changes
        // them, enabling incremental rendering. The `set_prev_drawn_tab`
        // call comes after `tab`'s last use so NLL releases the borrow.
        // v1.12.2 B3-2 (PLAN_S2_render): background panes' dirty flags are
        // consumed by the per-pane incremental row caches the same way —
        // clear them so the next frame marks only newly written rows.
        tab.clear_background_grid_dirty(active_pane_id);
        self.sessions.set_prev_drawn_tab(active);
        self.update_accessibility_tree();
        // v1.20.22 (PLAN_v12022 §5): AX audit probe hook — inert unless
        // WEFT_AX_PROBE_STATE is set; debug builds only (the module's own
        // items are cfg'd out of release, so the call site must be too).
        #[cfg(debug_assertions)]
        crate::ax_audit_probe::tick(self);

        // No busy-loop redraw here: the PTY reader thread and the
        // cursor-blink timer wake the loop via `AppEvent::Wake`
        // whenever there is work (see `user_event`). This lets the CPU
        // idle instead of spinning at vsync.
    }

    // v1.12.25 (3-B-2 P2-02): the owned pre-draw snapshot helpers
    // (palette_ime_cursor_area / ai_settings_snapshot /
    // settings_owned_snapshot / palette_snapshot + their structs) moved
    // verbatim to redraw/snapshots.rs — no local remnants.
}
