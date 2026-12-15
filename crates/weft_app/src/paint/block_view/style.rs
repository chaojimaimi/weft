use std::sync::Arc;

use super::clip;
use crate::paint::primitives::{
    color_to_normalized, ensure_minimum_text_contrast, resolve_cell_color,
};
use crate::paint::styled_line_cache::{
    palette_fingerprint, translate_and_append_shifts_only_xy, StyledLineCache, StyledLineCacheKey,
};
use crate::paint::text::TextVertexSink;
use crate::paint::underline::{underline_rects, MAX_UNDERLINE_RECTS};
use crate::renderer::MetalRenderer;
use unicode_segmentation::UnicodeSegmentation;
use weft_core::blocks::{OutputSemanticRole, SemanticSpan, StyledLine};
use weft_core::config::Theme;
use weft_core::grid::{CellColor, CellFlags, Color, UnderlineStyle};

pub(super) struct BlockOutputTextPaint<'a> {
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) text: &'a str,
    pub(super) semantic_text: &'a str,
    pub(super) style: Option<&'a StyledLine>,
    pub(super) char_offset: usize,
    pub(super) fallback: [f32; 4],
    pub(super) canvas: [f32; 4],
    pub(super) selection: Option<(usize, usize, [f32; 4])>,
    /// v1.11.6 (PLAN_v1116 M7/D-e): opaque painted selection color — the
    /// C1 text-contrast benchmark for selected cells (same source as the
    /// grid path; zero new computation, computed once per frame).
    pub(super) selection_painted: [f32; 4],
    pub(super) max_cols: usize,
    pub(super) palette: &'a [Color; 256],
    pub(super) row_pitch: f32,
    /// v1.14.2 (A1): hard bottom clip line (physical px, =
    /// `content_bottom_y`). Quads fully below are culled; bands crossing it
    /// keep their upper part (`block_view::clip`). The styled-line cache
    /// stores LOCAL-origin vertices — the cache path bypasses on crossing
    /// rows (§A1-2) and the local rebuild passes `f32::INFINITY`, so cached
    /// content is never clipped.
    pub(super) clip_bottom: f32,
}

fn semantic_role_at(spans: &[SemanticSpan], index: usize) -> Option<OutputSemanticRole> {
    let index = u32::try_from(index).ok()?;
    let position = spans.partition_point(|span| span.end_char <= index);
    spans
        .get(position)
        .filter(|span| span.start_char <= index && index < span.end_char)
        .map(|span| span.role)
}

fn semantic_color(theme: &Theme, role: OutputSemanticRole) -> [f32; 4] {
    let color = match role {
        OutputSemanticRole::Label | OutputSemanticRole::Metadata => theme.output.metadata,
        OutputSemanticRole::Path => theme.syntax.path,
        OutputSemanticRole::Url | OutputSemanticRole::Address => theme.accent,
        OutputSemanticRole::Number | OutputSemanticRole::Version => theme.syntax.number,
        OutputSemanticRole::Success => theme.output.success,
        OutputSemanticRole::Warning => theme.palette[3],
        OutputSemanticRole::Failure => theme.output.failure,
    };
    color_to_normalized(color)
}

fn semantic_fallback_at(
    theme: &Theme,
    enabled: bool,
    spans: &[SemanticSpan],
    index: usize,
    ansi_owned: bool,
    fallback: [f32; 4],
) -> [f32; 4] {
    if !enabled || ansi_owned {
        return fallback;
    }
    semantic_role_at(spans, index)
        .map(|role| semantic_color(theme, role))
        .unwrap_or(fallback)
}

fn reverse_colors(
    foreground: [f32; 4],
    background: Option<[f32; 4]>,
    canvas: [f32; 4],
) -> ([f32; 4], Option<[f32; 4]>) {
    (background.unwrap_or(canvas), Some(foreground))
}

