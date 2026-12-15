//! Offscreen-texture capacity tests for `paint/metal_backend/mod.rs`,
//! extracted to keep the production file under the 800-line architecture
//! gate (repo convention: `pty.rs` -> `pty/tests.rs`). Renamed from the
//! inline module `offscreen_capacity_tests` so the filename lands in the
//! gate's `*/tests.rs` exemption glob.

use super::{
    ceil_to_capacity_step, offscreen_blit_size, present_wait_should_warn,
    render_viewport_for_target, scroll_blit_chunks,
};
use crate::renderer::MetalRenderer;
use weft_core::config::Theme;

/// Mirror the golden skip precedent: no Metal device (CI without GPU)
/// skips instead of failing.
fn headless_or_skip() -> Option<MetalRenderer> {
    metal::Device::system_default()?;
    Some(MetalRenderer::new_headless_paint(Theme::weft_dark()))
}

fn texture_dims(renderer: &MetalRenderer) -> (u64, u64) {
    let cache = renderer.offscreen_texture.borrow();
    let tex = cache
        .as_ref()
        .expect("ensure_offscreen_texture must have allocated");
    (tex.width(), tex.height())
}

#[test]
fn capacity_step_rounds_up_to_256px() {
    assert_eq!(ceil_to_capacity_step(0.0), 256);
    assert_eq!(ceil_to_capacity_step(1.0), 256);
    assert_eq!(ceil_to_capacity_step(256.0), 256);
    assert_eq!(ceil_to_capacity_step(257.0), 512);
    assert_eq!(ceil_to_capacity_step(840.0), 1024);
    assert_eq!(ceil_to_capacity_step(600.0), 768);
}

#[test]
fn render_viewport_is_viewport_for_capacity_and_target_for_fallback() {
    // Capacity-sized offscreen: NDC maps exactly over the viewport —
    // this is the B3-1 anti-stretch guarantee for set_viewport.
    let vp = render_viewport_for_target((840.0, 600.0), (1024.0, 768.0));
    assert_eq!((vp.originX, vp.originY), (0.0, 0.0));
    assert_eq!((vp.width, vp.height), (840.0, 600.0));
    // Drawable fallback (vp_mismatch frame): clamps to the drawable —
    // identical to the pre-B3-1 default full-target viewport, so the
    // async-lag frame's behavior is unchanged.
    let vp2 = render_viewport_for_target((840.0, 600.0), (800.0, 500.0));
    assert_eq!((vp2.width, vp2.height), (800.0, 500.0));
}

#[test]
fn blit_region_is_viewport_scoped_never_capacity() {
    // A retained oversized texture must never inflate the copy…
    assert_eq!(
        offscreen_blit_size((840.0, 600.0), (2048.0, 1536.0)),
        (840, 600)
    );
    // …and the live-resize drawable clamp is preserved.
    assert_eq!(
        offscreen_blit_size((840.0, 600.0), (800.0, 500.0)),
        (800, 500)
    );
}

/// The B3-1 core scenario: shrink keeps the texture (no realloc, no
/// forced rebuild), growth within capacity keeps it too (but forces one
/// full redraw for the newly exposed region), and only growth beyond the
/// capacity reallocates.
#[test]
fn offscreen_capacity_survives_shrink_and_grows_only_when_insufficient() {
    let Some(mut renderer) = headless_or_skip() else {
        eprintln!("skipping offscreen capacity test: no Metal device available");
        return;
    };
    renderer.viewport = (840.0, 600.0);
    assert!(renderer.ensure_offscreen_texture());
    assert_eq!(texture_dims(&renderer), (1024, 768));
    renderer.force_full_grid.set(false);

    // Shrink: capacity retained, no rebuild, valid region tracked.
    renderer.viewport = (400.0, 300.0);
    assert!(renderer.ensure_offscreen_texture());
    assert_eq!(
        texture_dims(&renderer),
        (1024, 768),
        "shrink must not realloc"
    );
    assert!(
        !renderer.force_full_grid.get(),
        "shrink keeps the rendered top-left valid"
    );
    assert_eq!(renderer.offscreen_dims.get(), (400.0, 300.0));

    // Grow within capacity: no realloc, but the new region was never
    // rendered → exactly one forced rebuild.
    renderer.viewport = (1000.0, 700.0);
    assert!(renderer.ensure_offscreen_texture());
    assert_eq!(
        texture_dims(&renderer),
        (1024, 768),
        "in-capacity growth must not realloc"
    );
    assert!(
        renderer.force_full_grid.get(),
        "region growth into unrendered texture must force a full redraw"
    );
    renderer.force_full_grid.set(false);

    // Grow beyond capacity: realloc at the new rounded capacity.
    renderer.viewport = (1500.0, 900.0);
    assert!(renderer.ensure_offscreen_texture());
    assert_eq!(texture_dims(&renderer), (1536, 1024));
    assert!(
        renderer.force_full_grid.get(),
        "realloc forces full redraw (undefined content)"
    );
    assert_eq!(renderer.offscreen_dims.get(), (1500.0, 900.0));
}

// ── v1.18.2 WP3 (PLAN_v1182 §4-A2): grid_force_full attribution latch ──
// Truth table for the one-shot bit the frame line carries: armed by every
// force_full_grid_redraw() call, read-and-cleared at the draw_overlays
// counters assembly (simulated here by the same Cell::replace the
// production site runs). The consumption op mirrors
// draw_present_frame verbatim (`self.grid_force_full_pending
// .replace(false)`); the draw path itself cannot run headless (needs a
// live drawable), so the latch wiring is pinned at this seam instead.

/// Consume the attribution bit exactly as draw_present_frame does.
fn consume_grid_force_full(renderer: &MetalRenderer) -> bool {
    renderer.grid_force_full_pending.replace(false)
}

