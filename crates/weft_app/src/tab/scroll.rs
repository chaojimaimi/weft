use super::Tab;
use crate::pane::Pane;
use weft_core::persistence::TabSnapshot;

/// Block-view scroll anchor (R2-1).
///
/// Replaces the raw `usize` offset so the snap-to-bottom caller can
/// distinguish "user is following the live tail" from "user has detached
/// to read history". The numeric offset is recovered via [`offset_value`](Self::offset_value)
/// for the external readers and SQLite persistence, which keeps the original
/// `INTEGER` column — `0 = FollowBottom`, `n > 0 = FixedDocumentRow(n)`.
///
/// `FixedWithinLiveBlock` is intentionally omitted: the current follow logic
/// (`sync_primary_history_view`) treats any non-zero offset identically
/// (flips `primary_history_view`), so the two variants would be behaviourally
/// equivalent. Adding it later only makes sense if follow logic gains a
/// live-block-aware branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BlockScrollAnchor {
    /// User is following the live tail. New output snaps the view to the bottom.
    FollowBottom,
    /// User has detached to a fixed document row. New output must not move the view.
    FixedDocumentRow(usize),
}

impl BlockScrollAnchor {
    pub(crate) fn offset_value(self) -> usize {
        match self {
            Self::FollowBottom => 0,
            Self::FixedDocumentRow(n) => n,
        }
    }

    fn from_offset(n: usize) -> Self {
        if n == 0 {
            Self::FollowBottom
        } else {
            Self::FixedDocumentRow(n)
        }
    }
}

/// v1.10.20: pure decision for whether the primary history snapshot view
/// stays active. Browsing is active while detached (user scrolled up); a
/// selection drag DELAYS the exit — the user may be selecting across the
/// scrolled boundary, and dropping the view mid-drag would orphan the
/// selection (改动 2). A completed block-view selection (migrated drag or a
/// plain block drag) also delays the exit — it must stay visible and
/// copyable in the snapshot view (S1); the view returns to the live grid on
/// the next sync after the selection is cleared (click clears → sync →
/// exit). A plain grid drag must NOT force the history view open, so the
/// delay only applies when it is already active.
pub(crate) fn primary_history_browsing(
    primary_app_active: bool,
    detached: bool,
    selecting: bool,
    history_view_active: bool,
    block_selection_active: bool,
) -> bool {
    primary_app_active
        && (detached || ((selecting || block_selection_active) && history_view_active))
}

/// v1.14.0 (PLAN_v1140 T6): pure grid sub-row scroll accumulator — fold a
/// trackpad PixelDelta (physical px, positive = up toward older content,
/// the block_scroll_fraction sign convention) together with the carried
/// remainder into `(whole rows, new remainder)`.
///
/// Boundary rules (防粘滞):
/// - scrolling up while already at the history top (`scroll_offset >=
///   scrollback_len`) or down while at the live tail (`scroll_offset == 0`)
///   zeroes the remainder — accumulated-but-unspendable px would otherwise
///   make the next reverse flick feel sticky;
/// - whole rows are clamped to the valid offset range; landing exactly on a
///   bound also zeroes the remainder (a hard stop has no sub-row progress).
pub(crate) fn accumulate_grid_scroll_px(
    current_px: f32,
    delta_px: f32,
    row_height_px: f32,
    scroll_offset: usize,
    scrollback_len: usize,
) -> (i32, f32) {
    let row_h = row_height_px.max(1.0);
    let at_history_top = scroll_offset >= scrollback_len;
    let at_live_tail = scroll_offset == 0;
    if (delta_px > 0.0 && at_history_top) || (delta_px < 0.0 && at_live_tail) {
        return (0, 0.0);
    }
    let total = current_px + delta_px;
    let rows_f = (total / row_h).floor();
    let mut remain = total - rows_f * row_h;
    let mut rows = rows_f as i32;
    // Clamp the whole rows so the post-scroll offset stays in range; a
    // clamped or boundary-landing scroll drops its remainder.
    if rows > 0 {
        let headroom = (scrollback_len.saturating_sub(scroll_offset)) as i32;
        if rows >= headroom {
            rows = headroom;
            remain = 0.0;
        }
    } else if rows < 0 {
        let tailroom = scroll_offset as i32;
        if -rows >= tailroom {
            rows = -tailroom;
            remain = 0.0;
        }
    }
    if rows == 0 && remain.abs() < f32::EPSILON {
        remain = 0.0;
    }
    (rows, remain.clamp(0.0, row_h))
}