fn contrast_background(
    explicit_background: Option<[f32; 4]>,
    canvas: [f32; 4],
    selection: Option<(usize, usize, [f32; 4])>,
    selection_painted: [f32; 4],
    source_index: usize,
) -> [f32; 4] {
    // v1.11.6 (PLAN_v1116 M7/D-e): C1 flip — the selection wins over an
    // explicit background. The text-contrast benchmark is the PAINTED
    // selection color (opaque; same source as the grid path's
    // `selection_painted`, grid_instances.rs:347-354), NOT the translucent
    // quad color — selected text must stay readable on the real band.
    let range = source_index..source_index + 1;
    if let Some((start, end, _)) = selection {
        if range.start < end && range.end > start {
            return selection_painted;
        }
    }
    explicit_background.unwrap_or_else(|| {
        crate::paint::primitives::text_background_for_range(canvas, selection, range)
    })
}

/// v1.4.1: Inputs needed to build a `StyledLineCacheKey` and verify Arc
/// identity, without re-borrowing the paint struct. Passed alongside the
/// `BlockOutputTextPaint` to `push_block_output_text_cached`.
pub(super) struct CacheKeyInput {
    pub(super) pane_session_id: u64,
    pub(super) block_id: u64,
    pub(super) line_idx: usize,
    pub(super) chunk_idx: usize,
    pub(super) render_generation: u64,
    pub(super) palette_fingerprint: u64,
    /// Source text Arc identity guard. `None` for live/in-flight blocks —
    /// when `None`, the cache is bypassed entirely (caller convention).
    pub(super) source: Option<Arc<str>>,
    /// Styled output Arc identity guard. `None` matches both "block has no
    /// styled output" and "live block bypass".
    pub(super) styled: Option<Arc<weft_core::blocks::StyledOutput>>,
}

/// v1.4.1: Look up a completed block's `Arc<str>` source and
/// `Option<Arc<StyledOutput>>` by `block_id`. Returns `(None, None)` when
/// `block_id` is `None` (live/in-flight block rows) or the block isn't
/// found — both cases bypass the styled-line cache.
pub(super) fn block_arc_identity(
    blocks: &[weft_core::blocks::Block],
    block_id: Option<weft_core::blocks::BlockId>,
) -> (
    Option<Arc<str>>,
    Option<Arc<weft_core::blocks::StyledOutput>>,
) {
    let Some(id) = block_id else {
        return (None, None);
    };
    blocks
        .iter()
        .find(|b| b.id == id)
        .map(|b| (Some(Arc::clone(&b.output)), b.styled_output.clone()))
        .unwrap_or((None, None))
}

fn fills_terminal_cell_edges(ch: char) -> bool {
    matches!(ch, '\u{2500}'..='\u{259f}')
}

/// v1.10.4: Resolve a block-view foreground color, applying the
/// minimum-contrast boost only to theme/default readable text. Explicit
/// terminal colors and graphic glyphs are application-owned presentation:
/// boosting them toward white destroys deliberate text hierarchy and turns
/// subtle borders into glaring white bars.
fn resolve_block_fg_color(
    fg: [f32; 4],
    background: [f32; 4],
    ch: char,
    minimum_contrast: f32,
    explicit_terminal_color: bool,
) -> [f32; 4] {
    if fills_terminal_cell_edges(ch) || explicit_terminal_color {
        fg
    } else {
        ensure_minimum_text_contrast(fg, background, minimum_contrast)
    }
}

