//! Unit tests for `paint/grid.rs` (B3-2 background-pane incremental row
//! cache + the pre-existing helper probes). Extracted from `grid.rs` to keep
//! the production file under the 800-line architecture gate — same pattern as
//! `paint/grid_instances/{contrast,style,startup_replay}_tests.rs`.

use super::{
    alt_screen_cursor_color, grid_content_origin_x, grid_pane_clip_rect, grid_scissor_bottom,
    primary_screen_mask_changed, primary_screen_row_hidden, GridViewPolicy,
};
use crate::layout::LayoutCtx;
use crate::paint::prompt::PromptDrawParams;
use weft_core::grid::CursorStyle;

#[test]
fn primary_screen_mask_hides_unowned_rows_without_mutating_the_grid() {
    let owned = [false, true, false, true];
    assert!(primary_screen_row_hidden(0, Some(1), Some(&owned)));
    assert!(!primary_screen_row_hidden(1, Some(1), Some(&owned)));
    assert!(primary_screen_row_hidden(2, Some(1), Some(&owned)));
    assert!(!primary_screen_row_hidden(3, Some(1), Some(&owned)));
    assert!(!primary_screen_row_hidden(3, None, None));
}

#[test]
fn moving_or_removing_the_primary_screen_mask_invalidates_cached_rows() {
    assert!(primary_screen_mask_changed(Some(5), Some(2)));
    assert!(primary_screen_mask_changed(Some(5), None));
    assert!(primary_screen_mask_changed(None, Some(5)));
    assert!(!primary_screen_mask_changed(Some(5), Some(5)));
    assert!(!primary_screen_mask_changed(None, None));
}

// ── v1.10.4: alt-screen cursor color softening ──────────────────────

#[test]
fn alt_screen_blends_underline_cursor_toward_foreground() {
    let cursor = [0.94, 0.83, 0.66, 1.0]; // #f0d4a8 amber-white
    let fg = [0.88, 0.83, 0.77, 1.0]; // #e0d4c4 warm cream
    let softened = alt_screen_cursor_color(cursor, fg, true, CursorStyle::Underline);
    // 50% blend: each channel = (cursor + fg) / 2
    for i in 0..3 {
        assert!((softened[i] - (cursor[i] + fg[i]) * 0.5).abs() < 1e-6);
    }
    assert_eq!(softened[3], cursor[3], "alpha unchanged");
}

#[test]
fn alt_screen_keeps_block_cursor_at_full_intensity() {
    let cursor = [0.94, 0.83, 0.66, 1.0];
    let fg = [0.88, 0.83, 0.77, 1.0];
    let result = alt_screen_cursor_color(cursor, fg, true, CursorStyle::Block);
    assert_eq!(
        result, cursor,
        "Block cursor keeps full intensity in alt-screen"
    );
}

#[test]
fn primary_screen_keeps_cursor_at_full_intensity() {
    let cursor = [0.94, 0.83, 0.66, 1.0];
    let fg = [0.5, 0.5, 0.5, 1.0];
    let result = alt_screen_cursor_color(cursor, fg, false, CursorStyle::Underline);
    assert_eq!(
        result, cursor,
        "non-alt-screen keeps cursor at full intensity"
    );
}

#[test]
fn alt_screen_bar_cursor_also_blended() {
    let cursor = [0.94, 0.83, 0.66, 1.0];
    let fg = [0.2, 0.2, 0.2, 1.0];
    let result = alt_screen_cursor_color(cursor, fg, true, CursorStyle::Bar);
    assert_ne!(result, cursor, "Bar cursor is softened in alt-screen");
    assert!(result[0] < cursor[0], "blended toward darker fg");
}

// ── v1.10.19: grid ↔ BlockView content x alignment (Fix A) ──────────

