//! Text rasterization helpers for the Metal renderer.
//!
//! These remain `impl MetalRenderer` methods (A5 strategy b) because they
//! need `&self.atlas` (glyph UV lookup) and `&self.theme` (syntax colors).
//! Splitting them out of `renderer.rs` keeps the main file focused on GPU
//! pipeline + grid rendering; overlay builders in `paint/overlays.rs` call
//! these via the same `self.push_text(...)` syntax with zero call-site edits.

use crate::paint::primitives::push_quad;
use crate::renderer::MetalRenderer;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;
use weft_core::syntax::TokenKind;

/// v1.20.16 (B3): output target of the shared glyph-quad emitter
/// [`MetalRenderer::push_text_with_height_inner`]. The public `push_text*`
/// signatures are UNCHANGED (callers across ~12 files keep passing
/// `&mut Vec<f32>` — they wrap into [`TextVertexSink::Bypass`] internally);
/// only the styled-line bake path constructs [`TextVertexSink::Dual`] so a
/// cache entry stores its page-1 vertices alongside the page-0 ones (a pure
/// copy replay then keeps page-1 glyphs alive on every frame — the
/// "only appears once" defect the sink design closes).
pub(crate) enum TextVertexSink<'a> {
    /// Uncached paths: all page-0 vertices go to one caller-owned stream;
    /// page-1 vertices route to the renderer-held bypass stream
    /// (`legacy_vertices_p1`), which Draw 2 drains with the page-1 bindings.
    Bypass { main: &'a mut Vec<f32> },
    /// Styled-line bake path: page-0 into the entry's main vertex Vec,
    /// page-1 into the entry's page-1 sub-Vec. Both Vecs are CACHE-ENTRY
    /// fields — nothing lands in the renderer bypass during baking.
    Dual {
        main: &'a mut Vec<f32>,
        page1: &'a mut Vec<f32>,
    },
}

impl<'a> TextVertexSink<'a> {
    /// The page-agnostic MAIN stream — background/decoration quads never
    /// sample glyph ink, so they always ride the page-0 stream regardless
    /// of which sink variant is active. A short-lived reborrow: callers
    /// drop it before re-taking `&mut sink` for the glyph emitter.
    pub(crate) fn main(&mut self) -> &mut Vec<f32> {
        match self {
            TextVertexSink::Bypass { main } | TextVertexSink::Dual { main, .. } => main,
        }
    }
}

impl MetalRenderer {
    /// Column width of a character (0 for zero-width combining marks,
    /// 1 for ASCII and ambiguous terminal symbols, 2 for CJK full-width.
    pub(crate) fn char_col_width(c: char) -> usize {
        weft_core::grid::terminal_char_width(c)
    }

    /// Total column width of a string — sum of each char's display width.
    /// Use this instead of `chars().count()` whenever a width/position
    /// calculation must match what `push_text` actually renders (CJK chars
    /// occupy 2 columns each, not 1).
    pub(crate) fn text_col_width(s: &str) -> usize {
        weft_core::grid::terminal_text_width(s)
    }

    /// UV rect of the space glyph (background-only quads need mask 0).
    pub(crate) fn space_uv(&self) -> (f32, f32, f32, f32) {
        self.atlas
            .get(' ')
            .map(|g| {
                let (u, v) = g.uv_origin;
                let (uw, vh) = g.uv_size;
                (u, v, uw, vh)
            })
            .unwrap_or((0.0, 0.0, 0.0, 0.0))
    }

    /// Lay out a string left-to-right, honoring wide-character (CJK) widths.
    /// `max_cols` is a *column* budget (not a character count): a CJK char
    /// consumes 2 columns, ASCII consumes 1. Glyphs must already be in the
    /// atlas (warmed up by the caller). Text exceeding `max_cols` columns is
    /// truncated (callers that need wrapping use `push_text_wrapped`).
    pub(crate) fn push_text(
        &self,
        vertices: &mut Vec<f32>,
        x: f32,
        y: f32,
        text: &str,
        fg: [f32; 4],
        max_cols: usize,
    ) {
        self.push_text_with_height(
            vertices,
            [x, y],
            text,
            fg,
            max_cols,
            self.cell_height() as f32,
            crate::glyph::GlyphStyle::REGULAR,
        );
    }

