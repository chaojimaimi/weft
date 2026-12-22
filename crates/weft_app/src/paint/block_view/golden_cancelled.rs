//! v1.13.16 评审补测:exit 130 (Ctrl-C) 的 Cancelled golden 场景。
//!
//! Lives in its own `#[path]` file (golden_clip / golden_underlines
//! precedent) — golden_tests.rs sits at the module-size gate. Sees every
//! fixture and helper above through `use super::*`.
//!
//! Locks the v1.13.16 视觉契约(拍板 = A-b)at the vertex level:
//! - 无 3pt 左 rail:surfaces 只给 Error/Warning 画 rail(alpha 0.95),
//!   Cancelled 必须一条都没有;
//! - 无 12% 混底:只有 Error tone 才往斑马底里混 12% error(Warning 7%
//!   warning),Cancelled 保持中性斑马底;
//! - 头部 "exit 130" 用中性淡化色(muted cwd-gray),绝不用 ui.error /
//!   ui.warning。
//!
//! 对照(Failed control):同一场景只把 exit 130 换成 exit 2,三个检测器
//! 必须全部命中 —— 证明扫描本身能抓住 v1.13.16 之前的行为回潮,而不是
//! 恒真断言。

use super::*;

/// S6 `cancelled_exit_130` — single finished block (s5 fixture shape: 3
/// output lines, CWD header) whose exit code is a parameter so the Cancelled
/// golden and its Failed control share one scene builder.
fn s6_model<'a>(
    blocks: &'a [Block],
    palette: &'a [Color; 256],
    diagnose_state: &'a HashMap<BlockId, BlockDiagnoseState>,
) -> BlockViewPaintModel<'a> {
    BlockViewPaintModel {
        blocks,
        live_head_lines: 0,
        region_bottom_y: 600.0,
        cwd: None,
        git_branch: None,
        live: None,
        block_scroll: 0.0,
        viewport_rows: 24,
        block_hovered: None,
        block_selected: None,
        block_action_hovered: None,
        spinner_phase: -1.0,
        find_block_highlight: None,
        find_block_all: None,
        palette,
        cache_namespace: 6,
        block_diagnose_state: diagnose_state,
        ai_configured: false,
        tui_cursor: None,
        tui_cursor_visible: false,
        tui_preedit: None,
        cursor_blink_on: false,
        is_alt: false,
        // Fixed clock: pairs with the fixtures' started_at (same constant).
        now: std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000),
        // Golden fixtures pin the capture track, overlay domain (D9 re-baseline).
        region: None,
    }
}

fn cancelled_scene(exit_code: Option<i32>) -> Block {
    block_literal(
        1,
        "tail -F log.txt",
        Some("/tmp/weft"),
        "line one\nline two\nline three\n",
        exit_code,
    )
}

/// Byte-level scan companion: count quads whose `fg`/`bg` color slot carries
/// EXACTLY `color` (push_quad/push_line copy colors verbatim — see
/// primitives.rs — so the same expressions the paint uses reproduce bit-equal
/// expected colors).
fn count_quads_with_color(verts: &[f32], color: [f32; 4], background_slot: bool) -> usize {
    const VERTEX_FLOATS: usize = 12;
    const QUAD_FLOATS: usize = 6 * VERTEX_FLOATS;
    assert_eq!(
        verts.len() % QUAD_FLOATS,
        0,
        "vertex stream must be a whole number of quads"
    );
    let offset = if background_slot { 8 } else { 4 };
    verts
        .as_chunks::<QUAD_FLOATS>()
        .0
        .iter()
        .filter(|quad| {
            quad[offset] == color[0]
                && quad[offset + 1] == color[1]
                && quad[offset + 2] == color[2]
                && quad[offset + 3] == color[3]
        })
        .count()
}

