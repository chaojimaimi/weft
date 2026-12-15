//! Metal backend: frame encoding and per-pane pipeline state.
//!
//! Extracted from renderer.rs (M4 step 3). Contains buffer ring management
//! and the render pass encoding epilogue. No business types (Block/Settings/etc).
//! v1.11.6 (PLAN_v1116 M3/D-b): renderer construction (device/shaders/
//! pipelines/atlas + the headless golden constructor) moved to
//! `constructor.rs` to stay under the 800-line gate; the live-resize
//! setter test lives there too.

use metal::{MTLClearColor, MTLLoadAction, MTLPixelFormat, MTLStoreAction, RenderPassDescriptor};
use std::cell::{Cell, RefCell};

use crate::paint::zoom_render;
use crate::renderer::MetalRenderer;

mod buffer_capacity;
mod constructor;
mod grid_instances;
pub(crate) use buffer_capacity::LowUsageCounter;
// v1.20.16 (B3): the shared page-1 stream upload ring (renderer field type).
pub(crate) use grid_instances::P1StreamRing;

/// v1.4.2 Phase B3: Per-pane dual-stream ranges paired with the pane's
/// scissor rect. The Metal backend iterates this list to issue per-pane
/// scissor + bg draw + glyph draw without re-deriving counts via `/16`/`/8`.
/// Reuses B2's `PaneInstanceRanges` for the float offsets (Copy + Default
/// via `(usize, usize)` tuples — `Range<usize>` is not `Default`).
pub(crate) type PaneInstanceSegment = (
    crate::layout::Rect,
    crate::paint::grid_instances::PaneInstanceRanges,
);

/// v1.4.2 Phase B3: Background-stream Metal state. Groups the bg pipeline
/// (no atlas sampling) + triple-buffered instance ring. Kept as a single
/// field on `MetalRenderer` to avoid bloating the struct with 4 separate
/// fields (renderer.rs is at the architecture-gate ceiling).
pub(crate) struct BgStream {
    pub pipeline: metal::RenderPipelineState,
    pub ring: RefCell<Vec<metal::Buffer>>,
    pub ring_idx: Cell<usize>,
    pub capacity: Cell<u64>,
    pub low_usage_frames: LowUsageCounter,
}

// v1.11.6: the constructor impl (new/build_paint_core/new_headless_paint)
// moved to `constructor.rs`; this impl holds the frame-encoding methods.

/// B3-1 (PLAN_S2_render): offscreen capacity granularity, in physical px.
/// A live-resize tick moves the viewport by a few px; rounding the allocated
/// capacity up to 256-px steps means a 10-25MB texture realloc happens only
/// every ~256px of growth instead of on every `Resized` tick. Shrinks never
/// realloc (grow-only capacity — see `ensure_offscreen_texture`).
const OFFSCREEN_CAPACITY_STEP_PX: f32 = 256.0;

/// B3-1: round a physical-pixel dimension up to the capacity step. Pure
/// helper (unit-tested): the offscreen texture is allocated at this rounded
/// size so consecutive resize ticks within one step reuse the texture.
fn ceil_to_capacity_step(v: f32) -> u64 {
    let steps = (v / OFFSCREEN_CAPACITY_STEP_PX).ceil().max(1.0);
    steps as u64 * OFFSCREEN_CAPACITY_STEP_PX as u64
}

/// B3-1: rasterization viewport for a render target. Pure helper (unit
/// tested): for the capacity-sized offscreen this is exactly the viewport
/// (capacity ≥ viewport by construction); for the drawable fallback
/// (vp_mismatch frames, where the drawable may be smaller/staler than the
/// viewport) it clamps to the drawable — identical to the pre-B3-1 default
/// full-target viewport, so the async-lag frame's stretch semantics are
/// unchanged.
fn render_viewport_for_target(viewport: (f32, f32), target: (f32, f32)) -> metal::MTLViewport {
    metal::MTLViewport {
        originX: 0.0,
        originY: 0.0,
        width: (viewport.0.min(target.0)).max(0.0) as f64,
        height: (viewport.1.min(target.1)).max(0.0) as f64,
        znear: 0.0,
        zfar: 1.0,
    }
}

/// B3-1: offscreen → drawable blit region. Pure helper (unit-tested): the
/// blit covers the viewport, clamped to the drawable — never the (possibly
/// larger) offscreen capacity, so a retained oversized texture can never
/// inflate the copy.
fn offscreen_blit_size(viewport: (f32, f32), drawable: (f32, f32)) -> (u64, u64) {
    (
        (viewport.0.min(drawable.0)).max(0.0) as u64,
        (viewport.1.min(drawable.1)).max(0.0) as u64,
    )
}

