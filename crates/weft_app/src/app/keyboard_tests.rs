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