/// v1.10.21: whether finishing the drained blocks should snap the view to
/// the live tail. A non-empty drain snaps UNLESS the user is browsing
/// primary history or the alt-screen history peek — both are
/// user-initiated views that must not be yanked by background output
/// (Warp: blocks and the alt screen are mutually exclusive views).
pub(crate) fn block_completion_should_snap(
    terminal: &weft_core::vt::Terminal,
    drained: &[weft_core::blocks::Block],
) -> bool {
    !drained.is_empty()
        && !terminal.primary_history_view()
        && !terminal.is_alt_screen_history_peek()
}

/// v1.10.26 Batch D (D-3): the block-scroll offset shift that keeps the
/// user's viewport steady when a 1MiB history split settles `heads` new
/// finished blocks. Flag OFF: each head adds [`BLOCK_SPLIT_HEAD_CHROME_ROWS`]
/// structural rows (Command + Header + Separator) above the live tail in the
/// block view, so a detached anchor must advance by `heads × chrome` — the
/// content below the inserted chrome is untouched, so this re-points the
/// anchor at the same visual row the user was reading. v1.20.0
/// (PLAN_v1200 §4 D2d, F14): with `complete_block_overlay` the Header and
/// Separator chrome leaves the row stream (screen-space overlay), leaving one
/// row per head, so the advance collapses to `heads × 1`.
pub(crate) fn split_head_anchor_compensation(heads: usize, complete_block_overlay: bool) -> usize {
    let chrome_rows = if complete_block_overlay {
        1
    } else {
        crate::layout::BLOCK_SPLIT_HEAD_CHROME_ROWS
    };
    heads.saturating_mul(chrome_rows)
}

impl Tab {
    pub fn block_scroll(&self) -> usize {
        self.block_scroll_anchor.offset_value()
    }
    pub(crate) fn block_scroll_position(&self) -> f32 {
        self.block_scroll_anchor.offset_value() as f32 + self.block_scroll_fraction
    }

    pub(crate) fn block_scroll_anchor(&self) -> BlockScrollAnchor {
        self.block_scroll_anchor
    }

    pub fn enter_primary_history_if_active(&mut self) -> bool {
        // Does not touch block_scroll_anchor — only flips primary_history_view
        // so the renderer switches to the history snapshot. The anchor stays
        // whatever the user last set (FollowBottom until they scroll).
        // T10 P1: two sequential short locks (mode probe, then the flip).
        //
        // [P2 TOCTOU 登记·评审裁定本轮不修] probe→flip is now a REAL
        // two-lock window: the parse worker can flip primary_screen_app_active
        // (OSC-driven mode change) between the probe and the flip, so a
        // just-died primary TUI could still enter history view. Pre-P2 the
        // two steps were one drain-pass apart; the window is the same
        // order. Accept for P2 (one-frame equivalent), revisit if the GUI
        // checklist shows a stale history entry.
        let active = self
            .with_terminal(|t| t.primary_screen_app_active())
            .unwrap_or(false); // 终端锁不可用按“TUI 未激活”兜底（不进入历史视图）
        if active {
            let entering = self
                .with_terminal(|t| {
                    let entering = !t.primary_history_view();
                    t.set_primary_history_view(true);
                    entering
                })
                .unwrap_or(false); // 同上，按“未发生进入”兜底
            if entering {
                self.reset_primary_history_refresh();
            }
        }
        active
    }