/// v1.10.19: at the same geometry, the inset grid origin and the
/// BlockView content left edge must coincide — scrolling a primary-screen
/// TUI up into `primary_history_view` switches grid → BlockView and
/// every column must stay at the same physical x (no 1.5-col shift).
#[test]
fn grid_origin_x_matches_block_view_content_left_at_same_geometry() {
    let ctx = LayoutCtx {
        viewport: (1080.0, 720.0),
        cell_w: 10.0,
        cell_h: 20.0,
        padding_x: 8.0,
        padding_y: 8.0,
        chrome_top: 28.0,
        chrome_left: 60.0,
        pane_origin: (0.0, 0.0),
        clip: None,
    };
    let (block_left, _) = crate::layout::block_content_x_bounds(&ctx);
    assert_eq!(
        grid_content_origin_x(&ctx, true),
        block_left,
        "inset grid origin == BlockView content left edge"
    );
    // The inset is exactly the BlockView gutter (1.5 cells at this size).
    assert!((grid_content_origin_x(&ctx, true) - ctx.left() - ctx.cell_w * 1.5).abs() < 1e-6);
    // Alt-screen TUIs keep the pane edge (edge-to-edge, no gutter).
    assert_eq!(grid_content_origin_x(&ctx, false), ctx.left());
}

/// v1.10.19: the same alignment must hold for a split-pane context
/// (pane_origin + clip): grid and BlockView are both pane-local.
#[test]
fn grid_origin_alignment_holds_for_pane_local_context() {
    let ctx = LayoutCtx {
        viewport: (1080.0, 720.0),
        cell_w: 10.0,
        cell_h: 20.0,
        padding_x: 8.0,
        padding_y: 8.0,
        chrome_top: 28.0,
        chrome_left: 0.0,
        pane_origin: (0.0, 0.0),
        clip: None,
    };
    let pane_ctx = ctx.for_pane([100.0, 100.0, 600.0, 500.0]);
    let (block_left, _) = crate::layout::block_content_x_bounds(&pane_ctx);
    assert_eq!(grid_content_origin_x(&pane_ctx, true), block_left);
    assert_eq!(grid_content_origin_x(&pane_ctx, false), pane_ctx.left());
}

// ── v1.12.2 B3-2: background-pane incremental row cache ─────────────

/// Mirror the golden skip precedent: no Metal device (CI without GPU)
/// skips instead of failing.
fn headless_renderer_or_skip() -> Option<crate::renderer::MetalRenderer> {
    metal::Device::system_default()?;
    Some(crate::renderer::MetalRenderer::new_headless_paint(
        weft_core::config::Theme::weft_warm(),
    ))
}

/// B3-2 core scenario: first build is full, an idle pane rebuilds
/// nothing, and one written PTY line rebuilds exactly one row.
#[test]
fn background_pane_rebuilds_only_dirty_rows() {
    let Some(renderer) = headless_renderer_or_skip() else {
        eprintln!("skipping background-pane cache test: no Metal device available");
        return;
    };
    let mut terminal = weft_core::vt::Terminal::new(6, 30);
    let (_, rebuilt) = renderer.build_grid_instances_for_background_pane(&terminal, 4242);
    assert_eq!(rebuilt, 6, "first build for a fresh pane is a full rebuild");

    let (_, rebuilt) = renderer.build_grid_instances_for_background_pane(&terminal, 4242);
    assert_eq!(rebuilt, 0, "idle background pane must not rebuild any row");

    terminal.process(b"hello");
    let (batch, rebuilt) = renderer.build_grid_instances_for_background_pane(&terminal, 4242);
    assert_eq!(rebuilt, 1, "only the written row rebuilds");
    assert!(
        !batch.glyph_stream.is_empty(),
        "batch still flattens the full cache"
    );
}

