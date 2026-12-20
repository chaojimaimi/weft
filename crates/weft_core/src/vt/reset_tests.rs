//! v1.20.14 (round-1 R1-4): RIS (`ESC c`) keeps the session's own state.
//!
//! Until this version `reset` was `*self = Self::new(rows, cols)` plus one
//! carried switch, which silently dropped injected palette/background,
//! render tiers, the configured scrollback capacity, the block tracker
//! (history gone, ids restarted from 1), and the editor's input history.
//! These tests pin the split: RIS resets what the program inside the
//! terminal can influence and keeps what Weft owns or the host reported.
//! `ris_resets_vt_state_like_a_fresh_terminal` is the behavior-unchanged
//! guard for the reset half — it is green before AND after the fix.
//! v1.20.25 narrows the "kept" half for one field: the palette TABLE is
//! restored from its theme seed (as a bare OSC 104); the seed itself stays kept.

use super::{Terminal, TuiRenderMode};
use crate::block_id_sequence::BlockIdPool;
use crate::blocks::{Block, ShellPhase};
use crate::grid::{Color, CursorStyle};
use crate::input::{mouse_suppress, InputMode};
use std::sync::Arc;

/// Drive one full OSC 133 command through the terminal and return the
/// finalized block (marker shape from `vt/tests.rs` osc133_lifecycle).
fn run_command(t: &mut Terminal, cmd: &str) -> Block {
    t.process(b"\x1b]133;A\x07");
    t.process(format!("$ {cmd}").as_bytes());
    t.process(b"\x1b]133;B\x07");
    t.process(b"\x1b]133;C\x07");
    t.process(b"done\n");
    t.process(b"\x1b]133;D;0\x07");
    t.block_tracker()
        .blocks()
        .last()
        .expect("block finalized")
        .clone()
}

#[test]
fn ris_keeps_injected_palette_and_background() {
    let mut t = Terminal::new(24, 80);
    let mut palette = *t.palette();
    palette[7] = Color::rgb(0xAB, 0xCD, 0xEF);
    t.set_palette(palette);
    t.set_background_color(Color::rgb(0x11, 0x22, 0x33));
    // Sanity: the injection is observable before RIS (OSC 11 answers from
    // the injected background, not the theme default).
    t.process(b"\x1b]11;?\x07");
    assert!(
        String::from_utf8_lossy(&t.take_response()).contains("rgb:11/22/33"),
        "injected background must be observable before RIS"
    );

    t.process(b"\x1bc");

    assert_eq!(
        t.palette()[7],
        Color::rgb(0xAB, 0xCD, 0xEF),
        "the injected THEME palette survives RIS (it is the seed)"
    );
    t.process(b"\x1b]11;?\x07");
    assert!(
        String::from_utf8_lossy(&t.take_response()).contains("rgb:11/22/33"),
        "injected background survives RIS"
    );
}

// v1.20.17 (audit round 2): the OSC 10 twin of the background — the injected
// theme foreground survives RIS, while negotiated capabilities (contrast:
// DECSET 1004 focus reporting) reset with the wholesale capabilities drop.
#[test]
fn ris_keeps_foreground_color() {
    let mut t = Terminal::new(24, 80);
    t.set_foreground_color(Color::rgb(0xde, 0xad, 0xbe));
    t.process(b"\x1b]10;?\x07");
    assert!(
        String::from_utf8_lossy(&t.take_response()).contains("rgb:de/ad/be"),
        "injected foreground must be observable before RIS"
    );

    t.process(b"\x1bc");

    t.process(b"\x1b]10;?\x07");
    assert!(
        String::from_utf8_lossy(&t.take_response()).contains("rgb:de/ad/be"),
        "injected foreground survives RIS"
    );
    // Contrast leg: a negotiated capability does NOT survive.
    t.process(b"\x1b[?1004h");
    assert!(t.focus_reporting());
    t.process(b"\x1bc");
    assert!(!t.focus_reporting(), "focus reporting resets with RIS");
}

