//! v1.20.22 (P0-2): value-channel test module — sibling file per the repo
//! test-module convention (settings_component/tests.rs precedent) so the
//! production file stays under the architecture gate.

use super::*;

mod find_count {
    use super::find_count_state;

    /// P1-4 三态 truth table: empty query → no state; zero matches →
    /// "no matches"; otherwise "N of T" (clamped current index).
    #[test]
    fn find_count_state_truth_table() {
        assert_eq!(find_count_state(true, 0, 0), "");
        assert_eq!(find_count_state(true, 12, 3), "", "empty query wins");
        assert_eq!(find_count_state(false, 0, 0), "no matches");
        assert_eq!(find_count_state(false, 12, 0), "1 of 12");
        assert_eq!(find_count_state(false, 12, 2), "3 of 12");
        // Out-of-range index (transient worker state) clamps to the last.
        assert_eq!(find_count_state(false, 12, 99), "12 of 12");
    }
}

/// `value_cases` (not `tests`): the file itself IS the `tests` module
/// (declared `#[path = "value_tests.rs"] mod tests;` in value.rs) — an
/// inner `mod tests` trips clippy::module_inception.
#[cfg(test)]
mod value_cases {

    use super::*;

    /// H-1 (rust-reviewer) discriminating test: the query TextField keeps
    /// its AXValue = the query text verbatim; the match COUNT is returned
    /// for the DIALOG node (never written into [0]); toggles carry the
    /// on-state.
    #[test]
    fn find_decoration_splits_query_from_count() {
        let ctx = crate::layout::LayoutCtx::new((1000.0, 700.0), 9.0, 20.0, 8.0, 8.0);
        let mut scene =
            crate::find_component::build_find_scene(crate::layout::layout_find(&ctx, 12));
        let count = decorate_find_scene(&mut scene, "needle", false, 12, 2, true, false);
        assert_eq!(count, "3 of 12", "the count goes to the dialog node");
        assert_eq!(
            scene.semantics[0].state, "needle",
            "query AXValue = the query text, NOT overwritten by the count"
        );
        let case = scene
            .semantics
            .iter()
            .find(|n| n.label == "Match case")
            .expect("case toggle present");
        assert_eq!(case.state, "selected", "case on → selected");
        let regex = scene
            .semantics
            .iter()
            .find(|n| n.label == "Regular expression")
            .expect("regex toggle present");
        assert_eq!(regex.state, "", "regex off → no state");
    }

    /// H-2 (rust-reviewer) discriminating test: truncation shifts the
    /// caret anchor by the dropped head (+ the marker line) — the anchor
    /// must stay ≤ the total line count AND point at the first prompt
    /// line in the POST-truncation value.
    #[test]
    fn truncation_corrects_prompt_anchor() {
        // 5 blocks × "$ cmd"(6) + 2 output lines ("o1","o2") = 15 lines.
        let blocks: Vec<BlockValueView<'_>> = (0..5)
            .map(|i| {
                let cmd: &'static str = Box::leak(format!("cmd{i}").into_boxed_str());
                let out: &'static str = Box::leak("o1\no2\n".to_string().into_boxed_str());
                BlockValueView {
                    command: cmd,
                    output: out,
                }
            })
            .collect();
        let prompt = vec!["cargo build".to_string(), "--release".to_string()];
        // Newest-first walk: "--release"(10)→18, "cargo build"(12)→6,
        // "o2"(3)→3, "o1"(3)→0, "$ cmd4"(7>0) → break. Kept = 2 prompt +
        // o2 + o1 (K=4), marker → anchor = 1 + 4 − 2 = 3; the older 12
        // lines are dropped (H-3: the walk stopped at the boundary —
        // nothing older was ever materialized).
        let assembled = assemble_terminal_value(&blocks, &prompt, None, None, 28);
        let total = assembled.text.lines().count();
        let anchor = assembled
            .prompt_line_start
            .expect("prompt fully kept → anchor");
        assert!(anchor <= total, "anchor {anchor} ≤ total {total} lines");
        assert_eq!(
            assembled.text.lines().nth(anchor),
            Some("cargo build"),
            "the anchor points at the FIRST prompt line post-truncation"
        );
        assert!(assembled.text.starts_with("[truncated]"));
        assert!(assembled.text.ends_with("cargo build\n--release"));
    }