/// Fingerprint invalidations: layout-origin move and grid resize (the
/// live-resize dimension change) both force a full rebuild, and separate
/// pane session ids hold separate caches.
#[test]
fn background_pane_cache_invalidates_on_origin_dims_and_namespace() {
    let Some(mut renderer) = headless_renderer_or_skip() else {
        eprintln!("skipping background-pane cache test: no Metal device available");
        return;
    };
    let mut terminal = weft_core::vt::Terminal::new(4, 20);
    let (_, rebuilt) = renderer.build_grid_instances_for_background_pane(&terminal, 7);
    assert_eq!(rebuilt, 4, "fresh cache");

    // Same pane, no change → incremental (0 rebuilt).
    let (_, rebuilt) = renderer.build_grid_instances_for_background_pane(&terminal, 7);
    assert_eq!(rebuilt, 0);

    // Layout origin moved (split drag / sidebar) → full rebuild even
    // though the grid itself has no dirty rows. The headless constructor
    // injects a real layout_ctx; its padding feeds ctx.left(), the
    // grid's origin_x source.
    if let Some(ctx) = renderer.layout_ctx.as_mut() {
        ctx.padding_x += 5.0;
    }
    let (_, rebuilt) = renderer.build_grid_instances_for_background_pane(&terminal, 7);
    assert_eq!(rebuilt, 4, "origin move invalidates baked row coordinates");

    // Dimension change (the live-resize case) → full rebuild. resize
    // marks all rows dirty on the shared grid — both panes legitimately
    // need those rows.
    terminal.resize(8, 20);
    let (_, rebuilt) = renderer.build_grid_instances_for_background_pane(&terminal, 7);
    assert_eq!(rebuilt, 8, "dims change forces a full rebuild");

    // Steady state: the redraw_controller's post-frame clear (active
    // pane path) and Tab::clear_background_grid_dirty (B3-2 companion)
    // reset the shared dirty flags once consumed.
    terminal.grid_mut().clear_all_dirty();
    let (_, rebuilt) = renderer.build_grid_instances_for_background_pane(&terminal, 7);
    assert_eq!(rebuilt, 0);

    // A different session id (another pane) has its own cache: its
    // first build is full and it does not disturb pane 7's cache.
    let (_, rebuilt_other) = renderer.build_grid_instances_for_background_pane(&terminal, 8);
    assert_eq!(rebuilt_other, 8, "new namespace builds fully");
    let (_, rebuilt_7) = renderer.build_grid_instances_for_background_pane(&terminal, 7);
    assert_eq!(rebuilt_7, 0, "pane 7's cache survived pane 8's build");
}

/// T15b (PLAN_v11217 §3.10): the ACTIVE path's force condition must also
/// fingerprint the layout origin. Same semantics as the background-path
/// harness above (`background_pane_cache_invalidates_on_origin_dims_and_namespace`):
/// a same-pane origin move (split drag / pane close re-layout) changes the
/// baked row coordinates without touching dims, scroll, or dirty rows —
/// this used to be masked by draw()'s per-frame unconditional force.
#[test]
fn active_pane_cache_invalidates_on_layout_origin_move() {
    let Some(mut renderer) = headless_renderer_or_skip() else {
        eprintln!("skipping active-pane origin test: no Metal device available");
        return;
    };
    let mut terminal = weft_core::vt::Terminal::new(4, 20);
    let build = |renderer: &crate::renderer::MetalRenderer, terminal: &weft_core::vt::Terminal| {
        let grid = terminal.grid();
        let mut bg_out = Vec::new();
        let mut glyph_out = Vec::new();
        renderer.build_grid_instances(
            grid,
            terminal.palette(),
            terminal.palette_revision(),
            &grid.cursor,
            &weft_core::selection::SelectionHandler::new(),
            GridViewPolicy {
                show_cursor: false,
                cursor_style: terminal.cursor_style,
                hidden_before_row: None,
                owned_rows: None,
                is_alt_screen: false,
                inset_block_gutter: false,
            },
            &mut bg_out,
            &mut glyph_out,
        )
    };

    let rebuilt = build(&renderer, &terminal);
    assert_eq!(rebuilt, 4, "first build for a fresh renderer is full");

    // Steady state: dirty flags cleared (the redraw_controller's post-frame
    // clear on the live path), no scroll/dims/cursor change → incremental.
    terminal.grid_mut().clear_all_dirty();
    let rebuilt = build(&renderer, &terminal);
    assert_eq!(rebuilt, 0, "idle active pane must not rebuild any row");

    // Layout origin moved (split drag / sidebar) with the SAME pane →
    // full rebuild even though the grid has no dirty rows.
    if let Some(ctx) = renderer.layout_ctx.as_mut() {
        ctx.padding_x += 5.0;
    }
    let rebuilt = build(&renderer, &terminal);
    assert_eq!(rebuilt, 4, "origin move invalidates baked row coordinates");
}