// v1.20.24 (audit P2-11): the OSC 104/110/111 reset targets (theme seeds)
// are "kept" state — seeds survive; the palette table is restored FROM its
// seed. Observed through the resets after RIS.
#[test]
fn ris_keeps_color_seeds() {
    let mut t = Terminal::new(24, 80);
    let mut palette = *t.palette();
    palette[1] = Color::rgb(0xAA, 0x11, 0x00);
    t.set_palette(palette);
    let fg = Color::rgb(0x0F, 0xF0, 0x0F);
    let bg = Color::rgb(0xB0, 0x0B, 0x00);
    t.set_foreground_color(fg);
    t.set_background_color(bg);

    t.process(b"\x1bc"); // RIS — seeds survive; the palette table is restored FROM its seed

    // Palette seed: diverge slot 1 with an OSC 4 write, then OSC 104 must
    // restore the injected theme, not the constructor palette.
    t.process(b"\x1b]4;1;rgb:ff/ff/00\x07");
    t.process(b"\x1b]104;1\x07");
    assert_eq!(
        t.palette()[1],
        Color::rgb(0xAA, 0x11, 0x00),
        "palette seed survives RIS"
    );

    // fg/bg seeds: the public API never forks value from seed, so diverge by
    // direct field writes, then OSC 110/111 must restore the injected theme.
    t.foreground_color = Color::rgb(1, 1, 1);
    t.process(b"\x1b]110\x07");
    assert_eq!(t.foreground_color, fg, "foreground seed survives RIS");
    t.background_color = Color::rgb(2, 2, 2);
    t.process(b"\x1b]111\x07");
    assert_eq!(t.background_color, bg, "background seed survives RIS");
}

// v1.20.25 (audit ledger: "RIS vs OSC 4 palette semantics"). The palette
// table is the only color state a program can change (Weft answers OSC 10/11
// queries but implements no set), so RIS restores it to the theme seed — the
// disposition of a bare OSC 104, which Ghostty's `fullReset` / `softReset`
// also describe as xterm's rule.
#[test]
fn ris_restores_osc4_overrides_to_the_theme_seed() {
    let mut t = Terminal::new(24, 80);
    let mut theme = *t.palette();
    theme[1] = Color::rgb(0xAA, 0x11, 0x00);
    theme[200] = Color::rgb(0x12, 0x34, 0x56);
    t.set_palette(theme);
    t.process(b"\x1b]4;1;rgb:ff/00/ff\x07");
    t.process(b"\x1b]4;200;rgb:00/ff/ff\x07");
    assert_eq!(
        t.palette()[1],
        Color::rgb(0xFF, 0x00, 0xFF),
        "fixture: override live"
    );
    assert_eq!(
        t.palette()[200],
        Color::rgb(0x00, 0xFF, 0xFF),
        "fixture: override live"
    );

    t.process(b"\x1bc");

    assert_eq!(
        *t.palette(),
        theme,
        "RIS restores the whole table to the theme"
    );
    // The v1.20.24 OSC 4 query then answers the theme color again.
    t.process(b"\x1b]4;1;?\x07");
    assert!(
        String::from_utf8_lossy(&t.take_response()).contains("rgb:aa/11/00"),
        "an OSC 4 query after RIS reads the restored theme slot"
    );
}

/// Two terminals, same theme, same OSC 4 edits: one takes a RIS, the other a
/// bare OSC 104. Same table and same revision afterwards.
#[test]
fn ris_palette_effect_equals_a_bare_osc104() {
    fn armed() -> Terminal {
        let mut t = Terminal::new(24, 80);
        let mut theme = *t.palette();
        theme[1] = Color::rgb(0xAA, 0x11, 0x00);
        theme[9] = Color::rgb(0x00, 0x11, 0xAA);
        t.set_palette(theme);
        t.process(b"\x1b]4;1;rgb:ff/00/ff\x07");
        t.process(b"\x1b]4;9;rgb:00/ff/ff\x07");
        t
    }
    let mut via_ris = armed();
    let mut via_osc = armed();
    assert_ne!(
        *via_ris.palette(),
        via_ris.palette_seed,
        "fixture: overrides live"
    );
    assert_eq!(
        via_ris.palette_revision(),
        via_osc.palette_revision(),
        "fixture: same start"
    );

    via_ris.process(b"\x1bc");
    via_osc.process(b"\x1b]104\x07");

    assert_eq!(via_ris.palette(), via_osc.palette(), "same table");
    assert_eq!(
        *via_ris.palette(),
        via_ris.palette_seed,
        "both equal the theme seed"
    );
    assert_eq!(
        via_ris.palette_revision(),
        via_osc.palette_revision(),
        "same revision"
    );
}

