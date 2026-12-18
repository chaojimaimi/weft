//! Runtime configuration, geometry, and display-scale methods for `MetalRenderer`.

use core_graphics_types::geometry::CGSize;
use tracing::info;
use winit::window::Window;

use crate::glyph::GlyphAtlas;
use crate::macos_window::set_layer_opaque;
use crate::renderer::MetalRenderer;
use weft_core::config::{FontConfig, Theme};

impl MetalRenderer {
    /// v1.20.0 (PLAN_v1200 §4 D10): per-frame pane-state projection. The
    /// redraw path calls this once per pane bind; `complete_block_overlay` is
    /// the paint-path single source (overlay emission, surfaces geometry,
    /// cache sync and metrics all read it). Companion of the
    /// `grid_scroll_px` projection it replaces — one call, zero net lines in
    /// the caller (redraw_controller.rs is at its line ceiling).
    pub(crate) fn sync_pane_frame_state(
        &mut self,
        grid_scroll_px: f32,
        complete_block_overlay: bool,
    ) {
        self.grid_scroll_px = grid_scroll_px;
        self.complete_block_overlay = complete_block_overlay;
    }

    /// Swap the active theme. Recolors the whole screen on the next draw
    /// (colors are resolved per-frame from cells' color-origins + this theme +
    /// the terminal palette, so no rebuild is needed).
    /// B3-2 P1 fix (rust-reviewer): invalidate every background-pane row
    /// cache (same trigger family as `styled_line_cache.bump_generation`).
    /// Starts at 1; `wrapping_add(1).max(1)` keeps 0 unreachable so a
    /// zero-initialized cache entry never spuriously matches.
    fn bump_background_grid_generation(&self) {
        self.background_grid_generation
            .set(self.background_grid_generation.get().wrapping_add(1).max(1));
        // v1.13.5 T16b: theme/contrast/bold-is-bright/scale colors are baked
        // into the background block-pane vertices — clear the cache map
        // outright (belt to the fingerprint's theme_generation member).
        self.background_block_caches.borrow_mut().clear();
    }

    pub fn set_theme(&mut self, theme: Theme) {
        self.theme = theme;
        // Colors are baked into cached vertices — force a full rebuild.
        self.force_full_grid.set(true);
        // v1.4.1: invalidate styled-line cache — theme colors are baked into
        // cached block-view vertices, so a theme change requires re-rendering
        // all styled lines from scratch.
        self.styled_line_cache.borrow_mut().bump_generation();
        // B3-2 P1 fix (rust-reviewer): theme colors are baked into the
        // background-pane row caches too.
        self.bump_background_grid_generation();
    }

    pub fn set_minimum_contrast(&mut self, minimum_contrast: f32) {
        let minimum_contrast =
            crate::settings_validation::runtime_minimum_contrast(minimum_contrast);
        if (self.minimum_contrast - minimum_contrast).abs() <= f32::EPSILON {
            return;
        }
        self.minimum_contrast = minimum_contrast;
        self.force_full_grid.set(true);
        self.styled_line_cache.borrow_mut().bump_generation();
        self.bump_background_grid_generation();
    }

    pub fn set_semantic_output_enabled(&mut self, enabled: bool) {
        if self.semantic_output_enabled == enabled {
            return;
        }
        self.semantic_output_enabled = enabled;
        self.styled_line_cache.borrow_mut().bump_generation();
    }

    /// v1.11.3 (PLAN_v1113 §3.3, R8): flip bold→bright resolution.
    ///
    /// **Must invalidate BOTH caches** — this is not just a styled-line
    /// concern (the `set_semantic_output_enabled` precedent only bumps the
    /// styled cache): the grid-row instance cache bakes resolved colors via
    /// `build_row_instances`, so a stale grid cache would keep old palette
    /// colors on the live grid while block history flipped. The semantic
    /// precedent (runtime.rs:40-43) is insufficient here by design.
    pub fn set_bold_is_bright(&mut self, flag: bool) {
        if self.bold_is_bright == flag {
            return;
        }
        self.bold_is_bright = flag;
        self.force_full_grid_redraw();
        self.styled_line_cache.borrow_mut().bump_generation();
        self.bump_background_grid_generation();
    }