#[test]
fn golden_cancelled_exit_130() {
    require_metal_or_skip();
    let palette = palette_literal();
    let renderer = renderer_headless();
    let empty = HashMap::new();
    let theme = Theme::weft_dark();

    // Colors exactly as production derives them (same expressions → same
    // f32 bits; push_quad/push_line copy them verbatim into the stream).
    let ui = crate::ui_tokens::UiColors::from_theme(&theme)
        .with_increase_contrast(renderer.increase_contrast);
    let error = crate::paint::primitives::color_to_normalized(ui.error);
    let warning = crate::paint::primitives::color_to_normalized(ui.warning);
    let background = crate::paint::primitives::color_to_normalized(theme.background);
    let foreground = crate::paint::primitives::color_to_normalized(theme.foreground);
    // row_paint::paint_header: Cancelled tone → status_c = cwd_c (muted gray).
    let muted = crate::paint::primitives::derive_cwd_gray(foreground);
    // surfaces.rs rail: tone color with alpha forced to 0.95.
    let rail = |tone: [f32; 4]| [tone[0], tone[1], tone[2], 0.95];
    // surfaces.rs tint chain, replicated verbatim: zebra base =
    // blend(background, foreground, 0.014 | 0.024 by id parity), then
    // Error blends 12% error / Warning blends 7% warning. Both parities
    // covered so the scan survives an id-parity flip.
    let blend = |base: [f32; 4], tint: [f32; 4], amount: f32| {
        [
            base[0] * (1.0 - amount) + tint[0] * amount,
            base[1] * (1.0 - amount) + tint[1] * amount,
            base[2] * (1.0 - amount) + tint[2] * amount,
            1.0,
        ]
    };
    let zebra = |amount: f32| blend(background, foreground, amount);
    let tinted_surfaces = |tone: [f32; 4], tone_amount: f32| {
        [
            blend(zebra(0.014), tone, tone_amount),
            blend(zebra(0.024), tone, tone_amount),
        ]
    };

    // ── Cancelled golden (exit 130): byte baseline + neutrality scans ──
    let blocks = vec![cancelled_scene(Some(130))];
    let model_a = s6_model(&blocks, &palette, &empty);
    let model_b = s6_model(&blocks, &palette, &empty);
    let verts = run_golden(
        "cancelled_exit_130",
        &renderer,
        model_a,
        model_b,
        "3|BlockActionCopy(BlockId(1)),BlockActionFold(BlockId(1)),BlockFold(BlockId(1))",
    );

    // No 3pt error rail quad anywhere in the stream.
    assert_eq!(
        count_quads_with_color(&verts, rail(error), true),
        0,
        "exit 130 must paint NO error rail (surfaces.rs: Cancelled → rail_color None)"
    );
    // No 12% error / 7% warning mixed surface (either zebra parity).
    for tinted in tinted_surfaces(error, 0.12) {
        assert_eq!(
            count_quads_with_color(&verts, tinted, true),
            0,
            "exit 130 must keep the neutral zebra surface, no error tint"
        );
    }
    for tinted in tinted_surfaces(warning, 0.07) {
        assert_eq!(
            count_quads_with_color(&verts, tinted, true),
            0,
            "exit 130 must keep the neutral zebra surface, no warning tint"
        );
    }
    // Nothing red / yellow — including the "exit 130" header glyphs.
    assert_eq!(
        count_quads_with_color(&verts, error, false),
        0,
        "no vertex may paint ui.error for a Cancelled block (header status included)"
    );
    assert_eq!(
        count_quads_with_color(&verts, warning, false),
        0,
        "no vertex may paint ui.warning for a Cancelled block (header status included)"
    );
    // Positive lock: the muted neutral gray DOES paint (the header's
    // metrics/cwd segments and the "exit 130" status share it).
    assert!(
        count_quads_with_color(&verts, muted, false) > 0,
        "the muted cwd-gray must actually paint for a Cancelled block"
    );

    // ── Failed control (exit 2): every detector must fire ──
    // Same scene, real failure: pre-v1.13.16 behavior = red rail + 12% mix
    // + red status text. (The bytes stay unpinned — all_row_types already
    // holds the exit-2 golden.)
    let failed_blocks = vec![cancelled_scene(Some(2))];
    let (failed_verts, _, _) = renderer.build_block_view_vertices(
        s6_model(&failed_blocks, &palette, &empty),
        &mut SelectionHandler::new(),
    );
    assert_eq!(
        count_quads_with_color(&failed_verts, rail(error), true),
        1,
        "control: the Failed scene must paint exactly one error rail band"
    );
    let failed_tint = blend(zebra(0.014), error, 0.12);
    assert!(
        count_quads_with_color(&failed_verts, failed_tint, true) > 0,
        "control: the Failed scene must carry the 12% error-mixed surface"
    );
    assert!(
        count_quads_with_color(&failed_verts, error, false) > 0,
        "control: the Failed scene must paint the red status glyphs"
    );
}
