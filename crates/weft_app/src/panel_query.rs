//! History-panel search box caret + edit model (v1.20.21 ←→ 词内光标).
//!
//! The caret is a BYTE OFFSET into `PanelState.query` — the crate's only
//! in-word caret precedent (the note editor) uses byte offsets + grapheme
//! segmentation, and Find/palette have no caret model at all (both are
//! pure tail push/pop), so there is no char-offset convention to align
//! with (评审 P1-4). Every move/insert/delete below snaps to GRAPHEME
//! boundaries (unicode_segmentation — the same clustering source as
//! `panel_query_display`) so the caret can never stop inside a composed
//! sequence (combining marks, ZWJ emoji), and clamps to `0..=len`.

use unicode_segmentation::UnicodeSegmentation;

/// Clamp a byte offset to a grapheme START boundary and `0..=len`. An
/// offset that lands inside a grapheme (base + combining marks) snaps back
/// to that grapheme's start — the caret must never sit mid-cluster.
pub(crate) fn snap_grapheme_boundary(query: &str, cursor: usize) -> usize {
    let cursor = cursor.min(query.len());
    let mut offset = 0usize;
    // The largest start boundary seen so far (0 = the head, always valid).
    let mut snapped = 0usize;
    for grapheme in query.graphemes(true) {
        if offset == cursor {
            // Exactly on this grapheme's start boundary.
            return cursor;
        }
        if offset > cursor {
            // cursor sits INSIDE the previous grapheme — its start wins.
            return snapped;
        }
        snapped = offset;
        offset += grapheme.len();
    }
    // The tail boundary (== len after the clamp above).
    if offset == cursor {
        cursor
    } else {
        snapped
    }
}

/// Move the caret `delta` graphemes (−1 ←, +1 →), clamped to the ends.
/// Pure movement — never touches the query text.
pub(crate) fn panel_query_move(query: &str, cursor: usize, delta: isize) -> usize {
    let cursor = snap_grapheme_boundary(query, cursor);
    match delta {
        d if d < 0 => {
            // Start boundary of the grapheme BEFORE the caret (0 at the head).
            let mut prev = 0usize;
            let mut offset = 0usize;
            for grapheme in query.graphemes(true) {
                if offset >= cursor {
                    break;
                }
                offset += grapheme.len();
                prev = if offset < cursor { offset } else { prev };
            }
            prev
        }
        d if d > 0 => {
            // End boundary of the grapheme AT the caret (len at the tail).
            let mut offset = 0usize;
            for grapheme in query.graphemes(true) {
                offset += grapheme.len();
                if offset > cursor {
                    return offset;
                }
            }
            query.len()
        }
        _ => cursor,
    }
}

/// Insert `text` at the caret (grapheme-snapped), advancing past the
/// insertion. Returns the new query + caret.
pub(crate) fn panel_query_insert(query: &str, cursor: usize, text: &str) -> (String, usize) {
    let cursor = snap_grapheme_boundary(query, cursor);
    let mut next = String::with_capacity(query.len() + text.len());
    next.push_str(&query[..cursor]);
    next.push_str(text);
    next.push_str(&query[cursor..]);
    (next, cursor + text.len())
}