    /// v1.0 P0-b: Force a full grid redraw on the next draw. Call on resize,
    /// tab switch, selection change, or any event that invalidates the
    /// per-row vertex cache. Takes `&self` (not `&mut self`) because it only
    /// touches `Cell` fields — needed so it can be called from within `draw()`
    /// while a `drawable` borrow is alive.
    pub fn force_full_grid_redraw(&self) {
        self.force_full_grid.set(true);
        // v1.18.2 WP3 (PLAN_v1182 §4-A2): arm the frame-trace attribution
        // latch — the first draw after this call reports
        // `grid_force_full=true` in its frame line (G5 calibration:
        // force-full vs incremental frame cost).
        self.grid_force_full_pending.set(true);
        // v1.0 P1.5-B2: a forced redraw means instances WILL change — clear
        // the unchanged flag so draw() doesn't skip the instance draw call.
        self.instances_unchanged.set(false);
    }

    /// Set popup dimensions (from App drag state).
    pub fn set_popup_size(&mut self, width_scale: f32, max_rows: usize) {
        self.popup_width_scale = width_scale;
        self.popup_max_rows = max_rows;
    }

    /// Content padding in physical pixels (logical config × scale).
    pub fn padding_x(&self) -> f32 {
        self.padding_x
    }

    /// Content padding in physical pixels (logical config × scale).
    pub fn padding_y(&self) -> f32 {
        self.padding_y
    }

    /// Update content padding (logical config px). Caller must recompute the
    /// grid layout afterwards — padding changes the usable rows/cols.
    pub fn set_padding(&mut self, padding_logical: (u32, u32)) {
        self.padding_x = padding_logical.0 as f32 * self.scale as f32;
        self.padding_y = padding_logical.1 as f32 * self.scale as f32;
    }

    /// Update window background opacity [0,1]. Recolors the next frame (bg
    /// alpha is resolved per-frame); also flips the CAMetalLayer opaque flag.
    pub fn set_opacity(&mut self, opacity: f32) {
        self.opacity = crate::settings_validation::runtime_opacity(opacity);
        // SAFETY: layer is a valid CAMetalLayer; setOpaque: is its property setter.
        unsafe {
            set_layer_opaque(&self.layer, self.opacity >= 1.0);
        }
        // v1.4.1: invalidate styled-line cache — background alpha is baked
        // into cached block-view vertices via `resolve_cell_color`, so an
        // opacity change requires re-rendering all styled lines.
        self.styled_line_cache.borrow_mut().bump_generation();
    }

    /// Current resolved theme (for applying to new tabs etc.).
    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    /// Viewport dimensions (width, height) in physical pixels.
    pub fn viewport(&self) -> (f32, f32) {
        self.viewport
    }

    /// v1.10.25 Batch 3 (FIX_SELECTION_AND_RESIZE_REMAINING): consume the
    /// one-shot stage-4 RESIZE_PROBE gate armed by `resize()`; returns the
    /// resize→present elapsed time the caller logs once per resize.
    pub(crate) fn take_resize_present_probe(&self) -> Option<std::time::Instant> {
        self.resize_present_probe.take()
    }

