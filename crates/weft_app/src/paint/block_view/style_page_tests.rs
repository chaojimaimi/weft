//! v1.20.16 (B3) legacy-pipeline paging suites: the legacy vertex stream
//! must split by atlas PAGE (page-0 quads in the caller's stream, page-1
//! quads in the renderer bypass), and the styled-line cache must keep
//! page-1 glyphs alive across EVERY replay (two-frame guard against the
//! "only appears on the bake frame" defect).
//!
//! Companion file for the same reason as style_n2_tests.rs: the inline
//! tests module sits close to the 800-line commit gate. Runs headless via
//! `new_headless_paint` with the atlas swapped to an explicit 256² build
//! (`GlyphAtlas::new_with_atlas_size` — never env: parallel test threads).

use super::{BlockOutputTextPaint, CacheKeyInput};
use crate::paint::styled_line_cache::StyledLineCache;
use crate::renderer::MetalRenderer;
use std::sync::Arc;
use weft_core::config::Theme;
use weft_core::grid::Color;

const ATLAS: u32 = 256;
/// First scanned ideograph (URO — wide, PingFang-covered).
const SCAN_BASE: u32 = 0x4E00;

fn renderer_with_small_atlas() -> Option<MetalRenderer> {
    if metal::Device::system_default().is_none() {
        eprintln!("skipping: no Metal device");
        return None;
    }
    let mut renderer = MetalRenderer::new_headless_paint(Theme::weft_dark());
    // Swap in the paging fixture atlas (same cell metrics — scale 1.0).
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

fn paint<'a>(
    renderer: &MetalRenderer,
    text: &'a str,
    palette: &'a [Color; 256],
) -> BlockOutputTextPaint<'a> {
    BlockOutputTextPaint {
        x: 0.0,
        y: 0.0,
        text,
        semantic_text: text,
        style: None,
        char_offset: 0,
        fallback: [0.9, 0.9, 0.9, 1.0],
        canvas: [0.1, 0.1, 0.2, 1.0],
        selection: None,
        selection_painted: [0.0; 4],
        max_cols: 40,
        palette,
        row_pitch: renderer.cell_height() as f32,
        clip_bottom: f32::INFINITY,
    }
}

/// First-vertex UV of a quad (push_quad = 6 vertices x 12 floats).
fn quad_uvs(stream: &[f32]) -> Vec<(f32, f32)> {
    stream
        .chunks(72)
        .filter(|q| q.len() == 72)
        .map(|q| (q[2], q[3]))
        .collect()
}

/// True when (u, v) lies inside one of `infos`' slot rects (V-swapped uv:
/// the emitted corner is (u, v + vh), still within [v0, v0 + vh]).
fn uv_in_any(uv: (f32, f32), infos: &[crate::glyph::GlyphInfo]) -> bool {
    infos.iter().any(|g| {
        let (u0, v0) = g.uv_origin;
        let (uw, vh) = g.uv_size;
        uv.0 >= u0 - 1e-6 && uv.0 <= u0 + uw + 1e-6 && uv.1 >= v0 - 1e-6 && uv.1 <= v0 + vh + 1e-6
    })
}

/// A styled row mixing a page-0 glyph and a page-1 glyph splits the legacy
/// streams: the caller's Vec carries ONLY page-0 UVs, the renderer bypass
/// carries ONLY page-1 UVs. Red pre-fix: page-1 quads either never emitted
/// (None at the shared ladder) or mixed into the main stream (wrong-glyph
/// sampling risk).
#[test]
fn legacy_stream_carries_page_split() {
    let Some(mut renderer) = renderer_with_small_atlas() else {
        return;
    };
    let (old_ch, new_ch) = warm_old_and_new_glyphs(&mut renderer);
    let page0_infos: Vec<_> = (0..600)
        .filter_map(|i| {
            let ch = char::from_u32(SCAN_BASE + i)?;
            renderer.atlas.get(ch).filter(|g| g.page == 0).copied()
        })
        .collect();
    let page1_infos: Vec<_> = (0..600)
        .filter_map(|i| {
            let ch = char::from_u32(SCAN_BASE + i)?;
            renderer.atlas.get(ch).filter(|g| g.page == 1).copied()
        })
        .collect();
    assert!(!page0_infos.is_empty() && !page1_infos.is_empty());

    renderer.legacy_vertices_p1.borrow_mut().clear();
    let mut verts = Vec::new();
    let text = format!("{old_ch}{new_ch}");
    let palette = Color::standard_palette();
    renderer.push_block_output_text(&mut verts, paint(&renderer, &text, &palette));

    // The row emitted quads on BOTH streams.
    let main_uvs = quad_uvs(&verts);
    let p1_uvs = quad_uvs(&renderer.legacy_vertices_p1.borrow());
    assert_eq!(
        main_uvs.len(),
        1,
        "the page-0 glyph steps the main stream; got {main_uvs:?}"
    );
    assert!(
        !p1_uvs.is_empty(),
        "the page-1 glyph must land in the bypass stream"
    );
    // Stream contents are page-pure: main UVs sit only in page-0 slots,
    // bypass UVs only in page-1 slots.
    for uv in &main_uvs {
        assert!(
            uv_in_any(*uv, &page0_infos),
            "main stream UV {uv:?} must live in a page-0 glyph slot"
        );
    }
    for uv in &p1_uvs {
        assert!(
            uv_in_any(*uv, &page1_infos),
            "bypass UV {uv:?} must live in a page-1 glyph slot"
        );
    }
}

