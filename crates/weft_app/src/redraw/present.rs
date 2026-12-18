//! `run_redraw`'s present phase (v1.20.23 governance batch 5 B-class, plan
//! §1 batch 5): the draw + post-draw segment moved verbatim out of
//! `redraw_controller.rs`, following the `pump_process.rs` precedent —
//! segment body unchanged, wiring newly written.
//!
//! DECLARED WIRING (the only textual deltas vs the original body; zero logic
//! change):
//! - `self.window` / `.window_runtime` / `.frame_trace_enabled` /
//!   `.gpu_completion_rx` / `.palette_snap.ime_area` became [`DrawFrame`]
//!   field reads (the bundle is defined in `redraw/build.rs`);
//!   `overlay_text_input_active` is destructured at the function head under
//!   its original name;
//! - `self.panel` became the `panel: &PanelState` parameter;
//! - `&mut pane.selection_handler` / `pane.pane_session_id` became the
//!   `selection` / `pane_session_id` parameters (field-level borrows — the
//!   overlay stack still holds disjoint field borrows of the same pane);
//! - `&tab_bar` / `&background_panes` / `&pane_layouts_snapshot` /
//!   `active_pane_rect` / `active_pane_id` arrived as run_redraw locals and
//!   now read the matching [`DrawFrame`] fields; the `forced` tracing
//!   shorthand became `forced = frame.forced` (same field name, same output);
//! - `overlays` / `blink_on` / `block_scroll` / `scroll_metrics` arrive as
//!   parameters with their original names (the build phase's return
//!   values). No early return exists in this segment, so no
//!   [`PhaseOutcome`] is involved.

use crate::app_state::PanelState;
use crate::overlay::OverlayStack;
use crate::redraw::build::DrawFrame;
use crate::renderer::MetalRenderer;
use std::sync::atomic::Ordering;
use weft_core::blocks::ShellPhase;
use weft_core::selection::SelectionHandler;
use weft_core::vt::Terminal;