    /// H-2 companion: when the budget dies INSIDE the prompt segment, the
    /// caret cannot be placed honestly → anchor None (never a wrong line).
    #[test]
    fn truncation_into_prompt_drops_anchor() {
        let blocks = [view(1, "x", "out")];
        let prompt = vec![
            "first".to_string(),
            "second".to_string(),
            "third".to_string(),
        ];
        // cap 8 → the newest prompt line "third"(6) fits, "second"(7) does
        // not → kept = ["third"], truncated, prompt partially kept → None.
        let assembled = assemble_terminal_value(&blocks, &prompt, None, None, 8);
        assert_eq!(
            assembled.prompt_line_start, None,
            "partial prompt → no anchor"
        );
        assert_eq!(assembled.text, "[truncated]\nthird");
    }

    fn view<'a>(_id: u64, command: &'a str, output: &'a str) -> BlockValueView<'a> {
        BlockValueView { command, output }
    }

    /// Basic assembly: blocks in order, `$ ` command prefix, output lines.
    #[test]
    fn assembles_blocks_then_prompt() {
        let blocks = [view(1, "echo hi", "hi\n"), view(2, "ls", "a\nb")];
        let assembled =
            assemble_terminal_value(&blocks, &["cargo build".to_string()], None, None, 1 << 20);
        assert_eq!(assembled.text, "$ echo hi\nhi\n$ ls\na\nb\ncargo build");
        assert_eq!(assembled.prompt_line_start, Some(5));
    }

    /// In-flight block (command + partial output) lands between blocks and
    /// prompt — the value contains in-flight content (declared, review P1).
    #[test]
    fn assembles_in_flight_between_blocks_and_prompt() {
        let blocks = [view(1, "first", "out")];
        let assembled = assemble_terminal_value(
            &blocks,
            &["next command".to_string()],
            Some("running"),
            Some("partial\r\n"),
            1 << 20,
        );
        assert_eq!(
            assembled.text,
            "$ first\nout\n$ running\npartial\nnext command"
        );
        assert_eq!(assembled.prompt_line_start, Some(4));
    }

    /// CRLF output: CR stripped, trailing newline adds no empty line.
    #[test]
    fn output_line_endings_normalized() {
        let assembled =
            assemble_terminal_value(&[view(1, "c", "a\r\nb\r\n")], &[], None, None, 1 << 20);
        assert_eq!(assembled.text, "$ c\na\nb");
    }

    /// Blank single-line prompt adds no line; caret anchor is None.
    #[test]
    fn blank_prompt_is_skipped() {
        let assembled = assemble_terminal_value(&[], &["".to_string()], None, None, 1 << 20);
        assert_eq!(assembled.text, EMPTY_TERMINAL_VALUE);
        assert_eq!(assembled.prompt_line_start, None);
    }

    /// Multi-line prompt anchors the caret space after the blocks.
    #[test]
    fn multiline_prompt_anchor() {
        let blocks = [view(1, "x", "out")];
        let assembled = assemble_terminal_value(
            &blocks,
            &["one".to_string(), "two".to_string()],
            None,
            None,
            1 << 20,
        );
        assert_eq!(assembled.prompt_line_start, Some(2));
        assert_eq!(assembled.text, "$ x\nout\none\ntwo");
    }

    /// Truncation keeps the NEWEST lines (drop-from-head) with the marker
    /// at the head — M2's drop-from-tail direction is the mutant.
    #[test]
    fn truncation_keeps_newest_lines_drop_from_head() {
        let blocks = [view(1, "old1", ""), view(2, "old2", ""), view(3, "new", "")];
        // "$ old1"(6)+1, "$ old2"(6)+1, "$ new"(5)+1: cap 12 → "$ new"(6)
        // fits, "$ old2"(7) no longer does → marker + "$ new" only.
        let assembled = assemble_terminal_value(&blocks, &[], None, None, 12);
        assert_eq!(assembled.text, "[truncated]\n$ new");
    }

    /// Marker lands at the very head; the newest line always survives.
    #[test]
    fn truncation_marker_is_first_and_newest_kept() {
        let lines: Vec<String> = (0..100).map(|i| format!("line{i:04}")).collect();
        let text = keep_newest_lines(lines, 20);
        assert!(text.starts_with("[truncated]"), "{text}");
        assert!(text.ends_with("line0099"), "{text}");
    }

