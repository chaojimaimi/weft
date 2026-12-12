//! v1.20.13 regression suites: a wrap table frozen at an OLD width (rewrap
//! freeze during a live resize) must not collide in the styled-line vertex
//! cache with rows wrapped at the CURRENT width. Companion of `style.rs` via
//! `#[path]`, like `style_n2_tests.rs` — `style.rs` sits close to the
//! 800-line commit gate.
//!
//! - `narrow_wrap_table_then_wide_paints_the_rewrapped_row`  — CJK 93→194
//! - `wide_wrap_table_then_narrow_paints_the_rewrapped_row`  — CJK 194→159
//! - `stale_table_collision_is_not_cjk_specific`             — ASCII 20→60
//! - `same_table_repeat_is_a_cache_hit`                      — control

use super::{BlockOutputTextPaint, CacheKeyInput};
use crate::glyph::GlyphStyle;
use crate::paint::grid_cache::block_line_chunks;
use crate::paint::styled_line_cache::StyledLineCache;
use crate::renderer::MetalRenderer;
use weft_core::config::Theme;
use weft_core::grid::Color;

const CJK: &str = "各位面试官好，我叫李豪，2012 年入行，截止到目前已经做了超过 14 年安全。/ 前 8 年在检测机构和华为，做安全合规测评、公有云安全解决方案，以及云上的一线安全运营；// 近 6 年进到企业里做研发安全；一句话概括：把安全从事后响应，做进研发流程里。";
const ASCII: &str =
    "alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november";

/// Normal block surface color.
const CANVAS: [f32; 4] = [0.02, 0.02, 0.02, 1.0];
/// Hover canvas tint (surfaces.rs block hover) — different key component.
const CANVAS_HOVER: [f32; 4] = [0.06, 0.06, 0.06, 1.0];

/// Headless renderer pre-warmed for every character of `text`. Skips the
/// test on devices without Metal (style_n2_tests.rs precedent).
fn warmed(text: &str) -> Option<MetalRenderer> {
    metal::Device::system_default()?;
    let mut renderer = MetalRenderer::new_headless_paint(Theme::weft_warm());
    for ch in text.chars() {
        renderer.atlas.get_or_rasterize(ch, GlyphStyle::REGULAR);
    }
    Some(renderer)
}

/// Row paint at the local origin. `semantic_text` is the ROW text here;
/// production (`paint_output_row`) passes the whole `line_text`. That
/// difference cannot mask a cache collision — `semantic_text` is locked by
/// the source Arc + `line_idx` — and the cached and direct builds below
/// always share one `paint`, but do not reuse this fixture to test semantic
/// colouring.
fn paint<'a>(
    text: &'a str,
    max_cols: usize,
    palette: &'a [Color; 256],
    canvas: [f32; 4],
) -> BlockOutputTextPaint<'a> {
    BlockOutputTextPaint {
        x: 0.0,
        y: 0.0,
        text,
        semantic_text: text,
        style: None,
        char_offset: 0,
        fallback: [0.9, 0.9, 0.9, 1.0],
        canvas,
        selection: None,
        selection_painted: [0.0; 4],
        max_cols,
        palette,
        row_pitch: 16.0,
        clip_bottom: f32::INFINITY,
    }
}

fn key(source: &std::sync::Arc<str>) -> CacheKeyInput {
    CacheKeyInput {
        pane_session_id: 1,
        block_id: 1,
        line_idx: 0,
        chunk_idx: 0,
        render_generation: 0,
        palette_fingerprint: 0,
        source: Some(std::sync::Arc::clone(source)),
        styled: None,
    }
}

/// Ground truth: the same row built directly, bypassing the cache.
fn direct(
    renderer: &MetalRenderer,
    text: &str,
    max_cols: usize,
    palette: &[Color; 256],
    canvas: [f32; 4],
) -> Vec<f32> {
    let mut out = Vec::new();
    renderer.push_block_output_text(&mut out, paint(text, max_cols, palette, canvas));
    out
}

