//! v1.20.16 (B3) atlas paging suites: page-1 overflow, pixel upload, page-0
//! stability, and per-page binding isolation. Headless only — every atlas is
//! built through `new_with_atlas_size(256)` (explicit size, no env: cargo
//! runs suites in parallel threads and `std::env` is process-global).
//!
//! Semantics note (plan §3.5): page 1 is a FRESH texture whose allocator
//! grows from (0, 0) — the FIRST page-1 glyph landing at the page origin is
//! the correct behavior (the opposite of the withdrawn v1.20.15 "seeded
//! page" scheme; plan §2.1 geometric proof).

use super::{GlyphAtlas, GlyphStyle};
use weft_core::config::FontConfig;

const ATLAS: u32 = 256;
/// First scanned ideograph block (URO — every char wide, PingFang-covered).
const SCAN_BASE: u32 = 0x4E00;
const SCAN_LEN: u32 = 600;

fn small_atlas() -> Option<GlyphAtlas> {
    let device = metal::Device::system_default()?;
    Some(GlyphAtlas::new_with_atlas_size(
        &device,
        &FontConfig::default(),
        1.0,
        ATLAS,
    ))
}

fn wide_ladder_font(atlas: &GlyphAtlas, ch: char) -> font_kit::loaders::core_text::Font {
    super::wide_font_ladder(
        &atlas.cjk_font,
        &atlas.wide_fallback_font,
        &atlas.primary_font,
        &atlas.symbol_font,
        &atlas.menlo_font,
        ch,
    )
    .clone()
}

/// Read back an R8 region of a Shared-storage texture (CPU-visible).
fn read_mask_region(tex: &metal::Texture, x: u32, y: u32, w: u32, h: u32) -> Vec<u8> {
    let mut out = vec![0u8; (w * h) as usize];
    tex.get_bytes(
        out.as_mut_ptr().cast(),
        w as u64,
        metal::MTLRegion {
            origin: metal::MTLOrigin {
                x: x as u64,
                y: y as u64,
                z: 0,
            },
            size: metal::MTLSize {
                width: w as u64,
                height: h as u64,
                depth: 1,
            },
        },
        0,
    );
    out
}

fn slot_px(info: &super::GlyphInfo, atlas_dim: u32) -> (u32, u32, u32, u32) {
    // UVs are pixel-center normalized: uv * dim truncates to the slot origin.
    let x = (info.uv_origin.0 * atlas_dim as f32) as u32;
    let y = (info.uv_origin.1 * atlas_dim as f32) as u32;
    (x, y, info.size.0, info.size.1)
}

/// Scan distinct CJK ideographs until at least one glyph lands on page 1.
/// Returns `(first page-1 char, page-1 glyph count, scanned chars)`.
fn scan_until_page_one(atlas: &mut GlyphAtlas) -> (char, usize, usize) {
    let mut first_p1: Option<char> = None;
    let mut p1_count = 0usize;
    let mut scanned = 0usize;
    for i in 0..SCAN_LEN {
        let ch = char::from_u32(SCAN_BASE + i).expect("URO range is valid scalar space");
        match atlas.get_or_rasterize(ch, GlyphStyle::REGULAR) {
            Some(info) => {
                // Count only ALLOCATED chars — the tail that exhausted both
                // pages is not resolvable by design (documented limit).
                scanned += 1;
                if info.page == 1 {
                    if first_p1.is_none() {
                        first_p1 = Some(ch);
                    }
                    p1_count += 1;
                }
            }
            None => break, // both pages full (documented ~2x capacity limit)
        }
    }
    (
        first_p1.expect("256-atlas must overflow into page 1 within the scan"),
        p1_count,
        scanned,
    )
}