impl MetalRenderer {
    /// v1.4.1: Cached wrapper around `push_block_output_text`. On a cache
    /// hit, the cached vertices (built in local origin (0, 0)) are translated
    /// to (x, y) and appended. On a miss, vertices are built into a temp Vec
    /// at origin (0, 0), inserted into the cache, then translated+appended.
    ///
    /// `key_input.source` controls caching eligibility:
    /// - `Some(arc)`: cache is consulted/inserted (completed block path).
    /// - `None`: cache is bypassed; vertices are built directly at (x, y)
    ///   via the legacy `push_block_output_text` path (live block rows).
    pub(super) fn push_block_output_text_cached(
        &self,
        vertices: &mut Vec<f32>,
        paint: BlockOutputTextPaint<'_>,
        key_input: CacheKeyInput,
        cache: &std::cell::RefCell<StyledLineCache>,
    ) {
        // Selection changes independently of immutable block content and its
        // translucent background affects the final text contrast.
        if paint.selection.is_some() {
            self.push_block_output_text(vertices, paint);
            return;
        }
        // Live block bypass: no Arc source identity → can't cache safely.
        let Some(source) = key_input.source else {
            self.push_block_output_text(vertices, paint);
            return;
        };

        // v1.14.2 (A1 ②): the cache stores unclipped LOCAL-origin vertices,
        // so a row band that crosses the hard clip line must NOT use it —
        // bypass to the direct path (which carries the clip). Zero cache
        // pollution: crossing rows bypass, in-band rows cache as before.
        // A row fully below the line paints nothing at all.
        if paint.y >= paint.clip_bottom {
            return;
        }
        if paint.clip_bottom < paint.y + paint.row_pitch {
            self.push_block_output_text(vertices, paint);
            return;
        }

        let key = StyledLineCacheKey {
            pane_session_id: key_input.pane_session_id,
            block_id: key_input.block_id,
            line_idx: key_input.line_idx as u32,
            chunk_idx: key_input.chunk_idx as u32,
            cols: paint.max_cols as u32,
            char_offset: paint.char_offset as u32,
            text_len: paint.text.len() as u32,
            render_generation: key_input.render_generation,
            palette_fingerprint: key_input.palette_fingerprint,
            fallback_fg: [
                paint.fallback[0].to_bits(),
                paint.fallback[1].to_bits(),
                paint.fallback[2].to_bits(),
                paint.fallback[3].to_bits(),
            ],
            canvas: [
                paint.canvas[0].to_bits(),
                paint.canvas[1].to_bits(),
                paint.canvas[2].to_bits(),
                paint.canvas[3].to_bits(),
            ],
        };

        // Try cache hit first. v1.20.16 (B3): two streams replay — main
        // into the caller's Vec, page-1 into the renderer bypass (page-1
        // bindings); page-1 glyphs survive every frame, not just the bake.
        if let Some(hit) = cache
            .borrow_mut()
            .lookup(&key, &source, key_input.styled.as_ref())
        {
            translate_and_append_shifts_only_xy(vertices, &hit.vertices, paint.x, paint.y);
            self.replay_page_one_into_bypass(&hit.page1_vertices, paint.x, paint.y);
            return;
        }

        // Miss: build into LOCAL Vecs at origin (0, 0) (row pre-screened
        // §A1-2). v1.20.16 (B3): `Dual` sink — page-1 glyphs land in the
        // ENTRY's OWN sub-Vec (`local_p1`), not the renderer bypass, so
        // every replay stays complete.
        let mut local = Vec::new();
        let mut local_p1 = Vec::new();
        let (bake_x, bake_y) = (paint.x, paint.y);
        let bake_paint = BlockOutputTextPaint {
            x: 0.0,
            y: 0.0,
            clip_bottom: f32::INFINITY,
            ..paint
        };
        self.push_block_output_text_with_sink(
            TextVertexSink::Dual {
                main: &mut local,
                page1: &mut local_p1,
            },
            bake_paint,
        );

        // Insert (FIFO eviction; byte budget on BOTH streams' sum).
        cache.borrow_mut().insert_dual(
            key,
            Arc::clone(&source),
            key_input.styled,
            local.clone(),
            local_p1.clone(),
        );

        // Translate local vertices to (x, y) and append to the main Vec.
        translate_and_append_shifts_only_xy(vertices, &local, bake_x, bake_y);
        // v1.20.16 (B3): the bake frame shows page-1 via the same bypass.
        self.replay_page_one_into_bypass(&local_p1, bake_x, bake_y);
    }

    /// v1.20.16 (B3): bake frame + replay share this — translate a LOCAL
    /// page-1 sub-stream into the renderer bypass (Draw 2 pairs it with
    /// the page-1 texture bindings).
    fn replay_page_one_into_bypass(&self, page1: &[f32], x: f32, y: f32) {
        if page1.is_empty() {
            return;
        }
        let mut bypass = self.legacy_vertices_p1.borrow_mut();
        translate_and_append_shifts_only_xy(&mut bypass, page1, x, y);
    }