    pub fn set_block_scroll(&mut self, offset: usize) {
        self.block_scroll_anchor = BlockScrollAnchor::from_offset(offset);
        self.block_scroll_fraction = 0.0;
        self.sync_primary_history_view();
    }

    /// v1.10.26 Batch D (D-3): after a 1MiB history split settled `heads`
    /// new finished blocks, advance a detached anchor so the user's viewport
    /// does not jump. Block scroll offsets measure upward from the content
    /// bottom, so the compensation is exact only when every head boundary
    /// sits below the viewport (reading history older than the settled
    /// span — the reported "jump ~3 lines" case). A viewport INSIDE the
    /// settled span over-shifts slightly, and an anchor detached within the
    /// surviving tail (all boundaries above) shifts spuriously by the same
    /// bounded amount; splits are rare (>1MiB) so the approximation is
    /// accepted — see `split_head_anchor_compensation` for the floor
    /// caveat. FollowBottom is untouched — the live tail keeps the view
    /// pinned to the bottom.
    ///
    /// Active-pane delegate — the per-pane body lives on [`Pane`] for the
    /// FIX_background_pane_pump consume pass.
    pub(crate) fn compensate_anchor_for_split(&mut self, heads: usize) {
        self.active_mut().compensate_anchor_for_split(heads);
    }

    /// v1.10.24 (FIX_RECOVERY_DESIGN_ALIGNMENT Fix 2): Attach a persisted
    /// [`TabSnapshot`] to the active pane of a recovered tab and apply its
    /// block-view scroll offset.
    ///
    /// The recovery Restore path rebuilds tabs from the recovery YAML
    /// snapshot but leaves `restored_snapshot = None` and never applied the
    /// persisted `block_scroll_offset`. This fills both gaps with the SAME
    /// primitives the SQLite restore path uses: the snapshot is attached
    /// (as `attach_recovery_tab_snapshots` already did) and the offset is
    /// applied via [`Tab::set_block_scroll`] — the scroll half of
    /// [`Tab::restore_from_snapshot`]. No new scroll logic.
    ///
    /// v1.10.24 B1: `restored_snapshot` is guaranteed to be `None` here on
    /// the recovery path — `set_restored_cwd_fallback` no longer writes a
    /// stub snapshot (it writes `restored_cwd` instead), so the `is_some()`
    /// guard below cannot skip the real attach anymore. The v1.8.9 "attach
    /// was always a no-op" bug is fixed; see `Pane::restored_cwd`.
    ///
    /// Returns `true` when the snapshot was newly attached. A zero offset is
    /// skipped — `FollowBottom` is already the fresh-tab default, matching
    /// the SQLite path's `from_offset(0)` behavior.
    pub(crate) fn attach_recovery_snapshot(&mut self, snap: &TabSnapshot) -> bool {
        if self.restored_snapshot.is_some() {
            return false;
        }
        self.restored_snapshot = Some(snap.clone());
        if snap.block_scroll_offset != 0 {
            self.set_block_scroll(snap.block_scroll_offset);
        }
        true
    }

    pub(crate) fn scroll_block_fractional(&mut self, delta_rows: f32, max_scroll: usize) {
        let position = (self.block_scroll_position() + delta_rows).clamp(0.0, max_scroll as f32);
        let whole = position.floor() as usize;
        self.block_scroll_fraction = position - whole as f32;
        self.block_scroll_anchor = if position <= f32::EPSILON {
            BlockScrollAnchor::FollowBottom
        } else {
            BlockScrollAnchor::FixedDocumentRow(whole)
        };
        self.sync_primary_history_view();
    }

    pub fn snap_to_bottom(&mut self) {
        self.active_mut().snap_to_bottom();
    }

    pub fn scroll_up_by(&mut self, rows: usize) {
        self.set_block_scroll(self.block_scroll_anchor.offset_value().saturating_add(rows));
    }

    pub fn scroll_down_by(&mut self, rows: usize) {
        self.set_block_scroll(self.block_scroll_anchor.offset_value().saturating_sub(rows));
    }