    /// v1.11.6 (PLAN_v1116 M2/D-i): live-resize present mode. While macOS
    /// live-resizes the window, present the frame inside the current Core
    /// Animation transaction so the resized layer bounds and the new pixels
    /// commit atomically (Warp precedent) — kills the "old frame stretched
    /// to new bounds" artifact. Async present resumes when the resize ends.
    ///
    /// PLAN_zoom_drawable_stall Phase E (Warp parity): the layer bind and the
    /// `live_resize_active` tracking are UNCONDITIONAL and gesture-scoped
    /// (the feed is the gesture-only `in_live_resize` poll) — metal_backend's
    /// serialized gesture present routes on the flag in the default config
    /// too. The pull stand-down forwarding also runs unconditionally (before
    /// any gate); Phase D's bypass is superseded by it.
    ///
    /// v1.12.2 B2 (PLAN_S2_render): `presents_with_transaction_live_resize`
    /// (`live_resize_flip_enabled`) now rolls back ONLY the legacy explicit
    /// CATransaction flush, which self-checks the gate at its metal_backend
    /// call site. The flip+flush premise (v1.11.6 M2 / v1.11.9 / v1.11.10)
    /// was a 46-115ms frame budget; after S3/B1/B3 a commit is ~3ms and every
    /// vsync has a frame, so the synchronous flush's 0-33ms WindowServer wait
    /// became the dominant cost — see the FIX_DRAG_RESIZE_STUTTER.md
    /// appendix "为何翻转 presentsWithTransaction".
    pub(crate) fn set_live_resize(&mut self, active: bool) {
        // Phase E: tracked unconditionally, first — the serialized gesture
        // present (metal_backend) and the warm-atlas consumers read the true
        // gesture state in every config.
        self.live_resize_active = active;
        // Phase E: the pull STANDS DOWN during the gesture (Warp presents
        // once per tick) instead of bypassing the present-rate limiter.
        crate::paint::zoom_render::set_pull_live_resize_stand_down(active);
        // F7-2 (PLAN_v1184 §2-F7-2): the live-resize leg of the block-rewrap
        // freeze rides the same unconditional gesture poll — the bit pairs
        // because the false reset does not depend on a later
        // RedrawRequested (the last drag event can be a Resized).
        crate::paint::zoom_render::set_rewrap_freeze_live_resize(active);
        self.layer.set_presents_with_transaction(active); // metal-rs typed API
        if self.live_resize_flip_enabled {
            // Legacy flip+flush observability only; the flush itself is
            // gated at the metal_backend call site.
            tracing::debug!(active, "live resize present mode");
        }
    }

    pub fn resize(&mut self, window: &Window, size: winit::dpi::PhysicalSize<u32>) {
        // Use physical pixels for viewport to match drawable_size and grid dimensions
        let vp_w = size.width as f32;
        let vp_h = size.height as f32;
        self.viewport = (vp_w, vp_h);
        // v1.10.25 Batch 3 (FIX_SELECTION_AND_RESIZE_REMAINING): arm the
        // stage-4 RESIZE_PROBE gate so the next draw logs the first present
        // after this resize (quantifies the blank interval / omp latency).
        self.resize_present_probe
            .set(Some(std::time::Instant::now()));
        // IMPORTANT: drawable_size must be in PHYSICAL PIXELS
        self.layer
            .set_drawable_size(CGSize::new(size.width as f64, size.height as f64));
        // v1.0 fix: invalidate per-row vertex cache on viewport change.
        // Without this, macOS live-resize can render a frame with old-cache
        // vertices at the new viewport size before ensure_offscreen_texture()
        // detects the change → text misalignment / flicker.
        self.force_full_grid_redraw();
        window.request_redraw();
    }

    /// Cell width in physical pixels (for terminal size calculation).
    pub fn cell_width(&self) -> u32 {
        self.atlas.cell_width
    }

    /// Cell height in physical pixels (for terminal size calculation).
    pub fn cell_height(&self) -> u32 {
        self.atlas.cell_height
    }

    /// Viewport width in physical pixels.
    pub fn viewport_width(&self) -> f32 {
        self.viewport.0
    }

    /// Backing-store scale (Retina factor).
    pub fn scale(&self) -> f64 {
        self.scale
    }