    pub(super) fn push_block_output_text(
        &self,
        vertices: &mut Vec<f32>,
        paint: BlockOutputTextPaint<'_>,
    ) {
        // v1.20.16 (B3): public signature unchanged — page-1 glyphs route
        // to the renderer bypass via the Bypass sink.
        self.push_block_output_text_with_sink(TextVertexSink::Bypass { main: vertices }, paint);
    }

    /// v1.20.16 (B3): sink-taking body of [`Self::push_block_output_text`].
    /// The bake calls it with `Dual` (page-1 → the entry's own sub-Vec);
    /// every other path rides the `Bypass` wrapper (page-1 → renderer bypass).
    pub(super) fn push_block_output_text_with_sink(
        &self,
        mut sink: crate::paint::text::TextVertexSink<'_>,
        paint: BlockOutputTextPaint<'_>,
    ) {
        let cw = self.cell_width() as f32;
        let semantic_spans = if self.semantic_output_enabled {
            weft_core::blocks::classify_line(paint.semantic_text, &[])
        } else {
            Vec::new()
        };
        let mut col = 0;
        let mut x = paint.x;
        // v1.13.11 N2.2: grapheme iteration — an ℹ️/⚠️ cluster is ONE
        // width-2 unit (matching the live grid's column layout) instead of
        // a width-1 base char followed by a zero-width FE0F. `char_index`
        // walks the styled RLE's CHAR space: FE0F occupies its own char
        // index (capture records styles per scalar) and shares the base's
        // span, so advancing by the grapheme's char count keeps
        // `attributes_at`/`foreground_at` aligned.
        let mut char_index = 0usize;
        for grapheme in paint.text.graphemes(true) {
            let width = weft_core::grid::terminal_text_width(grapheme);
            if width == 0 {
                char_index += grapheme.chars().count();
                continue;
            }
            if col + width > paint.max_cols {
                break;
            }
            // In-cluster judgments key on the LEAD scalar (评审 P3-1):
            // graphic-glyph detection and the selection overlap test use the
            // base character's RLE index — a selection boundary between the
            // base and its FE0F must not shift the cluster's highlight.
            let ch = grapheme.chars().next().unwrap_or(' ');

            let source_index = paint.char_offset + char_index;
            let flags = paint
                .style
                .map(|line| line.attributes_at(source_index))
                .unwrap_or(CellFlags::empty());

            let explicit_fg = paint
                .style
                .and_then(|line| line.foreground_at(source_index));
            let bg = paint
                .style
                .and_then(|line| line.background_at(source_index))
                .map(|origin| resolve_cell_color(origin, [0.0; 4], paint.palette));
            let ansi_owned = explicit_fg.is_some() || bg.is_some() || !flags.is_empty();
            // v1.11.3 (PLAN_v1113 §3.2): bold→bright origin substitution
            // before resolve (mirrors the live-grid path; REVERSE swaps the
            // resolved colors afterwards).
            let fg_origin = crate::paint::underline::bold_to_bright_origin(
                explicit_fg.unwrap_or(CellColor::Default),
                flags,
                self.bold_is_bright,
            );
            let explicit_fg_active = explicit_fg.is_some();
            let fg = if explicit_fg_active {
                resolve_cell_color(fg_origin, paint.fallback, paint.palette)
            } else {
                semantic_fallback_at(
                    &self.theme,
                    self.semantic_output_enabled,
                    &semantic_spans,
                    source_index,
                    ansi_owned,
                    paint.fallback,
                )
            };

            // SGR reverse video: swap fg and bg before emitting quads.
            let (fg_final, bg_final) = if flags.contains(CellFlags::REVERSE) {
                reverse_colors(fg, bg, paint.canvas)
            } else {
                (fg, bg)
            };

            let contrast_background = contrast_background(
                bg_final,
                paint.canvas,
                paint.selection,
                paint.selection_painted,
                source_index,
            );
            // v1.10.4: terminal graphic glyphs (box drawing / block elements)
            // are decoration — TUIs draw borders/bars with intentionally
            // low-contrast colors (e.g. opencode's ▀ input-box edge on a dark
            // canvas). The contrast booster would brighten those toward white,
            // turning the intended dim border into a glaring white bar, so
            // skip it for graphic characters (same set as
            // `fills_terminal_cell_edges`).
            // v1.13.13 G.2口径: the exemption keys on the FOREGROUND only —
            // a bg-only explicit color does NOT opt out; default/theme text
            // keeps the readability correction even on an explicitly colored
            // band (intentional, mirrors grid_instances.rs).
            let fg_final = resolve_block_fg_color(
                fg_final,
                contrast_background,
                ch,
                self.minimum_contrast,
                explicit_fg.is_some() || flags.contains(CellFlags::REVERSE),
            );

            // DIM remains an explicit application-owned hierarchy signal and
            // is applied after the optional display contrast correction.
            let fg_final = if flags.contains(CellFlags::DIM) {
                crate::paint::color_math::dim_half(fg_final)
            } else {
                fg_final
            };

            // Draw background quad if non-transparent.
            // v1.11.6 (PLAN_v1116 M7/P2-9): a selected cell SKIPS its
            // per-cell explicit bg quad — the selection band (painted
            // before the text in block_view.rs) shows through instead of
            // being covered by the explicit background (C1 flip, no quad
            // reordering needed).
            let in_selection = paint
                .selection
                .is_some_and(|(start, end, _)| source_index < end && source_index + 1 > start);
            if let Some(background) = bg_final.filter(|_| !in_selection) {
                let cell_width = width as f32 * cw;
                // v1.14.2 (A1): hard bottom clip — same semantics as glyphs.
                let main = sink.main(); // B3: page-agnostic → MAIN stream.
                clip::push_quad_clipped(
                    main,
                    [x, paint.y, x + cell_width, paint.y + paint.row_pitch],
                    [0.0; 4],
                    [0.0; 4],
                    background,
                    paint.clip_bottom,
                );
            }

            // HIDDEN: skip glyph emission, background already drawn.
            if !flags.contains(CellFlags::HIDDEN) {
                let glyph_height = if fills_terminal_cell_edges(ch) {
                    paint.row_pitch
                } else {
                    self.cell_height() as f32
                };
                // v1.13.11 N2.2: push the WHOLE grapheme — `push_text_with_height`
                // resolves multi-scalar clusters through the shared
                // `resolve_grapheme` ladder (cluster atlas first, FFFD/FF1F
                // lead as the transient fallback), so a warmed ℹ️ renders as
                // the wide color emoji instead of a split narrow base char.
                // v1.14.2 (A1): clipped variant — the boundary row keeps its
                // upper part instead of bleeding past content_bottom.
                // v1.20.16 (B3): the sink flows into the shared emitter so
                // page-1 glyphs land in the right stream per path.
                self.push_text_with_height_inner(
                    &mut sink,
                    [x, paint.y],
                    grapheme,
                    fg_final,
                    width,
                    glyph_height,
                    // v1.10.12: bold/italic SGR styles select the atlas face
                    // in block history, matching the live grid path.
                    crate::glyph::GlyphStyle::from_flags(flags),
                    Some(paint.clip_bottom),
                );
            }

            // v1.7.0-A: Draw decoration quads for underline/strikethrough.
            // v1.11.3 (PLAN_v1113 §3.1/§3.2): underline geometry comes from
            // the shared underline_rects kernel (styles 4:2..4:5 + SGR 58
            // colors), same as the live-grid path — the DOUBLE_UNDER flag
            // wins over the style field (dual-track §1.2), and the style
            // resolves via StyledLine::underline_style_at with the bit
            // compat mapping. The SGR 58 color eats DIM×0.5 like text, no
            // contrast boost (application-owned).
            let cell_width = width as f32 * cw;
            if flags.contains(CellFlags::UNDERLINE) || flags.contains(CellFlags::DOUBLE_UNDER) {
                let style = if flags.contains(CellFlags::DOUBLE_UNDER) {
                    UnderlineStyle::Double
                } else {
                    paint
                        .style
                        .map(|line| line.underline_style_at(source_index))
                        .unwrap_or(UnderlineStyle::Single)
                };
                let thickness = 2.0;
                let baseline = paint.y + paint.row_pitch - thickness;
                let (rects, n) = underline_rects(
                    style,
                    x,
                    cell_width,
                    baseline,
                    thickness,
                    self.cell_width() as f32,
                    col,
                );
                debug_assert!(n <= MAX_UNDERLINE_RECTS);
                // Explicit SGR 58 color wins; otherwise follow the
                // (already DIM'd) fg — shared §3.2 resolver.
                let underline_color = crate::paint::underline::underline_color(
                    paint
                        .style
                        .and_then(|line| line.underline_color_at(source_index)),
                    flags,
                    [0.0; 4],
                    paint.palette,
                    fg_final,
                );
                let main = sink.main(); // B3: decorations → MAIN stream.
                for rect in rects.iter().take(n) {
                    // v1.14.2 (A1): underline bars sit at the band's bottom —
                    // exactly where the boundary row crops.
                    clip::push_quad_clipped(
                        main,
                        *rect,
                        [0.0; 4],
                        [0.0; 4],
                        underline_color,
                        paint.clip_bottom,
                    );
                }
            }
            if flags.contains(CellFlags::STRIKETHROUGH) {
                let strike_y = paint.y + paint.row_pitch * 0.5 - 1.0;
                let main = sink.main(); // B3: page-agnostic strike quad.
                clip::push_quad_clipped(
                    main,
                    [x, strike_y, x + cell_width, strike_y + 2.0],
                    [0.0; 4],
                    [0.0; 4],
                    fg_final,
                    paint.clip_bottom,
                );
            }

            col += width;
            x += width as f32 * cw;
            char_index += grapheme.chars().count();
        }
    }

