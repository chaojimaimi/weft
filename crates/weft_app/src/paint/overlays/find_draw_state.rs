//! FindDrawState per-frame assembly, moved verbatim out of
//! `redraw_controller.rs` (v1.20.21 P1-5 file-budget split: the file sat at
//! its 823-line allowlist ceiling with zero headroom, so the assembly block
//! became a free function here and the controller keeps a single call site).
//!
//! This module also owns the v1.20.21 "Find 全部匹配高亮" additions:
//! - [`visible_find_match_rows`] — the ONLY viewport-clipping mechanism for
//!   the all-match highlight pass (double explicit check, no
//!   `saturating_sub`: the old conversion clamped above-viewport matches
//!   onto row 0 instead of skipping them).
//! - [`block_match_buckets`] — block matches bucketed by `block_id` so the
//!   block-view painters do a per-row HashMap lookup instead of an
//!   O(rows×matches) scan.

use std::collections::HashMap;
use std::time::Instant;

use weft_core::vt::Terminal;

use crate::app_state::FindState;
use crate::paint::overlays::FindDrawState;

/// v1.20.21: block-side all-match buckets — `block_id → [(line, is_command,
/// col, len)]`. The bool rides along because the consumers (command painter
/// vs output painter) filter on `is_command` exactly like the current-match
/// tuple did (block_id moved into the key).
pub(crate) type BlockMatchBuckets = HashMap<u64, Vec<(usize, bool, usize, usize)>>;

/// v1.20.21: the all-match pass alpha. The current match keeps its 0.50
/// (source-over stacked on top → effective 0.60 where the ranges overlap),
/// giving a 3× intensity separation against this 0.20 baseline.
pub(crate) const ALL_MATCH_ALPHA: f32 = 0.20;

/// v1.20.21 (rust-reviewer L-1): the current-match pass alpha — the named
/// twin of [`ALL_MATCH_ALPHA`] (0.50 stacked over the 0.20 baseline gives
/// the effective 0.60). Grid overlay and block-view canvas both read this.
pub(crate) const CURRENT_MATCH_ALPHA: f32 = 0.50;

/// v1.20.21: the visible set of grid find matches, converted to viewport
/// rows. This is the single clipping mechanism for the all-match highlight
/// pass — every conversion does BOTH explicit checks:
/// - `m.row < unified_base` → the match sits above the viewport → SKIP
///   (never clamp: `saturating_sub` would stack every above-viewport match
///   onto row 0);
/// - converted `row >= viewport_rows` → below the viewport → SKIP.
///
/// Pure function — no rendering side effects, so it can be unit-tested.
pub(crate) fn visible_find_match_rows(
    matches: &[weft_core::find::FindMatch],
    unified_base: usize,
    viewport_rows: usize,
) -> Vec<(usize, usize, usize)> {
    let mut visible = Vec::new();
    for m in matches {
        // Above the viewport: the unified row cannot reach 0 by subtraction.
        if m.row < unified_base {
            continue;
        }
        let row = m.row - unified_base;
        // Below the viewport (or past the last row).
        if row >= viewport_rows {
            continue;
        }
        visible.push((row, m.col, m.len));
    }
    visible
}

/// v1.20.21: bucket the block-match list by `block_id` (consumers keep the
/// per-row filter on line/is_command inside the bucket).
pub(crate) fn block_match_buckets(
    block_matches: &[weft_core::find::BlockMatch],
) -> BlockMatchBuckets {
    let mut buckets: BlockMatchBuckets = HashMap::new();
    for m in block_matches {
        buckets
            .entry(m.block_id.0)
            .or_default()
            .push((m.line, m.is_command, m.col, m.len));
    }
    buckets
}

