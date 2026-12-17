use std::rc::Rc;

/// Map a find hit (char range into the prompt-stripped command) onto the
/// rendered command chunks. Mirrors `block_match_visual_ranges` but takes
/// the actual rendered chunks (dual-capacity wrapping) instead of
/// re-wrapping, so chunk boundaries match the paint path exactly.
/// Returns (chunk_index, display_col, display_len) per affected chunk.
pub(super) fn find_chunk_visual_ranges(
    chunks: &[String],
    hit_start: usize,
    hit_end: usize,
) -> Vec<(usize, usize, usize)> {
    let mut source_col = 0usize;
    let mut ranges = Vec::new();
    for (ci, chunk) in chunks.iter().enumerate() {
        let chunk_len = chunk.chars().count();
        let start = hit_start.max(source_col);
        let end = hit_end.min(source_col + chunk_len);
        if start < end {
            let display_col: usize = chunk
                .chars()
                .take(start - source_col)
                .map(|c| unicode_width::UnicodeWidthChar::width(c).unwrap_or(0))
                .sum();
            let display_len: usize = chunk
                .chars()
                .skip(start - source_col)
                .take(end - start)
                .map(|c| unicode_width::UnicodeWidthChar::width(c).unwrap_or(0))
                .sum();
            if display_len > 0 {
                ranges.push((ci, display_col, display_len));
            }
        }
        source_col += chunk_len;
    }
    ranges
}

/// v1.20.21: the all-match pass for command-line rows (LaidRow::Command and
/// LiveCommand share it). Draws every `is_command` bucket entry for
/// `block_key` at the 0.20 baseline through `find_canvas_all`, projected
/// into `chunk_idx` exactly like the current-match arm that follows the
/// call site (same `prefix_chars` strip + `find_chunk_visual_ranges`).
pub(super) fn push_command_find_all(
    ctx: &mut super::row_paint::RowPaintCtx<'_>,
    block_key: u64,
    chunks: &Rc<[String]>,
    prefix_chars: usize,
    lx: f32,
    cy: f32,
    chunk_idx: usize,
) {
    let Some(bucket) = ctx
        .find_block_all
        .and_then(|buckets| buckets.get(&block_key))
    else {
        return;
    };
    for &(_, is_command, mcol, mlen) in bucket.iter() {
        if !is_command {
            continue;
        }
        let hit_start = mcol.saturating_sub(prefix_chars);
        let hit_end = mcol.saturating_add(mlen).saturating_sub(prefix_chars);
        if hit_end <= hit_start {
            continue;
        }
        for (rci, dcol, dlen) in find_chunk_visual_ranges(chunks, hit_start, hit_end) {
            if rci != chunk_idx {
                continue;
            }
            let x0 = lx + dcol as f32 * ctx.cw;
            super::clip::push_quad_clipped(
                &mut *ctx.verts,
                [x0, cy, x0 + dlen as f32 * ctx.cw, cy + ctx.ch],
                ctx.bg_uv,
                [0.0; 4],
                ctx.find_canvas_all.color,
                ctx.clip_bottom,
            );
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct FindHighlightCanvas {
    pub(super) cell_width: f32,
    pub(super) cell_height: f32,
    pub(super) background_uv: [f32; 4],
    pub(super) color: [f32; 4],
}

/// v1.14.2 (A1): `clip_bottom` applies the row's hard bottom clip.
#[allow(clippy::too_many_arguments)] // canvas + hit + origin + clip; mirrors the chunk-site quads
pub(super) fn push_find_highlight(
    vertices: &mut Vec<f32>,
    canvas: FindHighlightCanvas,
    text: &str,
    hit: (usize, usize),
    cols: usize,
    chunk_index: usize,
    origin: [f32; 2],
    clip_bottom: f32,
) {
    let Some((_, display_col, display_len)) =
        crate::block_component::block_match_visual_ranges(text, hit.0, hit.1, cols)
            .into_iter()
            .find(|(candidate, _, _)| *candidate == chunk_index)
    else {
        return;
    };
    let x0 = origin[0] + display_col as f32 * canvas.cell_width;
    let x1 = x0 + display_len as f32 * canvas.cell_width;
    // v1.14.2 (A1): the highlight band shares the row's hard bottom clip.
    super::clip::push_quad_clipped(
        vertices,
        [x0, origin[1], x1, origin[1] + canvas.cell_height],
        canvas.background_uv,
        [0.0; 4],
        canvas.color,
        clip_bottom,
    );
}

#[cfg(test)]
mod tests {
    use super::find_chunk_visual_ranges;

    #[test]
    fn find_chunk_visual_ranges_maps_across_chunks() {
        let chunks = vec!["docker ps --".to_string(), "filter 'x'".to_string()];
        // chunk0 = [0,12), chunk1 = [12,22)。匹配 [8,16) 跨两个 chunk。
        let ranges = find_chunk_visual_ranges(&chunks, 8, 16);
        // chunk0: [8,12) → display_col=8("docker " 前缀 8 列), display_len=4("ps --")
        // chunk1: [12,16) → chunk 内 [0,4) → display_col=0, display_len=4("filt")
        assert_eq!(ranges, vec![(0, 8, 4), (1, 0, 4)]);
    }

    #[test]
    fn find_chunk_visual_ranges_honors_cjk_width() {
        let chunks = vec!["ab中文".to_string()];
        // 匹配 "中文"(chunk 内 [2,4))
        let ranges = find_chunk_visual_ranges(&chunks, 2, 4);
        assert_eq!(ranges, vec![(0, 2, 4)]); // 2 个 CJK = 4 列
    }

    #[test]
    fn find_chunk_visual_ranges_skips_out_of_hit() {
        let chunks = vec!["abc".to_string(), "def".to_string()];
        assert!(!find_chunk_visual_ranges(&chunks, 0, 3).is_empty()); // chunk0 命中
        assert_eq!(find_chunk_visual_ranges(&chunks, 9, 12), vec![]); // 超出
    }
}
