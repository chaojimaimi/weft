//! v1.20.12 (round-0 R0-2): the copy-path wrap decision must read the same
//! scroll-aware row as the text (`Grid::displayed_row_wrapped`), not the live
//! viewport row at the same index. Before the fix, scrolling up between the
//! output and the copy split soft wraps (`"fragm\nent"`) and dropped hard
//! newlines (`"sixseven"`) — probe `sel-scroll` / `sel-scroll-reverse`.

use super::{GridPos, Selection, SelectionMode};
use crate::vt::Terminal;

#[test]
fn copy_joins_soft_wrapped_history_rows_when_scrolled() {
    // 5-col grid: "fragment" soft-wraps into "fragm"(wrapped) + "ent"; both
    // rows end up in history after the later lines scroll the viewport.
    let mut t = Terminal::with_scrollback(4, 5, 100);
    t.process(b"fragment\r\none\r\ntwo\r\nthree\r\nfour\r\nfive\r\n");
    t.grid_mut().scroll_up_history(10);
    let sel = Selection::new(
        GridPos::new(0, 0),
        GridPos::new(1, 4),
        SelectionMode::Simple,
    );
    assert_eq!(
        sel.text_from_grid(t.grid()),
        "fragment",
        "a soft wrap between the two selected history rows must join without a newline"
    );
}

#[test]
fn copy_keeps_newline_between_unwrapped_history_rows_when_scrolled() {
    let mut t = Terminal::with_scrollback(4, 5, 100);
    t.process(b"one\r\ntwo\r\nthree\r\nfour\r\nfive\r\nsix\r\nseventy-seven-words\r\n");
    t.grid_mut().scroll_up_history(2);
    let sel = Selection::new(
        GridPos::new(0, 0),
        GridPos::new(1, 4),
        SelectionMode::Simple,
    );
    assert_eq!(
        sel.text_from_grid(t.grid()),
        "six\nseven",
        "a hard newline between the two selected history rows must survive the copy"
    );
}

#[test]
fn copy_unscrolled_wrap_decisions_unchanged() {
    // Unscrolled, soft wrap: the two halves still join with no newline.
    let mut t = Terminal::with_scrollback(4, 5, 100);
    t.process(b"fragment");
    let soft = Selection::new(
        GridPos::new(0, 0),
        GridPos::new(1, 4),
        SelectionMode::Simple,
    );
    assert_eq!(
        soft.text_from_grid(t.grid()),
        "fragment",
        "unscrolled soft wrap still joins (existing behavior)"
    );

    // Unscrolled, hard newline: the newline survives (existing behavior).
    let mut hard = Terminal::with_scrollback(4, 5, 100);
    hard.process(b"one\r\ntwo");
    let sel = Selection::new(
        GridPos::new(0, 0),
        GridPos::new(1, 4),
        SelectionMode::Simple,
    );
    assert_eq!(
        sel.text_from_grid(hard.grid()),
        "one\ntwo",
        "unscrolled hard newline survives (existing behavior)"
    );
}

// v1.20.14 (round-1 piggyback): a row of nothing but spaces must copy to an
// empty line regardless of where the selection starts. `row_cells_text`'s
// trim cursor used to initialize at column 0, so `col_start == 0` pushed one
// stray space while `col_start > 0` pushed nothing — same row, two results.

#[test]
fn copy_trims_a_blank_row_to_an_empty_line() {
    let t = Terminal::with_scrollback(4, 5, 100);
    // Nothing printed: row 0 is entirely spaces.
    let sel = Selection::new(
        GridPos::new(0, 0),
        GridPos::new(0, 4),
        SelectionMode::Simple,
    );
    assert_eq!(
        sel.text_from_grid(t.grid()),
        "",
        "a fully blank row must trim to an empty line, not a lone space"
    );
}

#[test]
fn copy_blank_row_is_empty_from_any_column_start() {
    let t = Terminal::with_scrollback(4, 5, 100);
    let sel = Selection::new(
        GridPos::new(0, 2),
        GridPos::new(0, 4),
        SelectionMode::Simple,
    );
    assert_eq!(
        sel.text_from_grid(t.grid()),
        "",
        "blank-row copy must match the col_start == 0 result"
    );
}

#[test]
fn copy_keeps_inner_spaces_in_a_partly_filled_row() {
    let mut t = Terminal::with_scrollback(4, 5, 100);
    t.process(b"a  b");
    let sel = Selection::new(
        GridPos::new(0, 0),
        GridPos::new(0, 4),
        SelectionMode::Simple,
    );
    assert_eq!(
        sel.text_from_grid(t.grid()),
        "a  b",
        "trimming must only drop the tail, never the inner spaces"
    );
}
