//! v1.20.16 (B3) background-block-pane paging suites: the per-pane vertex
//! cache entry is a DUAL stream — the rebuild captures this pane's page-1
//! quads out of the renderer bypass into the entry's sub-stream, and every
//! serve frame (Reuse/Throttled/freeze) replays the sub-stream into the
//! bypass under the same affine re-base as the main stream. Guards the
//! "page-1 glyphs appear on the rebuild frame, vanish on serve frames"
//! defect (the bg-pane sibling of the styled-line cache's two-frame guard).
//!
//! Companion file of `background.rs` (same line-budget reason as
//! freeze_tests.rs): `build_background_pane_content` is `pub(in
//! crate::renderer)` and `serve_bg_block_entry` is module-private, so the
//! suites must live in the renderer tree. Drives the REAL pane path with a
//! real `Terminal` (freeze_tests harness shape) and holds the shared zoom
//! state lock (the test reads `rewrap_freeze_active`).

use super::*;
use crate::layout::Rect;
use crate::renderer::PaneRenderInfo;
use weft_core::vt::Terminal;

const ATLAS: u32 = 256;
const SCAN_BASE: u32 = 0x4E00;

fn renderer_with_small_atlas() -> Option<MetalRenderer> {
    if metal::Device::system_default().is_none() {
        eprintln!("skipping: no Metal device");
        return None;
    }
    let mut renderer = MetalRenderer::new_headless_paint(weft_core::config::Theme::weft_dark());
    renderer.atlas = crate::glyph::GlyphAtlas::new_with_atlas_size(
        &renderer.device,
        &weft_core::config::FontConfig::default(),
        1.0,
        ATLAS,
    );
    Some(renderer)
}

/// Warm CJK glyphs until one lands on atlas page 1 and another stays on
/// page 0; returns `(page-0 char, page-1 char)`.
fn warm_old_and_new_glyphs(renderer: &mut MetalRenderer) -> (char, char) {
    let mut old: Option<char> = None;
    let mut new = None;
    for i in 0..600u32 {
        let ch = char::from_u32(SCAN_BASE + i).unwrap();
        if let Some(info) = renderer
            .atlas
            .get_or_rasterize(ch, crate::glyph::GlyphStyle::REGULAR)
        {
            if info.page == 0 && old.is_none() {
                old = Some(ch);
            }
            if info.page == 1 {
                new = Some(ch);
                break;
            }
        }
    }
    (
        old.expect("page 0 must have room for at least one CJK glyph"),
        new.expect("256-atlas must overflow into page 1"),
    )
}

/// First-vertex UV of a quad (push_quad = 6 vertices x 12 floats).
fn quad_uvs(stream: &[f32]) -> Vec<(f32, f32)> {
    stream
        .chunks(72)
        .filter(|q| q.len() == 72)
        .map(|q| (q[2], q[3]))
        .collect()
}

/// A glyph's V-swapped emitted corner — `push_text` writes (u0, v0 + vh)
/// as the first vertex's UV, computed from the same `GlyphInfo` both the
/// emitter and this helper read, so equality is exact (bit-identical f32).
fn glyph_corner(g: &crate::glyph::GlyphInfo) -> (f32, f32) {
    (g.uv_origin.0, g.uv_origin.1 + g.uv_size.1)
}