/// P0 regression (rust-reviewer): a full-viewport scroll records ONLY a
/// pending_scroll delta — it marks no rows dirty. The background cache
/// must force one full rebuild on that delta, or cached rows lag streamed
/// content by a row forever (the pre-fix bug: `tail -f` output stale
/// until dims/scroll/origin changed).
#[test]
fn background_pane_full_viewport_scroll_rebuilds_to_match_grid() {
    let Some(renderer) = headless_renderer_or_skip() else {
        eprintln!("skipping background-pane scroll test: no Metal device available");
        return;
    };
    let mut terminal = weft_core::vt::Terminal::new(3, 20);
    let session = 99u64;
    let build = |renderer: &crate::renderer::MetalRenderer, terminal: &weft_core::vt::Terminal| {
        renderer.build_grid_instances_for_background_pane(terminal, session)
    };

    terminal.process(b"A1\nB2\nC3");
    let (_, rebuilt) = build(&renderer, &terminal);
    assert_eq!(rebuilt, 3, "fresh cache");

    // Stream one more line → full-viewport scroll: A1 leaves the screen,
    // pending_scroll = 1, rows 0-1 rotate WITHOUT being marked dirty.
    terminal.process(b"\nD4");
    assert!(
        terminal.grid().pending_scroll() != 0,
        "fixture: the scroll must record a pending delta"
    );

    let (_, rebuilt) = build(&renderer, &terminal);
    assert_eq!(
        rebuilt, 3,
        "pending scroll delta must force a full rebuild (P0)"
    );

    // Cached rows must match the grid exactly now (post-rotation rows are
    // B2 / C3 / D4).
    let caches = renderer.background_grid_row_caches.borrow();
    let entry = caches.get(&session).expect("cache entry exists");
    assert_eq!(entry.rows.len(), 3);
    for (row, row_inst) in entry.rows.iter().enumerate() {
        let cached_chars: Vec<char> = row_inst
            .glyph_instances
            .iter()
            .map(|gi| match gi {
                crate::paint::grid_instances::GlyphInstance::Text { ch, .. } => *ch,
                _ => ' ',
            })
            .collect();
        for col in 0..terminal.grid().num_cols {
            let grid_char = terminal.grid().cell(row, col).character;
            if grid_char == ' ' || grid_char == '\0' {
                continue;
            }
            assert!(
                cached_chars.contains(&grid_char),
                "row {row} col {col}: grid char {grid_char:?} missing from cached row {cached_chars:?}"
            );
        }
    }
    drop(caches);

    // Frame-tail clear (Tab::clear_background_grid_dirty in the real
    // flow also zeroes pending_scroll) → back to incremental.
    terminal.grid_mut().clear_all_dirty();
    let (_, rebuilt) = build(&renderer, &terminal);
    assert_eq!(rebuilt, 0, "post-scroll steady state must be incremental");
}

/// P1-1 regression (rust-reviewer): theme changes bake new colors into
/// the background row caches via the generation counter. The active
/// path's `force_full_grid` cannot be read here — multi-pane frames set
/// it unconditionally, which would degenerate the cache to per-frame
/// full rebuilds.
#[test]
fn theme_change_invalidates_background_pane_cache() {
    let Some(mut renderer) = headless_renderer_or_skip() else {
        eprintln!("skipping background-pane theme test: no Metal device available");
        return;
    };
    let terminal = weft_core::vt::Terminal::new(4, 20);
    let build = |renderer: &crate::renderer::MetalRenderer, terminal: &weft_core::vt::Terminal| {
        renderer.build_grid_instances_for_background_pane(terminal, 5150)
    };

    let (_, rebuilt) = build(&renderer, &terminal);
    assert_eq!(rebuilt, 4, "fresh cache");
    let (_, rebuilt) = build(&renderer, &terminal);
    assert_eq!(rebuilt, 0, "steady state incremental");

    renderer.set_theme(weft_core::config::Theme::weft_light());
    let (_, rebuilt) = build(&renderer, &terminal);
    assert_eq!(
        rebuilt, 4,
        "theme change must force one full rebuild of cached colors"
    );
    let (_, rebuilt) = build(&renderer, &terminal);
    assert_eq!(rebuilt, 0, "and then return to incremental");
}