/// Paint frames around a rewrap freeze, in order:
/// 1. freeze — row 0 of the OLD wrap cached at the new paint width;
/// 2. thaw — table rebuilt at `new_width`, same window: must MISS (text_len
///    distinguishes the rows) and repaint the rewrapped row;
/// 3. hover — canvas tint forces a rebuild, must match its direct build;
/// 4. un-hover — back to the normal canvas: must HIT the thaw entry, never
///    the frozen one (the original defect's comeback path).
fn check(label: &str, line: &str, old_width: usize, new_width: usize, paint_cols: usize) {
    let Some(renderer) = warmed(line) else {
        eprintln!("skip {label}: no Metal device");
        return;
    };
    let palette = Color::standard_palette();
    let source = std::sync::Arc::<str>::from(line);
    let old: Vec<String> = block_line_chunks(line, old_width).collect();
    let new: Vec<String> = block_line_chunks(line, new_width).collect();
    assert_ne!(
        old[0].len(),
        new[0].len(),
        "[{label}] both wraps cut row 0 at the same byte length — no discriminating power"
    );
    let cache = std::cell::RefCell::new(StyledLineCache::new());

    // Frame 1 — freeze: table is the OLD wrap, the window paints at paint_cols.
    let mut frozen = Vec::new();
    renderer.push_block_output_text_cached(
        &mut frozen,
        paint(&old[0], paint_cols, &palette, CANVAS),
        key(&source),
        &cache,
    );
    assert_eq!(
        cache.borrow().misses(),
        1,
        "[{label}] freeze frame must cache"
    );

    // Frame 2 — freeze lifted: table rebuilt at new_width, same window width.
    let mut thawed = Vec::new();
    renderer.push_block_output_text_cached(
        &mut thawed,
        paint(&new[0], paint_cols, &palette, CANVAS),
        key(&source),
        &cache,
    );
    assert_eq!(
        (cache.borrow().hits(), cache.borrow().misses()),
        (0, 2),
        "[{label}] thawed frame must MISS — the two wraps must not collide in the cache"
    );
    assert_eq!(
        thawed,
        direct(&renderer, &new[0], paint_cols, &palette, CANVAS),
        "[{label}] thawed frame must paint the rewrapped row"
    );

    // Frame 3 — hover: canvas tint forces a rebuild under the hover canvas.
    let mut hovered = Vec::new();
    renderer.push_block_output_text_cached(
        &mut hovered,
        paint(&new[0], paint_cols, &palette, CANVAS_HOVER),
        key(&source),
        &cache,
    );
    assert_eq!(
        hovered,
        direct(&renderer, &new[0], paint_cols, &palette, CANVAS_HOVER),
        "[{label}] hover frame must paint the rewrapped row"
    );

    // Frame 4 — un-hover: back to the normal canvas.
    let mut unhovered = Vec::new();
    renderer.push_block_output_text_cached(
        &mut unhovered,
        paint(&new[0], paint_cols, &palette, CANVAS),
        key(&source),
        &cache,
    );
    assert_eq!(
        cache.borrow().hits(),
        1,
        "[{label}] un-hover frame must HIT the thawed entry, not rebuild"
    );
    assert_eq!(
        unhovered,
        direct(&renderer, &new[0], paint_cols, &palette, CANVAS),
        "[{label}] un-hover frame must serve the rewrapped row, never the frozen one"
    );
}

/// Row 0 of ONE wrap painted twice at the same canvas: the second frame is a
/// cache hit reproducing the direct build byte for byte (the fix must not
/// disable the cache).
#[test]
fn same_table_repeat_is_a_cache_hit() {
    let Some(renderer) = warmed(CJK) else {
        eprintln!("skip same_table_repeat_is_a_cache_hit: no Metal device");
        return;
    };
    let palette = Color::standard_palette();
    let source = std::sync::Arc::<str>::from(CJK);
    let rows: Vec<String> = block_line_chunks(CJK, 194).collect();
    let cache = std::cell::RefCell::new(StyledLineCache::new());

    let mut first = Vec::new();
    renderer.push_block_output_text_cached(
        &mut first,
        paint(&rows[0], 194, &palette, CANVAS),
        key(&source),
        &cache,
    );
    assert_eq!(cache.borrow().misses(), 1);

    let mut second = Vec::new();
    renderer.push_block_output_text_cached(
        &mut second,
        paint(&rows[0], 194, &palette, CANVAS),
        key(&source),
        &cache,
    );
    assert_eq!(cache.borrow().hits(), 1);
    assert_eq!(
        second,
        direct(&renderer, &rows[0], 194, &palette, CANVAS),
        "cache hit must reproduce the direct build byte for byte"
    );
}

#[test]
fn narrow_wrap_table_then_wide_paints_the_rewrapped_row() {
    check("narrow->wide @194", CJK, 93, 194, 194);
}

#[test]
fn wide_wrap_table_then_narrow_paints_the_rewrapped_row() {
    check("wide->narrow @159", CJK, 194, 159, 159);
}

#[test]
fn stale_table_collision_is_not_cjk_specific() {
    check("ascii 20->60 @60", ASCII, 20, 60, 60);
}