    /// No truncation below the cap → no marker.
    #[test]
    fn no_marker_under_cap() {
        let text = keep_newest_lines(vec!["a".into(), "b".into()], 1 << 20);
        assert_eq!(text, "a\nb");
    }

    /// A single giant line still yields content (char-boundary-safe tail),
    /// never just the marker.
    #[test]
    fn giant_line_keeps_tail() {
        let giant = "日".repeat(1000); // 3 bytes each
        let text = keep_newest_lines(vec![giant.clone()], 30);
        assert!(text.starts_with("[truncated]"));
        let suffix = text.trim_start_matches("[truncated]\n");
        assert!(!suffix.is_empty());
        assert!(suffix.len() <= 30, "{}", suffix.len());
        assert!(giant.ends_with(suffix));
    }

    /// Empty everything → the empty-state fallback (the diagnosed race's
    /// honest empty state).
    #[test]
    fn empty_assembly_yields_fallback_label() {
        let assembled = assemble_terminal_value(&[], &[], None, None, 1 << 20);
        assert_eq!(assembled.text, EMPTY_TERMINAL_VALUE);
    }

    // ── TerminalValueKey identity (§2.3 tests) ───────────────────────

    fn key(
        blocks: &[(u64, usize)],
        live_output_len: usize,
        editor_text: &str,
        show_block_view: bool,
    ) -> TerminalValueKey {
        TerminalValueKey {
            session_id: 1,
            show_block_view,
            blocks: blocks.to_vec(),
            live_output_len,
            editor_hash: stable_id(editor_text),
        }
    }

    /// Same content → same key; per-block output length participates.
    #[test]
    fn key_same_content_same_key_output_len_breaks() {
        let a = key(&[(7, 12)], 0, "ls", true);
        let b = key(&[(7, 12)], 0, "ls", true);
        assert_eq!(a, b);
        assert_ne!(key(&[(7, 13)], 0, "ls", true), a, "output grew");
        assert_ne!(key(&[(7, 12), (8, 1)], 0, "ls", true), a, "new block");
    }

    /// 「内容变而行数不变 → 键变」: in-line typing keeps the line count but
    /// must flip the key (editor content fingerprint, not byte length).
    #[test]
    fn key_inline_typing_breaks_equality_at_same_line_count() {
        let a = key(&[], 0, "cargo build", true);
        let b = key(&[], 0, "cargo Pobuild", true);
        // Same line count (1) and same byte length — content differs.
        assert_ne!(a, b);
    }

    /// 「live 追加 → 键变」: streaming output appends flip the key.
    #[test]
    fn key_live_append_breaks_equality() {
        assert_ne!(key(&[], 10, "", true), key(&[], 11, "", true));
    }

    /// scroll and fold no longer participate: the key has no such fields —
    /// two collections that differ only in unrepresented state are equal,
    /// and the branch identity still participates.
    #[test]
    fn key_ignores_scroll_and_fold_but_not_branch() {
        let a = key(&[(3, 5)], 0, "x", true);
        let b = key(&[(3, 5)], 0, "x", true);
        assert_eq!(a, b, "no scroll/fold inputs exist to break equality");
        assert_ne!(key(&[(3, 5)], 0, "x", false), a, "branch flips");
    }

    /// `collect` mirrors the raw state: (id, byte len) pairs from blocks,
    /// and fold state is invisible (P2-3).
    #[test]
    fn collect_maps_block_fields_and_ignores_fold() {
        let make = |id: u64, output: &str| Block {
            id: BlockId(id),
            command: "cmd".into(),
            cwd: None,
            output: output.into(),
            styled_output: None,
            exit_code: Some(0),
            started_at: std::time::SystemTime::UNIX_EPOCH,
            finished_at: Some(std::time::SystemTime::UNIX_EPOCH),
            collapsed: false,
            screen_origin: false,
        };
        let blocks = vec![make(9, "abc")];
        let k = TerminalValueKey::collect(4, true, &blocks, 7, "editor");
        assert_eq!(k.blocks, vec![(9, 3)]);
        assert_eq!(k.session_id, 4);
        assert_eq!(k.live_output_len, 7);
        assert!(k.show_block_view);
        // Same content, different collapse flag → same key (fold-blind).
        let mut folded = make(9, "abc");
        folded.collapsed = true;
        let k2 = TerminalValueKey::collect(4, true, &[folded], 7, "editor");
        assert_eq!(k, k2, "fold state must not participate (P2-3)");
    }
}