#[test]
fn ris_bumps_the_palette_revision_once_per_reset() {
    let mut t = Terminal::new(24, 80);
    t.process(b"\x1b]4;1;rgb:ff/00/ff\x07");
    assert_eq!(t.palette_revision(), 1, "fixture: one OSC 4 write");

    t.process(b"\x1bc");
    assert_eq!(t.palette_revision(), 2, "the restore is one palette write");

    t.process(b"\x1bc");
    assert_eq!(
        t.palette_revision(),
        3,
        "unconditional, like a bare OSC 104: the table already equalled its seed"
    );
}

#[test]
fn ris_restores_to_the_current_theme_seed() {
    let mut t = Terminal::new(24, 80);
    let mut theme_a = *t.palette();
    theme_a[1] = Color::rgb(0xAA, 0x11, 0x00);
    t.set_palette(theme_a);
    t.process(b"\x1b]4;1;rgb:ff/00/ff\x07");

    // A theme switch moves the seed (and drops the override, v1.20.24).
    let mut theme_b = theme_a;
    theme_b[1] = Color::rgb(0x00, 0x22, 0x44);
    t.set_palette(theme_b);
    t.process(b"\x1b]4;1;rgb:ff/ff/00\x07");

    t.process(b"\x1bc");

    assert_eq!(
        *t.palette(),
        theme_b,
        "RIS restores to the CURRENT theme, not a stale one"
    );
}

#[test]
fn ris_keeps_injected_render_tiers() {
    let mut t = Terminal::new(24, 80);
    // `Terminal::new` defaults to Classic, so surviving as Noninteractive
    // proves the injection (not the default) came back.
    t.set_tui_render_mode(TuiRenderMode::Noninteractive);
    t.set_live_block_grid_render(true);

    t.process(b"\x1bc");

    assert_eq!(t.tui_render_mode(), TuiRenderMode::Noninteractive);
    assert!(t.is_live_block_grid_render());
}

#[test]
fn ris_keeps_mouse_suppress_flag() {
    let mut t = Terminal::new(24, 80);
    let flag = mouse_suppress::new_flag();
    t.set_mouse_suppress_flag(flag.clone());
    mouse_suppress::set_suppressed(&flag);

    t.process(b"\x1bc");
    // The parser is the authoritative undo end for suppression; with the
    // flag kept, this mouse-enable byte must clear it.
    t.process(b"\x1b[?1000h");

    assert!(
        !mouse_suppress::is_suppressed(&flag),
        "the pane's suppression flag must stay wired across RIS"
    );
}

#[test]
fn ris_keeps_scrollback_capacity() {
    let mut t = Terminal::with_scrollback(24, 80, 777);

    t.process(b"\x1bc");
    for _ in 0..1000 {
        t.process(b"line\n");
    }

    assert_eq!(
        t.grid().scrollback.max_lines(),
        777,
        "capacity survives RIS"
    );
    assert_eq!(
        t.grid().scrollback.len(),
        777,
        "printed lines are retained under the kept capacity"
    );
}

// v1.20.14 (revision 3): on the alternate screen the two grids are swapped
// (`swap_alt`), so the primary grid — the one carrying the configured
// scrollback — sits in `alt_grid`. Reading capacity off `self.grid` found
// the alt grid (capacity 0) and the pane lost every line scrolled out
// afterwards. Both alt-entry flavors pin the fix.
#[test]
fn ris_on_alt_screen_keeps_scrollback_capacity() {
    let mut t = Terminal::with_scrollback(24, 80, 777);
    t.process(b"\x1b[?1049h");

    t.process(b"\x1bc");

    assert!(
        !t.is_alt_screen_active(),
        "RIS lands back on the primary screen"
    );
    assert_eq!(
        t.grid().scrollback.position(),
        24,
        "position continues past the replaced primary grid (0 + 24 rows)"
    );
    assert_eq!(
        t.grid().scrollback.max_lines(),
        777,
        "capacity read from the PRIMARY grid survives an alt-screen RIS"
    );
    for _ in 0..50 {
        t.process(b"line\n");
    }
    assert_eq!(
        t.grid().scrollback.len(),
        27,
        "50 lines on a 24-row screen keep 27 rows (same as the primary-screen probe)"
    );
}