/// 256² atlas + wide CJK scan → new glyphs land on page 1 with in-page UVs
/// and the first one starts at the page origin. Red pre-fix: page 0 full →
/// `get_or_rasterize` returns `None` immediately, `page1_count == 0`.
#[test]
fn atlas_overflows_to_page_one() {
    let Some(mut atlas) = small_atlas() else {
        eprintln!("skipping: no Metal device");
        return;
    };
    let (first_p1, p1_count, scanned) = scan_until_page_one(&mut atlas);
    // Deep overflow: hundreds of glyphs must have fallen through to page 1
    // (a regression that stops at the first page-0 None yields 0).
    assert!(p1_count > 50, "page-1 glyph count: {p1_count}");

    // The first page-1 glyph starts at the page origin (fresh page 1 grows
    // from (0, 0); pixel-center UV of slot (0, 0)).
    let first = atlas
        .get(first_p1)
        .copied()
        .expect("first page-1 glyph must stay resolvable");
    assert_eq!(first.page, 1);
    let half = 0.5 / ATLAS as f32;
    assert!(
        (first.uv_origin.0 - half).abs() < 1e-6 && (first.uv_origin.1 - half).abs() < 1e-6,
        "first page-1 glyph must start at the page origin, got {:?}",
        first.uv_origin
    );

    // Every ALLOCATED glyph stays resolvable through the query ladder
    // (`None` is legal only after BOTH pages fill — the documented limit).
    for i in 0..scanned {
        let ch = char::from_u32(SCAN_BASE + i as u32).unwrap();
        assert!(
            atlas.get(ch).is_some(),
            "allocated glyph U+{:04X} must never become unresolvable",
            ch as u32
        );
    }
    // The 600-char scan exceeds the 2x256² wide-glyph capacity: both pages
    // legitimately fill and the tail returns None (documented behavior —
    // still infinitely better than the pre-B3 first-page-full cliff).
    assert!(
        scanned < SCAN_LEN as usize,
        "600 wide glyphs must exhaust both 256² pages (documented capacity)"
    );
}

/// A page-1 slot read back through the (Shared, CPU-visible) page-1 texture
/// carries the glyph's ink — byte-equal to a fresh rasterization of the
/// same char. Red pre-fix: no page 1 exists / no pixels uploaded.
#[test]
fn atlas_page_one_pixels_uploaded() {
    let Some(mut atlas) = small_atlas() else {
        eprintln!("skipping: no Metal device");
        return;
    };
    let (ch, _, _) = scan_until_page_one(&mut atlas);
    let info = *atlas.get(ch).expect("page-1 glyph must resolve");
    assert_eq!(info.page, 1);
    let tex = atlas
        .page_one_mask_texture()
        .expect("page-1 mask texture must exist after overflow");
    let (x, y, w, h) = slot_px(&info, ATLAS);
    let uploaded = read_mask_region(tex, x, y, w, h);
    assert!(
        uploaded.iter().any(|&p| p > 0),
        "page-1 slot must carry ink (all-zero readback = upload miss)"
    );
    // Byte-equal to the rasterizer's own output for the same char.
    let font = wide_ladder_font(&atlas, ch);
    let expected = GlyphAtlas::rasterize_glyph(
        &font,
        ch,
        atlas.scaled_size,
        info.size.0,
        info.size.1,
        true,
        atlas.primary_descent_px,
        false,
    );
    assert_eq!(uploaded.len(), expected.len());
    assert!(
        uploaded == expected,
        "page-1 slot pixels must equal the glyph's rasterization"
    );
}