    /// v1.10.12: `style` selects the atlas face (bold/italic) for the whole
    /// run. UI text (`push_text`) stays regular; block-view history cells
    /// pass their SGR flags-derived style.
    #[allow(clippy::too_many_arguments)] // run geometry + style; mirrors push_text's arity
    pub(crate) fn push_text_with_height(
        &self,
        vertices: &mut Vec<f32>,
        origin: [f32; 2],
        text: &str,
        fg: [f32; 4],
        max_cols: usize,
        glyph_height: f32,
        style: crate::glyph::GlyphStyle,
    ) {
        self.push_text_with_height_inner(
            &mut TextVertexSink::Bypass { main: vertices },
            origin,
            text,
            fg,
            max_cols,
            glyph_height,
            style,
            None,
        );
    }

    /// v1.14.2 (A1): `push_text` with a hard bottom clip line (physical px,
    /// = `content_bottom_y`). Glyph quads fully below the line are skipped;
    /// quads crossing it keep their upper part — bottom edge clamped to the
    /// line, atlas V interpolated proportionally (crop, never stretch).
    #[allow(clippy::too_many_arguments)] // mirrors push_text's arity + clip
    pub(crate) fn push_text_clipped(
        &self,
        vertices: &mut Vec<f32>,
        x: f32,
        y: f32,
        text: &str,
        fg: [f32; 4],
        max_cols: usize,
        clip_bottom: f32,
    ) {
        self.push_text_with_height_inner(
            &mut TextVertexSink::Bypass { main: vertices },
            [x, y],
            text,
            fg,
            max_cols,
            self.cell_height() as f32,
            crate::glyph::GlyphStyle::REGULAR,
            Some(clip_bottom),
        );
    }

    /// Shared emission body of [`Self::push_text_with_height`] and
    /// [`Self::push_text_clipped`]. `clip_bottom: None` = unclipped.
    ///
    /// v1.20.16 (B3): the output target is a [`TextVertexSink`] — the glyph's
    /// atlas page selects the destination stream. Page 0 lands where callers
    /// always expected (their own Vec / the bake entry's main Vec); page 1
    /// goes to the renderer-held bypass stream (`legacy_vertices_p1`) on
    /// Bypass sinks, or to the cache entry's page-1 sub-Vec on Dual sinks.
    #[allow(clippy::too_many_arguments)] // run geometry + style + clip; wraps the two public fns
    pub(crate) fn push_text_with_height_inner(
        &self,
        sink: &mut TextVertexSink<'_>,
        origin: [f32; 2],
        text: &str,
        fg: [f32; 4],
        max_cols: usize,
        glyph_height: f32,
        style: crate::glyph::GlyphStyle,
        clip_bottom: Option<f32>,
    ) {
        let cw = self.cell_width() as f32;
        let [x, y] = origin;
        // v1.12.2 (PLAN_S2_render A3): snap text quad Y edges to integer
        // physical pixels (the whole coordinate chain is already physical —
        // viewport, padding, atlas rasterization). Fractional row origins
        // (pane splits, chrome offsets) otherwise sample the glyph atlas
        // with a subpixel offset → blurry text on Retina. X is deliberately
        // NOT snapped (plan scope: Y only); background/color-block quads
        // are snapped nowhere to avoid vertical seams.
        let y0 = y.floor();
        let y1 = (y + glyph_height).floor();
        // Bypass sinks borrow the renderer's page-1 bypass stream once for
        // the whole run; Dual sinks never touch it (their page-1 Vec is the
        // cache entry's own field).
        let mut page1_bypass = match sink {
            TextVertexSink::Bypass { .. } => Some(self.legacy_vertices_p1.borrow_mut()),
            TextVertexSink::Dual { .. } => None,
        };
        let mut col = 0usize;
        let mut px = x;
        for grapheme in text.graphemes(true) {
            let w = weft_core::grid::terminal_text_width(grapheme);
            if w == 0 {
                continue;
            }
            if col + w > max_cols {
                break; // column budget exhausted
            }
            // v1.13.11 N2.1: shared ladder — multi-scalar graphemes try the
            // cluster atlas first (wide + color ℹ️/⚠️ like the live grid);
            // the FFFD/FF1F lead keeps the transient placeholder semantics
            // when the cluster isn't rasterized yet.
            let glyph = weft_core::grid::terminal_grapheme_glyph(grapheme);
            let Some((g, is_color)) = self.atlas.resolve_grapheme(grapheme, glyph, style) else {
                col += w;
                px += w as f32 * cw;
                continue;
            };
            let (u, v) = g.uv_origin;
            let (uw, vh) = g.uv_size;
            let cell_w = w as f32 * cw;
            // v1.20.16 (B3): the glyph's atlas page selects the sink's
            // destination stream. A page-1 UV under the page-0 binding would
            // sample whichever glyph shares that slot on page 0 — rendering
            // the WRONG character (worse than blank), so the streams must
            // never mix under one draw call.
            let vertices: &mut Vec<f32> = if g.page == 0 {
                match sink {
                    TextVertexSink::Bypass { main } | TextVertexSink::Dual { main, .. } => main,
                }
            } else {
                match sink {
                    TextVertexSink::Bypass { .. } => page1_bypass.as_mut().unwrap(),
                    TextVertexSink::Dual { page1, .. } => page1,
                }
            };
            // v1.14.2 (A1): per-quad bottom crop. The band and its V pairing
            // are identical for every glyph in this run — only u/uw differ.
            let (quad_y1, quad_v1) = match clip_bottom {
                None => (y1, v),
                Some(clip) => {
                    match crate::paint::block_view::clip::crop_bottom(y0, y1, v + vh, v, clip) {
                        crate::paint::block_view::clip::BottomCrop::Below => {
                            col += w;
                            px += cell_w;
                            continue;
                        }
                        crate::paint::block_view::clip::BottomCrop::Full => (y1, v),
                        crate::paint::block_view::clip::BottomCrop::Crop { y1, v1 } => (y1, v1),
                    }
                }
            };
            // v1.10.4: color emoji live in the RGBA color atlas — the shader
            // routes them there via the fg.a=2.0 sentinel (fg itself is
            // meaningless for color glyphs; the color comes from the atlas).
            let fg = if is_color { [0.0, 0.0, 0.0, 2.0] } else { fg };
            push_quad(
                vertices,
                [px, y0, px + cell_w, quad_y1],
                [u, v + vh, u + uw, quad_v1],
                fg,
                [0.0; 4],
            );
            col += w;
            px += cell_w;
        }
    }

