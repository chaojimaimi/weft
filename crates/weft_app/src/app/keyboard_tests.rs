//! v1.20.12 (round-0 R0-5) tests for `panel_search_text` — the
//! history-panel search box must type winit's layout- and Shift-resolved
//! text, not the physical (QWERTY) key code. Space is pinned here too:
//! pre-fix it already went through the `Char` branch into the query, and
//! that behavior must not change.

use super::panel_search_text;
use weft_core::input::{KeyCode, Modifiers};

#[test]
fn panel_search_text_uses_shifted_text() {
    assert_eq!(
        panel_search_text(KeyCode::Char('a'), Modifiers::SHIFT, Some("A")),
        Some("A".to_string()),
        "Shift+A (Char('a'), SHIFT, text \"A\") must type the shifted text"
    );
}

#[test]
fn panel_search_text_falls_back_to_shift_uppercase() {
    assert_eq!(
        panel_search_text(KeyCode::Char('a'), Modifiers::SHIFT, None),
        Some("A".to_string()),
        "Shift+A with no text must fall back to the uppercased physical char"
    );
    assert_eq!(
        panel_search_text(KeyCode::Char('a'), Modifiers::empty(), None),
        Some("a".to_string()),
        "plain A with no text must fall back to the physical char"
    );
}

#[test]
fn panel_search_text_layout_wins_over_physical_key() {
    assert_eq!(
        panel_search_text(KeyCode::Char('a'), Modifiers::empty(), Some("q")),
        Some("q".to_string()),
        "layout text \"q\" must win over the physical Char('a') (non-QWERTY layout)"
    );
}

#[test]
fn panel_search_text_accepts_shifted_symbols_and_keypad_digits() {
    assert_eq!(
        panel_search_text(KeyCode::Char('-'), Modifiers::SHIFT, Some("_")),
        Some("_".to_string()),
        "Shift+minus (text \"_\") must type the shifted symbol"
    );
    assert_eq!(
        panel_search_text(KeyCode::Char('1'), Modifiers::SHIFT, Some("!")),
        Some("!".to_string()),
        "Shift+1 (text \"!\") must type the shifted symbol"
    );
    assert_eq!(
        panel_search_text(KeyCode::Numpad('5'), Modifiers::empty(), Some("5")),
        Some("5".to_string()),
        "keypad 5 (Numpad('5') with text \"5\") must type its text"
    );
}

#[test]
fn panel_search_text_keeps_space() {
    assert_eq!(
        panel_search_text(KeyCode::Char(' '), Modifiers::empty(), Some(" ")),
        Some(" ".to_string()),
        "Space must keep reaching the search box (pre-fix behavior, pinned)"
    );
}

#[test]
fn panel_search_text_rejects_modifier_chords() {
    assert_eq!(
        panel_search_text(KeyCode::Char('v'), Modifiers::SUPER, Some("v")),
        None,
        "Cmd+V must be rejected (falls through to keybindings)"
    );
    assert_eq!(
        panel_search_text(KeyCode::Char('c'), Modifiers::CONTROL, None),
        None,
        "Ctrl+C must be rejected"
    );
    assert_eq!(
        panel_search_text(KeyCode::Char('a'), Modifiers::ALT, Some("å")),
        None,
        "Alt+A (text \"å\") must be rejected"
    );
}

#[test]
fn panel_search_text_rejects_control_text_and_non_text_keys() {
    assert_eq!(
        panel_search_text(KeyCode::Tab, Modifiers::empty(), Some("\t")),
        None,
        "Tab must be rejected even though its text is a control char"
    );
    assert_eq!(
        panel_search_text(KeyCode::Enter, Modifiers::empty(), Some("\r")),
        None,
        "Enter must be rejected even though its text is a control char"
    );
    assert_eq!(
        panel_search_text(KeyCode::Left, Modifiers::empty(), None),
        None,
        "Left arrow must be rejected"
    );
    assert_eq!(
        panel_search_text(KeyCode::Delete, Modifiers::empty(), None),
        None,
        "Delete must be rejected"
    );
    assert_eq!(
        panel_search_text(KeyCode::F(1), Modifiers::empty(), None),
        None,
        "F1 must be rejected"
    );
}

// ── v1.20.21: panel ←→ interception (panel_arrow_action seam) ───────────

use super::panel_arrow_action;
use crate::panel_query::snap_grapheme_boundary;

/// The interception contract: Left/Right are CONSUMED (Some — the key never
/// reaches the PTY; the pre-v1.20.21 leak), everything else falls through.
#[test]
fn panel_arrow_action_intercepts_left_right_only() {
    let (query, cursor) = ("abc", 1usize);
    assert_eq!(panel_arrow_action(KeyCode::Left, query, cursor), Some(0));
    assert_eq!(panel_arrow_action(KeyCode::Right, query, cursor), Some(2));
    // NOT intercepted — must fall through to keybindings/PTY exactly as
    // before (M3 discriminant: a `false`/None here would leak the key).
    assert_eq!(panel_arrow_action(KeyCode::Up, query, cursor), None);
    assert_eq!(panel_arrow_action(KeyCode::Char('a'), query, cursor), None);
    assert_eq!(panel_arrow_action(KeyCode::Escape, query, cursor), None);
}

/// Movement clamps at both ends of the query (the caret never leaves it).
#[test]
fn panel_arrow_action_clamps_at_query_ends() {
    assert_eq!(panel_arrow_action(KeyCode::Left, "abc", 0), Some(0));
    assert_eq!(panel_arrow_action(KeyCode::Right, "abc", 3), Some(3));
}

/// The consumed cursor is always a grapheme boundary — a stale offset
/// inside a composed sequence snaps instead of splitting it.
#[test]
fn panel_arrow_action_cursor_is_grapheme_safe() {
    let composed = "e\u{0301}f"; // "é"(3 bytes) + "f"
    let next = panel_arrow_action(KeyCode::Right, composed, 0).expect("consumed");
    assert_eq!(next, 3, "one → crosses the whole combining cluster");
    // A stale offset INSIDE the cluster (byte 2) snaps to the cluster start
    // before moving, so ← lands on the head — never inside the sequence.
    let stale = snap_grapheme_boundary(composed, 2);
    assert_eq!(stale, 0, "byte 2 is inside the 3-byte cluster → snaps to 0");
    assert_eq!(panel_arrow_action(KeyCode::Left, composed, 2), Some(0));
}