/// Behavior guard (expected green before AND after the B3 changes): page-0
/// overflow must not disturb a single pre-existing glyph's layout record —
/// page-0 GlyphInfos stay bit-identical (UV/size/is_color/page==0).
#[test]
fn atlas_page_zero_glyphs_unchanged() {
    let Some(mut atlas) = small_atlas() else {
        eprintln!("skipping: no Metal device");
        return;
    };
    // Snapshot every page-0 entry before the overflow.
    let before: Vec<((char, u8), super::GlyphInfo)> = atlas
        .cache
        .iter()
        .filter(|(_, info)| info.page == 0)
        .map(|(k, info)| (*k, *info))
        .collect();
    assert!(!before.is_empty(), "prewarm must have populated page 0");

    let (_, _, _) = scan_until_page_one(&mut atlas);

    // Every snapshot entry is bit-identical after the overflow.
    for (key, prev) in &before {
        let now = atlas
            .cache
            .get(key)
            .unwrap_or_else(|| panic!("page-0 entry {key:?} vanished after overflow"));
        assert_eq!(now.page, 0, "{key:?} must stay on page 0");
        assert_eq!(
            now.uv_origin.0.to_bits(),
            prev.uv_origin.0.to_bits(),
            "{key:?} uv_origin.x moved"
        );
        assert_eq!(
            now.uv_origin.1.to_bits(),
            prev.uv_origin.1.to_bits(),
            "{key:?} uv_origin.y moved"
        );
        assert_eq!(
            now.uv_size.0.to_bits(),
            prev.uv_size.0.to_bits(),
            "{key:?} uv_size.w moved"
        );
        assert_eq!(
            now.uv_size.1.to_bits(),
            prev.uv_size.1.to_bits(),
            "{key:?} uv_size.h moved"
        );
        assert_eq!(now.size, prev.size, "{key:?} size moved");
        assert_eq!(now.is_color, prev.is_color, "{key:?} is_color moved");
    }
}

/// Pixel-level binding isolation: after the overflow, page 0 still carries
/// 'a's original ink, the page-1 texture carries the new glyph's ink at its
/// own slot, and NEITHER page serves the other's pixels (the v1.20.15
/// overwrite-class regression reads back as cross-page ink). Red pre-fix:
/// page-1 glyph pixels never exist / land in the wrong texture.
#[test]
fn both_pages_glyphs_resolve_through_their_own_bindings() {
    let Some(mut atlas) = small_atlas() else {
        eprintln!("skipping: no Metal device");
        return;
    };
    // 'a' is prewarmed onto page 0; snapshot its slot pixels.
    let a = *atlas
        .get_style('a', GlyphStyle::REGULAR)
        .expect("prewarm must have 'a'");
    assert_eq!(a.page, 0);
    let (ax, ay, aw, ah) = slot_px(&a, ATLAS);
    let a_ink_before = read_mask_region(atlas.texture(), ax, ay, aw, ah);
    assert!(a_ink_before.iter().any(|&p| p > 0), "'a' must have ink");

    let (ch, _, _) = scan_until_page_one(&mut atlas);
    let info = *atlas.get(ch).expect("page-1 glyph must resolve");
    assert_eq!(info.page, 1);

    // Page 0 'a' unchanged after the overflow.
    let a_ink_after = read_mask_region(atlas.texture(), ax, ay, aw, ah);
    assert_eq!(a_ink_before, a_ink_after, "page-0 'a' ink must not move");

    // Page-1 texture: the new glyph's ink at its own slot...
    let font = wide_ladder_font(&atlas, ch);
    let expected = GlyphAtlas::rasterize_glyph(
        &font,
        ch,
        atlas.scaled_size,
        info.size.0,
        info.size.1,
        true,
        atlas.primary_descent_px,
        false,
    );
    let (px, py, pw, ph) = slot_px(&info, ATLAS);
    let p1_tex = atlas.page_one_mask_texture().expect("page-1 exists");
    let p1_ink = read_mask_region(p1_tex, px, py, pw, ph);
    assert_eq!(p1_ink, expected, "page-1 slot must hold the new glyph");

    // ...and the PAGE-0 texture at the new glyph's page-1 UV must NOT hold
    // that ink — sampling page-1 UVs under the page-0 binding (the exact
    // defect split-stream drawing exists to prevent) would produce this
    // region, which belongs to some other page-0 glyph or is blank.
    let p0_cross = read_mask_region(atlas.texture(), px, py, pw, ph);
    assert_ne!(
        p0_cross, p1_ink,
        "page-0 texture must not serve the page-1 glyph's ink"
    );
}
