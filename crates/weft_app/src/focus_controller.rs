//! Focus controller — the window focus-state/focus-notification funnel
//! (`on_focus_changed`, the `WindowEvent::Focused` arm body). The
//! ApplicationHandler forwards here via `self.on_focus_changed(focused)`
//! from window_event_controller.rs (cross-file inherent-method resolution,
//! no dispatch-site change).
//!
//! v1.20.17 (audit round 2): `on_focus_changed` now carries the DECSET 1004
//! focus-report branch (direct PTY write on the active pane), which pushed
//! its host dispatcher over the architecture line budget — the function
//! moved out as a PURE verbatim move (v1.13.8/v1.15.2 zero-behavior split
//! precedent; `impl App` cross-file block per the window_event_controller /
//! lifecycle_controller precedent; signature gains `pub(super)` only, the
//! visibility a sibling-module call site requires — lifecycle precedent).
//! Focus transitions live here from now on, not in the window dispatcher.

use super::*;

impl App {
    /// v1.12.27b (P1-04): verbatim move of the `Focused` arm body
    /// (baseline :530-556). v1.20.17: full move to focus_controller.rs —
    /// the DECSET 1004 focus-report branch belongs with the focus-state
    /// funnel, and window_event_controller.rs must stay inside its line
    /// budget. Body is byte-identical to the pre-move working-tree function
    /// (the 1004 branch was added earlier in this train).
    pub(super) fn on_focus_changed(&mut self, focused: bool) {
        // v1.11.5 (PLAN_v1115 §M2): focus drives the notification
        // gate — long commands notify only while the window is out
        // of focus. Initial state is `true` (see `App::new`).
        self.window_focused = focused;
        // v1.11.15 (FIX C, PLAN_v11115_EXIT_RACE_MOUSE_LEAK §3):
        // winit only delivers ModifiersChanged while this window is
        // the event target — switching apps mid-press can leave
        // stale mods behind (the incident's Cb=48 Move+CONTROL
        // hover report). Reset to the same default InteractionState
        // constructs with (app_state.rs) on BOTH the gain- and
        // lose-focus branches; the failure direction is dropping
        // modifier bits, which is safe.
        self.interaction.mods = winit::event::Modifiers::default();
        // Reset blink timer on focus change
        if focused {
            self.window_runtime.cursor_blink_on = true;
            self.window_runtime.cursor_blink_time = std::time::Instant::now();
        } else {
            // v1.11.13: switching apps mid-drag (Cmd+Tab) can drop the
            // mouse release — cancel the drag so the ghost doesn't
            // stay pinned and future moves aren't swallowed.
            self.cancel_tab_drag();
            self.interaction.modal_mouse_capture.suspend_active();
            self.reset_ime_context("window focus lost");
        }
        // v1.20.17 (audit round 2): DECSET 1004 focus reporting. Forward the
        // transition to the ACTIVE tab's app when it negotiated `CSI ?1004h`
        // (focus is a window-level event; background tabs' apps are not
        // interacting and get nothing). This must NOT go through
        // `Tab::write_user_input` — that is the keyboard path and carries two
        // keyboard-only side effects (unconditional scroll-to-bottom and
        // primary-screen interrupt-capture cancel); a focus flip is not user
        // input. Direct PTY write per the OSC 52 read-reply precedent
        // (app/ui_events/osc52_read.rs): a closed/failing PTY only warns.
        if let Some(tab) = self.sessions.active_mut() {
            if tab.with_terminal(|t| t.focus_reporting()).unwrap_or(false)
            // 终端锁不可用按“未开 focus 报告”兜底
            {
                let bytes = weft_core::vt::focus_report(focused);
                if let Some(pty) = tab.active_mut().pty.as_ref() {
                    if let Err(error) = pty.writer().write_sync(bytes) {
                        tracing::warn!(focused, %error, "focus report write failed");
                    }
                }
            }
        }
    }
}
