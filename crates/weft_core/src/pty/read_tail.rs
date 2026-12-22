//! v1.20.26: "erase still waiting for its redraw" tail predicate for the
//! T5' hold gate (`read_loop::carry_over_holds`).
//!
//! A primary-screen in-place repaint (spinner, progress bar, timer) writes
//! each frame as separate `write(2)` calls — erase first, redraw ~0.1 ms
//! later. The openclaw updater's `@clack/prompts` timer spinner is the
//! reference shape: `\x1b[1G` (cursor.to(0)), `\x1b[J` (erase.down()), then
//! the frame; measured on a bare PTY, 98.6% of ticks straddle a kernel read.
//!
//! Before v1.20.26 the reader flushed that erase-only read immediately (an
//! idle stream's first batch is never held) and the parse worker woke the
//! UI, while the redraw read sat in the 4 ms carry-over hold: the
//! "erased, not yet redrawn" state reached the painter on ~93% of ticks and
//! the status line blinked at the tick rate. The predicate tells the hold
//! gate when a batch ends in an erase no redraw has followed yet, so the
//! pair is parsed atomically.

/// CSI final bytes that erase, insert or delete cells: ICH `@`, ED `J`,
/// EL `K`, IL `L`, DL `M`, DCH `P`, ECH `X`.
const ERASE_FINALS: &[u8] = b"@JKLMPX";

/// How far back from the batch tail the backward walk may look. Bounds the
/// cost on a batch of nothing but sequences (a multi-line erase burst of
/// `\x1b[1A\x1b[2K` pairs covers ~500 lines); past it the predicate answers
/// `false`, i.e. the pre-v1.20.26 behavior.
const TAIL_SCAN_LIMIT: usize = 4096;