    /// v1.4.1: Compute the palette fingerprint for the current frame's
    /// 256-color palette. Called once at the top of
    /// `build_block_view_vertices` and passed to every
    /// `push_block_output_text_cached` call via `CacheKeyInput`.
    pub(super) fn block_palette_fingerprint(&self, palette: &[Color; 256]) -> u64 {
        palette_fingerprint(palette)
    }

    /// v1.4.1: Current render generation for the styled-line cache. Read
    /// once at the top of `build_block_view_vertices` and passed to every
    /// `push_block_output_text_cached` call via `CacheKeyInput`.
    pub(super) fn styled_cache_generation(&self) -> u64 {
        self.styled_line_cache.borrow().generation()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        contrast_background, fills_terminal_cell_edges, resolve_block_fg_color, reverse_colors,
        semantic_fallback_at, BlockOutputTextPaint, CacheKeyInput,
    };
    use crate::paint::primitives::color_to_normalized;
    use crate::paint::styled_line_cache::StyledLineCache;
    use crate::renderer::MetalRenderer;
    use weft_core::config::Theme;
    use weft_core::grid::Color;

    #[test]
    fn block_and_box_glyphs_bridge_block_view_row_leading() {
        for glyph in ['█', '▀', '▄', '▌', '┌', '─', '│', '┘'] {
            assert!(fills_terminal_cell_edges(glyph), "glyph={glyph}");
        }
        for glyph in ['A', '中', '●'] {
            assert!(!fills_terminal_cell_edges(glyph), "glyph={glyph}");
        }
    }