    pub fn clamp_block_scroll(&mut self, max_scroll: usize) {
        self.set_block_scroll(self.block_scroll_anchor.offset_value().min(max_scroll));
    }

    /// v1.10.20: made `pub(crate)` — mouse release re-syncs after the
    /// deferred history-view exit (改动 2).
    pub(crate) fn sync_primary_history_view(&mut self) {
        // T10: the terminal is reached through the lock accessors (P1), so
        // there is no long-lived field borrow to sequence around — the
        // anchor read below is a plain pane field and the terminal state
        // rides the short guard. Re-entrancy: this method itself locks
        // (D9 rule 5 roster) — never call it inside a guard scope.
        //
        // [P2 TOCTOU 登记·评审裁定本轮不修] `detached` is probed BEFORE the
        // locks below; with the parse worker running, a batch can settle
        // between the probe and the `browsing` decision, so the view flip
        // may lag one batch behind the newest state. Same single-frame
        // window the pre-worker pump had (probe vs. drain order); accepted
        // for P2, revisit only if the GUI checklist shows drift.
        let detached = !matches!(self.block_scroll_anchor, BlockScrollAnchor::FollowBottom);
        // v1.10.21: the peek flag is read under its own short lock so the
        // entry gate (sibling pane field) can be armed afterwards.
        let peek_was_active = self
            .with_terminal(|t| t.is_alt_screen_history_peek())
            .unwrap_or(false); // 终端锁不可用按“无 peek”兜底（退出门不误锁）
        let pane = self.active_mut();
        let changed = if let Some(mut terminal) = pane.lock_terminal() {
            // v1.10.6: history browsing is ACTIVE ONLY while the user is
            // detached (anchor != FollowBottom). The previous
            // `(detached || primary_history_view)` kept history browsing
            // sticky forever: once the user scrolled up (entering the
            // detached BlockView snapshot), scrolling back to the tail
            // (FollowBottom) left `primary_history_view` true, so every
            // subsequent keystroke rendered the TUI in the BlockView —
            // whose IME support is a fallback (no preedit, imprecise caret).
            // The user expects scrolling back to the tail to return to the
            // live grid (native cursor/IME/color), matching Warp.
            //
            // v1.10.20 (改动 2): a selection drag delays that exit — the
            // user may be selecting across the scrolled boundary. Mouse
            // release re-syncs (`mouse_controller::handle_mouse_release`),
            // so back at FollowBottom the live grid returns then. v1.10.20
            // (S1): a completed block-view selection also delays the exit
            // (its grid half was already dropped by the migration), keeping
            // the snapshot view up until the selection is cleared — the
            // clear paths re-sync (mouse_press_controller), releasing the
            // view back to the live grid.
            let browsing = primary_history_browsing(
                terminal.primary_screen_app_active(),
                detached,
                pane.selection_handler.selecting,
                terminal.primary_history_view(),
                pane.selection_handler.block_view_selection.is_some(),
            );
            let changed = terminal.primary_history_view() != browsing;
            terminal.set_primary_history_view(browsing);
            // v1.10.12: scrolling back to the bottom also exits the alt-screen
            // history peek, returning the viewport to the live TUI grid.
            // v1.10.21: the re-entry lockout is armed below, after the
            // terminal borrow ends (gate is a sibling Tab field).
            if !detached {
                terminal.set_alt_screen_history_peek(false);
            }
            changed
        } else {
            false
        };
        // v1.10.21: arm the re-entry lockout only when the sync actually
        // cleared an active peek (`!detached && peek_was_active`) — see
        // snap_to_bottom for why the note is conditional.
        if !detached && peek_was_active {
            self.alt_peek_gate.note_exit();
        }
        if changed {
            self.reset_primary_history_refresh();
        }
    }
}

