//! v1.20.19 (round-4 UI/UX 首批)：grid 视图滚动条(V-A) + 非活动窗格
//! 变暗 25% 的叠加绘制。
//!
//! 选型来自第 4 轮 UI/UX 列车的 scratch demo（选型记录见
//! `/tmp/weft-rel-12018-demo/`；用户已拍板：V-A 细条 thumb / 25% 压暗 /
//! 只画活动窗格 / thumb 主题派生色 / 恒开无 config / 纯视觉无交互）。
//! 相对 scratch demo 的产线化差异：
//! - 无 env 漏斗（恒开，门控收口在 `draw_overlay_stack` 接线侧）；
//! - thumb 色参数化（主题派生在 draw_overlays 侧做，本模块保持纯几何
//!   无主题依赖）；
//! - 多窗格 track = 活动窗格 rect 右缘（scratch 为单窗格场景）。
//!
//! ① grid 视图滚动条：Block 视图已有滚动条
//!   (`crate::scrollbar_component` + `draw_block_scrollbar`)，grid 视图
//!   现状无。这里在 overlay pass 右缘叠加纯视觉 thumb（无滚轮/拖拽
//!   交互）：4pt 宽圆角半透明 thumb，无轨道。
//! ② 非活动窗格变暗：对 `pane_layouts` 中非 active pane 的矩形叠 25%
//!   半透明黑 rect（改动最小的方案——无需触碰 instance 亮度系数）。

use crate::layout::Rect;

/// grid 视图滚动条 thumb 纯几何(可测)：由轨道矩形 + scrollback 指标推出
/// thumb 矩形。语义与 `scrollbar_component::scrollbar_layout` 一致：
/// total = scrollback_len + num_rows、visible = num_rows、
/// max_scroll = scrollback_len、scroll = scroll_offset(0 = 最新在底部)。
/// 返回 None 表示无需绘制(没有 scrollback 或轨道高度非法)。
pub(crate) fn grid_scrollbar_thumb(
    track: Rect,
    total: usize,
    visible: usize,
    max_scroll: usize,
    scroll: usize,
    min_thumb: f32,
) -> Option<Rect> {
    let [x0, y0, x1, y1] = track;
    let height = y1 - y0;
    if total == 0 || visible >= total || max_scroll == 0 || height <= 0.0 {
        return None;
    }
    let ratio = visible as f32 / total as f32;
    let thumb_h = (height * ratio).max(min_thumb).min(height);
    let travel = (height - thumb_h).max(0.0);
    // scroll_offset 0 = 视口在底部 → thumb 贴轨道底部(y-down 坐标)。
    let scroll_ratio = scroll.min(max_scroll) as f32 / max_scroll as f32;
    let thumb_top = y0 + travel * (1.0 - scroll_ratio);
    let (top, bottom) =
        crate::paint::primitives::snap_physical_rect(thumb_top, thumb_top + thumb_h);
    Some([x0, top, x1, bottom])
}

/// ① grid 视图右缘滚动条绘制原语薄封装。调用点：`draw_overlay_stack`
/// (overlay 顶点缓冲)。V-A 选型无轨道——`track` 只表达几何来源，不绘制；
/// 只推 thumb 圆角 rect。色由调用方传入(主题派生在 draw_overlays 侧)。
///
/// 空 fg → mask=0 → 只画 bg 色；`bg_uv` 是调用方传入的空 glyph UV
/// (`space_uv` 派生,与 draw_block_scrollbar 同源)。
pub(crate) fn push_grid_scrollbar(
    vertices: &mut Vec<f32>,
    track: Rect,
    thumb: Rect,
    color: [f32; 4],
    bg_uv: [f32; 4],
    radius: f32,
) {
    // V-A 选型：轨道不画，只推 thumb 圆角 rect。
    let _ = track; // 占位绑定：轨道按 V-A 选型不绘制（见上注释），参数保留以稳定签名
    crate::paint::primitives::push_rounded_rect(vertices, thumb, radius, color, bg_uv);
}

/// ② 非活动窗格矩形纯函数(可测)：从 pane 布局快照中滤出非 active 的矩形。
pub(crate) fn dim_pane_rects(
    pane_layouts: &[(weft_core::pane_layout::PaneId, Rect)],
    active_pane_id: weft_core::pane_layout::PaneId,
) -> Vec<Rect> {
    pane_layouts
        .iter()
        .filter(|(id, _)| *id != active_pane_id)
        .map(|(_, rect)| *rect)
        .collect()
}

