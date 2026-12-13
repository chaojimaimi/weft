use std::collections::HashMap;

use crate::block_component::BlockTone;
use crate::paint::block_view::layout_pass::LaidRow;
use crate::paint::primitives::push_quad;
use crate::renderer::MetalRenderer;
use weft_core::blocks::BlockId;

#[derive(Clone, Copy)]
pub(super) struct BlockSurfacePaint {
    pub(super) left: f32,
    pub(super) right: f32,
    pub(super) content_bottom: f32,
    pub(super) scroll_px: f32,
    pub(super) pitch: f32,
    pub(super) header_height: f32,
    pub(super) clip_top: f32,
    pub(super) clip_bottom: f32,
    pub(super) scale: f32,
    pub(super) background_uv: [f32; 4],
}

#[derive(Clone, Copy)]
pub(super) struct BlockSurfaceState {
    pub(super) scroll_px: f32,
    pub(super) header_height: f32,
    pub(super) hovered: Option<BlockId>,
    pub(super) selected: Option<BlockId>,
}

#[derive(Clone, Copy)]
pub(super) struct BlockSurfaceColors {
    background: [f32; 4],
    foreground: [f32; 4],
    accent: [f32; 4],
    error: [f32; 4],
    warning: [f32; 4],
    opacity: f32,
    hovered: Option<BlockId>,
    selected: Option<BlockId>,
}

fn blend(base: [f32; 4], tint: [f32; 4], amount: f32) -> [f32; 4] {
    [
        base[0] * (1.0 - amount) + tint[0] * amount,
        base[1] * (1.0 - amount) + tint[1] * amount,
        base[2] * (1.0 - amount) + tint[2] * amount,
        1.0,
    ]
}

pub(super) fn block_surface_colors(
    renderer: &MetalRenderer,
    state: BlockSurfaceState,
) -> BlockSurfaceColors {
    let ui = crate::ui_tokens::UiColors::from_theme(&renderer.theme)
        .with_increase_contrast(renderer.increase_contrast);
    BlockSurfaceColors {
        background: crate::paint::primitives::color_to_normalized(renderer.theme.background),
        foreground: crate::paint::primitives::color_to_normalized(renderer.theme.foreground),
        accent: crate::paint::primitives::color_to_normalized(renderer.theme.accent),
        error: crate::paint::primitives::color_to_normalized(ui.error),
        warning: crate::paint::primitives::color_to_normalized(ui.warning),
        opacity: renderer.opacity,
        hovered: state.hovered,
        selected: state.selected,
    }
}

pub(super) fn block_surface_color(
    colors: BlockSurfaceColors,
    block_id: BlockId,
    tone: BlockTone,
) -> [f32; 4] {
    let mut color = blend(
        colors.background,
        colors.foreground,
        if block_id.0.is_multiple_of(2) {
            0.024
        } else {
            0.014
        },
    );
    // PLAN_v1.13.16: 只有 Error 混 error tint、Warning 混 warning tint;
    // Cancelled(130/141)与 Success 一样保持中性斑马底,不混任何 tint。
    if tone == BlockTone::Error {
        color = blend(color, colors.error, 0.12);
    } else if tone == BlockTone::Warning {
        color = blend(color, colors.warning, 0.07);
    }
    if colors.hovered == Some(block_id) {
        color = blend(color, colors.foreground, 0.045);
    }
    if colors.selected == Some(block_id) {
        color = blend(color, colors.accent, 0.12);
    }
    color[3] = colors.opacity.clamp(0.0, 1.0);
    color
}

pub(super) fn canvas_for(
    canvases: &HashMap<BlockId, [f32; 4]>,
    block_id: Option<BlockId>,
    fallback: [f32; 4],
) -> [f32; 4] {
    block_id
        .and_then(|id| canvases.get(&id).copied())
        .unwrap_or(fallback)
}

