//! v1.20.20 浮层玻璃容器的 Metal encode 侧：CAMetalLayer #2 render pass +
//! 双 drawable 同帧 present（含 live_resize 手动 present 分支）。
//!
//! 按 sibling-module 惯例从 `metal_backend/mod.rs` 拆出（mod.rs 只留接线，
//! 800 行 gate 预算）。坐标系选型 (b)（评审 P1）：#2 drawableSize = 玻璃域
//! rect（外扩后）物理尺寸；overlay 内容顶点经
//! `translate_to_surface_local`（偏移 = 玻璃域 rect 原点）平移为局部坐标
//! 后上传，viewport uniform 传玻璃域尺寸——既有 shader 的 NDC 映射除以
//! viewport（mod.rs:588-601 语义），零 shader 改动；y 方向与 base 同套
//! V-swap 语义。overlay 流不计入 frame_trace 的 vertex_count /
//! grid_upload_bytes（draw_overlays.rs 计数口径注记）——口径差异已知。

use metal::{MTLClearColor, MTLLoadAction, MTLStoreAction, RenderPassDescriptor};

use crate::renderer::MetalRenderer;

/// 本帧 glass overlay pass 的 present 凭据：#2 drawable（owned retain，
/// encode 返回后 layer 借用即结束）。
pub(crate) struct GlassOverlayPass {
    drawable: metal::MetalDrawable,
}

impl GlassOverlayPass {
    /// 调度路径：command buffer commit 时随帧 present（与 base 的
    /// present_drawable 同一 command buffer → 防双 layer 帧错位）。
    fn schedule_present(&self, command_buffer: &metal::CommandBufferRef) {
        command_buffer.present_drawable(&self.drawable);
    }

    /// live_resize 路径：base commit → wait → 手动 present 之后，#2 同样
    /// 手动 present（该分支不走 present_drawable——否则拖拽缩放期间玻璃
    /// 内容冻结，恰是 GUI 验收「开 palette 缩放窗口」场景）。
    fn present_now(&self) {
        self.drawable.present();
    }
}

impl MetalRenderer {
    /// glass overlay 流上传 ring（triple-buffer，模式同 base 的
    /// vertex_buffer_ring；独立 ring 以免与 base 上传互相挤占 ring 序）。
    fn upload_glass_overlay_ring(&self, vertices: &[f32]) -> (usize, u64) {
        let data_size = std::mem::size_of_val(vertices) as u64;
        {
            let mut ring = self.glass_overlay_ring.borrow_mut();
            super::buffer_capacity::resize_ring_for_usage(
                &self.device,
                &mut ring,
                &self.glass_overlay_capacity,
                &self.glass_overlay_low_usage,
                data_size,
            );
        }
        if data_size == 0 {
            return (0, 0);
        }
        let ring = self.glass_overlay_ring.borrow();
        let ring_idx = self.glass_overlay_ring_idx.get();
        let buffer = &ring[ring_idx];
        {
            let ptr = buffer.contents() as *mut u8;
            // SAFETY: same two invariants as the base vertex ring upload
            // (mod.rs): the slot is ring.len() frames stale (frames in
            // flight ≤ ring length), and resize_ring_for_usage above
            // guarantees the buffer holds at least `data_size` bytes.
            // SAFETY: 两条不变量见上方注释——槽位已陈旧 ring.len() 帧
            // （in-flight ≤ ring 长）+ 容量 ≥ data_size，copy 越界不可能。
            unsafe {
                std::ptr::copy_nonoverlapping(
                    vertices.as_ptr() as *const u8,
                    ptr,
                    data_size as usize,
                );
            }
            buffer.did_modify_range(metal::NSRange {
                location: 0,
                length: data_size,
            });
        }
        self.glass_overlay_ring_idx.set((ring_idx + 1) % ring.len());
        (ring_idx, data_size)
    }