/// P1 regression (rust-reviewer, 2nd round): exiting alt screen (DEC 1049)
/// restores the primary screen WITHOUT marking rows dirty and with
/// identical dims/scroll/origin — the alt_active fingerprint is the only
/// thing that can catch the flip. Without it the cache kept showing vim /
/// less / htop remnants until a focus change or resize.
#[test]
fn background_pane_alt_exit_rebuilds_stale_alt_content() {
    let Some(renderer) = headless_renderer_or_skip() else {
        eprintln!("skipping background-pane alt test: no Metal device available");
        return;
    };
    let mut terminal = weft_core::vt::Terminal::new(4, 20);
    let session = 606u64;
    let build = |renderer: &crate::renderer::MetalRenderer, terminal: &weft_core::vt::Terminal| {
        renderer.build_grid_instances_for_background_pane(terminal, session)
    };
    let cached_chars = |renderer: &crate::renderer::MetalRenderer| {
        let caches = renderer.background_grid_row_caches.borrow();
        let entry = caches.get(&session).expect("cache entry exists");
        entry
            .rows
            .iter()
            .flat_map(|r| r.glyph_instances.iter())
            .filter_map(|gi| match gi {
                crate::paint::grid_instances::GlyphInstance::Text { ch, .. } => Some(*ch),
                _ => None,
            })
            .collect::<Vec<char>>()
    };

    // Primary screen: shell content, cache warm, steady incremental.
    terminal.process(b"MAIN");
    let (_, rebuilt) = build(&renderer, &terminal);
    assert_eq!(rebuilt, 4, "fresh cache");
    // Frame-tail mirror (Tab::clear_background_grid_dirty): background
    // builds consume-but-cannot-clear dirty flags, so every build in this
    // test is followed by the clear the real caller performs.
    terminal.grid_mut().clear_all_dirty();
    let (_, rebuilt) = build(&renderer, &terminal);
    assert_eq!(rebuilt, 0, "steady incremental");

    // Enter alt (DEC 1049): alt_active flips → full rebuild of alt content.
    // (Alt entry marks every row dirty via mark_all_dirty; the real frame
    // tail — Tab::clear_background_grid_dirty — clears the flags after the
    // build consumed them, mirrored here.)
    terminal.process(b"\x1b[?1049h");
    let (_, rebuilt) = build(&renderer, &terminal);
    assert_eq!(rebuilt, 4, "alt entry flips the alt_active fingerprint");
    terminal.grid_mut().clear_all_dirty();
    let (_, rebuilt) = build(&renderer, &terminal);
    assert_eq!(rebuilt, 0, "steady on the alt screen");
    let alt_view = cached_chars(&renderer);
    assert!(
        !alt_view.contains(&'M'),
        "fixture: alt grid must not show primary text"
    );

    // Exit alt (DEC 1049): the primary screen is restored with no dirty
    // rows and identical dims/scroll/origin — fixture asserts the exact
    // trap the fingerprint guards against.
    terminal.process(b"\x1b[?1049l");
    assert_eq!(
        terminal.grid().dirty_rows().count(),
        0,
        "fixture: alt exit must not mark rows dirty (the pre-fix trap)"
    );
    let (_, rebuilt) = build(&renderer, &terminal);
    assert_eq!(
        rebuilt, 4,
        "alt exit must force a full rebuild (alt_active true→false flip)"
    );
    terminal.grid_mut().clear_all_dirty();
    let view = cached_chars(&renderer);
    assert!(
        view.contains(&'M') && view.contains(&'A') && view.contains(&'I') && view.contains(&'N'),
        "cache must show the restored primary content, got {view:?}"
    );

    // Steady again on the restored primary screen.
    let (_, rebuilt) = build(&renderer, &terminal);
    assert_eq!(rebuilt, 0);
}

// ── v1.14.1 (F2): sub-row scroll bottom scissor ───────────────────────

#[test]
fn grid_scissor_bottom_keeps_pane_bottom_when_not_subrow() {
    // px == 0 → zero behavior change: the bottom stays the pane edge even
    // when a clip line is available.
    assert_eq!(grid_scissor_bottom(600.0, Some(500.0), false), 600.0);
}

#[test]
fn grid_scissor_bottom_clips_to_higher_clip_line() {
    // px ≠ 0 and the clip line (editor box top) sits above the pane edge:
    // the bottom is the clip line — the shifted bottom rows cannot paint
    // into the prompt box.
    assert_eq!(grid_scissor_bottom(600.0, Some(500.0), true), 500.0);
}

#[test]
fn grid_scissor_bottom_keeps_pane_bottom_when_clip_below() {
    // px ≠ 0 but the clip line is at/below the pane edge (no editor box
    // intruding): min() keeps the pane edge.
    assert_eq!(grid_scissor_bottom(600.0, Some(650.0), true), 600.0);
    assert_eq!(grid_scissor_bottom(600.0, Some(600.0), true), 600.0);
}