    /// Draw one visual row of a prompt line from pre-tokenized spans.
    ///
    /// `line` is the full logical line; `char_start`/`char_end` are the visual
    /// row's char range into it (from PromptVisualRow). Spans come from
    /// `syntax::tokenize_spans(line, true)` — a whole-logical-line
    /// tokenization, so string/command state survives visual wrapping.
    /// `selection` is relative to this visual row (as before).
    #[allow(clippy::too_many_arguments)] // run geometry + syntax state; mirrors push_text_with_height's arity
    pub(crate) fn push_line_spans_on_canvas(
        &self,
        vertices: &mut Vec<f32>,
        origin: [f32; 2],
        line: &str,
        char_start: usize,
        char_end: usize,
        spans: &[(Range<usize>, TokenKind)],
        max_cols: usize,
        canvas: [f32; 4],
        selection: Option<(usize, usize, [f32; 4])>,
    ) {
        let cw = self.cell_width() as f32;
        let [x, y] = origin;
        // v1.12.2 (PLAN_S2_render A3): same Y snap as `push_text_with_height`
        // — this span path directly emits text quads (prompt/input canvas),
        // so it is a third text-quad outlet beside the two named choke
        // points; leaving it fractional would keep prompt text blurry.
        let y0 = y.floor();
        let y1 = (y + self.cell_height() as f32).floor();
        // v1.20.16 (B3): page-1 glyph quads route to the renderer-held
        // bypass stream (same routing as `push_text_with_height_inner`'s
        // Bypass sink — this emitter is the prompt's uncached path).
        let mut page1_bypass = self.legacy_vertices_p1.borrow_mut();
        let mut col = 0usize;
        let mut px = x;
        let mut char_index; // relative to this visual row; set per segment below
        'span_loop: for (range, kind) in spans {
            let seg_start = range.start.max(char_start);
            let seg_end = range.end.min(char_end);
            if seg_start >= seg_end {
                continue;
            }
            // Character offset of this segment within the visual row.
            char_index = seg_start - char_start;
            let seg: String = line
                .chars()
                .skip(seg_start)
                .take(seg_end - seg_start)
                .collect();
            let source_color = crate::paint::primitives::syntax_color(*kind, &self.theme);
            for grapheme in seg.graphemes(true) {
                let grapheme_end = char_index + grapheme.chars().count();
                let background = crate::paint::primitives::text_background_for_range(
                    canvas,
                    selection,
                    char_index..grapheme_end,
                );
                // Note: unlike the grid/block-view paths, this call site is
                // NOT exempted for terminal graphic glyphs (box drawing /
                // block elements). It renders user-typed, syntax-highlighted
                // prompt/command text — readable content — not TUI border
                // cells, so the minimum-contrast boost always applies here.
                let color = crate::paint::primitives::ensure_minimum_text_contrast(
                    source_color,
                    background,
                    self.minimum_contrast,
                );
                let w = weft_core::grid::terminal_text_width(grapheme);
                if w == 0 {
                    char_index = grapheme_end;
                    continue;
                }
                if col + w > max_cols {
                    break 'span_loop;
                }
                // v1.13.11 N2.1: same shared ladder as `push_text_with_height`
                // (regular face only — this path renders user-typed prompt
                // text without SGR face styles).
                let glyph = weft_core::grid::terminal_grapheme_glyph(grapheme);
                if let Some((g, is_color)) =
                    self.atlas
                        .resolve_grapheme(grapheme, glyph, crate::glyph::GlyphStyle::REGULAR)
                {
                    let (u, v) = g.uv_origin;
                    let (uw, vh) = g.uv_size;
                    let cell_w = w as f32 * cw;
                    // v1.10.4: color emoji live in the RGBA color atlas —
                    // same fg.a=2.0 sentinel as `push_text_with_height`.
                    let color = if is_color {
                        [0.0, 0.0, 0.0, 2.0]
                    } else {
                        color
                    };
                    // v1.20.16 (B3): page routing — page-1 UVs must never
                    // sample under the page-0 binding (wrong-glyph risk).
                    let target: &mut Vec<f32> = if g.page == 0 {
                        vertices
                    } else {
                        &mut page1_bypass
                    };
                    push_quad(
                        target,
                        [px, y0, px + cell_w, y1],
                        [u, v + vh, u + uw, v],
                        color,
                        [0.0; 4],
                    );
                    px += cell_w;
                }
                col += w;
                char_index = grapheme_end;
            }
        }
    }
}