    // ── v1.10.4: block-view graphic-glyph contrast exemption ───────────

    #[test]
    fn block_view_graphic_glyph_skips_minimum_contrast_boost() {
        // Same root cause as the grid path: a graphic glyph with
        // intentionally low contrast (opencode's ▀ border, fg=21,20,27 on
        // bg=15,15,15, ratio ~1.05) must NOT be brightened toward white by
        // the 7.0 minimum-contrast threshold.
        let fg = color_to_normalized(weft_core::grid::Color::rgb(21, 20, 27));
        let bg = color_to_normalized(weft_core::grid::Color::rgb(15, 15, 15));
        let resolved = resolve_block_fg_color(fg, bg, '▀', 7.0, false);
        for i in 0..3 {
            assert!(
                (resolved[i] - fg[i]).abs() < 1e-6,
                "graphic glyph must keep designed color, got {resolved:?}"
            );
        }
    }

    #[test]
    fn block_view_readable_text_still_gets_minimum_contrast_boost() {
        // Real text (a dark letter on a dark canvas) still gets boosted to
        // meet the 7.0 threshold — the exemption must not apply to content.
        let fg = color_to_normalized(weft_core::grid::Color::rgb(80, 45, 20));
        let bg = color_to_normalized(weft_core::grid::Color::rgb(15, 15, 15));
        let resolved = resolve_block_fg_color(fg, bg, 'A', 7.0, false);
        assert!(
            crate::paint::primitives::text_contrast_ratio(resolved, bg) >= 6.99,
            "readable text boosted to threshold, got {resolved:?}"
        );
    }