/// v1.20.15 B2: split a scroll blit into per-chunk copies whose source and
/// destination never overlap. One same-texture `copyFromTexture` whose
/// regions overlap is undefined per the Metal spec — and they overlap
/// whenever delta < half the viewport, i.e. on every small scroll.
/// Per-chunk disjointness comes from `height <= delta`: each chunk's src
/// start `dst + delta` sits at or after its own dst end. The cross-chunk
/// overlap is deliberate — chunk k's src region is chunk k+1's dst region —
/// and is safe because blit commands inside one encoder execute in
/// encoding order: emitting in ascending dst order copies each row up
/// before the chunk below it overwrites that band.
///
/// Defined on the upward-scroll domain only (src = dst + delta, content
/// moved up): the caller gate never blits a negative pending_scroll — a
/// downward scroll would make the copy both overlapping and wrong-way, so
/// no blit is issued at all; that frame's content is owned by the grid
/// cache's existing row migration + empty-row rebuild instead. Returns
/// (src_y, dst_y, height) triples in ascending dst order; empty when delta
/// covers (or exceeds) the whole viewport — nothing survives, so nothing
/// is blitted.
fn scroll_blit_chunks(delta_px: u64, viewport_h: u64) -> Vec<(u64, u64, u64)> {
    if delta_px == 0 || delta_px >= viewport_h {
        return Vec::new();
    }
    let surviving = viewport_h - delta_px;
    let chunk_count = surviving.div_ceil(delta_px);
    (0..chunk_count)
        .map(|k| {
            let dst_y = k * delta_px;
            let height = surviving.saturating_sub(dst_y).min(delta_px);
            (dst_y + delta_px, dst_y, height)
        })
        .collect()
}

/// v1.18.2 WP4 (PLAN_v1182 §4-A3): warn threshold for the serialized gesture
/// present's `wait_until_completed` block. 8ms = half the 16.7ms frame
/// budget — PLAN_v1182 §3's G2 judgment row (wait p95 < 8ms → keep the
/// Phase E serial present; ≥ 8ms → escalate with a gpu_us upper-bound
/// argument). Pure predicate so the threshold has a truth-table regression
/// surface in `tests.rs` (the gate's `*/tests.rs` exemption) — a real
/// drag gesture cannot be synthesized headless.
pub(crate) fn present_wait_should_warn(wait_ms: u128) -> bool {
    wait_ms >= 8
}

impl MetalRenderer {
    /// v1.0 P0-c: Ensure the offscreen texture exists and can hold the
    /// current viewport. Returns true if the texture is usable (false on the
    /// first frame or after a failed allocation).
    ///
    /// v1.12.2 B3-1 (PLAN_S2_render): **capacity-based reuse**. The texture
    /// used to be recreated whenever the viewport changed — one 10-25MB GPU
    /// allocation per `Resized` tick during a drag. Now it is allocated at a
    /// 256-px-rounded capacity and only reallocated when the viewport out
    /// grows it (grow-only: shrinks keep the larger texture). Rendering,
    /// sampling, and the presentation blit all operate on the top-left
    /// `viewport` sub-region:
    /// - the render pass declares an explicit viewport (see
    ///   `render_viewport_for_target` at the encoder site), so the shader's
    ///   NDC mapping (which divides by `viewport_size`) never stretches
    ///   content over the capacity;
    /// - the presentation/scroll blits were already viewport-clamped.
    ///
    /// `offscreen_dims` tracks the *valid rendered region* (== current
    /// viewport), not the texture size. A full rebuild is forced when the
    /// texture is (re)allocated (undefined content) **or** when the valid
    /// region grows without a realloc (the newly exposed area was never
    /// rendered) — a shrink needs neither, the old top-left content stays
    /// valid under Load.
    pub(crate) fn ensure_offscreen_texture(&self) -> bool {
        let (vw, vh) = (self.viewport.0, self.viewport.1);
        if vw <= 0.0 || vh <= 0.0 {
            return false;
        }
        let insufficient = match self.offscreen_texture.borrow().as_ref() {
            None => true,
            Some(tex) => (tex.width() as f32) < vw || (tex.height() as f32) < vh,
        };
        if insufficient {
            let descriptor = metal::TextureDescriptor::new();
            descriptor.set_texture_type(metal::MTLTextureType::D2);
            descriptor.set_pixel_format(MTLPixelFormat::BGRA8Unorm);
            descriptor.set_width(ceil_to_capacity_step(vw));
            descriptor.set_height(ceil_to_capacity_step(vh));
            descriptor.set_usage(
                metal::MTLTextureUsage::RenderTarget | metal::MTLTextureUsage::ShaderRead,
            );
            let tex = self.device.new_texture(&descriptor);
            *self.offscreen_texture.borrow_mut() = Some(tex);
            // New textures have undefined content. Force a full redraw so the
            // offscreen is fully rendered with Clear + all rows before any
            // incremental Load path is used.
            self.force_full_grid.set(true);
        } else {
            // Capacity retained. Force a rebuild only if the valid region
            // grew into previously-unrendered texture area.
            let (prev_w, prev_h) = self.offscreen_dims.get();
            if vw > prev_w || vh > prev_h {
                self.force_full_grid.set(true);
            }
        }
        self.offscreen_dims.set((vw, vh));
        self.offscreen_texture.borrow().is_some()
    }