/// Does `data` end in an erase that no redraw has followed yet?
///
/// Walks backwards over the tail: C0 controls and DEL are transparent,
/// complete non-erasing CSIs are stepped over, printable text (including
/// UTF-8 bytes ≥ 0x80) ends the walk with `false`. `true` when the walk
/// reaches a CSI with an [`ERASE_FINALS`] final byte and no text after it,
/// or the tail sequence is cut incomplete (a lone ESC, `\x1b[`, or a CSI
/// with parameters but no final byte — its continuation is certain).
///
/// Intentional false negatives: the predicate only recognizes CSI erases
/// and cut CSI tails, so these shapes answer `false` — no hold, the
/// pre-v1.20.26 behavior — even after an erase: a non-CSI two-byte escape
/// following the erase (e.g. `\x1b[J\x1b(B`), a bare `\x1b]` / `\x1bP`
/// introducer at the tail, or ESC + intermediate byte.
pub(crate) fn tail_erase_without_redraw(data: &[u8]) -> bool {
    let limit = data.len().saturating_sub(TAIL_SCAN_LIMIT);
    let mut i = data.len();
    while i > limit {
        let byte = data[i - 1];
        match byte {
            // `\x1b[` at the tail: the CSI introducer without any body.
            b'[' if i >= 2 && data[i - 2] == 0x1B => return true,
            // An ESC that is not the introducer of an already consumed CSI:
            // the tail sequence is cut right after its introducer.
            0x1B => return true,
            // Other C0 controls and DEL never carry text.
            0x00..=0x1A | 0x1C..=0x1F | 0x7F => i -= 1,
            _ => {
                // A CSI final byte, a parameter byte of an unfinished CSI,
                // or text. `data[j..i)` is the parameter run plus `byte`.
                let mut j = i - 1;
                while j > limit && matches!(data[j - 1], 0x20..=0x3F) {
                    j -= 1;
                }
                // Only `\x1b[` introduces a CSI; anything else is text.
                if j < 2 || j - 2 < limit || data[j - 1] != b'[' || data[j - 2] != 0x1B {
                    return false;
                }
                if matches!(byte, 0x20..=0x3F) {
                    return true; // parameters or intermediate bytes, no final byte yet
                }
                if ERASE_FINALS.contains(&byte) {
                    return true;
                }
                i = j - 2; // step over the whole CSI, keep walking
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::tail_erase_without_redraw as pending;

    #[test]
    fn erase_finals_at_the_tail_are_pending() {
        // The openclaw tick, byte for byte: CHA to col 0, then ED to end.
        assert!(pending(b"\x1b[1G\x1b[J"));
        assert!(pending(b"\x1b[J"));
        assert!(pending(b"\x1b[2K"));
        assert!(pending(b"\x1b[K"));
        assert!(pending(b"\x1b[0X"));
        assert!(pending(b"\x1b[1P"));
        assert!(pending(b"\x1b[2L"));
        assert!(pending(b"\x1b[2M"));
        assert!(pending(b"\x1b[5@"));
        // clear's full ED arm: CUP home + ED 2 + ED 3.
        assert!(pending(b"\x1b[H\x1b[2J\x1b[3J"));
        // A multi-line erase burst (nothing but sequences, last is an erase).
        assert!(pending(b"\x1b[2K\x1b[1A\x1b[2K\x1b[1A"));
        // Erase followed only by mode/state tails (no text): still pending.
        assert!(pending(b"\x1b[J\x1b[?25l"));
        // Erase followed only by C0 controls: still pending.
        assert!(pending(b"\x1b[J\r\n"));
        // A spinner frame that ends ON the erase of the next tick.
        assert!(pending(b"frame [3s]\r\x1b[2K"));
    }

    #[test]
    fn text_after_the_erase_completes_the_frame() {
        // A real redraw frame after the erase — the erased line was repainted.
        assert!(!pending(b"\x1b[Jframe 12 [15s]"));
        assert!(!pending(b"\x1b[2Kframe"));
        // Plain text, no erase anywhere.
        assert!(!pending(b"hello "));
        assert!(!pending(b"line 42"));
        // UTF-8 text (bytes >= 0x80) counts as text.
        assert!(!pending("中文".as_bytes()));
        // ZLE/readline echo: erase, prompt text, then a cursor move — the
        // text after the erase completes the frame.
        assert!(!pending(b"\r\x1b[Kprompt text\x1b[3D"));
        // Backspace-space-backspace (the raw erase keystroke echo).
        assert!(!pending(b"\x08 \x08"));
        assert!(!pending(b""));
    }

    #[test]
    fn cursor_only_and_state_tails_are_not_pending() {
        // Cursor movement / SGR / mode reports: no cells touched.
        assert!(!pending(b"\x1b[1G"));
        assert!(!pending(b"\x1b[H"));
        assert!(!pending(b"\x1b[5A"));
        assert!(!pending(b"\x1b[0m"));
        assert!(!pending(b"frame\x1b[39m"));
        assert!(!pending(b"\x1b[?25l"));
        assert!(!pending(b"\x1b[?25h"));
        assert!(!pending(b"\x1b[6n"));
        // OSC title set and OSC 8 hyperlink — terminated by text-free but
        // non-CSI tails, and the walk must not misread them.
        assert!(!pending(b"\x1b]0;title\x07"));
        assert!(!pending(b"\x1b]8;;id\x1b\\"));
        // 2-byte ESC sequences: DECSC save and RIS reset — the reset erases,
        // but it is not a CSI erase and stays out of the predicate.
        assert!(!pending(b"\x1b7"));
        assert!(!pending(b"\x1bc"));
        // Alt-screen switch.
        assert!(!pending(b"\x1b[?1049h"));
    }

    #[test]
    fn incomplete_sequences_at_the_tail_are_pending() {
        // A cut tail sequence: its continuation is certain, so hold.
        assert!(pending(b"\x1b"));
        assert!(pending(b"\x1b["));
        assert!(pending(b"\x1b[1G\x1b["));
        assert!(pending(b"\x1b[1"));
        assert!(pending(b"\x1b[?2"));
        assert!(pending(b"frame\x1b"));
        // A literal `[` in text is NOT a CSI introducer.
        assert!(!pending(b"a["));
    }

    #[test]
    fn scan_limit_bounds_the_backward_walk() {
        // 3 + 100*4 = 403 bytes, inside the limit: the walk reaches the ED.
        let mut bounded = b"\x1b[J".to_vec();
        bounded.extend(std::iter::repeat_n(b"\x1b[1A", 100).flatten());
        assert!(pending(&bounded));

        // Past the limit the walk gives up and answers false (pre-v1.20.26
        // behavior), bounding the cost of a sequence-only burst.
        let mut beyond = b"\x1b[J".to_vec();
        beyond.extend(std::iter::repeat_n(b"\x1b[1A", super::TAIL_SCAN_LIMIT / 4 + 1).flatten());
        assert!(!pending(&beyond));
    }
}