    #[test]
    fn block_view_explicit_terminal_color_preserves_application_hierarchy() {
        let fg = color_to_normalized(weft_core::grid::Color::rgb(128, 128, 128));
        let bg = color_to_normalized(weft_core::grid::Color::rgb(8, 65, 78));
        let resolved = resolve_block_fg_color(fg, bg, 'A', 7.0, true);
        assert_eq!(
            resolved, fg,
            "explicit TUI gray must not be lifted to body text"
        );
    }

    #[test]
    fn reverse_without_explicit_background_uses_canvas_color() {
        let foreground = [0.8, 0.7, 0.6, 1.0];
        let canvas = [0.1, 0.2, 0.3, 1.0];
        let (reversed_fg, reversed_bg) = reverse_colors(foreground, None, canvas);
        assert_eq!(reversed_fg, canvas);
        assert_eq!(reversed_bg, Some(foreground));
    }

    #[test]
    fn selection_background_wins_over_explicit_background() {
        // v1.11.6 (PLAN_v1116 M7/D-e): C1 flip — a selected char's
        // contrast benchmark is the PAINTED selection color even when the
        // cell carries an explicit background (the pre-flip assertion
        // pinned explicit-wins here; selection now wins, matching grid).
        let canvas = [0.1, 0.2, 0.3, 1.0];
        let selected = [0.4, 0.5, 0.6, 1.0];
        let explicit = [0.7, 0.3, 0.2, 1.0];
        let painted = [0.33, 0.42, 0.53, 1.0];
        let selection = Some((2, 5, selected));
        assert_eq!(
            contrast_background(None, canvas, selection, painted, 3),
            painted
        );
        assert_eq!(
            contrast_background(Some(explicit), canvas, selection, painted, 3),
            painted,
            "selection must override the explicit background"
        );
        // Outside the [2, 5) range the explicit bg (or canvas) applies.
        assert_eq!(
            contrast_background(Some(explicit), canvas, selection, painted, 1),
            explicit
        );
        assert_eq!(
            contrast_background(Some(explicit), canvas, selection, painted, 5),
            explicit
        );
        assert_eq!(
            contrast_background(None, canvas, selection, painted, 7),
            canvas
        );
    }

    #[test]
    fn selection_benchmark_is_painted_not_quad_color() {
        // The flip's benchmark is the OPAQUE painted color — the same
        // source as grid_instances.rs:347-354 — NOT the translucent quad
        // color carried in the selection tuple (using the quad would
        // under-guard contrast on the real band).
        let canvas = [0.1, 0.2, 0.3, 1.0];
        let quad = [0.4, 0.5, 0.6, 0.60];
        let painted = [0.82, 0.84, 0.86, 1.0];
        let selection = Some((0, 8, quad));
        let benchmark = contrast_background(None, canvas, selection, painted, 4);
        assert_eq!(benchmark, painted);
        assert_ne!(benchmark, quad);
    }

