//! v1.20.12 (round-0 R0-8): history rows pushed after a widening
//! dimension-only resize (`Grid::resize_dims`) carry more cells than the
//! flat storage's `columns` still name — read-back used to truncate them at
//! the OLD width. These tests replicate the audit probe (`resize-dims`)
//! sequence end to end through [`Terminal`]. The pre-widening rows must
//! keep materializing at their original (narrower) width — the T2 no-grow
//! rule pinned by `grid::tests::resize_dims_keeps_scrollback_rows_at_renderable_width`.

use crate::vt::Terminal;

/// The shared probe sequence: 6 narrow lines, widen 10 → 20 without
/// reflow, 6 full-width lines, then scroll up over the newest history.
fn probe_terminal() -> Terminal {
    let mut t = Terminal::with_scrollback(3, 10, 100);
    for _ in 0..6 {
        t.process(b"abcdefghij\r\n");
    }
    t.grid_mut().resize_dims(3, 20);
    for _ in 0..6 {
        t.process(b"ABCDEFGHIJKLMNOPQRST\r\n");
    }
    t.grid_mut().scroll_up_history(2);
    t
}

#[test]
fn resize_dims_widening_keeps_new_history_rows_full_width() {
    let t = probe_terminal();
    // History row 8/9 (display rows 0/1 at offset 2) are post-widening
    // lines: all 20 columns must be readable, not truncated at 10.
    assert_eq!(
        t.grid().cell(0, 12).character,
        'M',
        "col 12 of a post-widening history row must survive read-back"
    );
    assert_eq!(
        t.grid().cell(0, 15).character,
        'P',
        "col 15 of a post-widening history row must survive read-back"
    );
    assert_eq!(
        t.grid().cell(0, 19).character,
        'T',
        "the last cell of a post-widening history row must survive read-back"
    );
    assert_eq!(
        t.grid().cell(1, 19).character,
        'T',
        "the second visible history row keeps its full width too"
    );
}

#[test]
fn resize_dims_widening_keeps_older_history_rows_at_their_width() {
    let t = probe_terminal();
    // Pre-widening rows stay at their own (narrower) width — the T2
    // no-grow rule: no padding out to the new `num_cols`.
    let row = t.grid().scrollback.get(0).expect("oldest history row");
    assert_eq!(
        row.cells.len(),
        10,
        "a pre-widening history row must not grow to the new width"
    );
    let text: String = row.cells.iter().map(|c| c.character).collect();
    assert_eq!(
        text, "abcdefghij",
        "the pre-widening row's content is unchanged by the widening"
    );
}