#[test]
fn ris_on_dec47_keeps_scrollback_capacity() {
    let mut t = Terminal::with_scrollback(24, 80, 777);
    // DEC 47 swaps without clearing — a separate entry flavor with the same
    // grid swap underneath.
    t.process(b"\x1b[?47h");

    t.process(b"\x1bc");

    assert!(!t.is_alt_screen_active());
    assert_eq!(t.grid().scrollback.position(), 24);
    assert_eq!(
        t.grid().scrollback.max_lines(),
        777,
        "capacity read from the PRIMARY grid survives a 47-screen RIS"
    );
    for _ in 0..50 {
        t.process(b"line\n");
    }
    assert_eq!(t.grid().scrollback.len(), 27);
}

#[test]
fn ris_positions_never_repeat_across_resets() {
    let mut t = Terminal::new(24, 80);
    let rows = t.grid().num_rows as u64;

    t.process(b"\x1bc");
    assert_eq!(t.grid().scrollback.position(), 24);
    // The replaced grid could name positions up to `0 + rows - 1`; the fresh
    // grid must start strictly past that, or an anchor sampled before the
    // reset could alias one sampled after it.
    assert!(t.grid().scrollback.position() > rows - 1);

    t.process(b"\x1bc");
    assert_eq!(t.grid().scrollback.position(), 48);
    assert!(t.grid().scrollback.position() > 24 + rows - 1);

    t.process(b"\x1bc");
    assert_eq!(t.grid().scrollback.position(), 72);
    assert!(t.grid().scrollback.position() > 48 + rows - 1);
}

#[test]
fn ris_keeps_block_history_and_shared_id_allocator() {
    let mut t = Terminal::new(24, 80);
    t.block_tracker_mut()
        .use_shared_id_allocator(Arc::new(BlockIdPool::new(1, 4097)));
    let first = run_command(&mut t, "one");
    let second = run_command(&mut t, "two");

    t.process(b"\x1bc");

    let third = run_command(&mut t, "three");
    let blocks = t.block_tracker().blocks();
    assert_eq!(blocks.len(), 3, "block history survives RIS");
    assert_eq!(first.id.0, 1);
    assert_eq!(second.id.0, 2);
    // The shared allocator's cursor must not restart: a fresh sequence would
    // hand out 1 again and overwrite a persisted row with that id.
    assert_eq!(
        third.id.0, 3,
        "shared id allocator keeps counting across RIS"
    );
}

#[test]
fn ris_keeps_local_block_ids_monotonic() {
    let mut t = Terminal::new(24, 80);
    let first = run_command(&mut t, "one");
    let second = run_command(&mut t, "two");

    t.process(b"\x1bc");

    let third = run_command(&mut t, "three");
    assert!(
        first.id.0 < second.id.0 && second.id.0 < third.id.0,
        "local block ids stay strictly increasing across RIS"
    );
    assert_eq!(third.id.0, second.id.0 + 1);
}

#[test]
fn ris_keeps_retained_limit_and_output_cap() {
    let mut t = Terminal::new(24, 80);
    t.block_tracker_mut().set_retained_limit(2);
    t.block_tracker_mut().set_output_cap(2 * 1024 * 1024);
    t.process(b"\x1bc");
    for i in 0..4 {
        run_command(&mut t, &format!("small {i}"));
    }
    // One command whose output exceeds the old hardcoded 1 MiB cap.
    t.process(b"\x1b]133;A\x07");
    t.process(b"$ big");
    t.process(b"\x1b]133;B\x07");
    t.process(b"\x1b]133;C\x07");
    t.process(&vec![b'x'; 1_572_864]);
    t.process(b"\x1b]133;D;0\x07");

    let blocks = t.block_tracker().blocks();
    assert_eq!(blocks.len(), 2, "retained limit survives RIS");
    let last = blocks.last().expect("big block retained");
    assert_eq!(last.command, "$ big");
    assert!(
        last.output.len() > 1024 * 1024,
        "output cap survives RIS: 1.5 MiB of output must not be cut to 1 MiB"
    );
}

#[test]
fn ris_keeps_editor_history() {
    let mut t = Terminal::new(24, 80);
    t.editor_mut()
        .load_history(vec!["first".to_string(), "second".to_string()]);

    t.process(b"\x1bc");

    let history = t.editor().history();
    // load_history takes oldest→newest and stores newest-first.
    assert_eq!(history.len(), 2, "input history survives RIS");
    assert_eq!(history[0], "second");
    assert_eq!(history[1], "first");
}