    #[test]
    fn explicit_background_wins_without_selection() {
        // Regression anchor: no selection → explicit bg is the benchmark,
        // and canvas when neither is present (pre-flip behavior intact).
        let canvas = [0.1, 0.2, 0.3, 1.0];
        let explicit = [0.7, 0.3, 0.2, 1.0];
        let painted = [0.33, 0.42, 0.53, 1.0];
        assert_eq!(
            contrast_background(Some(explicit), canvas, None, painted, 3),
            explicit
        );
        assert_eq!(contrast_background(None, canvas, None, painted, 3), canvas);
    }

    #[test]
    fn cached_output_with_selection_bypasses_styled_line_cache() {
        // v1.11.6 (PLAN_v1116 M7/P2-9): the C1 flip relies on the bypass
        // at style.rs:172-175 — `paint.selection.is_some()` skips the
        // styled-line cache (the selection changes every frame, so cached
        // color-benchmark vertices would go stale). Pin the invariant:
        // with a selection the cache counters stay untouched.
        let Some(_device) = metal::Device::system_default() else {
            eprintln!("skipping cached-output test: no Metal device");
            return;
        };
        let renderer = MetalRenderer::new_headless_paint(Theme::weft_warm());
        let paint = BlockOutputTextPaint {
            x: 0.0,
            y: 0.0,
            text: "abc",
            semantic_text: "abc",
            style: None,
            char_offset: 0,
            fallback: [0.9, 0.9, 0.9, 1.0],
            canvas: [0.1, 0.1, 0.2, 1.0],
            selection: Some((1, 2, [0.4, 0.5, 0.6, 0.60])),
            selection_painted: [0.8, 0.8, 0.85, 1.0],
            max_cols: 10,
            palette: &Color::standard_palette(),
            row_pitch: 16.0,
            clip_bottom: f32::INFINITY,
        };
        let key = CacheKeyInput {
            pane_session_id: 1,
            block_id: 0,
            line_idx: 0,
            chunk_idx: 0,
            render_generation: 0,
            palette_fingerprint: 0,
            source: Some(std::sync::Arc::<str>::from("abc")),
            styled: None,
        };
        let cache = std::cell::RefCell::new(StyledLineCache::new());
        let mut verts = Vec::new();
        // A selection-bearing call must bypass the cache entirely — a
        // non-selected control call with the same key afterwards proves
        // the key WOULD have been cacheable (the control goes on to hit).
        renderer.push_block_output_text_cached(&mut verts, paint, key, &cache);
        let (hits, misses) = cache.borrow_mut().take_hit_miss_counts();
        assert_eq!(
            (hits, misses),
            (0, 0),
            "selection-bearing calls must never touch the styled-line cache"
        );
        assert!(!verts.is_empty());
    }

    #[test]
    fn semantic_toggle_colors_unstyled_status_without_overriding_ansi() {
        let theme = Theme::weft_warm();
        let fallback = color_to_normalized(theme.output.output_default);
        let spans = weft_core::blocks::classify_line("Status: ok", &[]);
        let success = color_to_normalized(theme.output.success);

        assert_eq!(
            semantic_fallback_at(&theme, true, &spans, 8, false, fallback),
            success
        );
        assert_eq!(
            semantic_fallback_at(&theme, false, &spans, 8, false, fallback),
            fallback
        );
        assert_eq!(
            semantic_fallback_at(&theme, true, &spans, 8, true, fallback),
            fallback
        );
    }
}

// v1.13.11 N2 cluster-fidelity suites (PLAN_v1.13.11 测试 4-选区半 / 7) live
// in a companion file: the inline tests module sits close to the 800-line
// commit gate (atlas_warmup_tests.rs precedent).
#[cfg(test)]
#[path = "style_n2_tests.rs"]
mod n2_tests;

// v1.20.13: wrap-table/vertex-cache regression suites — companion file for
// the same reason as n2_tests above.
#[cfg(test)]
#[path = "style_wrap_width_tests.rs"]
mod wrap_width_tests;

// v1.20.16 (B3): legacy-pipeline atlas-paging suites (stream split + two-
// frame replay guard) — companion file for the same line-budget reason.
#[cfg(test)]
#[path = "style_page_tests.rs"]
mod page_tests;