#[test]
fn grid_force_full_latch_arms_once_then_clears() {
    let Some(renderer) = headless_or_skip() else {
        eprintln!("skipping grid_force_full latch test: no Metal device available");
        return;
    };
    // 未置位帧恒 false: no request armed → first draw reads false…
    assert!(!consume_grid_force_full(&renderer));
    // …and so does every following draw.
    assert!(!consume_grid_force_full(&renderer));

    // 置位→首帧 true: one force_full_grid_redraw() request arms the latch;
    // the FIRST draw after it carries the bit (and the pre-existing
    // force_full_grid rebuild flag is still set — unchanged semantics).
    renderer.force_full_grid_redraw();
    assert!(renderer.force_full_grid.get());
    assert!(
        consume_grid_force_full(&renderer),
        "first draw after request"
    );

    // 自动清零→次帧 false: the consumption itself disarms — the next
    // draw is an incremental frame again.
    assert!(
        !consume_grid_force_full(&renderer),
        "second draw auto-clears"
    );

    // 多次置位幂等: two requests before one draw collapse into a single
    // `true` frame (re-arming does not stack), then back to false.
    renderer.force_full_grid_redraw();
    renderer.force_full_grid_redraw();
    assert!(
        consume_grid_force_full(&renderer),
        "re-armed latch reads true once"
    );
    assert!(!consume_grid_force_full(&renderer));
}

// ── v1.18.2 WP4 (PLAN_v1182 §4-A3): drag present wait threshold ─────
// The gesture serialized present blocks on `wait_until_completed`; the
// probe warns past 8ms (= half the 16.7ms frame budget, plan §3 G2 row).
// The threshold is a pure predicate — this truth table IS the plan's
// regression surface for the "拖拽波 gate 段" branch (b), since a real
// drag gesture cannot be synthesized headless.

#[test]
fn present_wait_threshold_warns_from_half_frame_budget() {
    // 0ms: a wait that returned instantly (GPU already finished) — silent.
    assert!(!present_wait_should_warn(0));
    // Boundary: 7ms stays under the half-budget threshold, 8ms is the
    // first warn, 9ms keeps warning (>= comparison, not >).
    assert!(!present_wait_should_warn(7));
    assert!(present_wait_should_warn(8));
    assert!(present_wait_should_warn(9));
    // A pathological stall (multi-frame wait) must be loud too.
    assert!(present_wait_should_warn(500));
    assert!(present_wait_should_warn(u128::MAX));
}

// ── v1.20.15 B2: disjoint scroll-blit chunking ──────────────────────
// A same-texture copyFromTexture with overlapping src/dst is undefined
// per the Metal spec; `scroll_blit_chunks` splits it into per-chunk
// copies that never overlap.

#[test]
fn scroll_blit_chunks_truth_table() {
    // Δ=16, vp=100 → 6 chunks, last one 4px (100-16=84 surviving rows).
    // src = dst + Δ throughout, dst ascending.
    assert_eq!(
        scroll_blit_chunks(16, 100),
        vec![
            (16, 0, 16),
            (32, 16, 16),
            (48, 32, 16),
            (64, 48, 16),
            (80, 64, 16),
            (96, 80, 4),
        ]
    );
    // Δ covers more than half the viewport → exactly one disjoint chunk.
    assert_eq!(scroll_blit_chunks(60, 100), vec![(60, 0, 40)]);
    // Δ == 0: nothing to move.
    assert!(scroll_blit_chunks(0, 100).is_empty());
    // Δ >= vp: nothing survives the scroll — no blit (old code's
    // `delta_px < vp_h` gate, now folded into the chunk function).
    assert!(scroll_blit_chunks(100, 100).is_empty());
    assert!(scroll_blit_chunks(120, 100).is_empty());
}

#[test]
fn scroll_blit_chunks_never_overlap() {
    // xorshift64* with a fixed seed: the property sweep stays reproducible
    // (no external rng dependency).
    let mut state: u64 = 0x243F_6A88_85A3_08D3;
    let mut next = move || {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        state.wrapping_mul(0x2545_F491_4F6C_DD1D)
    };
    for _ in 0..500 {
        let viewport_h = 1 + next() % 2048;
        let delta_px = next() % (viewport_h + 1); // 0..=viewport_h
        let chunks = scroll_blit_chunks(delta_px, viewport_h);
        if delta_px == 0 || delta_px >= viewport_h {
            assert!(
                chunks.is_empty(),
                "delta {delta_px} of vp {viewport_h} must not blit"
            );
            continue;
        }
        let mut covered = 0u64;
        let mut prev: Option<(u64, u64)> = None; // (dst_y, height)
        for &(src_y, dst_y, height) in &chunks {
            assert!(height > 0 && height <= delta_px, "chunk height {height}");
            assert_eq!(
                src_y,
                dst_y + delta_px,
                "src must sit exactly delta below dst"
            );
            // Same-texture disjointness: the copy's src region starts at
            // or after its dst region ends.
            assert!(
                src_y >= dst_y + height,
                "chunk ({src_y}, {dst_y}, {height}) overlaps itself"
            );
            assert!(src_y + height <= viewport_h, "src escapes the viewport");
            match prev {
                None => assert_eq!(dst_y, 0, "dst coverage must start at 0"),
                Some((prev_dst, prev_h)) => {
                    assert!(dst_y > prev_dst, "dst must ascend");
                    assert_eq!(dst_y, prev_dst + prev_h, "dst coverage must be contiguous");
                }
            }
            prev = Some((dst_y, height));
            covered += height;
        }
        assert_eq!(
            covered,
            viewport_h - delta_px,
            "dst union must tile exactly [0, vp-Δ)"
        );
    }
}