/// Delete the grapheme BEFORE the caret (Backspace). A caret at the head
/// (or an empty query) is a no-op returning the inputs unchanged — the
/// handler keeps its consume-and-reanchor behavior regardless.
pub(crate) fn panel_query_backspace(query: &str, cursor: usize) -> (String, usize) {
    let cursor = snap_grapheme_boundary(query, cursor);
    let prev = panel_query_move(query, cursor, -1);
    if prev == cursor {
        return (query.to_string(), cursor);
    }
    let mut next = String::with_capacity(query.len());
    next.push_str(&query[..prev]);
    next.push_str(&query[cursor..]);
    (next, prev)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CJK: insert/delete in the middle, caret rides byte offsets.
    #[test]
    fn insert_and_backspace_in_cjk_middle() {
        let query = "中文搜索";
        let cursor = panel_query_move(query, query.len(), -1); // after "索" wait — before last char
        assert_eq!(cursor, 9, "one CJK char back = 3 bytes");
        // Insert between 索 and the last char.
        let (next, cur) = panel_query_insert(query, cursor, "X");
        assert_eq!(next, "中文搜X索");
        assert_eq!(cur, 10);
        // Backspace removes the inserted X only.
        let (back, cur) = panel_query_backspace(&next, cur);
        assert_eq!(back, "中文搜索");
        assert_eq!(cur, 9);
    }

    /// Combining sequence: the caret can NEVER stop inside "e" + U+0301.
    #[test]
    fn caret_never_stops_inside_a_combining_sequence() {
        let e_acute = "e\u{0301}f"; // graphemes: "é"(3 bytes: 1+2), "f"(1)
                                    // Move right from the head: the first boundary is AFTER the cluster.
        let c = panel_query_move(e_acute, 0, 1);
        assert_eq!(c, 3, "→ skips past the combining mark");
        // A stale/illegal offset inside the cluster snaps to a boundary.
        assert_eq!(
            snap_grapheme_boundary(e_acute, 1),
            0,
            "snap back to cluster start"
        );
        assert_eq!(snap_grapheme_boundary(e_acute, 2), 0);
        // Moving left from 3 → head, never to byte 1 or 2.
        assert_eq!(panel_query_move(e_acute, 3, -1), 0);
        // Backspace after the cluster deletes the WHOLE cluster ("é").
        let (next, cursor) = panel_query_backspace(e_acute, 3);
        assert_eq!(next, "f");
        assert_eq!(cursor, 0);
        // Backspace at the tail deletes only the grapheme before it ("f").
        let (next, cursor) = panel_query_backspace(e_acute, e_acute.len());
        assert_eq!(next, "e\u{0301}");
        assert_eq!(cursor, 3);
    }

    /// ZWJ emoji (family emoji = 5 codepoints, one grapheme) is atomic.
    #[test]
    fn zwj_emoji_is_one_grapheme_step() {
        let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f466}ab"; // 👩‍👩‍👦 + "ab"
        let c = panel_query_move(family, 0, 1);
        assert_eq!(
            c,
            family.len() - 2,
            "one step crosses the whole ZWJ cluster"
        );
        // Then the plain ASCII letters one step each, tail clamped.
        assert_eq!(panel_query_move(family, c, 1), family.len() - 1);
        assert_eq!(panel_query_move(family, family.len() - 1, 1), family.len());
        assert_eq!(
            panel_query_move(family, family.len(), 1),
            family.len(),
            "clamped at tail"
        );
    }

    /// Boundary clamps: empty query and both ends.
    #[test]
    fn clamps_and_empty_query() {
        assert_eq!(panel_query_move("", 0, 1), 0);
        assert_eq!(panel_query_move("", 0, -1), 0);
        let (q, c) = panel_query_backspace("", 0);
        assert_eq!((q.as_str(), c), ("", 0));
        let q = "abc";
        assert_eq!(panel_query_move(q, 0, -1), 0, "clamped at head");
        assert_eq!(panel_query_move(q, q.len(), 1), q.len(), "clamped at tail");
        let (next, cursor) = panel_query_insert(q, 0, "X");
        assert_eq!(next, "Xabc");
        assert_eq!(cursor, 1);
    }

    /// Byte-offset legality: every produced caret is a char boundary.
    #[test]
    fn all_produced_offsets_are_char_boundaries() {
        let query = "e\u{0301}中文a\u{0301}";
        for delta in [-2isize, -1, 0, 1, 2] {
            for start in [0usize, 1, 2, 3, query.len()] {
                let cursor = panel_query_move(query, start, delta);
                assert!(
                    query.is_char_boundary(cursor),
                    "move({start},{delta}) → {cursor} not a char boundary"
                );
                let (next, next_cursor) = panel_query_backspace(query, cursor);
                assert!(next.is_char_boundary(next_cursor.min(next.len())));
                let (ins, ins_cursor) = panel_query_insert(query, cursor, "x");
                assert!(ins.is_char_boundary(ins_cursor));
            }
        }
    }
}