#[test]
fn grid_scissor_bottom_keeps_pane_bottom_without_clip_line() {
    assert_eq!(grid_scissor_bottom(600.0, None, true), 600.0);
}

#[test]
fn grid_pane_clip_rect_bakes_editor_box_top_only_when_subrow() {
    let ctx = LayoutCtx::new((800.0, 600.0), 8.0, 16.0, 4.0, 4.0);
    let pane_rect = [0.0, 20.0, 800.0, 596.0];
    let lines = ["draft".to_string()];
    let prompt = PromptDrawParams {
        focused: true,
        cwd: None,
        lines: &lines,
        cursor: (0, 5),
        preedit: None,
        preedit_cursor: None,
        search: None,
        selection: None,
        scroll_offset: 0,
        submit_on_ctrl_enter: true,
    };
    // px ≠ 0 with an editor: bottom = the editor box top.
    let clipped = grid_pane_clip_rect(pane_rect, &ctx, Some(&prompt), 30, true);
    let box_top = crate::paint::prompt::prompt_layout_for_buffer(&ctx, &lines, (0, 5))
        .1
        .box_rect[1];
    assert_eq!(clipped[3], box_top);
    assert_eq!(clipped[3], 548.0); // box = 3 rows (1 line + 2 pad) below the 596 bottom
                                   // px == 0: the rect passes through untouched (zero behavior change).
    assert_eq!(
        grid_pane_clip_rect(pane_rect, &ctx, Some(&prompt), 30, false),
        pane_rect
    );
    // No editor fallback: the grid content bottom (top + rows × cell_h).
    let content = grid_pane_clip_rect(pane_rect, &ctx, None, 30, true);
    assert_eq!(content[3], ctx.top() + 30.0 * ctx.cell_h);
}

/// v1.14.2 (A3/PLAN §2): with the lightweight `recompute_layout` path
/// skipping `renderer.resize` on drag/tween frames (unchanged window size),
/// a sidebar move reaches the paint ONLY through the layout-origin
/// fingerprint. chrome_left — the sidebar push, moved on every drag frame —
/// shifts `ctx.left()` → `grid_content_origin_x` → origin_x, so the next
/// frame must full-rebuild exactly once and then return to incremental.
/// Same harness as `active_pane_cache_invalidates_on_layout_origin_move`
/// (which moves padding_x; the sidebar moves chrome_left — the A3 field).
#[test]
fn active_pane_cache_invalidates_on_chrome_left_move() {
    let Some(mut renderer) = headless_renderer_or_skip() else {
        eprintln!("skipping chrome_left origin test: no Metal device available");
        return;
    };
    let mut terminal = weft_core::vt::Terminal::new(4, 20);
    let build = |renderer: &crate::renderer::MetalRenderer, terminal: &weft_core::vt::Terminal| {
        let grid = terminal.grid();
        let mut bg_out = Vec::new();
        let mut glyph_out = Vec::new();
        renderer.build_grid_instances(
            grid,
            terminal.palette(),
            terminal.palette_revision(),
            &grid.cursor,
            &weft_core::selection::SelectionHandler::new(),
            GridViewPolicy {
                show_cursor: false,
                cursor_style: terminal.cursor_style,
                hidden_before_row: None,
                owned_rows: None,
                is_alt_screen: false,
                inset_block_gutter: false,
            },
            &mut bg_out,
            &mut glyph_out,
        )
    };

    let rebuilt = build(&renderer, &terminal);
    assert_eq!(rebuilt, 4, "first build for a fresh renderer is full");
    terminal.grid_mut().clear_all_dirty();
    let rebuilt = build(&renderer, &terminal);
    assert_eq!(rebuilt, 0, "idle active pane must not rebuild any row");

    // Sidebar drag frame: chrome_left moves, window size (viewport) does
    // not — the A3 path skips renderer.resize, and this fingerprint is the
    // only invalidation left. One full rebuild, then incremental again.
    if let Some(ctx) = renderer.layout_ctx.as_mut() {
        ctx.chrome_left += 5.0;
    }
    let rebuilt = build(&renderer, &terminal);
    assert_eq!(
        rebuilt, 4,
        "chrome_left move must trigger one full rebuild via the origin fingerprint"
    );
    terminal.grid_mut().clear_all_dirty();
    let rebuilt = build(&renderer, &terminal);
    assert_eq!(rebuilt, 0, "post-move steady state is incremental");
}