    /// v1.0 P1.5-B1: Render-pass encoding epilogue extracted from `draw()`.
    /// Handles the early-exit idle path, vertex/instance buffer ring uploads,
    /// GPU scroll blit, render pass setup, draw calls, offscreen → drawable
    /// blit, and present. Called at the end of `draw()` with the accumulated
    /// vertex/instance buffers and frame parameters.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode_and_present(
        &self,
        drawable: &metal::MetalDrawableRef,
        // PLAN_zoom Z-f: `&mut Vec` so the frame cache handoff at the two
        // present->flush gaps below can `mem::take` the streams (zero copy).
        // The caller's Vecs come back EMPTY.
        vertices: &mut Vec<f32>,
        bg_instances: &mut Vec<f32>,
        glyph_instances: &mut Vec<f32>,
        clear_color: (f64, f64, f64, f64),
        drawable_tex_size: (f32, f32),
        vp_mismatch: bool,
        view_switched: bool,
    ) {
        let (bg_r, bg_g, bg_b, clear_a) = clear_color;

        // PLAN_zoom Z-f: retain the session-invariant lean-encode handles
        // once (a cheap flag check on every later frame) so the displayLayer
        // pull path can present without ever touching this renderer. The
        // atlas textures are NOT here: they refresh per stashed frame
        // (zoom_render H-1 -- atlas rebuilds replace the whole GlyphAtlas).
        zoom_render::ensure_handles_registered(
            &self.device,
            &self.queue,
            &self.layer,
            &self.pipeline,
            &self.instanced_pipeline,
            &self.bg_stream.pipeline,
            &self.sampler,
            &self.index_buffer,
        );

        // v1.0 P1.5-B1: early-exit only when BOTH instances (grid) and
        // vertices (overlays / block view) are empty. In grid view with no
        // overlays, `vertices` is empty but `instances` carries the cells.
        // v1.4.2 Phase B3: dual-stream — check both bg + glyph streams.
        // v1.20.16 (B3): page-1 streams join the gate — a page-1-only frame
        // must still be encoded (drained), never served by the stale blit.
        let p1_streams_empty =
            self.glyph_p1_stream.borrow().is_empty() && self.legacy_vertices_p1.borrow().is_empty();
        if vertices.is_empty()
            && bg_instances.is_empty()
            && glyph_instances.is_empty()
            && p1_streams_empty
        {
            // Count fully idle frames toward low-water recovery too. Without
            // this, switching away from a one-off huge BlockView frame could
            // retain its upload rings forever because this fast path returns
            // before the normal upload maintenance below.
            {
                let mut ring = self.vertex_buffer_ring.borrow_mut();
                buffer_capacity::resize_ring_for_usage(
                    &self.device,
                    &mut ring,
                    &self.vertex_buffer_capacity,
                    &self.upload_low_usage_frames[0],
                    0,
                );
            }
            {
                let mut ring = self.instance_ring.borrow_mut();
                buffer_capacity::resize_ring_for_usage(
                    &self.device,
                    &mut ring,
                    &self.instance_capacity,
                    &self.upload_low_usage_frames[1],
                    0,
                );
            }
            {
                let mut ring = self.bg_stream.ring.borrow_mut();
                buffer_capacity::resize_ring_for_usage(
                    &self.device,
                    &mut ring,
                    &self.bg_stream.capacity,
                    &self.bg_stream.low_usage_frames,
                    0,
                );
            }
            // v1.0 P1.5-B2: if instances didn't change this frame (no dirty
            // rows, no cursor toggle, no scroll) and the offscreen texture
            // is available, the previous frame's grid content is still valid
            // on the offscreen. Just blit offscreen → drawable — no render
            // pass, no vertex upload, no draw calls. This is the idle-frame
            // fast path (target: < 0.5ms).
            let unchanged = self.instances_unchanged.get();
            let has_offscreen = unchanged && self.ensure_offscreen_texture();
            let command_buffer = self.queue.new_command_buffer();
            // R3 task 6: stamp frame id + mark ENCODE end on the idle path too.
            // Always set_label (even when frame_id == 0): metal 0.29's
            // CommandBufferRef::label() calls nsstring_as_str which panics on
            // a null NSString via slice::from_raw_parts precondition. Without
            // set_label the label is null, and register_gpu_completion_handler
            // below reads .label() to parse the frame id.
            command_buffer.set_label(&format!("weft-frame-{}", self.frame_id.get()));
            self.frame_trace.borrow_mut().encode_end();
            if has_offscreen {
                let blit = command_buffer.new_blit_command_encoder();
                let cache = self.offscreen_texture.borrow();
                let src_tex = cache.as_ref().unwrap();
                // v1.0 fix: clamp blit to the drawable's actual texture size
                // to prevent out-of-bounds writes during live resize.
                // B3-1: also never larger than the viewport — the offscreen
                // capacity may exceed it (shared helper with the main path).
                let (blit_w, blit_h) = offscreen_blit_size(self.viewport, drawable_tex_size);
                blit.copy_from_texture(
                    src_tex,
                    0,
                    0,
                    metal::MTLOrigin { x: 0, y: 0, z: 0 },
                    metal::MTLSize {
                        width: blit_w,
                        height: blit_h,
                        depth: 1,
                    },
                    drawable.texture(),
                    0,
                    0,
                    metal::MTLOrigin { x: 0, y: 0, z: 0 },
                );
                blit.end_encoding();
            } else {
                // No previous content to preserve — clear to background.
                let pass_desc = RenderPassDescriptor::new();
                let color_att = pass_desc.color_attachments().object_at(0).unwrap();
                color_att.set_texture(Some(drawable.texture()));
                color_att.set_load_action(MTLLoadAction::Clear);
                color_att.set_store_action(MTLStoreAction::Store);
                color_att.set_clear_color(MTLClearColor::new(bg_r, bg_g, bg_b, clear_a));
                let encoder = command_buffer.new_render_command_encoder(pass_desc);
                encoder.end_encoding();
            }
            register_gpu_completion_handler(command_buffer);
            if self.live_resize_active {
                // Phase E (Warp parity): serialize the gesture present — the
                // pool drains so next_drawable always vends the NEW size.
                // v1.18.2 WP4 (PLAN_v1182 §4-A3): the wait is the gesture
                // frame's real blocking cost — time it and warn past half a
                // frame budget (RECONCILE_PROBE shape: Instant read +
                // compare; runs only inside this gesture branch, zero
                // steady-state cost). The clock starts AFTER commit() so the
                // probe measures the pure wait_until_completed block — the
                // §3 G2 criterion's input (rust-reviewer P2-1: commit's
                // enqueue cost stays out of the wait figure).
                command_buffer.commit();
                let wait_started = std::time::Instant::now();
                command_buffer.wait_until_completed();
                let wait_ms = wait_started.elapsed().as_millis();
                if present_wait_should_warn(wait_ms) {
                    tracing::warn!(ms = wait_ms, "drag present wait");
                }
                drawable.present();
            } else {
                command_buffer.present_drawable(drawable);
                command_buffer.commit();
            }
            // PLAN_zoom Z-f (E-3 nesting rule): hand off BEFORE the flush --
            // a displayLayer nested in this flush must see the new drawable
            // size as the watermark and skip instead of overwriting the
            // fresh frame. Idle path: all streams empty -> the cache keeps
            // its previous content, only the watermark advances.
            zoom_render::stash_frame(
                std::mem::take(vertices),
                std::mem::take(bg_instances),
                std::mem::take(glyph_instances),
                (bg_r, bg_g, bg_b, clear_a),
                self.viewport,
                std::mem::take(&mut *self.pane_instance_ranges.borrow_mut()),
                std::mem::take(&mut *self.pane_vertex_ranges.borrow_mut()),
                &self.atlas,
                drawable_tex_size,
                // v1.20.16 (B3): empty here (idle gate); stash_frame only
                // replaces its page-1 streams on a real frame, so the cache
                // keeps the previous frame's page-1 streams with its mains.
                std::mem::take(&mut *self.glyph_p1_stream.borrow_mut()),
                std::mem::take(&mut *self.legacy_vertices_p1.borrow_mut()),
            );
            self.flush_core_animation_if_live_resize();
            return;
        }

        // v1.0 P1.5-B0: Upload vertex buffer via triple-buffered ring.
        // Avoids per-frame `new_buffer_with_data` allocation (~540KB/frame).
        // Reuses buffers across frames; only allocates when capacity is
        // exceeded (e.g. on first frame or after resize to a larger grid).
        // v1.0 P1.5-B1: skip upload when `vertices` is empty (grid view with
        // no overlays); only the instance buffer is uploaded in that case.
        // Z-f: byte length spelled out -- `size_of_val` on the `&mut Vec`
        // would measure the Vec header, not the slice.
        let vertex_data_size = (vertices.len() * std::mem::size_of::<f32>()) as u64;
        let mut ring_idx: usize = 0;
        {
            let mut ring = self.vertex_buffer_ring.borrow_mut();
            buffer_capacity::resize_ring_for_usage(
                &self.device,
                &mut ring,
                &self.vertex_buffer_capacity,
                &self.upload_low_usage_frames[0],
                vertex_data_size,
            );
        }
        if vertex_data_size > 0 {
            let ring = self.vertex_buffer_ring.borrow_mut();
            ring_idx = self.vertex_buffer_ring_idx.get();

            // Write vertex data into the current ring buffer.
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
                // at least `vertex_data_size` bytes, so the copy stays in
                // bounds of the storage `contents()` points into.
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        vertices.as_ptr() as *const u8,
                        ptr,
                        vertex_data_size as usize,
                    );
                }
                // did_modify_range signals the GPU to re-read this region.
                buffer.did_modify_range(metal::NSRange {
                    location: 0,
                    length: vertex_data_size,
                });
            }

            // Advance ring index for next frame (triple-buffer rotation).
            self.vertex_buffer_ring_idx.set((ring_idx + 1) % ring.len());
        }

        // v1.0 P1.5-B1: Upload instance buffer via triple-buffered ring.
        // Extracted to grid_instances.rs (v1.4.2 B1).
        // v1.4.2 Phase B3: dual-stream — upload bg runs (8 floats each) and
        // glyph instances (16 floats each) to separate rings. The glyph ring
        // reuses `instance_ring` (same 16-float stride as the legacy path).
        let (bg_ring_idx, bg_data_size) = self.upload_bg_ring(bg_instances);
        let (glyph_ring_idx, glyph_data_size) = self.upload_instance_ring(glyph_instances);
        // v1.20.16 (B3): page-1 cell stream upload (shared ring; empty until
        // atlas page 0 exhausts — zero ring traffic before that).
        let (glyph_p1_ring_idx, glyph_p1_data_size) =
            self.upload_p1_ring(&self.glyph_p1_stream.borrow());

        // v1.0 P1.5-B0: Use set_vertex_bytes for viewport uniform (8 bytes)
        // instead of allocating a new MTLBuffer every frame. This is the
        // Metal-recommended way to pass small constants (< 4KB).
        let vp_data: [f32; 2] = [self.viewport.0, self.viewport.1];

        // v1.0 P0-c: GPU scroll blit. Render to a persistent offscreen
        // texture instead of drawing directly to the drawable. This enables
        // blitting the unchanged region within the offscreen on scroll,
        // avoiding a full vertex rebuild + rasterization for the majority
        // of the screen that didn't change.
        //
        // v1.0 fix: when the drawable texture size doesn't match the viewport
        // (macOS live-resize async lag), skip the offscreen and render directly
        // to the drawable. Otherwise the offscreen→drawable blit would only
        // cover the top-left portion of the drawable, leaving stale content
        // elsewhere → "content squished to top-left" visual artifact.
        let has_offscreen = !vp_mismatch && self.ensure_offscreen_texture();

        let command_buffer = self.queue.new_command_buffer();
        // R3 task 6: stamp the frame id on the command buffer label so the
        // async add_completed_handler can correlate GPU completion. Always
        // set_label (even when frame_id == 0): metal 0.29's label() panics on
        // null NSString via slice::from_raw_parts precondition, and
        // register_gpu_completion_handler below reads .label() unconditionally
        // when the gpu probe is installed (main.rs installs it at startup).
        command_buffer.set_label(&format!("weft-frame-{}", self.frame_id.get()));

        // v1.0 P0-c: If scrolling and not force_full, blit the unchanged
        // region within the offscreen texture (src_y=Δ → dst_y=0) before
        // rendering. The render pass then uses load_action=Load to preserve
        // the blitted content, only drawing the newly exposed rows.
        //
        // v1.20.15 B2: only an upward scroll (pending_scroll > 0) blits.
        // A negative delta (scroll down) no longer blits at all: the old
        // unsigned_abs copy ran through an overlapping region AND moved
        // content the wrong way — both are removed by this gate. That
        // frame's content correctness is owned by the pre-existing
        // mechanisms (the grid cache's row migration plus the empty-row
        // rebuild pass in `build_grid_instances`), not by a blit.
        let pending_scroll = self.pending_scroll_delta.get();
        let can_blit_scroll = has_offscreen
            && !self.force_full_cached.get()
            && pending_scroll > 0
            && self.offscreen_texture.borrow().is_some();

        if can_blit_scroll {
            let cache = self.offscreen_texture.borrow();
            let tex = cache.as_ref().unwrap();
            let ch = self.cell_height() as f32;
            let vp_h = self.viewport.1;
            // pending_scroll > 0 means content moved up (new lines at bottom).
            // Blit the surviving bottom region from y=Δ*ch up to y=0.
            //
            // v1.20.15 B2: emit per-chunk copies with disjoint src/dst —
            // a single same-texture copyFromTexture with overlapping
            // regions is undefined per the Metal spec.
            let delta_px = (pending_scroll.unsigned_abs() as f32 * ch) as u64;
            let chunks = scroll_blit_chunks(delta_px, vp_h as u64);
            if !chunks.is_empty() {
                let blit = command_buffer.new_blit_command_encoder();
                for (src_y, dst_y, height) in chunks {
                    let src_origin = metal::MTLOrigin {
                        x: 0,
                        y: src_y,
                        z: 0,
                    };
                    let dst_origin = metal::MTLOrigin {
                        x: 0,
                        y: dst_y,
                        z: 0,
                    };
                    let size = metal::MTLSize {
                        width: self.viewport.0 as u64,
                        height,
                        depth: 1,
                    };
                    blit.copy_from_texture(tex, 0, 0, src_origin, size, tex, 0, 0, dst_origin);
                }
                blit.end_encoding();
            }
        }

        // Render pass — target the offscreen texture (or fall back to the
        // drawable if offscreen is unavailable).
        let pass_desc = RenderPassDescriptor::new();
        let color_att = pass_desc.color_attachments().object_at(0).unwrap();
        let target_tex: metal::Texture;
        if has_offscreen {
            let cache = self.offscreen_texture.borrow();
            target_tex = cache.as_ref().unwrap().clone();
            color_att.set_texture(Some(&target_tex));
            // P0-c fix: Only Clear when force_full (full rebuild). Incremental
            // frames must use Load to preserve the previous frame's offscreen
            // content — P0-b only re-renders dirty rows, so Clear would wipe
            // non-dirty rows to background, causing blank/flickering content.
            // When blitting, Load preserves the blitted scroll content.
            //
            // Flicker fix (Step 1): block view always rebuilds ALL vertices
            // every frame (no incremental path), so Load is correct in steady
            // state — Clear would briefly wipe the screen to background
            // between the clear and the redraw, which is the visible flicker.
            // Grid view keeps using force_full_cached to decide Clear vs Load.
            //
            // CRITICAL: must also Clear when force_full_grid is set (new/resize
            // offscreen texture with UNDEFINED content). Without this, Load
            // reads garbage → severe flicker + potential GPU issues. This flag
            // is set by ensure_offscreen_texture on (re)creation. Block view
            // must clear it here because it doesn't call build_grid_instances
            // (which clears it in grid view).
            //
            // v1.0 P1.5-B0 fix: removed `self.prev_show_blocks.get()` from the
            // condition. Block view now uses Load (incremental rendering) just
            // like grid view — the always-Clear was a workaround for the ring
            // bug (ring_idx-1) and itself caused flicker. With the ring bug
            // fixed, Load is correct for block view too.
            let need_clear = view_switched
                || self.force_full_grid.get()
                || (!self.prev_show_blocks.get() && self.force_full_cached.get());
            if need_clear {
                color_att.set_load_action(MTLLoadAction::Clear);
                color_att.set_clear_color(MTLClearColor::new(bg_r, bg_g, bg_b, clear_a));
                // Block view path doesn't go through build_grid_instances,
                // so force_full_grid would never be cleared — clear it here.
                self.force_full_grid.set(false);
            } else {
                color_att.set_load_action(MTLLoadAction::Load);
            }
        } else {
            color_att.set_texture(Some(drawable.texture()));
            // No offscreen: block view uses Clear+redraw (same as grid view)
            // because drawable Load after present is undefined in Metal.
            color_att.set_load_action(MTLLoadAction::Clear);
            color_att.set_clear_color(MTLClearColor::new(bg_r, bg_g, bg_b, clear_a));
        }
        color_att.set_store_action(MTLStoreAction::Store);

        let encoder = command_buffer.new_render_command_encoder(pass_desc);
        // B3-1 (PLAN_S2_render): explicit viewport. Metal's default viewport
        // is the whole render target; with the capacity-sized offscreen that
        // would stretch the NDC mapping (text_shader.metal divides by
        // viewport_size) across the full texture. Clamped to the target so
        // the drawable-fallback frame keeps the pre-B3-1 full-target behavior.
        let target_dims: (f32, f32) = if has_offscreen {
            let cache = self.offscreen_texture.borrow();
            let tex = cache.as_ref().expect("has_offscreen implies texture");
            (tex.width() as f32, tex.height() as f32)
        } else {
            let d = drawable.texture();
            (d.width() as f32, d.height() as f32)
        };
        encoder.set_viewport(render_viewport_for_target(self.viewport, target_dims));

        // v1.0 P1.5-B1: Draw 1 — grid instances (instanced pipeline).
        // Extracted to grid_instances.rs (v1.4.2 B1).
        // v1.4.2 Phase B3: dual-stream — bg runs (8 floats) drawn first
        // with the bg pipeline (no atlas), then glyph instances (16 floats)
        // with the instanced pipeline (atlas-sampled). Per-pane scissor is
        // applied when `pane_instance_ranges` is non-empty (multi-pane).
        self.draw_grid_instances(
            encoder,
            bg_instances,
            bg_data_size,
            bg_ring_idx,
            glyph_instances,
            glyph_data_size,
            glyph_ring_idx,
            // v1.20.16 (B3): page-1 stream, second draw call, page-1 pair.
            glyph_p1_data_size,
            glyph_p1_ring_idx,
            &vp_data,
        );

        // v1.0 P1.5-B1: Draw 2 — overlays / block view (legacy pipeline).
        // Uses the per-vertex descriptor (3×float4, stride 48) + B0 ring.
        if vertex_data_size > 0 {
            let tex = self.atlas.texture();
            // v1.10.4: RGBA color atlas for color emoji (fg.a=2.0 sentinel).
            let color_tex = self.atlas.color_texture();
            encoder.set_render_pipeline_state(&self.pipeline);
            let ring = self.vertex_buffer_ring.borrow();
            // v1.0 P1.5-B0 fix: render the buffer we wrote just this frame
            // (ring[ring_idx]), NOT ring_idx-1 (which is last frame's buffer
            // and caused content-change flicker in block view).
            let cur = ring_idx;
            encoder.set_vertex_buffer(0, Some(&ring[cur]), 0);
            // v1.0 P1.5-B0: set_vertex_bytes for viewport (8 bytes << 4KB limit).
            encoder.set_vertex_bytes(1, 8, vp_data.as_ptr() as *const _);
            // Atlas + sampler may already be bound from the instance draw;
            // rebind defensively in case only this path runs (block view).
            encoder.set_fragment_texture(0, Some(tex));
            encoder.set_fragment_texture(1, Some(color_tex));
            encoder.set_fragment_sampler_state(0, Some(&self.sampler));

            self.draw_legacy_vertex_ranges(encoder, vertices.len());
        }
        // v1.20.16 (B3): Draw 2 epilogue — page-1 bypass stream draws in the
        // same pass under the page-1 pair (also on only-page-1 frames).
        self.draw_legacy_page_one_stream(encoder, &vp_data);
        encoder.end_encoding();

        // v1.0 P0-c: If we rendered to the offscreen, blit it to the
        // drawable for presentation.
        if has_offscreen {
            let blit = command_buffer.new_blit_command_encoder();
            let cache = self.offscreen_texture.borrow();
            let src_tex = cache.as_ref().unwrap();
            let drawable_tex = drawable.texture();
            // v1.0 fix: clamp blit to the drawable's actual texture size to
            // prevent out-of-bounds writes during macOS live resize (when
            // next_drawable returns a texture with the previous dimensions).
            // B3-1: also never larger than the viewport — the offscreen
            // capacity may exceed it after grow-only reuse.
            let (blit_w, blit_h) = offscreen_blit_size(self.viewport, drawable_tex_size);
            blit.copy_from_texture(
                src_tex,
                0,
                0,
                metal::MTLOrigin { x: 0, y: 0, z: 0 },
                metal::MTLSize {
                    width: blit_w,
                    height: blit_h,
                    depth: 1,
                },
                drawable_tex,
                0,
                0,
                metal::MTLOrigin { x: 0, y: 0, z: 0 },
            );
            blit.end_encoding();
        }

        // R3 task 6: ENCODE segment ends here (just before commit). Register a
        // GPU-completion handler so we can correlate the async GPU finish back
        // to this frame's id. The handler captures the submit timestamp and
        // posts FrameGpuComplete to the global channel drained on the main
        // thread next frame. Triple-buffering means this lands 1–2 frames late.
        self.frame_trace.borrow_mut().encode_end();
        register_gpu_completion_handler(command_buffer);
        if self.live_resize_active {
            // Phase E (Warp parity): serialize the gesture present — the pool
            // drains so next_drawable always vends the NEW size.
            // v1.18.2 WP4 (PLAN_v1182 §4-A3): gesture-frame wait probe —
            // same RECONCILE_PROBE shape as the idle path branch above;
            // clock starts AFTER commit() (pure wait口径, rust-reviewer
            // P2-1, matching the idle path branch).
            command_buffer.commit();
            let wait_started = std::time::Instant::now();
            command_buffer.wait_until_completed();
            let wait_ms = wait_started.elapsed().as_millis();
            if present_wait_should_warn(wait_ms) {
                tracing::warn!(ms = wait_ms, "drag present wait");
            }
            drawable.present();
        } else {
            command_buffer.present_drawable(drawable);
            command_buffer.commit();
        }
        // PLAN_zoom Z-f (E-3 nesting rule): same handoff point as the idle
        // path above -- streams + watermark move into the frame cache before
        // the flush so a nested displayLayer dedups against the new drawable
        // size. At least one stream is non-empty here (the idle branch
        // returned), so the cache does a full content replace.
        zoom_render::stash_frame(
            std::mem::take(vertices),
            std::mem::take(bg_instances),
            std::mem::take(glyph_instances),
            (bg_r, bg_g, bg_b, clear_a),
            self.viewport,
            std::mem::take(&mut *self.pane_instance_ranges.borrow_mut()),
            std::mem::take(&mut *self.pane_vertex_ranges.borrow_mut()),
            &self.atlas,
            drawable_tex_size,
            // v1.20.16 (B3): drain the page-1 streams into the zoom cache.
            std::mem::take(&mut *self.glyph_p1_stream.borrow_mut()),
            std::mem::take(&mut *self.legacy_vertices_p1.borrow_mut()),
        );
        self.flush_core_animation_if_live_resize();
    }

    /// v1.11.6 (PLAN_v1116 M2 step 4 / architect P1-6): while live-resize
    /// present mode is active, `presentsWithTransaction` commits the drawable
    /// synchronously with the enclosing Core Animation transaction — but the
    /// resized layer bounds and the new pixels only land together if that
    /// transaction is actually flushed this frame. Without the explicit
    /// flush the stretched-frame artifact survives (bounds change and frame
    /// land in different transactions). No-op when no live resize is active.
    /// Typed `objc2-quartz-core` API, unwind-guarded per project rule.
    ///
    /// v1.12.2 B2 (PLAN_S2_render): also gated by the
    /// `presents_with_transaction_live_resize` config switch (default off) —
    /// the synchronous flush waits on the WindowServer for 0-33ms, which
    /// stopped paying for itself once resize commits fell to ~3ms. Every
    /// flush that passes the gate bumps `core_animation_flushes` so tests
    /// can observe the gate end-to-end.
    fn flush_core_animation_if_live_resize(&self) {
        if !self.live_resize_flip_enabled || !self.live_resize_active {
            return;
        }
        self.core_animation_flushes
            .set(self.core_animation_flushes.get().saturating_add(1));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            objc2_quartz_core::CATransaction::flush();
        }));
        // P2-1 (rust-reviewer): a swallowed unwind would silently disable the
        // atomic live-resize commit — leave a trail instead.
        if result.is_err() {
            tracing::warn!(
                "CATransaction::flush panicked; live-resize frame may not commit atomically"
            );
        }
    }
}

