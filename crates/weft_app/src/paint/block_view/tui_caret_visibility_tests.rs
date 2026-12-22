//! v1.20.26: the BlockView TUI caret QUAD respects DECTCEM. Own `#[path]`
//! file (b_path_tests / golden_underlines precedent) — golden_tests.rs sits
//! at the module-size gate, and this scene needs its own self-contained
//! fixtures: the model mirrors `golden_tests::s3_model` (live block with 5
//! output lines, caret on line 3, active preedit) and the renderer mirrors
//! `golden_tests::renderer_headless()` verbatim.
//!
//! The lock: with the anchor (`tui_cursor`) and preedit IDENTICAL, flipping
//! `tui_cursor_visible` must drop EXACTLY one quad (the caret bar) and
//! nothing else — the preedit quads stay, and the IME anchor area is still
//! published after the hidden build.

use std::collections::HashMap;

use weft_core::blocks::{BlockId, InFlightBlock};
use weft_core::config::Theme;
use weft_core::grid::Color;
use weft_core::selection::SelectionHandler;

use crate::app_state::BlockDiagnoseState;
use crate::paint::block_view_model::BlockViewPaintModel;
use crate::renderer::MetalRenderer;

const VERTEX_FLOATS: usize = 12; // position_tex + fg_color + bg_color
const QUAD_FLOATS: usize = 6 * VERTEX_FLOATS;

/// Mirrors the golden_tests skip precedent: no Metal device (CI without
/// GPU) skips the scene.
fn require_metal_or_skip() {
    let Some(_device) = metal::Device::system_default() else {
        eprintln!("skipping tui caret visibility tests: no Metal device is available");
        return;
    };
}

/// Fixed placeholder palette (self-contained copy of the golden fixture
/// shape): no styled_output in the scene, so palette values only feed the
/// styled-cache fingerprint and must simply be stable.
fn palette_literal() -> [Color; 256] {
    let mut palette = [Color::rgb(0, 0, 0); 256];
    palette[0] = Color::rgb(204, 204, 204);
    palette
}

/// `golden_tests::s3_model` shape, parameterized on the v1.20.26 visibility
/// flag only: same live block, same anchor `(3, 2)`, same preedit.
fn caret_scene_model<'a>(
    palette: &'a [Color; 256],
    diagnose_state: &'a HashMap<BlockId, BlockDiagnoseState>,
    tui_cursor_visible: bool,
) -> BlockViewPaintModel<'a> {
    BlockViewPaintModel {
        blocks: &[],
        live_head_lines: 0,
        region_bottom_y: 600.0,
        cwd: None,
        git_branch: None,
        live: Some(InFlightBlock {
            command: "openclaw",
            cwd: None,
            output: "frame-top\nframe-two\nframe-three\nframe-four\nframe-five\n",
            styled_output: None,
            version: 7,
            screen_origin: false,
            started_at: std::time::SystemTime::UNIX_EPOCH
                + std::time::Duration::from_secs(1_700_000_000),
            min_write_offset: InFlightBlock::detached_watermark(),
        }),
        block_scroll: 0.0,
        viewport_rows: 24,
        block_hovered: None,
        block_selected: None,
        block_action_hovered: None,
        spinner_phase: 0.25,
        find_block_highlight: None,
        find_block_all: None,
        palette,
        cache_namespace: 3,
        block_diagnose_state: diagnose_state,
        ai_configured: false,
        tui_cursor: Some((3, 2)),
        tui_cursor_visible,
        tui_preedit: Some(("ni'hao", Some((0, 2)))),
        cursor_blink_on: false,
        is_alt: false,
        // Fixed clock: pairs with the fixture's started_at (same constant).
        now: std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000),
        region: None,
    }
}

/// Renderer fixture: `golden_tests::renderer_headless()` verbatim — the
/// headless paint constructor plus the overlay-domain frame sync.
fn renderer_headless() -> MetalRenderer {
    let mut renderer = MetalRenderer::new_headless_paint(Theme::weft_dark());
    renderer.sync_pane_frame_state(0.0, true);
    renderer
}

/// The visible/hidden builds differ by EXACTLY the caret quad: one quad
/// fewer, every other vertex bit-identical (the preedit stays), and the IME
/// anchor area still published after the hidden build (DECTCEM must not
/// starve IME candidate placement).
#[test]
fn tui_caret_hidden_cursor_drops_only_the_caret_quad() {
    require_metal_or_skip();
    let palette = palette_literal();
    let renderer = renderer_headless();
    let empty = HashMap::new();

    let (visible, _, _) = renderer.build_block_view_vertices(
        caret_scene_model(&palette, &empty, true),
        &mut SelectionHandler::new(),
    );
    // Headless tests skip the per-frame clear in renderer/frame.rs, so the
    // visible build's leftover area must be reset before the hidden build.
    renderer.block_view_tui_caret_area.set(None);
    let (hidden, _, _) = renderer.build_block_view_vertices(
        caret_scene_model(&palette, &empty, false),
        &mut SelectionHandler::new(),
    );

    // Exactly ONE quad (72 floats) disappears.
    assert_eq!(
        visible.len() - hidden.len(),
        QUAD_FLOATS,
        "hiding the caret must drop exactly one quad: visible={} hidden={}",
        visible.len(),
        hidden.len()
    );

    // The hidden stream == the visible stream minus ONE contiguous
    // quad-sized block (tried at every quad-aligned position) — everything
    // except the caret is byte-identical, preedit included.
    let mut caret_slot = None;
    for start in (0..visible.len()).step_by(QUAD_FLOATS) {
        if start + QUAD_FLOATS > visible.len() {
            break;
        }
        let mut spliced = Vec::with_capacity(visible.len() - QUAD_FLOATS);
        spliced.extend_from_slice(&visible[..start]);
        spliced.extend_from_slice(&visible[start + QUAD_FLOATS..]);
        if spliced == hidden {
            caret_slot = Some(start);
            break;
        }
    }
    let caret_slot = caret_slot.expect(
        "hidden stream must equal the visible stream minus one quad (preedit must survive)",
    );
    eprintln!("caret quad dropped at vertex offset {caret_slot}");

    // The IME anchor area is still published when the bar is hidden.
    assert!(
        renderer.block_view_tui_caret_area.get().is_some(),
        "the caret area must be published even when the caret quad is hidden"
    );
}
