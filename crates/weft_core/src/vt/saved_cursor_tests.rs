//! v1.20.12 (round-0 R0-1): saved-cursor restore clamping.
//!
//! The two saved-cursor slots (`Grid::saved_cursor` for DECSC/`CSI s`,
//! `Terminal::saved_cursor` for DEC 1049) hold absolute screen coordinates
//! that no resize path re-bases. Restoring after a shrink used to put the
//! cursor outside the grid and the next cell write panicked, killing the
//! pane session via the parse worker's `catch_unwind`. The fix clamps at the
//! restore points (`Grid::restore_cursor`, `Terminal::swap_alt` leave
//! branch); these tests pin every repro from the audit probes
//! (`vt-saved-cursor` / `vt-alt-shrink`) plus the minimized fuzz case.

use super::Terminal;

#[test]
fn decrc_after_row_and_col_shrink_is_bounded() {
    let mut t = Terminal::with_scrollback(24, 80, 10_000);
    t.process(b"\x1b[20;70H\x1b7");
    t.resize(24, 40);
    t.process(b"\x1b8");
    assert_eq!(t.grid().cursor.row, 19, "saved row 19 stays inside 24 rows");
    assert_eq!(
        t.grid().cursor.col,
        39,
        "saved col 69 must clamp into the narrowed 40-col grid"
    );
    t.process(b"A");
    assert_eq!(
        t.grid().cell(19, 39).character,
        'A',
        "print at the clamped cursor must land in bounds instead of panicking"
    );
}

#[test]
fn csi_s_u_after_shrink_is_bounded() {
    let mut t = Terminal::with_scrollback(24, 80, 10_000);
    t.process(b"\x1b[20;70H\x1b[s");
    t.resize(24, 40);
    t.process(b"\x1b[u");
    assert_eq!(
        t.grid().cursor.row,
        19,
        "SCO save/restore: row stays in range"
    );
    assert_eq!(
        t.grid().cursor.col,
        39,
        "SCO save/restore: column clamped into the narrowed grid"
    );
}

#[test]
fn decrc_then_ech_after_row_shrink_does_not_panic() {
    let mut t = Terminal::with_scrollback(24, 80, 10_000);
    t.process(b"\x1b[23;1H\x1b7");
    t.resize(10, 80);
    // ECH after the restore used to panic on the out-of-range row.
    t.process(b"\x1b8\x1b[X");
    assert_eq!(t.grid().cursor.row, 9, "saved row 22 clamps into 10 rows");
    assert_eq!(
        t.grid().cursor.col,
        0,
        "a row-only shrink must not move the saved column"
    );
}

#[test]
fn alt_1049_leave_after_shrink_does_not_panic() {
    let mut t = Terminal::with_scrollback(24, 80, 10_000);
    t.process(b"\x1b[20;70H\x1b[?1049h");
    // The primary grid shrinks while the TUI owns the alt screen.
    t.resize(10, 80);
    // EL after the restore used to panic on the out-of-range row.
    t.process(b"\x1b[?1049l\x1b[0K");
    assert_eq!(
        t.grid().cursor.row,
        9,
        "1049 restore clamps into the shrunken primary grid"
    );
    assert_eq!(
        t.grid().cursor.col,
        69,
        "width did not change, so the saved column is kept"
    );
}

#[test]
fn natural_flow_shrink_then_tui_exit_keeps_prompt_alive() {
    // The real-world shape: prompt line at the bottom, vim takes the alt
    // screen, the window shrinks mid-session, vim exits — the restored
    // saved cursor used to land past the shrunken grid and the next output
    // killed the pane.
    for new_rows in [23usize, 20, 12] {
        let mut t = Terminal::with_scrollback(24, 80, 10_000);
        t.process(b"\x1b[24;1H$ vim\r\n\x1b]133;B;weft-shell\x07");
        t.process(b"\x1b[?1049h\x1b[H~ vim buffer ~\x1b[10;1H");
        t.resize(new_rows, 80);
        t.process(b"\x1b[?1049l\x1b]133;D;0\x07\x1b]133;A\x07\r\n$ ");
        assert!(
            t.grid().cursor.row < new_rows,
            "new_rows={new_rows}: cursor row {} escaped the shrunken grid",
            t.grid().cursor.row
        );
        assert_eq!(
            t.grid().row_text(new_rows - 1),
            "$",
            "new_rows={new_rows}: the prompt must survive the alt exit (row_text trims trailing blanks, so not \"$ \")"
        );
    }
}