    /// Refresh every DPI-derived renderer value after a window moves between
    /// displays. Winit reports physical window sizes, while font size and
    /// configured padding are logical, so keeping an old scale would make the
    /// PTY geometry and Metal placement diverge again on the new display.
    pub fn update_scale(&mut self, scale: f64, padding_logical: (u32, u32)) -> bool {
        if !scale.is_finite() || scale <= 0.0 || (self.scale - scale).abs() < f64::EPSILON {
            return false;
        }

        self.scale = scale;
        self.padding_x = padding_logical.0 as f32 * scale as f32;
        self.padding_y = padding_logical.1 as f32 * scale as f32;
        self.atlas = GlyphAtlas::new(&self.device, &self.font_config, scale);
        // v1.12.2 B3-3 (PLAN_S2_render): a fresh empty atlas invalidates every
        // warmup watermark — stale "already scanned" marks would skip glyphs
        // the new atlas needs (fragmented-output bug class).
        self.block_scan_watermarks.borrow_mut().clear();
        // B3-2 P1 fix (rust-reviewer): cell metrics change → baked row
        // coordinates are stale until the PTY resize arrives.
        self.bump_background_grid_generation();

        // CAMetalLayer contentsScale is not exposed by metal-rs. Keep the raw
        // Objective-C message contained and unwind-protected per project rule.
        // SAFETY: 主线程（update_scale 由显示切换/重绘路径调用）；layer_ptr 是 self.layer
        // （构造序保证的活 CAMetalLayer）的类型擦除指针；setContentsScale: 是文档化属性
        // setter（f64 实参与选择器匹配）；panic 由外层 catch_unwind 兜住记 error（VULN-005）。
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
            use objc2::msg_send;
            let layer_ptr: *mut objc2::runtime::AnyObject =
                (&*self.layer) as *const _ as *mut objc2::runtime::AnyObject;
            let _: () = msg_send![layer_ptr, setContentsScale: scale]; // best-effort: void 返回绑定，panic 由下方 unwrap_or_else 记 error
        }))
        .unwrap_or_else(|_| {
            // VULN-005: never silent — an ObjC assertion here means the
            // layer scale may be stale until the next display move.
            tracing::error!(
                "update_scale: ObjC panic in setContentsScale:; continuing with the previous layer scale"
            );
        });

        self.force_full_grid_redraw();
        // v1.4.1: atlas rebuild invalidates glyph UVs baked into cached
        // block-view vertices, and the new scale changes pixel positions.
        self.styled_line_cache.borrow_mut().bump_generation();
        info!(
            scale,
            cell_width = self.atlas.cell_width,
            cell_height = self.atlas.cell_height,
            "renderer scale factor updated"
        );
        true
    }

    /// How many block-view content rows (at `pitch = ch * 1.1`) fit in the
    /// block region — the area above the prompt input box (editor mode) or the
    /// full viewport (command-executing mode). The scroll handler clamps
    /// `block_scroll_offset` to `total - visible`, so this must match the
    /// renderer's actual capacity to avoid blank space when scrolling.
    pub fn block_visible_rows(
        &self,
        prompt_lines: Option<usize>,
        cwd_header_active: bool,
    ) -> usize {
        self.layout_ctx
            .map(|ctx| crate::layout::block_visible_rows(&ctx, prompt_lines, cwd_header_active))
            .unwrap_or(1)
    }

    pub fn block_header_rows(&self) -> usize {
        let pitch = self.cell_height() as f32 * 1.1;
        crate::ui_tokens::compact_control_row_span(pitch, self.scale)
    }

    /// Block-view scroll metrics `(total, visible, max_scroll)` computed live
    /// from the layout cache. Shared by the redraw path (scrollbar thumb) and the
    /// wheel handler (scroll clamping) so the wheel never clamps against the
    /// per-frame cached value — which is `None` during grid-mode execution and
    /// would otherwise kill the just-entered `primary_history_view` (scroll-up
    /// during a running primary-screen TUI became a no-op). History blocks are
    /// stable while a command runs, so the retained cache yields the correct
    /// scrollable extent on demand.
    pub fn block_scroll_metrics(
        &self,
        terminal: &weft_core::vt::Terminal,
        pane_session_id: u64,
    ) -> (usize, usize, usize) {
        let cols = terminal.grid().num_cols;
        let header_rows = self.block_header_rows();
        let prompt_lines = crate::block_component::block_prompt_lines(terminal);
        let cwd_header = crate::layout::block_cwd_header_active(
            terminal.effective_input_mode() == weft_core::input::InputMode::Editor,
            terminal.cwd().is_some(),
        );
        let visible = self.block_visible_rows(prompt_lines, cwd_header);
        let blocks = terminal.block_tracker().session_blocks();
        // v1.10.23 change 2: exact memo — the key covers every input, so the
        // wheel handler and the same-frame redraw scrollbar share one
        // computation instead of two O(n_blocks) scans per scroll tick.
        // `pane_session_id` scopes the key (the memo is renderer-global and
        // per-Tab version counters start at 0); `cwd_present` mirrors the
        // `+usize::from(live.cwd.or(terminal.cwd()).is_some())` term of
        // `block_content_metrics_with_cache` so an OSC 7 cwd change
        // mid-command invalidates the memo.
        let in_flight = terminal.block_tracker().in_flight();
        let (live_version, cwd_present) = match &in_flight {
            Some(live) => {
                // v1.19.0 (PLAN_v1190 §4 P1-8/O2/N6): flag ON keys the memo on
                // `grid.revision` (what the region track renders from); flag
                // OFF keeps the capture-stream version byte-identically.
                let version = if terminal.is_live_block_grid_render() {
                    terminal.grid().revision
                } else {
                    live.version
                };
                (Some(version), live.cwd.or(terminal.cwd()).is_some())
            }
            None => {
                // v1.20.7 (PLAN_v1207 §3 D4-b): pseudo-block frames (no
                // in-flight block) still key on grid.revision under the flag —
                // the region snapshot grows as PS2 input lands, and without
                // this term the memo would serve a stale total while the
                // region track renders the new rows. Flag OFF stays None.
                let version = terminal
                    .is_live_block_grid_render()
                    .then(|| terminal.grid().revision);
                (version, false)
            }
        };
        let key = crate::paint::live_cache::BlockScrollMetricsKey {
            pane_session_id,
            cols: cols as u32,
            num_rows: terminal.grid().num_rows as u32,
            live_version,
            blocks_len: blocks.len() as u32,
            first_block_id: blocks.first().map(|b| b.id.0),
            last_block_id: blocks.last().map(|b| b.id.0),
            cache_rebuilds: self.block_layout_cache.borrow().total_misses(),
            header_rows: header_rows as u32,
            visible: visible as u32,
            cwd_present,
            // v1.20.0 (D2e): the flag routes the metrics domain — a toggle
            // must invalidate the memo.
            complete_block_overlay: self.complete_block_overlay,
        };
        if let Some((cached_key, cached)) = self.scroll_metrics_memo.get() {
            if cached_key == key {
                return cached;
            }
        }
        let cache = self.block_layout_cache.borrow();
        let mut live_cache = self.live_layout_cache.borrow_mut();
        if in_flight.is_some() {
            let live = terminal.block_tracker().in_flight().expect("just checked");
            // v1.10.26 Batch B review blocker: the metrics total must come from
            // the SAME sync split as the layout pass — pass live.screen_origin
            // here or the prefix-sum total drifts from the laid rows (soft-wrap
            // vs clip row counts diverge).
            live_cache.sync(
                live.output,
                pane_session_id,
                live.version,
                cols,
                live.screen_origin,
                // M6-a: this is usually the frame's FIRST sync consumer — the
                // real watermark must flow through here (take + sync are 1:1;
                // the layout pass, as second consumer, re-syncs the same
                // version and early-exits on the key).
                live.take_min_write_offset(),
            );
        }
        // v1.19.0 (PLAN_v1190 §4 P1-8): region track — sync the snapshot the
        // layout pass consumes, then derive the live total from it so the
        // scrollbar extent matches the laid rows. Flag OFF → `region_rows`
        // is `None` and the capture-track total below is untouched.
        let region_for_metrics =
            crate::paint::region_cache::region_source_for(terminal, terminal.grid());
        if let Some(region) = &region_for_metrics {
            self.region_live_cache.sync(pane_session_id, region, cols);
        }
        let region_rows = self
            .region_live_cache
            .state(pane_session_id)
            .as_deref()
            .map(|state| {
                crate::paint::region_cache::region_display_chunk_total(state, cols) as usize
            });
        let (total, _) = crate::block_component::block_content_metrics_with_overlay(
            terminal,
            cols,
            header_rows,
            Some(&*cache),
            Some(&live_cache),
            region_rows,
            // v1.20.0 (PLAN_v1200 §4 D2a/D2e): the scrollbar total lives in
            // the domain the layout pass lays out — flag + diagnose map ride
            // the renderer's per-frame pane projection.
            self.complete_block_overlay,
            Some(&self.block_diagnose_state),
        );
        let max_scroll = total.saturating_sub(visible);
        let result = (total, visible, max_scroll);
        self.scroll_metrics_memo.set(Some((key, result)));
        result
    }

    /// Rebuild the glyph atlas from a (possibly changed) font config — used on
    /// live config reload when font family/size/line-height changes. Returns
    /// the new cell dimensions so the caller can recompute grid rows/cols and
    /// PTY size.
    pub fn rebuild_atlas(&mut self, font_config: FontConfig) -> (u32, u32) {
        self.font_config = crate::settings_validation::runtime_atlas_font_config(&font_config);
        self.atlas = GlyphAtlas::new(&self.device, &self.font_config, self.scale);
        // v1.4.1: font/line-height change invalidates glyph UVs and cell
        // geometry baked into cached block-view vertices.
        self.styled_line_cache.borrow_mut().bump_generation();
        // v1.13.5 T16b: cell dims change → the background block-pane vertex
        // caches are stale too (explicit hook — the fingerprint's cell_dims
        // member covers the same event, this is the belt-and-braces site
        // config_controller's rebuild_font path lands on).
        self.background_block_caches.borrow_mut().clear();
        // v1.12.2 B3-3 (PLAN_S2_render): same watermark invalidation as
        // update_scale — the new atlas starts empty.
        self.block_scan_watermarks.borrow_mut().clear();
        (self.atlas.cell_width, self.atlas.cell_height)
    }

    /// v0.9 H1: Tab bar height in physical pixels. Only drawn when there
    /// are 2+ tabs. Roughly 1.5× cell height, clamped to [28, 40] logical
    /// pixels (× scale for physical). v1.1: lower bound raised 24→28 to
    /// comfortably fit the macOS traffic-light buttons (~28pt) when the tab
    /// bar doubles as the (transparent) titlebar.
    pub fn tab_bar_height(&self) -> f32 {
        let logical = self.cell_height() as f32 / self.scale as f32 * 1.5;
        let metrics = crate::ui_tokens::UiMetrics::for_scale(self.scale);
        (logical.clamp(28.0, 40.0) * self.scale as f32).max(metrics.control_compact)
    }

    /// v1.1: Reserved top space for the macOS titlebar (traffic lights) in
    /// physical pixels. Used as the minimum chrome_top even with a single tab
    /// so the transparent titlebar never overlaps terminal content. The native
    /// traffic lights are ~28pt tall; we reserve the same height here.
    pub fn titlebar_height(&self) -> f32 {
        28.0 * self.scale as f32
    }

    /// v1.1: Width reserved for the macOS traffic-light buttons at the top-left,
    /// in physical pixels. Tabs and content start to the right of this so they
    /// don't collide with the close/minimize/maximize buttons.
    pub fn traffic_lights_width(&self) -> f32 {
        72.0 * self.scale as f32
    }

    /// v0.9 W5: Left sidebar width in physical pixels (240 logical px × scale).
    /// Used as `chrome_left` when the history panel is in sidebar mode.
    /// F3-3: when a user override is set (via drag), it takes precedence over
    /// the responsive `SidebarMetrics` default.
    pub fn sidebar_width(&self) -> f32 {
        self.logical_sidebar_width() * self.scale as f32
    }

    /// Width reserved beside the terminal. In compact windows the history
    /// panel becomes an overlay drawer, so it keeps its visual width without
    /// shrinking the PTY or pushing tab controls outside the viewport.
    /// F3-3: respects the user override in Regular/Wide mode; Compact windows
    /// always push 0 (overlay drawer).
    pub fn sidebar_push_width(&self) -> f32 {
        let logical_viewport = self.viewport.0 / self.scale as f32;
        let class = crate::ui_tokens::ResponsiveClass::from_logical_width(logical_viewport);
        if class == crate::ui_tokens::ResponsiveClass::Compact {
            return 0.0;
        }
        self.logical_sidebar_width() * self.scale as f32
    }

    /// F3-3: The effective logical sidebar width — user override if set,
    /// otherwise the responsive `SidebarMetrics` default.
    fn logical_sidebar_width(&self) -> f32 {
        let logical_viewport = self.viewport.0 / self.scale as f32;
        crate::ui_tokens::sidebar_visual_width(logical_viewport, self.sidebar_width_override)
    }

    /// F3-3: Set the user sidebar width override (logical points). Clamped to
    /// [SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH]. Pass `None` to clear and fall
    /// back to the responsive default.
    pub fn set_sidebar_width(&mut self, width: Option<f32>) {
        self.sidebar_width_override = crate::settings_validation::runtime_sidebar_width(width)
            .map(crate::ui_tokens::clamp_sidebar_width);
    }

    /// v1.14.4 (批A): best-effort glyph warm-up for dynamically set badge
    /// text (paste toast / config status hint). Both badges draw through
    /// paint/status_hint.rs's lookup-only `push_text`, which silently skips
    /// glyphs missing from the atlas while still advancing the column —
    /// the setter funnel is the one point shared by every sender, so it is
    /// where the full string (plus the `…` truncation tail) gets rasterized.
    /// Same best-effort semantics as warm_atlas: rasterize failures ignored.
    fn warm_badge_text(&mut self, text: &str) {
        for ch in text.chars().chain(std::iter::once('…')) {
            let _ = self
                .atlas
                .get_or_rasterize(ch, crate::glyph::GlyphStyle::REGULAR); // best-effort: 光栅化失败仅缺该字形（上方文档语义）
        }
    }

    /// v1.5.3: Set the brief config error hint shown in the bottom-left
    /// status badge when Settings is closed. Pass `None` to clear (e.g.
    /// after a successful reload). The renderer truncates to fit the
    /// available width so the caller can pass a full message.
    ///
    /// When `Some`, this takes priority over the terminal-state passthrough
    /// hint — a stale/broken config is more important to surface than the
    /// "passthrough" badge.
    pub fn set_config_status_hint(&mut self, hint: Option<String>) {
        // v1.14.4 (批A): symmetric warm-up with the paste toast — the config
        // badge draws in status_hint.rs through the same pure-lookup path,
        // and dynamic error details can contain CJK paths.
        if let Some(message) = &hint {
            self.warm_badge_text(message);
        }
        self.config_status_hint = hint;
    }

    /// v1.11.1 (PLAN_v1111 §4.5): set/clear the transient paste toast shown
    /// at the bottom-right of the content area. `Some((text, shown_at))`
    /// after an approved large paste; the caller owns expiry via
    /// [`Self::clear_expired_paste_toast`] on the 1 Hz autosave tick.
    pub fn set_paste_toast(&mut self, toast: Option<(String, std::time::Instant)>) {
        // v1.14.4 (批A): this setter is the single funnel for every toast
        // sender — warm the toast glyphs here so the status_hint paint
        // path (pure atlas lookup) finds every one of them.
        if let Some((text, _)) = &toast {
            self.warm_badge_text(text);
        }
        self.paste_toast = toast;
    }

    /// v1.11.1: drop the paste toast once its TTL elapsed. Returns `true`
    /// when a toast was removed so the caller requests a redraw. The
    /// boundary judgment delegates to
    /// `app::effect_dispatch::paste_toast_expired` so tests and production
    /// share one definition of the 3s boundary.
    pub fn clear_expired_paste_toast(&mut self, now: std::time::Instant) -> bool {
        let due = self.paste_toast.as_ref().is_some_and(|(_, shown_at)| {
            crate::app::effect_dispatch::paste_toast_expired(*shown_at, now)
        });
        if due {
            self.paste_toast = None;
        }
        due
    }
}