/// Pane-level scroll primitives for the FIX_background_pane_pump per-pane
/// consume pass — the `Tab` methods above deref to the active pane, which
/// used to make every scroll side effect active-pane-only. The bodies are
/// moved verbatim; see the `Tab` delegates for their history.
impl Pane {
    /// Advance this pane's detached anchor past `heads` settled split
    /// chrome rows (D-3; see [`Tab::compensate_anchor_for_split`]).
    pub(super) fn compensate_anchor_for_split(&mut self, heads: usize) {
        if heads == 0 {
            return;
        }
        let delta = split_head_anchor_compensation(heads, self.complete_block_overlay);
        if delta == 0 {
            return;
        }
        if let BlockScrollAnchor::FixedDocumentRow(n) = self.block_scroll_anchor {
            self.block_scroll_anchor = BlockScrollAnchor::FixedDocumentRow(n.saturating_add(delta));
        }
    }

    /// Restore this pane's FollowBottom anchor and leave any detached
    /// browsing view (see [`Tab::snap_to_bottom`]).
    pub(super) fn snap_to_bottom(&mut self) {
        self.block_scroll_anchor = BlockScrollAnchor::FollowBottom;
        self.block_scroll_fraction = 0.0;
        // v1.14.0 (T6): a programmatic jump also drops the grid sub-row
        // remainder (block_scroll_fraction twin).
        self.grid_scroll_px = 0.0;
        // v1.10.21: the peek flag is read under its own short lock (T10
        // accessors) so the gate — a sibling pane field — can be armed
        // after the lock ends.
        let peek_was_active = self
            .with_terminal(|t| t.is_alt_screen_history_peek())
            .unwrap_or(false); // 终端锁不可用按“无 peek”兜底（同上）
        let changed = self
            .with_terminal(|terminal| {
                let changed = terminal.primary_history_view();
                terminal.set_primary_history_view(false);
                // v1.10.12: also leave any alt-screen history peek.
                terminal.set_alt_screen_history_peek(false);
                changed
            })
            .unwrap_or(false); // 锁不可用按“本就不在历史视图”兜底
                               // v1.10.21: arm the re-entry lockout only on a REAL exit (the flag
                               // was set) — an unconditional note_exit would lock out peek entry
                               // after every keystroke/snap, even with no peek.
        if peek_was_active {
            self.alt_peek_gate.note_exit();
        }
        if changed {
            self.reset_primary_history_refresh();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── v1.14.0 (PLAN_v1140 T6): grid sub-row scroll accumulator ─────────

    #[test]
    fn grid_px_accumulator_folds_cross_row_deltas_into_rows_and_remainder() {
        // 40px rows. A 30px flick stays sub-row (0 rows, 30px remain).
        assert_eq!(
            accumulate_grid_scroll_px(0.0, 30.0, 40.0, 0, 100),
            (0, 30.0)
        );
        // A further 30px crosses one row: 1 whole row + 20px remain.
        assert_eq!(
            accumulate_grid_scroll_px(30.0, 30.0, 40.0, 0, 100),
            (1, 20.0)
        );
        // The remainder always carries the DOWNWARD content shift, for both
        // directions: 30px down-scroll = 1 row up-applied + 10px back down.
        assert_eq!(
            accumulate_grid_scroll_px(0.0, -30.0, 40.0, 5, 100),
            (-1, 10.0)
        );
        // px == 0 with no delta is the identity (no rows, no offset).
        assert_eq!(accumulate_grid_scroll_px(0.0, 0.0, 40.0, 5, 100), (0, 0.0));
    }

    #[test]
    fn grid_px_accumulator_clears_at_bounds_and_clamps_rows() {
        // At the live tail scrolling down: hard stop zeroes the remainder.
        assert_eq!(
            accumulate_grid_scroll_px(20.0, -30.0, 40.0, 0, 100),
            (0, 0.0)
        );
        // At the history top scrolling up: same.
        assert_eq!(
            accumulate_grid_scroll_px(20.0, 30.0, 40.0, 100, 100),
            (0, 0.0)
        );
        // Up-scroll past the top clamps to the headroom and drops the px.
        assert_eq!(
            accumulate_grid_scroll_px(0.0, 200.0, 40.0, 98, 100),
            (2, 0.0)
        );
        // Landing exactly on a bound also zeroes the remainder.
        assert_eq!(
            accumulate_grid_scroll_px(0.0, 80.0, 40.0, 98, 100),
            (2, 0.0)
        );
        // Down-scroll past the tail clamps symmetrically.
        assert_eq!(
            accumulate_grid_scroll_px(0.0, -200.0, 40.0, 3, 100),
            (-3, 0.0)
        );
    }

    /// v1.10.20 改动 2 + S1 state machine: an active selection drag delays
    /// the history-view exit, but never forces it open for a plain grid
    /// drag; a completed block-view selection keeps the snapshot view up
    /// (visible/copyable) until the selection is cleared.
    #[test]
    fn primary_history_browsing_delays_exit_only_while_selecting() {
        // Detached browsing is unaffected by selection state.
        assert!(primary_history_browsing(true, true, false, true, false));
        assert!(primary_history_browsing(true, true, true, true, true));
        // FollowBottom + no drag → exit to the live grid.
        assert!(!primary_history_browsing(true, false, false, true, false));
        // FollowBottom + drag in the history view → delayed exit.
        assert!(primary_history_browsing(true, false, true, true, false));
        // FollowBottom + completed block selection (migrated drag, S1):
        // the selection must stay visible and copyable → delayed exit.
        assert!(primary_history_browsing(true, false, false, true, true));
        // Same, mid-drag.
        assert!(primary_history_browsing(true, false, true, true, true));
        // The delay never forces the history view open when inactive.
        assert!(!primary_history_browsing(true, false, true, false, true));
        assert!(!primary_history_browsing(true, false, false, false, true));
        // Selection cleared → the next sync releases the view.
        assert!(!primary_history_browsing(true, false, false, true, false));
        // Non-primary screens never browse.
        assert!(!primary_history_browsing(false, true, false, true, false));
        assert!(!primary_history_browsing(false, false, true, false, true));
    }

    #[test]
    fn anchor_offset_round_trip() {
        assert_eq!(
            BlockScrollAnchor::from_offset(0),
            BlockScrollAnchor::FollowBottom
        );
        assert_eq!(
            BlockScrollAnchor::from_offset(7),
            BlockScrollAnchor::FixedDocumentRow(7)
        );
        assert_eq!(BlockScrollAnchor::FollowBottom.offset_value(), 0);
        assert_eq!(BlockScrollAnchor::FixedDocumentRow(7).offset_value(), 7);
    }

    // ── v1.10.26 Batch D (D-3): split-head chrome compensation ───────────

    /// The per-head chrome rows a settled 1MiB split head adds to the block
    /// view above the live tail. Flag OFF: Command + Header + Separator
    /// (layout_pass). Flag ON (v1.20.0 D2d): Header/Separator ride the
    /// screen-space overlay — one row per head.
    #[test]
    fn split_head_anchor_compensation_scales_with_heads() {
        assert_eq!(crate::layout::BLOCK_SPLIT_HEAD_CHROME_ROWS, 3);
        // Truth table, both flag states.
        assert_eq!(split_head_anchor_compensation(0, true), 0);
        assert_eq!(split_head_anchor_compensation(1, true), 1);
        assert_eq!(split_head_anchor_compensation(2, true), 2);
        assert_eq!(split_head_anchor_compensation(0, false), 0);
        assert_eq!(split_head_anchor_compensation(1, false), 3);
        assert_eq!(split_head_anchor_compensation(2, false), 6);
    }

    /// Split-head settlement must advance a DETACHED anchor by the inserted
    /// chrome rows (keeping the user's visual row) and leave FollowBottom
    /// untouched.
    #[test]
    fn split_head_compensation_only_shifts_detached_anchors() {
        let mut tab = Tab::empty();
        tab.scroll_up_by(100);
        assert!(matches!(
            tab.block_scroll_anchor(),
            BlockScrollAnchor::FixedDocumentRow(100)
        ));

        // Flag ON (pane default): 2 heads settle → advance 2 × 1.
        tab.compensate_anchor_for_split(2);
        assert_eq!(
            tab.block_scroll_anchor(),
            BlockScrollAnchor::FixedDocumentRow(102)
        );

        // Flag OFF: same settlement advances by the legacy 3-row chrome.
        tab.active_mut().set_complete_block_overlay(false);
        tab.compensate_anchor_for_split(2);
        assert_eq!(
            tab.block_scroll_anchor(),
            BlockScrollAnchor::FixedDocumentRow(
                102 + 2 * crate::layout::BLOCK_SPLIT_HEAD_CHROME_ROWS
            )
        );

        // FollowBottom is unaffected by a split.
        let mut tab = Tab::empty();
        assert!(matches!(
            tab.block_scroll_anchor(),
            BlockScrollAnchor::FollowBottom
        ));
        tab.compensate_anchor_for_split(3);
        assert!(matches!(
            tab.block_scroll_anchor(),
            BlockScrollAnchor::FollowBottom
        ));
    }

    /// R2-1 regression: scrolling up from FollowBottom transitions the
    /// anchor to FixedDocumentRow so the redraw_controller snap guard
    /// (`matches!(anchor, FollowBottom)`) stops snapping on new output.
    #[test]
    fn scroll_up_transitions_to_fixed_anchor() {
        let mut tab = Tab::empty();
        assert_eq!(tab.block_scroll_anchor(), BlockScrollAnchor::FollowBottom);

        tab.scroll_up_by(5);
        assert_eq!(
            tab.block_scroll_anchor(),
            BlockScrollAnchor::FixedDocumentRow(5)
        );
        assert_eq!(tab.block_scroll(), 5);
    }

    /// R2-1: snap_to_bottom restores FollowBottom so follow-on-output resumes.
    #[test]
    fn snap_to_bottom_restores_follow_anchor() {
        let mut tab = Tab::empty();
        tab.scroll_up_by(3);
        assert_eq!(
            tab.block_scroll_anchor(),
            BlockScrollAnchor::FixedDocumentRow(3)
        );

        tab.snap_to_bottom();
        assert_eq!(tab.block_scroll_anchor(), BlockScrollAnchor::FollowBottom);
        assert_eq!(tab.block_scroll(), 0);
    }

    /// R2-1: scroll_down_by back to 0 transitions through from_offset,
    /// landing on FollowBottom (not FixedDocumentRow(0)).
    #[test]
    fn scroll_down_to_zero_yields_follow_bottom() {
        let mut tab = Tab::empty();
        tab.scroll_up_by(4);
        tab.scroll_down_by(4);
        assert_eq!(tab.block_scroll_anchor(), BlockScrollAnchor::FollowBottom);
    }

    #[test]
    fn fractional_scroll_preserves_sub_row_motion_and_anchor_state() {
        let mut tab = Tab::empty();
        tab.scroll_block_fractional(0.25, 10);
        assert_eq!(tab.block_scroll(), 0);
        assert!((tab.block_scroll_position() - 0.25).abs() < f32::EPSILON);
        assert!(matches!(
            tab.block_scroll_anchor(),
            BlockScrollAnchor::FixedDocumentRow(0)
        ));

        tab.scroll_block_fractional(-0.25, 10);
        assert_eq!(tab.block_scroll_anchor(), BlockScrollAnchor::FollowBottom);
        assert_eq!(tab.block_scroll_position(), 0.0);
    }

    /// R2-1 bug scenario: even when `should_follow_running_output` would
    /// return true (CommandExecuting + not in primary history view), the
    /// anchor guard prevents snapping. This is the exact condition the
    /// redraw_controller checks before calling `snap_to_bottom()`.
    #[test]
    fn fixed_anchor_blocks_snap_guard_even_when_follow_would_fire() {
        let mut tab = Tab::empty();
        tab.scroll_up_by(2);

        // Simulate the redraw_controller guard:
        // should_follow_running_output(CommandExecuting, false) == true,
        // BUT anchor is Fixed → combined condition is false → no snap.
        let phase = weft_core::blocks::ShellPhase::CommandExecuting;
        let primary_history_view = false;
        let would_follow =
            crate::block_component::should_follow_running_output(phase, primary_history_view);
        assert!(would_follow, "follow logic alone would snap");

        let guard_allows_snap =
            matches!(tab.block_scroll_anchor(), BlockScrollAnchor::FollowBottom);
        assert!(
            !guard_allows_snap,
            "anchor guard must block snap when user has scrolled up"
        );

        // Anchor is unchanged — no snap_to_bottom was called.
        assert_eq!(
            tab.block_scroll_anchor(),
            BlockScrollAnchor::FixedDocumentRow(2)
        );
    }

    /// v1.10.21: block completion snaps unless the user is browsing primary
    /// history or the alt-screen history peek.
    #[test]
    fn block_completion_snap_respects_user_browsing_views() {
        fn drained_block() -> weft_core::blocks::Block {
            weft_core::blocks::Block {
                id: weft_core::blocks::BlockId(1),
                command: "cargo test".into(),
                cwd: None,
                output: "ok".into(),
                styled_output: None,
                exit_code: Some(0),
                started_at: std::time::SystemTime::now(),
                finished_at: None,
                collapsed: false,
                screen_origin: false,
            }
        }
        let t = weft_core::vt::Terminal::new(24, 80);
        assert!(
            !block_completion_should_snap(&t, &[]),
            "empty drain never snaps"
        );

        let mut t = t;
        assert!(block_completion_should_snap(&t, &[drained_block()]));
        t.set_primary_history_view(true);
        assert!(
            !block_completion_should_snap(&t, &[drained_block()]),
            "primary history browsing suppresses the snap"
        );
        t.set_primary_history_view(false);
        t.set_alt_screen_history_peek(true);
        assert!(
            !block_completion_should_snap(&t, &[drained_block()]),
            "an active alt-screen history peek suppresses the snap"
        );
        t.set_alt_screen_history_peek(false);
        assert!(block_completion_should_snap(&t, &[drained_block()]));
    }

    /// v1.10.24 B1 (FIX_RECOVERY_DESIGN_ALIGNMENT) regression: the
    /// workspace-restore cwd fallback must NOT block a later real snapshot
    /// attach. Before the fix, `set_restored_cwd_fallback` wrote a full stub
    /// `restored_snapshot`, so `attach_recovery_snapshot`'s `is_some()` guard
    /// skipped every real attach (v1.8.9 no-op): block_ids were never
    /// injected and `block_scroll_offset` never applied.
    #[test]
    fn cwd_fallback_does_not_block_snapshot_attach() {
        let mut tab = Tab::empty();
        // Real Restore order: workspace restore sets the cwd fallback first…
        tab.set_restored_cwd_fallback(Some("/saved".into()));
        assert!(
            tab.restored_snapshot.is_none(),
            "the cwd fallback must no longer write a stub snapshot"
        );
        assert_eq!(
            tab.launch_cwd().as_deref(),
            Some("/saved"),
            "the fallback must stay visible to launch_cwd"
        );

        // …then attach_recovery_tab_snapshots attaches the persisted
        // snapshot. This must now succeed.
        let snap = TabSnapshot {
            position: 0,
            active: false,
            cwd: Some("/saved".into()),
            block_scroll_offset: 9,
            editor_buffer: String::new(),
            shell_phase: "AtPrompt".to_string(),
            block_ids: vec![7, 8],
            panes: None,
        };
        assert!(
            tab.attach_recovery_snapshot(&snap),
            "attach must succeed after the cwd fallback (v1.8.9 no-op regression)"
        );
        assert_eq!(
            tab.restored_snapshot.as_ref().unwrap().block_ids,
            vec![7, 8],
            "attach must inject the persisted block_ids"
        );
        assert_eq!(
            tab.block_scroll_anchor(),
            BlockScrollAnchor::FixedDocumentRow(9),
            "attach must apply the persisted block_scroll_offset"
        );
    }
}