#[test]
fn wrap_pending_clears_only_when_column_is_clamped() {
    // (a) A column clamp invalidates the deferred wrap: after the restore
    // the cursor sits short of the right edge, so the pending wrap must not
    // fire ('y' prints in place instead of starting a new line).
    let mut t = Terminal::with_scrollback(24, 80, 10_000);
    t.process(b"\x1b[6;1H");
    t.process(&[b'x'; 80]);
    assert!(
        t.grid().cursor.wrap_pending,
        "80 chars end with wrap_pending"
    );
    t.process(b"\x1b7");
    // Direct Grid call on purpose: bypasses Terminal::resize's routing
    // (layout-owned / candidate / full reflow) so the assertion stays pinned
    // to the grid layer.
    t.grid_mut().resize_dims(24, 40);
    t.process(b"\x1b8");
    assert_eq!(
        t.grid().cursor.row,
        5,
        "(a) row untouched by a column clamp"
    );
    assert_eq!(
        t.grid().cursor.col,
        39,
        "(a) column clamped to the new width"
    );
    assert!(
        !t.grid().cursor.wrap_pending,
        "(a) a column clamp must clear the stale wrap_pending"
    );
    t.process(b"y");
    assert_eq!(
        t.grid().cell(5, 39).character,
        'y',
        "(a) 'y' prints in place — no dangling wrap"
    );

    // (b) A row-only clamp keeps the deferred wrap: the saved position is
    // still on the right edge, so the wrap must stay pending and fire on the
    // next print.
    let mut t = Terminal::with_scrollback(24, 80, 10_000);
    t.process(b"\x1b[6;1H");
    t.process(&[b'x'; 80]);
    t.process(b"\x1b7");
    t.grid_mut().resize_dims(10, 80);
    t.process(b"\x1b8");
    assert_eq!(t.grid().cursor.row, 5, "(b) row 5 survives the row shrink");
    assert_eq!(
        t.grid().cursor.col,
        79,
        "(b) column untouched by a row shrink"
    );
    assert!(
        t.grid().cursor.wrap_pending,
        "(b) a row-only clamp must keep the pending wrap"
    );
    t.process(b"y");
    assert_eq!(
        t.grid().cell(6, 0).character,
        'y',
        "(b) the dangling wrap fires and 'y' lands at (6, 0)"
    );
}

#[test]
fn in_range_restore_is_unchanged_by_resize() {
    // Three independent instances: no resize / grow / same-dims resize.
    // An in-range saved position must come back exactly as saved — the
    // clamp must never perturb values that are already in bounds.
    let cases: [Option<(usize, usize)>; 3] = [None, Some((30, 100)), Some((24, 80))];
    for resize_to in cases {
        let mut t = Terminal::with_scrollback(24, 80, 10_000);
        t.process(b"\x1b[4;1H\x1b7\x1b[10;10H");
        let visible_before = t.grid().cursor.visible;
        if let Some((rows, cols)) = resize_to {
            t.resize(rows, cols);
        }
        t.process(b"\x1b8");
        assert_eq!(t.grid().cursor.row, 3, "saved row kept for {resize_to:?}");
        assert_eq!(t.grid().cursor.col, 0, "saved col kept for {resize_to:?}");
        assert_eq!(
            t.grid().cursor.visible,
            visible_before,
            "restore must not alter cursor visibility for {resize_to:?}"
        );
    }
}

#[test]
fn minimized_fuzz_case_decsc_shrink_decrc_print() {
    // Bytes of the minimized resize-profile fuzzer reproducer
    // (out/min2-resize.bin): FF → DECSC → shrink to 1×78 → DECRC → the fuzz
    // tail. The unclamped restore put the cursor on a phantom row and the
    // final print panicked in `print_char_write`.
    let mut t = Terminal::with_scrollback(24, 80, 10_000);
    t.process(b"\x0c\x1b7");
    t.resize(1, 78);
    t.process(b"\x1b8\x1bX\xae<\x1bD\x8e\xc0\xb4\x97\x1b#%\x1b.0\xc0\xb6\xcaH");
    assert_eq!(t.grid().num_rows, 1, "shrink to a single row took effect");
    assert_eq!(
        t.grid().cursor.row,
        0,
        "the restored cursor clamps onto the single row"
    );
}

#[test]
fn alt_screen_decrc_after_resize_dims_shrink() {
    // DECSC/DECRC saved INSIDE the alt screen (the grid's own slot): the
    // alt grid shrinks via the dimension-only resize path and DECRC must
    // clamp there too.
    let mut t = Terminal::with_scrollback(24, 80, 10_000);
    t.process(b"\x1b[?1049h\x1b[23;70H\x1b7");
    t.resize(10, 40);
    t.process(b"\x1b8A");
    assert_eq!(
        t.grid().cell(9, 39).character,
        'A',
        "alt-screen DECRC clamps into the shrunken grid and the print lands in bounds"
    );
}