/// Full real-path guard: cold rebuild captures the pane's page-1 quads into
/// the entry's sub-stream (main keeps only page-0 UVs), and the next frame's
/// serve replays BOTH streams — main into the caller's Vec, page-1 into the
/// renderer bypass. Red pre-fix: the entry stores page-0 only, so the serve
/// frame's bypass stays empty (page-1 glyphs appear once, then vanish).
#[test]
fn background_block_pane_entry_carries_page_split() {
    let _zoom_guard = crate::paint::zoom_render::GLOBAL_ZOOM_STATE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(mut renderer) = renderer_with_small_atlas() else {
        return;
    };
    let (old_ch, new_ch) = warm_old_and_new_glyphs(&mut renderer);

    let mut terminal = Terminal::new(24, 40);
    let output = format!("{old_ch}{new_ch}\n");
    terminal.process(format!("\x1b]133;A\x07$ \x1b]133;B\x07cat\x1b]133;C\x07{output}").as_bytes());

    let rect: Rect = [0.0, 0.0, 400.0, 300.0];
    let pane_session_id = 4242u64;
    fn make_pane<'a>(
        terminal: &'a Terminal,
        rect: Rect,
        pane_session_id: u64,
    ) -> PaneRenderInfo<'a> {
        PaneRenderInfo {
            rect,
            terminal,
            block_scroll: 0.0,
            submit_on_ctrl_enter: true,
            pane_session_id,
        }
    }

    // Frame 1 — cold rebuild: the entry must hold BOTH streams.
    renderer.legacy_vertices_p1.borrow_mut().clear();
    let mut stream = Vec::new();
    assert!(
        renderer.build_background_pane_content(
            &make_pane(&terminal, rect, pane_session_id),
            &mut stream,
            &mut Vec::new(),
            &mut Vec::new()
        ),
        "cold cache must rebuild"
    );
    {
        let caches = renderer.background_block_caches.borrow();
        let entry = caches
            .get(&pane_session_id)
            .expect("rebuild stored an entry");
        assert!(
            !entry.vertices.is_empty(),
            "entry main stream must carry the baked page-0 vertices"
        );
        assert!(
            !entry.page1_vertices.is_empty(),
            "entry page-1 sub-stream must capture the pane's page-1 quads (bypass capture)"
        );
        // The fixture's block content carries exactly ONE page-1 char, so
        // the captured sub-stream is EXACTLY its single quad — byte-level
        // identity pins what was captured (pages share UV space, so a UV
        // value alone cannot discriminate pages; the stream CONSTRUCTION —
        // page routing before serialization — provides the separation, and
        // the identity check pins its output).
        let old_info = renderer
            .atlas
            .get(old_ch)
            .expect("warmed page-0 glyph must resolve");
        let new_info = renderer
            .atlas
            .get(new_ch)
            .expect("warmed page-1 glyph must resolve");
        assert_eq!(
            entry.page1_vertices.len(),
            72,
            "sub-stream must hold exactly the one page-1 quad"
        );
        assert_eq!(
            quad_uvs(&entry.page1_vertices)[0],
            glyph_corner(new_info),
            "captured quad must be the warmed page-1 glyph"
        );
        let main_uvs = quad_uvs(&entry.vertices);
        assert!(
            main_uvs.iter().any(|uv| *uv == glyph_corner(old_info)),
            "entry main stream must carry the page-0 glyph's quad"
        );
        // P1 regression (rebuild-frame draw): the captured tail was MOVED out
        // of the bypass by `split_off` and MUST be re-appended — this frame's
        // own Draw 2 page-1 pass reads the bypass at encode. A rebuild frame
        // whose bypass lacks the pane's page-1 quads renders them blank and
        // they only reappear on later serve frames (periodic flicker on
        // streaming panes). The bypass must equal the captured sub-stream.
        assert_eq!(
            renderer.legacy_vertices_p1.borrow().as_slice(),
            &entry.page1_vertices[..],
            "rebuild frame bypass must still carry this pane's page-1 quads"
        );
    }

    // Frame 2 — Reuse serve: main quads reach the caller's stream, page-1
    // quads reach the renderer bypass (the draw pairs them with page-1
    // bindings). Red pre-fix: the bypass stays empty here.
    renderer.legacy_vertices_p1.borrow_mut().clear();
    let mut served = Vec::new();
    assert!(
        !renderer.build_background_pane_content(
            &make_pane(&terminal, rect, pane_session_id),
            &mut served,
            &mut Vec::new(),
            &mut Vec::new()
        ),
        "unchanged fingerprint must serve, not rebuild"
    );
    let served_uvs = quad_uvs(&served);
    let old_info = renderer
        .atlas
        .get(old_ch)
        .expect("warmed page-0 glyph must resolve");
    let new_info = renderer
        .atlas
        .get(new_ch)
        .expect("warmed page-1 glyph must resolve");
    assert!(
        served_uvs.iter().any(|uv| *uv == glyph_corner(old_info)),
        "served main stream must carry the page-0 glyph"
    );
    // Serve replay is a byte-exact copy of the entry's sub-stream (identity
    // rect): the bypass must now hold the page-1 quad, byte-for-byte.
    let bypass = renderer.legacy_vertices_p1.borrow();
    {
        let caches = renderer.background_block_caches.borrow();
        let entry = caches.get(&pane_session_id).expect("entry survives");
        assert_eq!(
            bypass.as_slice(),
            &entry.page1_vertices[..],
            "serve must replay the page-1 sub-stream into the bypass verbatim"
        );
    }
    assert_eq!(
        quad_uvs(&bypass)[0],
        glyph_corner(new_info),
        "replayed quad must be the warmed page-1 glyph"
    );
}

/// Direct serve helper guard: an identity rect serves both streams as byte
/// copies into their targets (main → out, page-1 → bypass); empty sub-stream
/// leaves the bypass untouched. Pins `serve_bg_block_entry`'s contract
/// independent of the pane gate.
#[test]
fn serve_bg_block_entry_routes_both_streams() {
    let Some(renderer) = renderer_with_small_atlas() else {
        return;
    };
    let entry = bg_block_cache::BgBlockCache {
        vertices: vec![0.0; 24],
        page1_vertices: vec![1.0; 24],
        fingerprint: bg_block_cache::BgBlockFingerprint {
            live_output_version: 1,
            screen_head_lines: 0,
            cwd: None,
            git_branch: None,
            theme_generation: 0,
            cell_dims: (8, 16),
            rect: [0.0, 0.0, 400.0, 300.0],
            block_scroll: 0.0,
            editor_mode: false,
            complete_block_overlay: false,
        },
        last_rebuild: std::time::Instant::now(),
    };
    let rect: Rect = [0.0, 0.0, 400.0, 300.0];
    let mut out = Vec::new();
    renderer
        .legacy_vertices_p1
        .borrow_mut()
        .extend_from_slice(&[9.5f32; 12]);
    renderer.serve_bg_block_entry(&entry, rect, rect, &mut out);
    assert_eq!(
        out, entry.vertices,
        "identity rect serves main bytes verbatim"
    );
    let bypass = renderer.legacy_vertices_p1.borrow();
    assert_eq!(
        bypass.len(),
        12 + entry.page1_vertices.len(),
        "page-1 sub-stream extends the bypass after any pre-existing content"
    );
    assert_eq!(&bypass[12..], &entry.page1_vertices[..]);
}
