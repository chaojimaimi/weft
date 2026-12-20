//! RIS (`ESC c`) — a full VT reset that keeps the session's own state.
//!
//! v1.20.14 (audit round-1 ④). Until this version `reset` was
//! `*self = Self::new(rows, cols)` plus one carried switch, which silently
//! dropped every other piece of state Weft injects after construction
//! (palette, background, render tiers, limits, the configured scrollback
//! capacity), replaced the block tracker (history gone, block ids restarted
//! from 1 and overwrote persisted rows), and wiped the input history.
//!
//! The rule: RIS resets what the program inside the terminal can influence
//! and keeps what Weft owns or the host reported. The destructure in
//! [`Terminal::reset`] names EVERY field and never uses `..` on purpose —
//! adding a field to `Terminal` fails to compile there (E0027) until its
//! RIS disposition is chosen explicitly.
//!
//! v1.20.25: the palette table sits on both sides of that line — Weft owns
//! the table (the theme is its seed), the program can override slots (OSC 4).
//! RIS restores the table from the seed, exactly as a bare OSC 104 does
//! (Ghostty `fullReset`; xterm per Ghostty's `softReset` notes). The default
//! foreground/background stay: Weft answers OSC 10/11 queries but implements
//! no set, so they are purely theme state.
//!
//! On the alternate screen the grids are swapped (`swap_alt`), so the
//! replacement terminal's dimensions and scrollback capacity are read from
//! the PRIMARY grid (`alt_grid` while alt is active), not `self.grid`. The
//! fresh grid also CONTINUES the replaced grid's position domain via
//! `FlatStorage::resume_at`: anchors sampled after the reset then live
//! strictly beyond every anchor sampled before it, so a region cache keyed
//! on the begin position can never serve rows from the replaced grid.

use super::Terminal;

impl Terminal {
    /// Full terminal reset (RIS / `ESC c`).
    ///
    /// **Reset** (by swapping in a fresh terminal): grids, parser,
    /// attributes, modes, cursor, saved cursor, hyperlink registry, kitty
    /// negotiation stacks, queued VT replies and UI events, synchronized
    /// output, OSC/DCS collectors, the pre-exec staging window, and OSC 4
    /// palette overrides (the table returns to the theme seed).
    ///
    /// **Kept**: injected background and foreground (and the palette SEED —
    /// the table itself is restored from it), render tiers and feature
    /// switches, the configured scrollback capacity, the block tracker
    /// (history and id allocator), the editor with its input history, the
    /// host-reported cwd and git branch, and the monotonic alt-flip counter.
    pub fn reset(&mut self) {
        // On the alternate screen the two grids are swapped (`swap_alt`): the
        // primary grid — the one with the scrollback — sits in `alt_grid`.
        let primary = if self.is_alt_screen_active() {
            &self.alt_grid
        } else {
            &self.grid
        };
        let rows = primary.num_rows;
        let cols = primary.num_cols;
        // `Self::new` hardcodes 10 000 lines; the configured capacity is
        // whatever the live grid was built (or later resized) with.
        let scrollback_lines = primary.scrollback.max_lines();
        // The old grid can name positions up to `position + rows - 1`. The
        // fresh grid continues just past that, so nothing sampled after the
        // reset can alias a position sampled before it.
        let resume_at = primary.scrollback.position() + rows as u64;
        let old = std::mem::replace(self, Self::with_scrollback(rows, cols, scrollback_lines));
        self.grid.scrollback.resume_at(resume_at);
        let Self {
            // ── kept: session-owned state ──
            // v1.20.24 (audit P2-11) / v1.20.25: the theme seed travels on. RIS
            // rebuilds the live table FROM it (`reset_palette_to_seed`
            // below), so OSC 104 after a reset still targets the surviving
            // theme.
            palette_seed,
            // v1.20.15 B1: the table's edit history, kept across RIS.
            // v1.20.25: the restore below adds one bump to it, exactly like
            // a bare OSC 104.
            palette_revision,
            background_color,
            background_seed,
            // v1.20.17 (audit round 2): the OSC 10 twin of `background_color`
            // — RIS must not strip the theme because an app sent `ESC c`.
            // v1.20.25: still kept — Weft implements no OSC 10/11 set, so the
            // default fg/bg are purely theme state.
            foreground_color,
            foreground_seed,
            block_tracker: mut tracker,
            editor,
            cwd,
            git_branch,
            // Kept: RIS implicitly leaves the alt screen, and that implicit
            // leave is not counted as a flip. The app only diffs this counter
            // (to open a window), so one missing flip just means one window
            // fewer — harmless.
            alt_flip_count,
            osc_guard_enabled,
            // Kept (not with `kitty: _` above): the negotiated stacks reset
            // with RIS, but this master switch carries the user's
            // `[compat] kitty_keyboard = false` rollback — an app-sent
            // `ESC c` must not override it (rust-reviewer v1.11.4 Major-1).
            // Do NOT "unify" its disposition with `kitty`'s.
            kitty_protocol_enabled,
            tui_render_mode,
            live_block_grid_render,
            mouse_suppress,
            // ── reset: dropped with the old terminal ──
            // v1.20.25: OSC 4 overrides are program state, not theme state. The
            // table is rebuilt from `palette_seed` below, as a bare OSC 104
            // would (Ghostty `fullReset`; xterm per Ghostty's `softReset` notes).
            palette: _,
            grid: _,
            alt_grid: _,
            parser: _,
            attrs: _,
            title: _,
            shell_markers: _,
            command_from_editor: _,
            command_submitted_at: _,
            preexec_staging: _,
            bracketed_paste: _,
            origin_mode: _,
            cursor_visible: _,
            cursor_style: _,
            synchronized_output_started: _,
            synchronized_frame_cleared_rows: _,
            saved_cursor: _,
            pending_output: _,
            ui_events: _,
            active_hyperlink_id: _,
            hyperlinks: _,
            parser_in_ground_state: _,
            suppress_joined_scalar: _,
            capabilities: _,
            dcs_query: _,
            osc_watch: _,
            osc_watch_prev_esc: _,
            kitty: _,
            #[cfg(test)]
                print_fast_lanes_for_test: _,
            utf8_collect_rem: _,
            utf8_collect_min: _,
            utf8_collect_max: _,
        } = old;
        // `self` is a fresh terminal: cursor homed to row 0, and the position
        // domain continued from the replaced grid (so this equals `resume_at`).
        let cursor_position = self.grid.scrollback.position() + self.grid.cursor.row as u64;
        tracker.on_terminal_reset(cursor_position);
        self.palette_seed = palette_seed;
        self.palette_revision = palette_revision;
        // v1.20.25: AFTER the two assignments above — the restore reads the
        // kept seed and bumps the kept revision.
        self.reset_palette_to_seed();
        self.background_color = background_color;
        self.background_seed = background_seed;
        self.foreground_color = foreground_color;
        self.foreground_seed = foreground_seed;
        self.block_tracker = tracker;
        self.editor = editor;
        self.cwd = cwd;
        self.git_branch = git_branch;
        self.alt_flip_count = alt_flip_count;
        self.osc_guard_enabled = osc_guard_enabled;
        self.kitty_protocol_enabled = kitty_protocol_enabled;
        self.tui_render_mode = tui_render_mode;
        self.live_block_grid_render = live_block_grid_render;
        self.mouse_suppress = mouse_suppress;
    }
}