// ── v1.20.15 B1: OSC 4 → row-instance cache invalidation ────────────

/// The active-path probe inversion (audit ②): an OSC 4 palette redefinition
/// must rebuild the rows whose baked instances reference palette colors —
/// previously the cached row kept the OLD resolved color until some other
/// change touched it. Exactly the flagged rows rebuild; plain rows stay
/// cached, and a second build is back to zero (stable state).
#[test]
fn osc4_rebuilds_rows_that_reference_palette_colors() {
    let Some(renderer) = headless_renderer_or_skip() else {
        eprintln!("skipping OSC 4 active test: no Metal device available");
        return;
    };
    let mut terminal = weft_core::vt::Terminal::new(4, 20);
    let build = |renderer: &crate::renderer::MetalRenderer, terminal: &weft_core::vt::Terminal| {
        let grid = terminal.grid();
        let mut bg_out = Vec::new();
        let mut glyph_out = Vec::new();
        renderer.build_grid_instances(
            grid,
            terminal.palette(),
            terminal.palette_revision(),
            &grid.cursor,
            &weft_core::selection::SelectionHandler::new(),
            GridViewPolicy {
                show_cursor: false,
                cursor_style: terminal.cursor_style,
                hidden_before_row: None,
                owned_rows: None,
                is_alt_screen: false,
                inset_block_gutter: false,
            },
            &mut bg_out,
            &mut glyph_out,
        )
    };

    terminal.process(b"plain one\r\nplain two\r\nplain three\r\n\x1b[31mred");
    assert!(terminal.palette_revision() == 0, "fixture: no OSC 4 yet");
    let rebuilt = build(&renderer, &terminal);
    assert!(rebuilt > 0, "first build for a fresh renderer is full");
    terminal.grid_mut().clear_all_dirty();
    let rebuilt = build(&renderer, &terminal);
    assert_eq!(rebuilt, 0, "steady state before the palette edit");

    // OSC 4 redefines slot 1 (red) → blue. No grid rows are dirty; only the
    // palette-referencing row (row 3) may rebuild.
    terminal.process(b"\x1b]4;1;rgb:00/00/ff\x07");
    terminal.grid_mut().clear_all_dirty();
    let rebuilt = build(&renderer, &terminal);
    assert_eq!(
        rebuilt, 1,
        "exactly the palette-referencing row rebuilds on OSC 4"
    );

    // Stable state: the revision is consumed, no rebuild without new edits.
    terminal.grid_mut().clear_all_dirty();
    let rebuilt = build(&renderer, &terminal);
    assert_eq!(rebuilt, 0, "second build after OSC 4 is idle again");
}

/// Behavior guard (expected green before AND after the fix): a palette
/// revision must not startle a screen with no palette-colored rows — the
/// idle fast path (rebuilt == 0, instances_unchanged) survives an OSC 4
/// on a plain-text screen.
#[test]
fn osc4_noop_when_no_palette_colored_rows() {
    let Some(renderer) = headless_renderer_or_skip() else {
        eprintln!("skipping OSC 4 noop guard: no Metal device available");
        return;
    };
    let mut terminal = weft_core::vt::Terminal::new(3, 20);
    let build = |renderer: &crate::renderer::MetalRenderer, terminal: &weft_core::vt::Terminal| {
        let grid = terminal.grid();
        let mut bg_out = Vec::new();
        let mut glyph_out = Vec::new();
        renderer.build_grid_instances(
            grid,
            terminal.palette(),
            terminal.palette_revision(),
            &grid.cursor,
            &weft_core::selection::SelectionHandler::new(),
            GridViewPolicy {
                show_cursor: false,
                cursor_style: terminal.cursor_style,
                hidden_before_row: None,
                owned_rows: None,
                is_alt_screen: false,
                inset_block_gutter: false,
            },
            &mut bg_out,
            &mut glyph_out,
        )
    };

    terminal.process(b"just plain text");
    let rebuilt = build(&renderer, &terminal);
    assert!(rebuilt > 0, "first build is full");
    terminal.grid_mut().clear_all_dirty();
    let rebuilt = build(&renderer, &terminal);
    assert_eq!(rebuilt, 0);
    assert!(renderer.instances_unchanged.get(), "idle fast path engaged");

    terminal.process(b"\x1b]4;1;rgb:00/00/ff\x07");
    terminal.grid_mut().clear_all_dirty();
    let rebuilt = build(&renderer, &terminal);
    assert_eq!(
        rebuilt, 0,
        "no palette-colored rows → OSC 4 must rebuild nothing"
    );
    assert!(
        renderer.instances_unchanged.get(),
        "the idle fast path must survive a palette edit"
    );
}