/// v0.8 B3: build the per-frame Find overlay draw state. `None` when the bar
/// is closed so the renderer skips the overlay — the `find.open` gate below
/// IS that contract (rust-reviewer C-1: the verbatim move originally lost
/// the old `if self.find.open` wrapper and returned Some unconditionally,
/// leaving a settled-reveal opaque Find card parked over the grid and
/// hijacking `glass_owner` every frame).
///
/// Body moved verbatim from `redraw_controller.rs` (v1.20.21 P1-5; `self.find`
/// became the `find` parameter, everything else byte-identical). The v1.20.21
/// all-match fields are computed at the same assembly site (`unified_base` /
/// `viewport_rows` are already in scope for the current-match conversion).
pub(crate) fn build_find_draw_state(
    find: &FindState,
    terminal: &Terminal,
    blink_on: bool,
    frame_now: Instant,
) -> Option<FindDrawState> {
    // The closed-bar gate — the moved body previously lived inside the
    // caller's `if self.find.open { .. } else { None }`.
    if !find.open {
        return None;
    }
    let grid_total = find.matches.len();
    let block_total = find.block_matches.len();
    let block_view = terminal.show_block_view();
    let (total, current) = if block_view {
        (block_total, find.block_index + 1)
    } else {
        (grid_total, if grid_total == 0 { 0 } else { find.index + 1 })
    };
    let truncated = find.truncated || find.block_truncated;
    let highlight = if !block_view {
        let grid = terminal.grid();
        let sb_len = grid.scrollback_len();
        let offset = grid.scroll_offset().min(sb_len);
        let unified_base = sb_len - offset;
        find.matches
            .get(find.index)
            .map(|m| (m.row.saturating_sub(unified_base), m.col, m.len))
    } else {
        None
    };
    let block_highlight = if block_view {
        find.block_matches
            .get(find.block_index)
            .map(|m| (m.block_id.0, m.line, m.is_command, m.col, m.len))
    } else {
        None
    };
    // v1.20.21: all-match passes. Grid side: the visible set is derived with
    // the SAME `unified_base` the current match converts with — recomputed
    // here because the `highlight` branch's binding is branch-local. Block
    // side: buckets feed the per-row painters (only meaningful in block view,
    // mirroring `block_highlight`'s None-in-grid-view contract).
    let all_highlights = if !block_view {
        let grid = terminal.grid();
        let sb_len = grid.scrollback_len();
        let offset = grid.scroll_offset().min(sb_len);
        let unified_base = sb_len - offset;
        visible_find_match_rows(&find.matches, unified_base, grid.num_rows)
    } else {
        Vec::new()
    };
    let block_all = if block_view {
        block_match_buckets(&find.block_matches)
    } else {
        HashMap::new()
    };
    // F2 P1-1: terminal cursor (row, col) + visibility so the
    // Find highlight can leave a gap over the cursor cell.
    let grid = terminal.grid();
    let cursor_pos = Some((grid.cursor.row, grid.cursor.col));
    let prompt_visible = terminal.effective_input_mode() == weft_core::input::InputMode::Editor;
    let show_cursor = crate::terminal_geometry::grid_cursor_visible(
        terminal.cursor_style,
        terminal.cursor_visible,
        blink_on,
        prompt_visible,
    );
    Some(FindDrawState {
        query: find.query.clone(),
        ime_preedit: find.ime_preedit.clone(),
        current,
        total,
        truncated,
        highlight,
        all_highlights,
        cursor_pos,
        show_cursor,
        block_highlight,
        block_all,
        block_matches: if block_view { 0 } else { block_total },
        regex_mode: find.regex_mode,
        case_sensitive: find.case_sensitive,
        regex_error: find.regex_error.clone(),
        worker_busy: find.worker_busy,
        // v1.14.0 (T1): this frame's reveal factor.
        reveal: find.reveal.value(frame_now),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use weft_core::find::{FindMatch, MAX_MATCHES};

    fn fm(row: usize, col: usize, len: usize) -> FindMatch {
        FindMatch { row, col, len }
    }

    /// M1 判别用例（判别 saturating_sub 钳 0）: a match ABOVE the viewport
    /// must be skipped, never clamped onto row 0.
    #[test]
    fn above_viewport_matches_are_skipped_not_clamped() {
        // unified_base = 10: rows 0..9 are scrollback above the viewport.
        let matches = vec![fm(5, 0, 3), fm(10, 1, 2)];
        let visible = visible_find_match_rows(&matches, 10, 24);
        assert_eq!(visible, vec![(0, 1, 2)]);
    }

    #[test]
    fn below_viewport_matches_are_skipped() {
        let matches = vec![fm(30, 0, 4)];
        // viewport_rows = 24: converted row 30 >= 24 → skip.
        assert!(visible_find_match_rows(&matches, 0, 24).is_empty());
    }

    #[test]
    fn exactly_first_row_is_visible() {
        let matches = vec![fm(10, 2, 1)];
        assert_eq!(visible_find_match_rows(&matches, 10, 24), vec![(0, 2, 1)]);
    }

    #[test]
    fn exactly_last_row_is_visible() {
        let matches = vec![fm(10 + 23, 0, 5)];
        assert_eq!(visible_find_match_rows(&matches, 10, 24), vec![(23, 0, 5)]);
    }

    #[test]
    fn zero_matches_yield_empty_visible_set() {
        assert!(visible_find_match_rows(&[], 0, 24).is_empty());
    }

    /// The truncation case: a 1000-match list still converts row-by-row and
    /// clips to the viewport (bounded work, correct rows).
    #[test]
    fn truncated_full_list_clips_to_viewport() {
        let matches: Vec<FindMatch> = (0..MAX_MATCHES).map(|r| fm(r, 0, 1)).collect();
        let visible = visible_find_match_rows(&matches, 0, 24);
        assert_eq!(visible.len(), 24);
        assert_eq!(visible[0], (0, 0, 1));
        assert_eq!(visible[23], (23, 0, 1));
    }

    fn bm(
        block_id: u64,
        is_command: bool,
        line: usize,
        col: usize,
        len: usize,
    ) -> weft_core::find::BlockMatch {
        weft_core::find::BlockMatch {
            block_id: weft_core::blocks::BlockId(block_id),
            is_command,
            line,
            col,
            len,
        }
    }

    #[test]
    fn block_buckets_group_by_block_id() {
        let buckets = block_match_buckets(&[
            bm(1, true, 0, 4, 3),
            bm(1, false, 2, 0, 5),
            bm(2, false, 7, 1, 2),
        ]);
        assert_eq!(buckets.len(), 2);
        assert_eq!(
            buckets.get(&1).map(Vec::as_slice),
            Some(&[(0, true, 4, 3), (2, false, 0, 5)][..])
        );
        assert_eq!(
            buckets.get(&2).map(Vec::as_slice),
            Some(&[(7, false, 1, 2)][..])
        );
    }

    #[test]
    fn block_buckets_empty_for_no_matches() {
        assert!(block_match_buckets(&[]).is_empty());
    }

    /// Assembly-level M1 discriminant: with scrollback above the viewport,
    /// a match on an above-viewport unified row must NOT appear in
    /// `all_highlights` (the pre-v1.20.21 `saturating_sub` conversion would
    /// clamp it onto viewport row 0).
    #[test]
    fn assembly_drops_matches_above_the_viewport() {
        let mut terminal = Terminal::with_scrollback(6, 40, 200);
        for _ in 0..20 {
            terminal.process(b"history line\r\n");
        }
        // 20 lines → 15 in scrollback; scroll down 5 → unified_base = 10. Viewport rows 6.
        terminal.grid_mut().set_scroll_offset(5);
        let mut find = FindState::new_for_test();
        find.matches.push(fm(3, 0, 5)); // row 3 < unified_base 10 → skip
        find.matches.push(fm(14, 2, 4)); // → viewport row 4
        find.matches.push(fm(16, 2, 4)); // → viewport row 6 ≥ 6 → skip
        find.matches.push(fm(99, 0, 1)); // → viewport row 89 ≥ 6 → skip
        find.open = true;
        find.index = 0;
        let state =
            build_find_draw_state(&find, &terminal, true, Instant::now()).expect("find bar open");
        assert_eq!(state.all_highlights, vec![(4, 2, 4)]);
        // The current-match conversion keeps its legacy clamp contract —
        // only the ALL-match pass got the double-skip semantics.
        assert_eq!(state.highlight, Some((0, 0, 5)));
    }

    /// C-1 回归: a CLOSED bar assembles to `None` — the renderer skips the
    /// overlay entirely (no reveal-scaled card, no glass_owner hijack). This
    /// is the blind spot of the other assembly tests, which all set
    /// `open = true`.
    #[test]
    fn assembly_returns_none_when_find_bar_is_closed() {
        let mut terminal = Terminal::with_scrollback(6, 40, 200);
        terminal.process(b"plain\r\n");
        let mut find = FindState::new_for_test();
        find.matches.push(fm(1, 0, 5));
        find.open = false;
        assert!(
            build_find_draw_state(&find, &terminal, true, Instant::now()).is_none(),
            "closed find bar must assemble to None"
        );
    }

    /// Assembly contract (grid view): `all_highlights` populated from the
    /// viewport-visible set, `block_all` empty (the block buckets only ride
    /// in block view, mirroring `block_highlight`'s contract).
    #[test]
    fn assembly_grid_view_has_buckets_empty() {
        let mut terminal = Terminal::with_scrollback(6, 40, 200);
        terminal.process(b"plain\r\n");
        let mut find = FindState::new_for_test();
        find.matches.push(fm(1, 0, 5));
        find.block_matches.push(bm(7, false, 1, 3, 2));
        find.open = true;
        assert!(
            !terminal.show_block_view(),
            "fresh terminal stays grid view"
        );
        let state =
            build_find_draw_state(&find, &terminal, true, Instant::now()).expect("find bar open");
        assert_eq!(state.all_highlights, vec![(1, 0, 5)]);
        assert!(state.block_all.is_empty());
    }
}