// v1.14.2 (A1): the note-card / overlay-IME-anchor pure layout lives in the
// companion file above; re-exported so every existing
// `crate::paint::text::<item>` path (redraw_controller, overlays/note.rs)
// keeps resolving unchanged.
// v1.20.20: note_card_width/NOTE_CARD_TOP_OFFSET 撤出再导出——几何收敛进
// note_card_rect（唯一消费方在 note_layout 内部），外部路径用 note_card_rect。
pub(crate) use note_layout::{
    find_ime_area, note_card_rect, note_display_window, note_editor_ime_area, panel_ime_area,
    NOTE_CARD_ACCENT_STRIPE_W, NOTE_CARD_INNER_PAD, NOTE_CARD_LABEL, NOTE_CARD_LINE_H_CELLS,
    NOTE_CARD_LINE_H_MIN_PX,
};

#[path = "text_anchors.rs"]
mod note_layout;

#[cfg(test)]
mod footer_glyph_probe {
    use super::*;

    // 取证探针 (2026-10-24)：Cmd+Shift+B 历史侧栏 footer 只显示孤字「更」。
    // 待证机制：footer 标签「加载更早」不在任何 warm_atlas 名单里，而
    // push_text 对图集缺失的字形静默跳过但保留步进 —— 于是可见字符集
    // 取决于会话内容碰巧预热过哪些字。两个测试把该契约钉死在顶点层。

    fn headless() -> Option<MetalRenderer> {
        if metal::Device::system_default().is_none() {
            eprintln!("skipping: no Metal device");
            return None;
        }
        Some(MetalRenderer::new_headless_paint(
            weft_core::config::Theme::weft_dark(),
        ))
    }

    /// push_quad = 6 顶点 × 12 float；每 quad 取第 0 顶点的 x0。
    fn quad_x0s(verts: &[f32]) -> Vec<f32> {
        verts
            .chunks(72)
            .filter(|q| q.len() == 72)
            .map(|q| q[0])
            .collect()
    }