/// The background-pane probe inversion, formalized: the per-pane entry's
/// fingerprint chain must include `palette_revision`, so an OSC 4 edit
/// forces one full rebuild of the pane's cache and then returns to steady
/// state.
#[test]
fn osc4_rebuilds_background_pane_cache() {
    let Some(renderer) = headless_renderer_or_skip() else {
        eprintln!("skipping OSC 4 background test: no Metal device available");
        return;
    };
    let mut terminal = weft_core::vt::Terminal::new(4, 20);
    let session = 7u64;

    terminal.process(b"\x1b[31mred\x1b[0m plain\r\nline two");
    let (_, rebuilt) = renderer.build_grid_instances_for_background_pane(&terminal, session);
    assert!(rebuilt > 0, "first build for a fresh entry is full");
    terminal.grid_mut().clear_all_dirty();
    let (_, rebuilt) = renderer.build_grid_instances_for_background_pane(&terminal, session);
    assert_eq!(rebuilt, 0, "steady state before the palette edit");

    terminal.process(b"\x1b]4;1;rgb:00/00/ff\x07");
    terminal.grid_mut().clear_all_dirty();
    let (_, rebuilt) = renderer.build_grid_instances_for_background_pane(&terminal, session);
    assert!(
        rebuilt > 0,
        "OSC 4 must invalidate the background entry via the fingerprint chain"
    );
    let (_, rebuilt) = renderer.build_grid_instances_for_background_pane(&terminal, session);
    assert_eq!(rebuilt, 0, "stable state after the invalidation");
}

/// The `uses_palette` flag must be baked into the cache entries of BOTH
/// build entries (active `grid_row_cache` and the per-pane background
/// entry) with the same rows flagged — both paths resolve palette colors
/// into the same baked rows.
#[test]
fn uses_palette_flag_travels_both_entries() {
    let Some(renderer) = headless_renderer_or_skip() else {
        eprintln!("skipping dual-entry flag test: no Metal device available");
        return;
    };
    let mut terminal = weft_core::vt::Terminal::new(4, 20);
    let session = 11u64;

    terminal.process(b"plain one\r\nplain two\r\nplain three\r\n\x1b[31mred");
    terminal.grid_mut().clear_all_dirty();

    let build_active = |renderer: &crate::renderer::MetalRenderer,
                        terminal: &weft_core::vt::Terminal| {
        let grid = terminal.grid();
        let mut bg_out = Vec::new();
        let mut glyph_out = Vec::new();
        renderer.build_grid_instances(
            grid,
            terminal.palette(),
            terminal.palette_revision(),
            &grid.cursor,
            &weft_core::selection::SelectionHandler::new(),
            GridViewPolicy {
                show_cursor: false,
                cursor_style: terminal.cursor_style,
                hidden_before_row: None,
                owned_rows: None,
                is_alt_screen: false,
                inset_block_gutter: false,
            },
            &mut bg_out,
            &mut glyph_out,
        )
    };
    build_active(&renderer, &terminal);
    renderer.build_grid_instances_for_background_pane(&terminal, session);

    let active_flagged: Vec<usize> = renderer
        .grid_row_cache
        .borrow()
        .iter()
        .enumerate()
        .filter(|(_, row)| row.uses_palette)
        .map(|(i, _)| i)
        .collect();
    let background_flagged: Vec<usize> = renderer
        .background_grid_row_caches
        .borrow()
        .get(&session)
        .expect("background entry exists")
        .rows
        .iter()
        .enumerate()
        .filter(|(_, row)| row.uses_palette)
        .map(|(i, _)| i)
        .collect();

    assert_eq!(
        active_flagged,
        vec![3],
        "active entry flags exactly the SGR-31 row"
    );
    assert_eq!(
        background_flagged, active_flagged,
        "both entries must flag the same rows"
    );
}