/// Former `run_redraw` draw segment, second half (:588-731 verbatim) —
/// `renderer.draw` + RESIZE_PROBE + frame-trace finish + IME anchoring +
/// cursor/spinner anim flags. See the module header for the declared
/// wiring.
#[allow(clippy::too_many_arguments)]
pub(crate) fn redraw_present(
    frame: &DrawFrame<'_>,
    panel: &PanelState,
    renderer: &mut MetalRenderer,
    terminal: &Terminal,
    selection: &mut SelectionHandler,
    pane_session_id: u64,
    overlays: &OverlayStack<'_>,
    blink_on: bool,
    block_scroll: f32,
    scroll_metrics: Option<(usize, usize, usize)>,
) {
    // Bundle destructuring (wiring, batch 5): local names preserved.
    let overlay_text_input_active = frame.overlay_text_input_active;
    renderer.draw(
        terminal,
        selection,
        blink_on,
        frame.window_runtime.cursor_blink_phase,
        overlays,
        block_scroll,
        scroll_metrics,
        // v1.14.0 (T4): the scrollbar emphasis bool was
        // superseded by the ScrollbarThumb hover fade
        // progress (renderer.hover_fades projection).
        frame.tab_bar,
        // v1.3 Batch 5.5: `active_pane_rect` is the split-tree-
        // computed rect for the active pane; `background_panes`
        // carries the other panes (each choosing block/grid view from
        // its own Terminal state). Both are computed above before
        // the mutable `pane` borrow. Empty for single-pane tabs
        // (the common case — no change from pre-v1.3 behavior).
        frame.active_pane_rect,
        frame.background_panes,
        // v1.3.1 Batch 7: pane layouts + active pane id for divider
        // and focus-ring rendering in `draw()`.
        frame.pane_layouts_snapshot,
        frame.active_pane_id,
        pane_session_id,
    );
    crate::performance_probe::report_first_frame_once();
    // v1.10.25 Batch 3 (FIX_SELECTION_AND_RESIZE_REMAINING) DEBUG
    // probe (stage 4/4): first present after a Resized — closes the
    // resize-blank-interval chain (stretch → dimension-only →
    // repaint).
    // v1.11.10 (PLAN_v11110 M-B/D-f): fields extended with the
    // live-resize/forced context; delta > 2ms is a warning (the
    // same-tick draw target) instead of the default debug level —
    // machine self-evidence for the drag-stretch fix.
    if let Some(since) = renderer.take_resize_present_probe() {
        let since_ms = since.elapsed().as_millis();
        if since_ms > 2 {
            tracing::warn!(
                since_resize_ms = since_ms,
                live_resize = renderer.live_resize_active,
                forced = frame.forced,
                "RESIZE_PROBE first_present",
            );
        } else {
            tracing::debug!(
                since_resize_ms = since_ms,
                live_resize = renderer.live_resize_active,
                forced = frame.forced,
                "RESIZE_PROBE first_present",
            );
        }
    }
    // R3 task 6: finish the per-frame trace — drains any GPU-completion
    // messages that landed since last frame and emits the frame line.
    if frame.frame_trace_enabled {
        let recorder = renderer
            .frame_trace
            .replace(crate::frame_trace::FrameTraceRecorder::disabled());
        recorder.finish(frame.gpu_completion_rx);
    }
    if let (Some(window), Some(ctx)) = (frame.window.as_ref(), renderer.layout_ctx) {
        // v1.8.5: When the Palette is open, anchor the macOS IME
        // candidate window at the palette input box — not the
        // terminal cursor (which is hidden behind the popup).
        // Without this, CJK IME candidates render off-screen and
        // users can't complete character composition.
        // v1.12.24.1 (P1-3): note-first — the note editor owns IME
        // input while open (keyboard.rs captures all keys; the ime
        // controller intercepts pre-router), so the candidate window
        // anchors at the note card. `.or` keeps palette fallback.
        let note_area = frame
            .note_editor
            .open
            .then(|| crate::paint::text::note_editor_ime_area(&ctx));
        // v1.12.26 (P1-02): the find bar owns IME composition now —
        // anchor the macOS candidate window at the bar's query input
        // instead of the terminal cursor (palette/note precedent).
        let find_area = frame
            .find
            .open
            .then(|| crate::paint::text::find_ime_area(&ctx));
        // v1.12.26 (P1-03): same anchor treatment for the panel
        // search box, gated on the box actually holding keyboard
        // focus (mirrors the OverlayInputOwner::PanelSearch gate).
        let panel_area = (panel.open && panel.search_focused)
            .then(|| crate::paint::text::panel_ime_area(&ctx, renderer.sidebar_width()));
        crate::ime::update_cursor_area(
            window,
            ctx,
            terminal,
            note_area
                .or(frame.palette_snap.ime_area)
                .or(find_area)
                .or(panel_area),
            renderer.block_view_tui_caret_area.get(),
        );
    }
    // Flicker fix (Step 2): update the shared flag so the blink
    // timer thread knows whether to keep waking the loop. In
    // block view the caret only animates at the prompt; in grid
    // view it animates when the cursor isn't hidden. When no
    // caret is visible, skipping the wake avoids pointless
    // full redraws (the main cause of idle-terminal flicker).
    //
    // F6: Steady cursors (Block/Underline/Bar) don't blink, so they
    // don't need the blink wake either — only BlinkingBlock/
    // BlinkingUnderline/BlinkingBar participate in the timer. When
    // Reduce Motion is on, the cursor is frozen visible (see
    // `update_cursor_blink`), so the wake is also unnecessary.
    let anim_active = if frame.window_runtime.reduce_motion {
        false
    } else if overlay_text_input_active {
        // v1.12.26 (P1-01): an open text-input overlay (palette/
        // find/panel-search/note) must keep its own caret blinking
        // regardless of the terminal cursor's state — the old
        // terminal-only terms froze the shared phase (invisible
        // when e.g. a command was executing, since the blink thread
        // stopped waking the loop and no frame was produced).
        true
    } else if terminal.show_block_view() {
        terminal.block_tracker().phase() == ShellPhase::AtPrompt
    } else {
        terminal.cursor_visible && terminal.cursor_style.is_blinking()
    };
    frame
        .window_runtime
        .cursor_anim_active
        .store(anim_active, Ordering::Relaxed);
    // F3-2 + P1: timer keeps running while a command executes, with no
    // reduce-motion term — animation is suppressed downstream: the
    // frame prep above pins renderer.spinner_phase to -1.0 under
    // reduce_motion and row_paint's `>= 0.0` gate skips the glyph
    // (spinner_char_for_phase's reduce branch is unreachable there).
    // The wake instead refreshes the P1 elapsed label — information,
    // not animation (per-second text; negligible cost, no second
    // cadence). Grid view stays excluded: F3-2's flicker lesson.
    let spinner_active = terminal.block_tracker().phase() == ShellPhase::CommandExecuting
        && terminal.show_block_view();
    frame
        .window_runtime
        .spinner_anim_active
        .store(spinner_active, Ordering::Relaxed);
}