/// Two-frame replay guard (plan §3.5, review P1): baking a styled row that
/// contains a page-1 glyph stores BOTH streams in the cache entry, and the
/// bypass stream receives the page-1 quads on EVERY replay — the first AND
/// the second. Red pre-fix (Bypass-only bake): the entry stores page-0 only,
/// so after the bake frame every replay drops the page-1 glyph.
#[test]
fn styled_cache_replay_keeps_page_one_glyphs() {
    let Some(mut renderer) = renderer_with_small_atlas() else {
        return;
    };
    let (old_ch, new_ch) = warm_old_and_new_glyphs(&mut renderer);
    let text = format!("{old_ch}{new_ch}");
    let palette = Color::standard_palette();

    let source: Arc<str> = Arc::from(text.as_str());
    // CacheKeyInput carries Arcs (not Copy) — a factory rebuilds it per
    // frame call with fresh Arc clones (identity guards must stay the SAME
    // allocations across frames, which Arc::clone preserves).
    let make_key = |renderer: &MetalRenderer| CacheKeyInput {
        pane_session_id: 1,
        block_id: 7,
        line_idx: 0,
        chunk_idx: 0,
        render_generation: renderer.styled_cache_generation(),
        palette_fingerprint: 0,
        source: Some(Arc::clone(&source)),
        styled: None,
    };
    let cache = std::cell::RefCell::new(StyledLineCache::new());

    // The cache key `push_block_output_text_cached` derives from the
    // CacheKeyInput + paint (mirror of the construction in style.rs) so the
    // test can probe the entry's stored streams directly.
    let fallback = [0.9f32, 0.9, 0.9, 1.0];
    let canvas = [0.1f32, 0.1, 0.2, 1.0];
    let cache_key = crate::paint::styled_line_cache::StyledLineCacheKey {
        pane_session_id: 1,
        block_id: 7,
        line_idx: 0,
        chunk_idx: 0,
        cols: 40,
        char_offset: 0,
        text_len: text.len() as u32,
        render_generation: renderer.styled_cache_generation(),
        palette_fingerprint: 0,
        fallback_fg: fallback.map(|c| c.to_bits()),
        canvas: canvas.map(|c| c.to_bits()),
    };

    // Frame 1 — bake (cache miss): the entry must store BOTH streams and
    // the bypass must carry the page-1 quads.
    renderer.legacy_vertices_p1.borrow_mut().clear();
    let mut verts = Vec::new();
    renderer.push_block_output_text_cached(
        &mut verts,
        paint(&renderer, &text, &palette),
        make_key(&renderer),
        &cache,
    );
    let hit = cache
        .borrow_mut()
        .lookup(&cache_key, &source, None)
        .expect("first call must have baked the entry");
    assert!(
        !hit.vertices.is_empty() && !hit.page1_vertices.is_empty(),
        "cache entry must hold BOTH streams (main {} floats, page1 {} floats)",
        hit.vertices.len(),
        hit.page1_vertices.len()
    );
    let baked_bypass = renderer.legacy_vertices_p1.borrow().clone();
    assert!(
        !baked_bypass.is_empty(),
        "the bake frame itself must show the page-1 glyphs"
    );

    // Frames 2 and 3 — replays (cache hits). The bypass must receive the
    // page-1 quads on EVERY replay, identical each time ("only appears
    // once" defect = empty or shrinking bypass on replay 2+).
    for frame in [2usize, 3usize] {
        renderer.legacy_vertices_p1.borrow_mut().clear();
        let mut verts = Vec::new();
        renderer.push_block_output_text_cached(
            &mut verts,
            paint(&renderer, &text, &palette),
            make_key(&renderer),
            &cache,
        );
        let replay = renderer.legacy_vertices_p1.borrow().clone();
        assert_eq!(
            replay.len(),
            baked_bypass.len(),
            "replay {frame} must re-emit the page-1 quads"
        );
        assert!(
            replay == baked_bypass,
            "replay {frame} bypass must match the bake"
        );
        // The main stream replays the entry's page-0 stream (unchanged size).
        assert_eq!(quad_uvs(&verts).len(), 1, "replay {frame} main stream");
    }
}