/// Register an `add_completed_handler` on the command buffer that measures
/// GPU elapsed time and posts it to the global frame-trace channel. No-op when
/// the channel was never installed (probe disabled — the tx is `None`).
///
/// The `block::Block` must be `'static + Send` because Metal invokes it on an
/// internal thread; we therefore capture only the submit `Instant` and the
/// `frame_id`, never `&self`.
fn register_gpu_completion_handler(command_buffer: &metal::CommandBufferRef) {
    let Some(tx) = crate::frame_trace::gpu_completion_tx() else {
        return;
    };
    let submitted = std::time::Instant::now();
    let frame_id = command_buffer
        .label()
        .strip_prefix("weft-frame-")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    // ConcreteBlock::new wraps the closure; .copy() moves it to the heap as an
    // RcBlock that derefs to Block<...>, which is what add_completed_handler
    // expects. The block must outlive this call site — Metal retains it until
    // the GPU invokes it, and the closure is 'static (captures only owned data).
    let block = block::ConcreteBlock::new(move |_cmd_buf: &metal::CommandBufferRef| {
        let gpu_us = submitted.elapsed().as_micros() as u64;
        // Channel send errors (receiver dropped during shutdown) are ignored —
        // the trace is best-effort and must never panic the GPU thread.
        let _ = tx.send(crate::frame_trace::FrameGpuComplete { frame_id, gpu_us });
    })
    .copy();
    command_buffer.add_completed_handler(&block);
}

#[cfg(test)]
mod tests;
