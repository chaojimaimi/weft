//! Grid instance ring upload + instanced draw, extracted from
//! `metal_backend/mod.rs` for v1.4.2 B1 (headroom for B2/B3 background-run
//! merge).
//!
//! v1.4.2 Phase B3: now uploads + draws TWO streams per frame:
//! - **bg stream**: 8-float instances (origin+size+color) drawn via
//!   `bg_pipeline` (no atlas sampling, solid color quads).
//! - **glyph stream**: 16-float instances (origin/size/uv/fg/bg) drawn via
//!   `instanced_pipeline` (atlas sampling + alpha blend).
//!
//! Per-pane scissor + draw is performed by iterating `pane_instance_ranges`
//! (a `Vec<(Rect, PaneInstanceRanges)>`). For each pane: set scissor, draw
//! bg range via `draw_indexed_primitives_instanced_base_instance`, then
//! draw glyph range. Single-pane tabs take the fast path: one scissor (full
//! viewport), two draw calls (bg + glyph).

use metal::{MTLIndexType, MTLPrimitiveType};
use std::cell::{Cell, RefCell};

/// v1.20.16 (B3): GPU upload state shared by the two renderer-held page-1
/// streams (the cell pipeline's `glyph_p1_stream` and the legacy bypass
/// `legacy_vertices_p1`). Same ring pattern as the main vertex/instance
/// rings, but SIX slots instead of 3: BOTH streams upload into this ring
/// every frame (two slot advances per frame), so the default depth would
/// leave each stream a 1.5-frame slot-reuse distance against a ≥1-frame
/// GPU lag — six slots restore the standard 3-frame margin per stream
/// (`buffer_capacity::resize_ring_for_usage_len`; P2-1). Depth multiplies
/// steady-state ring memory ×2, paid only by sessions that exhaust atlas
/// page 0 (the streams are empty — and the ring unallocated — before
/// that). Each draw references its own uploaded slot by index.
/// Lives next to the other ring types; owned as a single `MetalRenderer`
/// field to keep the struct lean (BgStream precedent).
pub(crate) struct P1StreamRing {
    pub ring: RefCell<Vec<metal::Buffer>>,
    pub ring_idx: Cell<usize>,
    pub capacity: Cell<u64>,
    pub low_usage_frames: super::LowUsageCounter,
}

impl super::MetalRenderer {
    /// v1.0 P1.5-B1: Upload glyph-stream instance buffer via triple-buffered
    /// ring. Same pattern as the vertex ring: 3 rotating buffers, grown on
    /// demand, written via copy_nonoverlapping + did_modify_range.
    /// Each instance is 16 floats (64 bytes).
    ///
    /// Returns `(ring_idx, data_size)`. When `data_size == 0`, returns
    /// `(0, 0)` and skips the ring entirely.
    pub(crate) fn upload_instance_ring(&self, instances: &[f32]) -> (usize, u64) {
        let instance_data_size = std::mem::size_of_val(instances) as u64;
        let mut instance_ring_idx: usize = 0;
        {
            let mut ring = self.instance_ring.borrow_mut();
            super::buffer_capacity::resize_ring_for_usage(
                &self.device,
                &mut ring,
                &self.instance_capacity,
                &self.upload_low_usage_frames[1],
                instance_data_size,
            );
        }
        if instance_data_size > 0 {
            let ring = self.instance_ring.borrow_mut();
            instance_ring_idx = self.instance_ring_idx.get();

            let buffer = &ring[instance_ring_idx];
            {
                let ptr = buffer.contents() as *mut u8;
                // SAFETY: two invariants hold.
                // (1) The ring slot being written is not in flight on the
                // GPU: the ring index advances once per upload, so this slot
                // was last handed to the GPU ring.len() uploads ago (frames
                // in flight ≤ ring length), and `did_modify_range` below —
                // not this write — is what publishes the new contents.
                // (2) `resize_ring_for_usage` above guarantees the buffer is
                // at least `instance_data_size` bytes, so the copy stays in
                // bounds of the storage `contents()` points into.
                // SAFETY: 两条不变量见上方注释——槽位已陈旧 ring.len() 帧
                // （in-flight ≤ ring 长）+ 容量 ≥ instance_data_size。
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        instances.as_ptr() as *const u8,
                        ptr,
                        instance_data_size as usize,
                    );
                }
                buffer.did_modify_range(metal::NSRange {
                    location: 0,
                    length: instance_data_size,
                });
            }