    /// 编码 #2 render pass：drain overlay 流 → translate 到玻璃域局部坐标
    /// → 上传 ring → clear(透明) render pass（复用 legacy pipeline 的
    /// NDC/除以 viewport 语义）。overlay 流空时：可见则隐藏玻璃组并返回
    /// None（idle/无浮层帧 #2 不参与）。
    fn encode_glass_overlay_pass(
        &self,
        command_buffer: &metal::CommandBufferRef,
    ) -> Option<GlassOverlayPass> {
        if !self.glass_active.get() {
            return None;
        }
        let verts = std::mem::take(&mut *self.glass_overlay_vertices.borrow_mut());
        let mut handles = self.glass_handles.borrow_mut();
        let handles = handles.as_mut()?;
        if verts.is_empty() {
            // overlay 流空且可见 → 隐藏（方案 §5.3）。
            if self.glass_rect.get().is_some() {
                crate::glass_overlay::set_glass_visible(handles, false);
                self.glass_rect.set(None);
            }
            return None;
        }
        let rect = self.glass_rect.get()?;
        // nextDrawable 可能阻塞（池空 ≤1s）：maximumDrawableCount=2 且仅
        // 浮层开时 present，正常帧即时返回；None（层未就绪）→ 本帧跳过，
        // 玻璃组保持上帧内容（下一浮层帧重试）。
        let drawable_ref = handles.overlay_layer.next_drawable()?;
        // owned retain：encode 返回后 handles 的 RefCell 借用即结束，
        // present 凭据独立于借用存活。
        let drawable = drawable_ref.to_owned();

        let local = crate::glass_overlay::translate_to_surface_local(&verts, rect);
        let (ring_idx, data_size) = self.upload_glass_overlay_ring(&local);
        let vp: [f32; 2] = [rect[2] - rect[0], rect[3] - rect[1]];

        let pass_desc = RenderPassDescriptor::new();
        let color_att = pass_desc.color_attachments().object_at(0).unwrap();
        color_att.set_texture(Some(drawable.texture()));
        // 清透明：玻璃材质做背景，本 pass 只叠内容像素。
        color_att.set_load_action(MTLLoadAction::Clear);
        color_att.set_clear_color(MTLClearColor::new(0.0, 0.0, 0.0, 0.0));
        color_att.set_store_action(MTLStoreAction::Store);
        let encoder = command_buffer.new_render_command_encoder(pass_desc);
        // NDC 语义 = 既有 shader 除以 viewport uniform（mod.rs:588-601）；
        // viewport 即玻璃域物理尺寸。
        encoder.set_viewport(metal::MTLViewport {
            originX: 0.0,
            originY: 0.0,
            width: f64::from(vp[0]),
            height: f64::from(vp[1]),
            znear: 0.0,
            zfar: 1.0,
        });
        if data_size > 0 {
            let ring = self.glass_overlay_ring.borrow();
            encoder.set_render_pipeline_state(&self.pipeline);
            encoder.set_vertex_buffer(0, Some(&ring[ring_idx]), 0);
            encoder.set_vertex_bytes(1, 8, vp.as_ptr() as *const _);
            let tex = self.atlas.texture();
            let color_tex = self.atlas.color_texture();
            encoder.set_fragment_texture(0, Some(tex));
            encoder.set_fragment_texture(1, Some(color_tex));
            encoder.set_fragment_sampler_state(0, Some(&self.sampler));
            encoder.draw_primitives(
                metal::MTLPrimitiveType::Triangle,
                0,
                (local.len() / 12) as u64,
            );
        }
        encoder.end_encoding();
        Some(GlassOverlayPass { drawable })
    }
}

/// encode 尾段接线（mod.rs 调用）：#2 pass 编码 + base/#2 双 drawable
/// present。两支 drawable 在同一 command buffer 同帧提交（防 base 新 /
/// overlay 旧帧错位，方案 §7 风险表第 2 行）。
///
/// live_resize 分支（评审 P2，方案 §5.3）：主路径不走 `present_drawable`
/// 而是 commit → wait → 手动 `present()`（原 mod.rs Phase E Warp-parity
/// 语义，连 wait 探针一起原样接管）；该分支 #2 drawable 同样手动 present，
/// 否则拖拽缩放期间玻璃内容冻结。
pub(crate) fn encode_and_present_glass(
    renderer: &MetalRenderer,
    command_buffer: &metal::CommandBufferRef,
    drawable: &metal::MetalDrawableRef,
    live_resize_active: bool,
) {
    let glass = renderer.encode_glass_overlay_pass(command_buffer);
    if live_resize_active {
        // Phase E (Warp parity): serialize the gesture present — the pool
        // drains so next_drawable always vends the NEW size. v1.18.2 WP4
        // (PLAN_v1182 §4-A3): gesture-frame wait probe — clock starts AFTER
        // commit() (pure wait 口径, rust-reviewer P2-1).
        command_buffer.commit();
        let wait_started = std::time::Instant::now();
        command_buffer.wait_until_completed();
        let wait_ms = wait_started.elapsed().as_millis();
        if super::present_wait_should_warn(wait_ms) {
            tracing::warn!(ms = wait_ms, "drag present wait");
        }
        drawable.present();
        if let Some(glass) = &glass {
            glass.present_now();
        }
    } else {
        if let Some(glass) = &glass {
            glass.schedule_present(command_buffer);
        }
        command_buffer.present_drawable(drawable);
        command_buffer.commit();
    }
}