#[test]
fn ris_keeps_alt_flip_count_monotonic() {
    let mut t = Terminal::new(24, 80);
    t.process(b"\x1b[?1049h\x1b[?1049l\x1b[?1049h\x1b[?1049l");
    assert_eq!(t.alt_flip_count(), 4);

    t.process(b"\x1bc");

    t.process(b"\x1b[?1049h\x1b[?1049l");
    // parse_worker diffs this counter across batches; a reset to 0 would
    // make `after.saturating_sub(before)` report a bogus negative window.
    assert_eq!(
        t.alt_flip_count(),
        6,
        "alt-flip counter stays monotonic across RIS"
    );
}

#[test]
fn ris_keeps_cwd_and_git_branch() {
    let mut t = Terminal::new(24, 80);
    t.process(b"\x1b]7;file:///Users/me/proj\x07");
    t.process(b"\x1b]9;git=main\x07");
    assert_eq!(t.cwd(), Some("/Users/me/proj"));
    assert_eq!(t.git_branch(), Some("main"));

    t.process(b"\x1bc");

    // No `133;A` here: a prompt start clears git_branch by design, so the
    // surviving value must come from the kept field, not a re-report.
    assert_eq!(
        t.cwd(),
        Some("/Users/me/proj"),
        "host-reported cwd survives RIS"
    );
    assert_eq!(
        t.git_branch(),
        Some("main"),
        "host-reported branch survives RIS"
    );
}

#[test]
fn ris_plain_command_keeps_capturing_after_reset() {
    let mut t = Terminal::new(24, 80);
    // Preamble rows push the command anchor off position 0 — a zero anchor
    // could alias the fresh grid's start and hide a broken re-anchor.
    t.process(b"preamble line\npreamble line\npreamble line\n");
    t.process(b"\x1b]133;A\x07");
    t.process(b"$ slow");
    t.process(b"\x1b]133;B\x07");
    t.process(b"\x1b]133;C\x07");
    t.process(b"before\n");
    // v1.20.14 (revision 3): the fresh grid continues the replaced grid's
    // position domain — it starts exactly past what the old grid could name.
    let resume_at = t.grid().scrollback.position() + t.grid().num_rows as u64;

    assert_eq!(
        t.block_tracker().region_begin_position(),
        Some(3),
        "sanity: the command anchor sits on the preamble rows"
    );

    t.process(b"\x1bc"); // RIS while the command is still running

    // The in-flight region re-anchors into the continued position domain so
    // the live block keeps its begin anchor after the grid it referred to
    // died — and the anchor CHANGES, so a position-keyed cache must rebuild.
    assert_eq!(
        t.block_tracker().region_begin_position(),
        Some(resume_at),
        "in-flight anchor continues into the fresh grid's position domain (past the replaced grid)"
    );

    t.process(b"after\n");
    t.process(b"\x1b]133;D;0\x07");

    let blocks = t.block_tracker().blocks();
    assert_eq!(
        blocks.len(),
        1,
        "the RIS'd command still closes as one block"
    );
    assert_eq!(
        blocks[0].exit_code,
        Some(0),
        "real exit code recorded, not unknown"
    );
    assert!(blocks[0].output.contains("before"), "pre-RIS output kept");
    assert!(
        blocks[0].output.contains("after"),
        "capture continues after RIS"
    );
}

#[test]
fn ris_screen_session_is_finalized_with_unknown_exit() {
    let mut t = Terminal::new(24, 80);
    t.process(b"\x1b]133;A\x07");
    t.process(b"$ tui");
    t.process(b"\x1b]133;B\x07");
    let position = t.grid().scrollback.position() + t.grid().cursor.row as u64;
    t.block_tracker_mut().begin_screen_owned_output(position);
    t.process(b"screen full of tui content\r\n");

    t.process(b"\x1bc"); // RIS wipes the only content source (the grid doc)

    let blocks = t.block_tracker().blocks();
    assert_eq!(blocks.len(), 1, "screen session finalized at RIS");
    assert_eq!(
        blocks[0].exit_code, None,
        "unknown exit, like an interrupted command"
    );
    assert!(blocks[0].screen_origin);
    assert_eq!(t.block_tracker().phase(), ShellPhase::AtPrompt);
    assert!(t.block_tracker().in_flight().is_none());

    // The late closing marker must not synthesize a second block.
    t.process(b"\x1b]133;D;0\x07");
    assert_eq!(t.block_tracker().blocks().len(), 1);
}