            self.instance_ring_idx
                .set((instance_ring_idx + 1) % ring.len());
        }
        (instance_ring_idx, instance_data_size)
    }

    /// v1.4.2 Phase B3: Upload bg-stream instance buffer via triple-buffered
    /// ring (mirror of `upload_instance_ring` but for 8-float bg instances).
    /// Each instance is 8 floats (32 bytes) — origin(2) + size(2) + bg(4).
    pub(crate) fn upload_bg_ring(&self, instances: &[f32]) -> (usize, u64) {
        let data_size = std::mem::size_of_val(instances) as u64;
        let mut ring_idx: usize = 0;
        {
            let mut ring = self.bg_stream.ring.borrow_mut();
            super::buffer_capacity::resize_ring_for_usage(
                &self.device,
                &mut ring,
                &self.bg_stream.capacity,
                &self.bg_stream.low_usage_frames,
                data_size,
            );
        }
        if data_size > 0 {
            let ring = self.bg_stream.ring.borrow_mut();
            ring_idx = self.bg_stream.ring_idx.get();

            let buffer = &ring[ring_idx];
            {
                let ptr = buffer.contents() as *mut u8;
                // SAFETY: two invariants hold.
                // (1) The ring slot being written is not in flight on the
                // GPU: the ring index advances once per upload, so this slot
                // was last handed to the GPU ring.len() uploads ago (frames
                // in flight ≤ ring length), and `did_modify_range` below —
                // not this write — is what publishes the new contents.
                // (2) `resize_ring_for_usage` above guarantees the buffer is
                // at least `data_size` bytes, so the copy stays in bounds of
                // the storage `contents()` points into.
                // SAFETY: 两条不变量见上方注释——槽位已陈旧 ring.len() 帧
                // （in-flight ≤ ring 长）+ 容量 ≥ data_size，copy 越界不可能。
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        instances.as_ptr() as *const u8,
                        ptr,
                        data_size as usize,
                    );
                }
                buffer.did_modify_range(metal::NSRange {
                    location: 0,
                    length: data_size,
                });
            }

            self.bg_stream.ring_idx.set((ring_idx + 1) % ring.len());
        }
        (ring_idx, data_size)
    }

    /// v1.20.16 (B3): upload one of the renderer-held page-1 streams into
    /// the shared `P1StreamRing`. Mirror of `upload_instance_ring` with the
    /// ring swapped; returns `(ring_idx, data_size)` and skips the ring
    /// entirely when the stream is empty. Runs through the SIX-slot ring
    /// variant: both streams upload into this ring every frame, so the
    /// default 3-slot depth would halve the GPU-latency margin (P2-1).
    pub(crate) fn upload_p1_ring(&self, stream: &[f32]) -> (usize, u64) {
        let data_size = std::mem::size_of_val(stream) as u64;
        let mut ring_idx: usize = 0;
        {
            let mut ring = self.p1_stream_ring.ring.borrow_mut();
            super::buffer_capacity::resize_ring_for_usage_len(
                &self.device,
                &mut ring,
                &self.p1_stream_ring.capacity,
                &self.p1_stream_ring.low_usage_frames,
                data_size,
                6,
            );
        }
        if data_size > 0 {
            let ring = self.p1_stream_ring.ring.borrow();
            ring_idx = self.p1_stream_ring.ring_idx.get();

            let buffer = &ring[ring_idx];
            {
                let ptr = buffer.contents() as *mut u8;
                // SAFETY: same two invariants as `upload_instance_ring` —
                // the slot is not in flight on the GPU (ring rotation), and
                // `resize_ring_for_usage` above sized the buffer.
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        stream.as_ptr() as *const u8,
                        ptr,
                        data_size as usize,
                    );
                }
                buffer.did_modify_range(metal::NSRange {
                    location: 0,
                    length: data_size,
                });
            }

            self.p1_stream_ring
                .ring_idx
                .set((ring_idx + 1) % ring.len());
        }
        (ring_idx, data_size)
    }

    /// v1.20.16 (B3): bind the PAGE-1 atlas texture pair to the shader's
    /// existing fragment texture slots (0 = mask, 1 = color) plus the
    /// sampler. Same slots as the page-0 draw — the shader is unchanged;
    /// paging swaps what the slots point at per draw call.
    fn bind_page_one_fragment_textures(&self, encoder: &metal::RenderCommandEncoderRef) {
        encoder.set_fragment_texture(0, Some(self.atlas.texture_for_binding(1)));
        encoder.set_fragment_texture(1, Some(self.atlas.color_texture_for_binding(1)));
        encoder.set_fragment_sampler_state(0, Some(&self.sampler));
    }

    /// v1.20.16 (B3): draw the cell pipeline's page-1 glyph instance stream.
    ///
    /// Multi-pane semantics: `pane_instance_ranges` carries per-pane page-0
    /// ranges only (the struct is constructed at the frame's segment sites
    /// and has no page-1 sub-ranges), so instead of `base_instance` slices
    /// the page-1 stream is drawn ONCE PER PANE under that pane's scissor
    /// rect. Instance positions are absolute viewport coordinates, so the
    /// scissor isolates each pane's own instances — other panes' instances
    /// fall outside the scissor and are clipped, which yields exactly the
    /// per-pane result the base_instance slices would produce, at the cost
    /// of num_panes× vertex-shader invocations on a stream that only exists
    /// after page-0 exhaustion (empty in every session that never fills
    /// page 0 — the common case pays nothing).
    #[allow(clippy::too_many_arguments)]
    fn draw_cell_page_one_stream(
        &self,
        encoder: &metal::RenderCommandEncoderRef,
        glyph_p1_data_size: u64,
        glyph_p1_ring_idx: usize,
        vp_data: &[f32; 2],
    ) {
        if glyph_p1_data_size == 0 {
            return;
        }
        let p1_ring = self.p1_stream_ring.ring.borrow();
        // The upload's byte size came from the same stream this frame; 16
        // floats per instance.
        let p1_len = glyph_p1_data_size / 16 / std::mem::size_of::<f32>() as u64;
        let ranges = self.pane_instance_ranges.borrow();
        let draw_stream = |encoder: &metal::RenderCommandEncoderRef| {
            encoder.set_render_pipeline_state(&self.instanced_pipeline);
            encoder.set_vertex_buffer(2, Some(&p1_ring[glyph_p1_ring_idx]), 0);
            encoder.set_vertex_bytes(1, 8, vp_data.as_ptr() as *const _);
            self.bind_page_one_fragment_textures(encoder);
            encoder.draw_indexed_primitives_instanced(
                MTLPrimitiveType::Triangle,
                6,
                MTLIndexType::UInt16,
                &self.index_buffer,
                0,
                p1_len,
            );
        };
        if ranges.is_empty() {
            // Single-pane fast path: full-viewport scissor (Metal default).
            draw_stream(encoder);
            return;
        }
        for (rect, _) in ranges.iter() {
            let [x0, y0, x1, y1] = *rect;
            let sx = x0.max(0.0).min(self.viewport.0) as u64;
            let sy = y0.max(0.0).min(self.viewport.1) as u64;
            let sw = (x1 - x0).max(0.0).min(self.viewport.0 - sx as f32) as u64;
            let sh = (y1 - y0).max(0.0).min(self.viewport.1 - sy as f32) as u64;
            if sw == 0 || sh == 0 {
                continue;
            }
            encoder.set_scissor_rect(metal::MTLScissorRect {
                x: sx,
                y: sy,
                width: sw,
                height: sh,
            });
            draw_stream(encoder);
        }
        // Reset the scissor so subsequent draws aren't clipped to the last
        // pane's rect (same tail discipline as the page-0 pane loop).
        encoder.set_scissor_rect(metal::MTLScissorRect {
            x: 0,
            y: 0,
            width: self.viewport.0 as u64,
            height: self.viewport.1 as u64,
        });
    }

    /// v1.20.16 (B3): Draw 2 epilogue — draw the legacy page-1 bypass stream
    /// (block view / overlay text whose glyphs live on atlas page 1) with
    /// the page-1 texture pair bound to the SAME texture slots. Runs after
    /// the page-0 legacy draws within the same encoder/pass; full-viewport
    /// (no per-pane scissor): the bypass quads are absolutely positioned and
    /// already row-cropped by the text-level clip (`clip_bottom`), matching
    /// the tail-draw semantics of `draw_legacy_vertex_ranges`.
    pub(crate) fn draw_legacy_page_one_stream(
        &self,
        encoder: &metal::RenderCommandEncoderRef,
        vp_data: &[f32; 2],
    ) {
        let (ring_idx, vertex_count) = {
            let stream = self.legacy_vertices_p1.borrow();
            if stream.is_empty() {
                return;
            }
            let (ring_idx, _size) = self.upload_p1_ring(&stream);
            (ring_idx, stream.len() / 12)
        };
        let p1_ring = self.p1_stream_ring.ring.borrow();
        encoder.set_render_pipeline_state(&self.pipeline);
        encoder.set_vertex_buffer(0, Some(&p1_ring[ring_idx]), 0);
        encoder.set_vertex_bytes(1, 8, vp_data.as_ptr() as *const _);
        // Rebind defensively in case only this path runs (block view).
        self.bind_page_one_fragment_textures(encoder);
        encoder.draw_primitives(MTLPrimitiveType::Triangle, 0, vertex_count as u64);
    }

    /// v1.4.2 Phase B3: Draw dual-stream grid instances (bg then glyph).
    /// For each pane segment, sets the scissor rect and issues two
    /// `draw_indexed_primitives_instanced_base_instance` calls — one for
    /// the bg range (8-float stride) using `bg_stream.pipeline`, one for
    /// the glyph range (16-float stride) using `instanced_pipeline`.
    ///
    /// Single-pane fast path: `pane_instance_ranges` is empty → one
    /// scissor (full viewport), two draw calls covering all instances.
    ///
    /// No-op when both `bg_data_size` and `glyph_data_size` are 0 (matches
    /// the original guard in `encode_and_present`).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_grid_instances(
        &self,
        encoder: &metal::RenderCommandEncoderRef,
        bg_instances: &[f32],
        bg_data_size: u64,
        bg_ring_idx: usize,
        glyph_instances: &[f32],
        glyph_data_size: u64,
        glyph_ring_idx: usize,
        // v1.20.16 (B3): page-1 glyph stream upload (shared P1StreamRing).
        glyph_p1_data_size: u64,
        glyph_p1_ring_idx: usize,
        vp_data: &[f32; 2],
    ) {
        if bg_data_size == 0 && glyph_data_size == 0 && glyph_p1_data_size == 0 {
            return;
        }

        let ranges = self.pane_instance_ranges.borrow();
        let atlas_tex = self.atlas.texture();
        // v1.10.4: RGBA color atlas for color emoji, sampled at texture(1)
        // when a glyph instance carries the fg.a=2.0 sentinel.
        let color_tex = self.atlas.color_texture();
        let glyph_ring = self.instance_ring.borrow();
        let bg_ring = self.bg_stream.ring.borrow();

        if ranges.is_empty() {
            // Single-pane fast path: no scissor (Metal defaults to full
            // viewport). Two draw calls — bg then glyph.
            if bg_data_size > 0 {
                encoder.set_render_pipeline_state(&self.bg_stream.pipeline);
                encoder.set_vertex_buffer(2, Some(&bg_ring[bg_ring_idx]), 0);
                encoder.set_vertex_bytes(1, 8, vp_data.as_ptr() as *const _);
                let bg_count = bg_instances.len() / 8;
                encoder.draw_indexed_primitives_instanced(
                    MTLPrimitiveType::Triangle,
                    6,
                    MTLIndexType::UInt16,
                    &self.index_buffer,
                    0,
                    bg_count as u64,
                );
            }
            if glyph_data_size > 0 {
                encoder.set_render_pipeline_state(&self.instanced_pipeline);
                encoder.set_vertex_buffer(2, Some(&glyph_ring[glyph_ring_idx]), 0);
                encoder.set_vertex_bytes(1, 8, vp_data.as_ptr() as *const _);
                encoder.set_fragment_texture(0, Some(atlas_tex));
                encoder.set_fragment_texture(1, Some(color_tex));
                encoder.set_fragment_sampler_state(0, Some(&self.sampler));
                let glyph_count = glyph_instances.len() / 16;
                encoder.draw_indexed_primitives_instanced(
                    MTLPrimitiveType::Triangle,
                    6,
                    MTLIndexType::UInt16,
                    &self.index_buffer,
                    0,
                    glyph_count as u64,
                );
            }
            // v1.20.16 (B3): page-1 glyph instances draw after the page-0
            // stream under the page-1 texture pair (empty until page 0 fills).
            self.draw_cell_page_one_stream(encoder, glyph_p1_data_size, glyph_p1_ring_idx, vp_data);
        } else {
            for (i, (rect, seg)) in ranges.iter().enumerate() {
                let [x0, y0, x1, y1] = *rect;
                let sx = x0.max(0.0).min(self.viewport.0) as u64;
                let sy = y0.max(0.0).min(self.viewport.1) as u64;
                let sw = (x1 - x0).max(0.0).min(self.viewport.0 - sx as f32) as u64;
                let sh = (y1 - y0).max(0.0).min(self.viewport.1 - sy as f32) as u64;
                if sw == 0 || sh == 0 {
                    tracing::trace!(segment = i, rect = ?rect, "skipping zero-area pane segment");
                    continue;
                }
                encoder.set_scissor_rect(metal::MTLScissorRect {
                    x: sx,
                    y: sy,
                    width: sw,
                    height: sh,
                });

                let bg_start = seg.bg_range.0;
                let bg_end = seg.bg_range.1;
                if bg_end > bg_start {
                    encoder.set_render_pipeline_state(&self.bg_stream.pipeline);
                    encoder.set_vertex_buffer(2, Some(&bg_ring[bg_ring_idx]), 0);
                    encoder.set_vertex_bytes(1, 8, vp_data.as_ptr() as *const _);
                    let bg_start_instance = bg_start / 8;
                    let bg_instance_count = (bg_end - bg_start) / 8;
                    encoder.draw_indexed_primitives_instanced_base_instance(
                        MTLPrimitiveType::Triangle,
                        6,
                        MTLIndexType::UInt16,
                        &self.index_buffer,
                        0,
                        bg_instance_count as u64,
                        0,
                        bg_start_instance as u64,
                    );
                }

                let glyph_start = seg.glyph_range.0;
                let glyph_end = seg.glyph_range.1;
                if glyph_end > glyph_start {
                    encoder.set_render_pipeline_state(&self.instanced_pipeline);
                    encoder.set_vertex_buffer(2, Some(&glyph_ring[glyph_ring_idx]), 0);
                    encoder.set_vertex_bytes(1, 8, vp_data.as_ptr() as *const _);
                    encoder.set_fragment_texture(0, Some(atlas_tex));
                    encoder.set_fragment_texture(1, Some(color_tex));
                    encoder.set_fragment_sampler_state(0, Some(&self.sampler));
                    let glyph_start_instance = glyph_start / 16;
                    let glyph_instance_count = (glyph_end - glyph_start) / 16;
                    encoder.draw_indexed_primitives_instanced_base_instance(
                        MTLPrimitiveType::Triangle,
                        6,
                        MTLIndexType::UInt16,
                        &self.index_buffer,
                        0,
                        glyph_instance_count as u64,
                        0,
                        glyph_start_instance as u64,
                    );
                }

                tracing::trace!(
                    segment = i,
                    rect = ?rect,
                    scissor = ?[sx, sy, sw, sh],
                    bg_instances = (bg_end - bg_start) / 8,
                    glyph_instances = (glyph_end - glyph_start) / 16,
                    "draw dual-stream pane segment"
                );
            }
            // Reset scissor to full viewport so subsequent overlay / block-view
            // draws aren't clipped to the last pane's rect.
            encoder.set_scissor_rect(metal::MTLScissorRect {
                x: 0,
                y: 0,
                width: self.viewport.0 as u64,
                height: self.viewport.1 as u64,
            });
            // v1.20.16 (B3): the page-1 stream draws after the page-0 pane
            // loop, under each pane's scissor rect (see
            // `draw_cell_page_one_stream` — it leaves the scissor reset).
            self.draw_cell_page_one_stream(encoder, glyph_p1_data_size, glyph_p1_ring_idx, vp_data);
        }
    }
}