    /// v1.20.22 (P1-8, PLAN_v12022 §3.6): the footer label is English and
    /// its glyphs are in the CONSTRUCTION warm list (atlas_warmup consumes
    /// the constant). The probe family re-pins the warm contract against
    /// the new reality:
    /// - lookup-only: an UNWARMED string emits nothing (the OLD Chinese
    ///   label is the fixture — its glyphs left no other warm list, so a
    ///   fresh atlas carries none);
    /// - partial warm: exactly the warmed glyphs emit, at their true slots
    ///   (mixed-script fixture: warmed ASCII + unwarmed CJK);
    /// - full warm: the REAL label emits one quad per glyph at its own
    ///   column slot — the vertex-layer twin of the warm-list contract
    ///   (a warm-list/constant drift is exactly what went red here).
    #[test]
    fn unwarmed_string_emits_zero_quads() {
        let Some(renderer) = headless() else {
            return;
        };
        // The pre-v1.20.22 Chinese label — nothing else warms these glyphs.
        let label = "加载更早";
        for ch in label.chars() {
            assert!(
                renderer.atlas.get(ch).is_none(),
                "{ch} unexpectedly present in a fresh atlas"
            );
        }
        let mut verts = Vec::new();
        renderer.push_text(&mut verts, 100.0, 50.0, label, [1.0; 4], 64);
        assert!(
            quad_x0s(&verts).is_empty(),
            "paint path is lookup-only: an unwarmed label must emit nothing"
        );
    }

    /// Partial-warm contract: a mixed-script run emits ONLY its warmed
    /// glyphs, each at its true CELL slot (ASCII = 1 col, CJK = 2 cols).
    /// "L加o" → L@cell0, o@cell3 (加 advances the pen 2 cells, unwarmed).
    #[test]
    fn partially_warmed_mixed_run_emits_only_warmed_glyphs_at_true_slots() {
        let Some(mut renderer) = headless() else {
            return;
        };
        renderer
            .atlas
            .get_or_rasterize('L', crate::glyph::GlyphStyle::REGULAR)
            .expect("L must rasterize via the latin ladder");
        renderer
            .atlas
            .get_or_rasterize('o', crate::glyph::GlyphStyle::REGULAR)
            .expect("o must rasterize via the latin ladder");
        assert!(
            renderer.atlas.get('加').is_none(),
            "fixture requires 加 unwarmed"
        );
        let x0 = 100.0;
        let cw = renderer.cell_width() as f32;
        let mut verts = Vec::new();
        renderer.push_text(&mut verts, x0, 50.0, "L加o", [1.0; 4], 64);
        let xs = quad_x0s(&verts);
        assert_eq!(
            xs.len(),
            2,
            "exactly the warmed glyphs emit; got x0s={xs:?}"
        );
        assert!((xs[0] - x0).abs() < 0.5, "cell 0: {} vs {}", xs[0], x0);
        let expected = x0 + 3.0 * cw; // L(1 cell) + 加(2 cells) before o
        assert!(
            (xs[1] - expected).abs() < 0.5,
            "cell 3: {} vs expected {}",
            xs[1],
            expected
        );
    }

    /// Full-warm contract on the REAL label: every glyph lands on its own
    /// column slot — INCLUDING spaces, which the warm list covers with the
    /// blank glyph (19 chars = 19 quads; pinned by this test's count). The
    /// construction warm list must cover the whole label — a
    /// constant/warm-list drift makes this red (the lone-「更」artifact
    /// class).
    #[test]
    fn construction_warm_list_covers_footer_label_at_true_slots() {
        let Some(renderer) = headless() else {
            return;
        };
        let label = crate::panel_component::FOOTER_LABEL;
        let glyph_slots: Vec<usize> = (0..label.chars().count()).collect();
        let x0 = 100.0;
        let cw = renderer.cell_width() as f32;
        let mut verts = Vec::new();
        renderer.push_text(&mut verts, x0, 50.0, label, [1.0; 4], 64);
        let xs = quad_x0s(&verts);
        assert_eq!(
            xs.len(),
            glyph_slots.len(),
            "every label glyph must be warm-listed; got {} of {} quads",
            xs.len(),
            glyph_slots.len()
        );
        for (quad, &slot) in xs.iter().zip(&glyph_slots) {
            let expected = x0 + slot as f32 * cw;
            assert!(
                (quad - expected).abs() < 0.5,
                "slot {slot}: {} vs expected {}",
                quad,
                expected
            );
        }
    }
}