#[test]
fn ris_clears_primed_region_anchor_at_prompt() {
    let mut t = Terminal::new(24, 80);
    t.process(b"\x1b]133;A\x07");
    t.editor_mut().buffer.set_text("draft");
    t.submit_command(); // primes command_begin_position + command_from_editor

    t.process(b"\x1bc");

    assert_eq!(
        t.block_tracker().region_begin_position(),
        None,
        "a submit-primed anchor refers to the wiped grid — drop it"
    );
    assert!(!t.command_from_editor_pending());
    // The session stays an integrated prompt: editor input routing must not
    // fall back to passthrough just because RIS happened.
    assert_eq!(t.effective_input_mode(), InputMode::Editor);
}

#[test]
fn ris_resets_vt_state_like_a_fresh_terminal() {
    let mut t = Terminal::new(24, 80);
    t.process(b"\x1b[?7l"); // DECAWM off (stateless in this build; harmless)
    t.process(b"\x1b[2;10r"); // scroll region
    t.process(b"\x1b[?6h"); // DECOM: origin addresses the region top
    t.process(b"\x1b[?1000h"); // mouse reporting
    t.process(b"\x1b[?2004h"); // bracketed paste
    t.process(b"\x1b[?25l"); // hide cursor
    t.process(b"\x1b[6 q"); // DECSCUSR 6: steady bar — move style off the default

    // Written on the MAIN screen BEFORE the alt swap: after `?1049h` that
    // buffer rides the `alt_grid` slot, so the 47-probe below can reach it.
    t.process(b"\x1b]8;;https://weft.dev/x\x1b\\linked\x1b]8;;\x1b\\");
    t.process(b"\x1b[3;3H\x1b7"); // DECSC on the MAIN screen: saves (2,2)
    t.process(b"\x1b[?1049h"); // alt screen (cleared on entry)
    t.process(b"\x1b[6n"); // DSR — queues a response
    t.process(b"\x1b]52;c;Zm9v\x07"); // queues a UI event

    // Sanity: everything probed below was really armed before RIS.
    assert!(t.origin_mode, "DECOM was armed");
    assert_eq!(t.cursor_style, CursorStyle::Bar, "DECSCUSR was armed");

    t.process(b"\x1bc");

    assert_eq!(t.mouse_protocol(), crate::input::MouseProtocol::Off);
    assert!(!t.bracketed_paste);
    assert!(t.cursor_visible);
    assert_eq!(
        t.cursor_style,
        CursorStyle::Block,
        "style back to the default"
    );
    assert!(!t.is_alt_screen_active());
    // DEC 47 enters without clearing, so it can observe a stale alt buffer:
    // `linked` was written on the MAIN screen before the `?1049h` swap, so
    // it rides the `alt_grid` slot until the reset drops it.
    t.process(b"\x1b[?47h");
    assert_eq!(
        t.grid().cell(0, 0).character,
        ' ',
        "alt buffer wiped by RIS"
    );
    t.process(b"\x1b[?47l");
    assert!(
        t.take_response().is_empty(),
        "queued VT replies die with RIS"
    );
    assert!(
        t.take_ui_events().is_empty(),
        "queued UI events die with RIS"
    );
    assert_eq!(t.grid().cell(0, 0).character, ' ', "grid content wiped");

    // DECOM off, judged against a non-trivial region: RIS also resets the
    // region to full-screen, so CSI 1;1H lands on row 0 whether DECOM is on
    // or off until we rebuild a region first. With origin mode still on it
    // would land on the region top (row 4) instead.
    t.process(b"\x1b[5;20r");
    t.process(b"\x1b[1;1H");
    assert_eq!(t.grid().cursor.row, 0, "DECOM off after RIS");
    t.process(b"\x1b[r"); // full-screen region again for the probes below

    // DECRC after RIS must not resurrect the pre-reset saved cursor (2,2)
    // armed on the main screen before the alt swap.
    t.process(b"\x1b8");
    assert_eq!(t.grid().cursor.row, 0, "saved cursor wiped by RIS");
    assert_eq!(t.grid().cursor.col, 0);
    // The DEC 1049 stash itself is only ever consumed by swap_alt's exit arm
    // — a path RIS never runs — so no byte sequence can reach it after a
    // reset. Read the private slot directly to pin the disposition.
    assert!(
        t.saved_cursor.is_none(),
        "the stashed primary cursor must not survive RIS"
    );
}