pub(super) fn push_block_surfaces(
    renderer: &MetalRenderer,
    vertices: &mut Vec<f32>,
    rows: &[f32],
    row_data: &[LaidRow<'_>],
    overlay_rows: &[crate::paint::block_view::overlay::OverlayChromeRow],
    layout: &crate::layout::BlockViewLayout,
    state: BlockSurfaceState,
) -> HashMap<BlockId, [f32; 4]> {
    let colors = block_surface_colors(renderer, state);
    let (su, sv, suw, svh) = renderer.space_uv();
    let paint = BlockSurfacePaint {
        left: layout.frame_left,
        right: layout.frame_right,
        content_bottom: layout.clip_bottom,
        scroll_px: state.scroll_px,
        pitch: layout.pitch,
        header_height: state.header_height,
        clip_top: layout.clip_top,
        clip_bottom: layout.clip_bottom,
        scale: renderer.scale as f32,
        background_uv: [su, sv + svh, su + suw, sv],
    };
    // v1.20.0 (PLAN_v1200 §4 D5): under the overlay flag the Header rows are
    // absent from the stream; tone rides the overlay chrome rows instead and
    // each block's top bound is extended by the SAME header band px the
    // emission paints (single geometry source — the uniform header_height /
    // pitch pair, no second derivation). Flag OFF: empty slice, zero effect.
    let complete_block_overlay = renderer.complete_block_overlay;
    // BlockTone is PartialEq-only (no Hash) — a tiny Vec beats deriving.
    // First chrome header per block wins (matches the OFF stream's first
    // Header row semantics).
    let mut overlay_tones: Vec<(BlockId, BlockTone)> = Vec::new();
    if complete_block_overlay {
        for chrome in overlay_rows {
            if let (Some(id), Some(params)) = (chrome.block_id, &chrome.header) {
                if !overlay_tones.iter().any(|(seen, _)| seen == &id) {
                    overlay_tones.push((id, params.tone));
                }
            }
        }
    }
    let mut bounds: HashMap<BlockId, (f32, f32, BlockTone)> = HashMap::new();
    for (distance, row) in rows.iter().copied().zip(row_data) {
        // M5-b: Output entries are per-visual-row — the entry's own band
        // sits `chunk_idx` pitches below the pushed (line-top) dist; the
        // per-block bounds union below reassembles the full output band.
        let (id, chunk_y_offset, height, tone) = match row {
            LaidRow::Output {
                block_id: Some(id),
                chunk_idx,
                ..
            } => (
                *id,
                *chunk_idx as f32 * paint.pitch,
                paint.pitch,
                BlockTone::Success,
            ),
            LaidRow::Command {
                block_id, chunks, ..
            } => (
                *block_id,
                0.0,
                chunks.len().max(1) as f32 * paint.pitch,
                BlockTone::Success,
            ),
            LaidRow::Header { block_id, tone, .. } => (*block_id, 0.0, paint.header_height, *tone),
            _ => continue,
        };
        let top = paint.content_bottom - distance + paint.scroll_px + chunk_y_offset;
        let bottom = top + height;
        bounds
            .entry(id)
            .and_modify(|range| {
                range.0 = range.0.min(top);
                range.1 = range.1.max(bottom);
                if tone != BlockTone::Success {
                    range.2 = tone;
                }
            })
            .or_insert((top, bottom, tone));
    }
    // v1.20.0 (D5): flag ON — restore flag-OFF bounds parity. Every block
    // loses its Header entry from the ON stream, so the band is folded back
    // with constant arithmetic: header_top = topmost laid row top −
    // header_height (the band sits directly above the command row, same
    // distances the emission used). Separator/gap segments stay excluded
    // under both flags.
    if complete_block_overlay {
        for (id, range) in bounds.iter_mut() {
            // Every block loses its Header entry from the ON stream, and the
            // topmost laid row is always the command (output rows sit below
            // it), so band top − header_height reproduces the OFF header top
            // exactly for blocks with and without laid output alike.
            range.0 -= paint.header_height;
            if let Some((_, tone)) = overlay_tones.iter().find(|(seen, _)| seen == id) {
                if *tone != BlockTone::Success {
                    range.2 = *tone;
                }
            }
        }
    }

    let mut canvases = HashMap::with_capacity(bounds.len());
    // v1.11.6 (PLAN_v1116 M3, determinism fix): iterate the per-block bands
    // in block-id order instead of HashMap iteration order. Each `HashMap`
    // instance seeds its own RandomState, so iteration order varied run to
    // run — the quad ORDER inside `vertices` differed between consecutive
    // identical builds, which the golden tests' double-build self-proof
    // caught. Bands are disjoint and opaque, so pixel output is unchanged;
    // the sort only pins the byte order down.
    let mut ordered: Vec<(BlockId, f32, f32, BlockTone)> = bounds
        .into_iter()
        .map(|(id, (top, bottom, tone))| (id, top, bottom, tone))
        .collect();
    ordered.sort_by_key(|(id, ..)| id.0);
    for (block_id, top, bottom, tone) in ordered {
        let color = block_surface_color(colors, block_id, tone);
        canvases.insert(block_id, color);
        let y0 = top.max(paint.clip_top);
        let y1 = bottom.min(paint.clip_bottom);
        if y1 <= y0 {
            continue;
        }
        // PLAN_v1.13.16: 左 rail 只给 Error(红)/ Warning(黄);Cancelled
        // (130/141)不画 rail(等值比较分支,天然落入 None)。
        let failed = tone == BlockTone::Error;
        let interrupted = tone == BlockTone::Warning;
        push_quad(
            vertices,
            [paint.left, y0, paint.right, y1],
            paint.background_uv,
            [0.0; 4],
            color,
        );

        let rail_color = if failed {
            Some(colors.error)
        } else if interrupted {
            Some(colors.warning)
        } else {
            None
        };
        if let Some(mut rail) = rail_color {
            rail[3] = 0.95;
            let width = (3.0 * paint.scale).max(2.0);
            push_quad(
                vertices,
                [paint.left, y0, paint.left + width, y1],
                paint.background_uv,
                [0.0; 4],
                rail,
            );
        }
    }
    canvases
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paint::primitives::{
        color_to_normalized, composite_color_over, ensure_minimum_text_contrast,
        text_contrast_ratio,
    };
    use weft_core::config::Theme;

    fn warm_surface_colors(selected: Option<BlockId>) -> (Theme, BlockSurfaceColors) {
        let theme = Theme::weft_warm();
        let colors = BlockSurfaceColors {
            background: color_to_normalized(theme.background),
            foreground: color_to_normalized(theme.foreground),
            accent: color_to_normalized(theme.accent),
            error: color_to_normalized(theme.output.failure),
            warning: color_to_normalized(theme.palette[3]),
            opacity: 1.0,
            hovered: None,
            selected,
        };
        (theme, colors)
    }

    fn assert_surface_contrast(tone: BlockTone, selected: bool, selection: bool) {
        let id = BlockId(2);
        let (theme, colors) = warm_surface_colors(selected.then_some(id));
        let mut canvas = block_surface_color(colors, id, tone);
        if selection {
            let accent = color_to_normalized(theme.accent);
            let background = color_to_normalized(theme.background);
            let selection = [
                accent[0] * 0.35 + background[0] * 0.65,
                accent[1] * 0.35 + background[1] * 0.65,
                accent[2] * 0.35 + background[2] * 0.65,
                0.60,
            ];
            canvas = composite_color_over(selection, canvas);
        }
        let source = color_to_normalized(theme.output.failure);
        let adjusted = ensure_minimum_text_contrast(source, canvas, 7.0);
        assert!(text_contrast_ratio(adjusted, canvas) >= 6.99);
    }

    #[test]
    fn tint_blend_stays_opaque_and_between_inputs() {
        let mixed = blend([0.0, 0.2, 0.4, 1.0], [1.0, 0.6, 0.2, 1.0], 0.25);
        for (actual, expected) in mixed.into_iter().zip([0.25, 0.3, 0.35, 1.0]) {
            assert!((actual - expected).abs() < 1e-6);
        }
    }

    #[test]
    fn block_surface_uses_window_opacity() {
        let id = BlockId(2);
        let (_, mut colors) = warm_surface_colors(None);
        colors.opacity = 0.55;
        let surface = block_surface_color(colors, id, BlockTone::Success);
        assert!((surface[3] - 0.55).abs() < 1e-6);
    }

    #[test]
    fn normal_surface_text_reaches_target_contrast() {
        assert_surface_contrast(BlockTone::Success, false, false);
    }

    #[test]
    fn failed_surface_text_reaches_target_contrast() {
        assert_surface_contrast(BlockTone::Error, false, false);
    }

    /// PLAN_v1.13.16: Ctrl-C/SIGPIPE 块与成功块共用同一中性斑马底 ——
    /// 无 error/warning tint(同 id 下必须逐通道相等)。
    #[test]
    fn cancelled_surface_matches_success_without_tint() {
        let id = BlockId(2);
        let (_, colors) = warm_surface_colors(None);
        assert_eq!(
            block_surface_color(colors, id, BlockTone::Cancelled),
            block_surface_color(colors, id, BlockTone::Success),
            "Cancelled (130/141) must keep the neutral zebra surface, no error/warning tint"
        );
    }

    #[test]
    fn selected_surface_text_reaches_target_contrast() {
        assert_surface_contrast(BlockTone::Success, true, false);
    }

    #[test]
    fn selection_over_failed_selected_surface_reaches_target_contrast() {
        assert_surface_contrast(BlockTone::Error, true, true);
    }
}