/// ② 对非活动窗格叠 25% 半透明黑 rect。调用点：`draw_overlay_stack`
/// **overlay 栈首**(评审 P2-1：palette/settings/context menu/find/note
/// 都后推先合成——变暗必须最先入栈，模态/提示/分隔线才能保持清晰)。
///
/// radius 0——全幅覆盖无需圆角(`push_rounded_rect` 对 sub-half-pixel
/// radius 退化为 `push_quad`,与 scratch 同一原语路径)。
pub(crate) fn push_pane_dim(vertices: &mut Vec<f32>, rects: &[Rect], bg_uv: [f32; 4]) {
    for &rect in rects {
        // ≈25% 压暗(用户选型)；radius 0 → push_rounded_rect 退化为
        // push_quad,与 scratch 同一原语路径。
        crate::paint::primitives::push_rounded_rect(
            vertices,
            rect,
            0.0,
            [0.0, 0.0, 0.0, 0.25],
            bg_uv,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track() -> Rect {
        [900.0, 20.0, 904.0, 620.0] // 4px wide, 600px tall
    }

    // ---- 逐字移植(scratch demo_overlays.rs;env 漏斗测试按红线 5 排除)----

    #[test]
    fn thumb_absent_without_scrollback() {
        assert!(grid_scrollbar_thumb(track(), 30, 30, 0, 0, 24.0).is_none());
    }

    #[test]
    fn thumb_absent_when_content_fits() {
        // total == visible → 无溢出。
        assert!(grid_scrollbar_thumb(track(), 30, 30, 0, 0, 24.0).is_none());
    }

    #[test]
    fn thumb_at_bottom_when_offset_zero() {
        let thumb = grid_scrollbar_thumb(track(), 150, 30, 120, 0, 24.0).unwrap();
        assert!(
            (thumb[3] - 620.0).abs() < 1.0,
            "thumb bottom = {}",
            thumb[3]
        );
    }

    #[test]
    fn thumb_at_top_when_fully_scrolled() {
        let thumb = grid_scrollbar_thumb(track(), 150, 30, 120, 120, 24.0).unwrap();
        assert!((thumb[1] - 20.0).abs() < 1.0, "thumb top = {}", thumb[1]);
    }

    #[test]
    fn thumb_height_proportional_with_minimum() {
        // 30/150 = 20% of 600 = 120px。
        let thumb = grid_scrollbar_thumb(track(), 150, 30, 120, 0, 24.0).unwrap();
        assert!((thumb[3] - thumb[1] - 120.0).abs() < 1.5);
        // 巨大 scrollback → 命中最小 thumb 高。
        let tiny = grid_scrollbar_thumb(track(), 30_000, 30, 29_970, 0, 24.0).unwrap();
        assert!((tiny[3] - tiny[1] - 24.0).abs() < 1.0);
    }

    #[test]
    fn thumb_edges_are_integer_physical_pixels() {
        // 3/4 处滚动产生分数 thumb_top,必须 snap。
        let thumb = grid_scrollbar_thumb(track(), 151, 30, 120, 90, 24.0).unwrap();
        assert_eq!(thumb[1].fract(), 0.0);
        assert_eq!(thumb[3].fract(), 0.0);
    }

    #[test]
    fn dim_rects_skip_active_pane() {
        let layouts = vec![(weft_core::pane_layout::PaneId(0), [0.0, 0.0, 100.0, 100.0])];
        assert!(dim_pane_rects(&layouts, weft_core::pane_layout::PaneId(0)).is_empty());
        let layouts = vec![
            (weft_core::pane_layout::PaneId(0), [0.0, 0.0, 100.0, 100.0]),
            (
                weft_core::pane_layout::PaneId(1),
                [100.0, 0.0, 200.0, 100.0],
            ),
        ];
        let rects = dim_pane_rects(&layouts, weft_core::pane_layout::PaneId(0));
        assert_eq!(rects, vec![[100.0, 0.0, 200.0, 100.0]]);
    }

    // ---- 新增 3(方案 §3.1.5;M1/M2 变异判别)----

    #[test]
    fn dim_rects_single_pane_tab_is_empty() {
        // 方案 §2 单窗格语义：唯一窗格 == active → 变暗自然 no-op(空 vec)。
        let layouts = vec![(weft_core::pane_layout::PaneId(0), [0.0, 0.0, 500.0, 400.0])];
        assert!(dim_pane_rects(&layouts, weft_core::pane_layout::PaneId(0)).is_empty());
    }

    #[test]
    fn push_pane_dim_pushes_quarter_black_bg() {
        // M2 判别测试：每 quad bg == [0,0,0,0.25](alpha 改 0.0 的变异会红)。
        // radius 0 → push_rounded_rect 退化为单个 push_quad(6 顶点 × 12
        // floats,顶点布局 [x,y,u,v,fg4,bg4],bg 在 [8..12])。
        let layouts = vec![
            (weft_core::pane_layout::PaneId(0), [0.0, 0.0, 100.0, 100.0]),
            (
                weft_core::pane_layout::PaneId(1),
                [100.0, 0.0, 200.0, 100.0],
            ),
        ];
        let rects = dim_pane_rects(&layouts, weft_core::pane_layout::PaneId(0));
        let mut vertices = Vec::new();
        push_pane_dim(&mut vertices, &rects, [0.5, 0.5, 0.5, 0.5]);
        // 1 个非活动窗格 × 6 顶点 × 12 floats。
        assert_eq!(vertices.len(), 6 * 12);
        for v in vertices.chunks(12) {
            assert_eq!(&v[8..12], &[0.0, 0.0, 0.0, 0.25]);
        }
    }

    #[test]
    fn push_grid_scrollbar_passes_thumb_color_through() {
        // M1 判别测试：thumb 顶点 bg 色通道 == 传入色(去主题派生改固定白
        // 的变异会红)。圆角路径的内条 quad 与角扇形 triangle 都把 color
        // 写进 bg 通道,故逐顶点断言成立。
        let mut vertices = Vec::new();
        let color = [0.2, 0.4, 0.6, 0.35];
        push_grid_scrollbar(
            &mut vertices,
            track(),
            [900.0, 500.0, 901.0, 620.0],
            color,
            [0.5, 0.5, 0.5, 0.5],
            2.0,
        );
        assert!(!vertices.is_empty());
        assert_eq!(vertices.len() % 12, 0);
        for v in vertices.chunks(12) {
            assert_eq!(&v[8..12], &color);
        }
    }
}
