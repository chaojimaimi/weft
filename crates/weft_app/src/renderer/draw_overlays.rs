//! `MetalRenderer` overlay-stack + present phases, moved verbatim out of
//! `renderer/draw_phases.rs` (v1.15.2 governance cart, zero-rewrite).
//! Sibling file of `draw_phases.rs` so the `pub(super)` visibility keeps
//! resolving against the same `renderer` parent module.

use crate::paint::primitives::color_to_normalized;
use crate::paint::tab_bar::TabBarDrawState;
use crate::renderer::draw_phases::{FrameDrawCore, FrameOverlays};
use weft_core::vt::Terminal;

/// v1.20.20 验收修④（2026-12-17 实机验收裁定）：本帧玻璃槽位开态。
/// **prompt 槽恒 false**——底栏常驻输入带与浮层玻璃语义不合（prompt 不是
/// 浮层，是常驻分区），玻璃域分配不再覆盖它；`GlassSurface::Prompt` 枚举
/// 与槽位保留（glass_owner 纯函数不感知此裁定），因此分配器永不选中
/// Prompt，prompt 背景切口（prompt.rs box bg 跳过）自然失效恢复 Metal。
/// 其余槽位序 = `GlassSurface` 变体声明序（slot() 对齐）。
fn glass_open_for_frame(
    note_editor_open: bool,
    palette_open: bool,
    settings_open: bool,
    find_open: bool,
    context_menu_open: bool,
    panel_open: bool,
    completion_open: bool,
) -> [bool; crate::glass_overlay::GLASS_SURFACE_COUNT] {
    [
        note_editor_open,
        palette_open,
        settings_open,
        find_open,
        context_menu_open,
        panel_open,
        completion_open,
        false, // Prompt 槽（GlassSurface::Prompt.slot()）：验收裁定退出玻璃域（见上），恒 false。
    ]
}

impl crate::renderer::MetalRenderer {
    /// v1.12.27b (P1-01): verbatim move of draw()'s overlay-stack segment
    /// (baseline :974-1109) — 实况层级序: status hint → paste toast →
    /// grid-path preedit → prompt → completion → panel → palette → settings
    /// → context menu → find → note → tab bar → pane dividers.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_overlay_stack(
        &self,
        frame: &FrameDrawCore,
        terminal: &Terminal,
        grid: &weft_core::grid::Grid,
        fx: &FrameOverlays<'_>,
        // v0.9 H1: tab bar state. When tab_count > 1 the tab bar is drawn
        // at the top of the window and the content area is shifted down.
        tab_bar: &TabBarDrawState,
        // v1.3.1 Batch 7: full pane-layout snapshot (one `(PaneId, Rect)` per
        // pane, from `SplitTree::layout(content_rect)`). Used to derive pane
        // divider edges + the active-pane focus ring. Single-pane tabs pass a
        // one-element vec; the divider path is a no-op when only one pane
        // exists.
        pane_layouts: &[(weft_core::pane_layout::PaneId, crate::layout::Rect)],
        vertices: &mut Vec<f32>,
    ) {
        let FrameDrawCore {
            draw_ctx,
            show_blocks,
            cursor_blink_on,
            cursor_blink_phase,
            active_pane_id,
            chrome_left,
            ..
        } = *frame;
        let FrameOverlays {
            panel,
            prompt,
            tui_preedit,
            completions,
            palette,
            settings,
        } = *fx;
        // v1.20.20 浮层玻璃容器（方案 §5.2 draw 分流）：玻璃生效时由分配器
        // 选出玻璃属主；属主浮层的内容顶点改推 `overlay_vertices` 流（#2
        // CAMetalLayer），其余浮层/内容维持 base 流现状。分配器槽位序见
        // `glass_overlay::glass_owner`；PanelSearch 开态 = drawer 可见（与
        // input_router 的聚焦谓词刻意分叉：玻璃是视觉域分配，「侧栏可见即
        // 玻璃」）；Completion = matches 非空。
        let glass_open: [bool; crate::glass_overlay::GLASS_SURFACE_COUNT] = glass_open_for_frame(
            self.note_editor_state.is_some(),
            palette.is_some(),
            settings.is_some(),
            self.find_state.is_some(),
            self.context_menu_target.is_some(),
            panel.is_some(),
            completions.is_some_and(|(matches, _, _)| !matches.is_empty()),
        );
        let glass_owner = if self.glass_active.get() {
            crate::glass_overlay::glass_owner(glass_open)
        } else {
            None
        };
        // 背景切口（shell/settings/prompt/panel 的 glass_backdrop）在
        // builder 内部读这个 Cell——必须先写再 build。
        self.glass_owner.set(glass_owner);
        let mut overlay_vertices: Vec<f32> = Vec::new();
        let routes_glass =
            |surface: crate::glass_overlay::GlassSurface| glass_owner == Some(surface);

        // v1.20.19 (round-4 UI): dim inactive panes (25% black) so focus
        // ownership reads at a glance in split layouts. Placed at the HEAD of
        // the overlay stack (review P2-1): palette/settings/context menu/find/
        // note push later and composite later-on-top, so the dim here darkens
        // pane content only — modals, status hints and the pane overlays
        // (dividers/focus ring) all stay crisp. Single-pane tabs are a no-op
        // (the only pane is the active one).
        let dim_rects = crate::paint::grid_scrollbar::dim_pane_rects(pane_layouts, active_pane_id);
        if !dim_rects.is_empty() {
            let (su, sv, suw, svh) = self.space_uv();
            crate::paint::grid_scrollbar::push_pane_dim(
                vertices,
                &dim_rects,
                [su, sv + svh, su + suw, sv],
            );
        }
        // F2 P0-2: subtle status hint for passthrough/running states.
        if prompt.is_none() {
            vertices.extend_from_slice(&self.build_status_hint_vertices(terminal));
        }

        // v1.11.1 (PLAN_v1111 §4.5): transient paste feedback. Drawn
        // regardless of editor/prompt state — a toast often fires right
        // after an editor-mode paste, where the prompt suppresses the
        // left-side hints above.
        vertices.extend_from_slice(&self.build_paste_toast_vertices());

        // v1.10.6: only draw the grid-path TUI preedit in grid view. In
        // BlockView the preedit is painted inside `build_block_view_vertices`
        // (on the mapped live-block row); drawing it again here at the grid
        // cursor position produces a duplicate preedit ("two pinyin strings").
        // v1.10.26 (FIX_IME_PREEDIT): the A-path PREEDIT_DIAG logs from
        // `build_tui_preedit_for_grid` (paint/preedit.rs).
        if let Some(preedit) = tui_preedit {
            if !show_blocks {
                vertices.extend_from_slice(&self.build_tui_preedit_for_grid(
                    preedit,
                    grid,
                    !terminal.is_alt_screen_active() && terminal.primary_screen_owns_live_view(),
                    terminal.is_alt_screen_active(),
                ));
            }
        }

        // Overlay the editor input box at the bottom (Editor mode only).
        if let Some(p) = prompt {
            let verts = self.build_prompt_vertices(p, cursor_blink_phase, cursor_blink_on);
            if routes_glass(crate::glass_overlay::GlassSurface::Prompt) {
                overlay_vertices.extend_from_slice(&verts);
            } else {
                vertices.extend_from_slice(&verts);
            }
        }

        // Completion popup (split out from prompt — overlay refactor commit 2).
        // Positioned above the prompt input box using the same geometry.
        // v1.20.20: layout 捕获给玻璃域 rect 发布复用（与 builder 同源）。
        let mut completion_layout: Option<crate::layout::CompletionLayout> = None;
        if let Some((matches, selected, hovered)) = completions {
            if !matches.is_empty() {
                let visual_prompt = prompt.map(|p| {
                    let ctx = draw_ctx;
                    crate::paint::prompt::prompt_layout_for_buffer(&ctx, p.lines, p.cursor).0
                });
                let n_lines = visual_prompt
                    .as_ref()
                    .map(|visual| visual.rows.len())
                    .unwrap_or(1);
                let cursor = visual_prompt
                    .as_ref()
                    .map(|visual| (visual.cursor_row, visual.cursor_display_col))
                    .unwrap_or((0, 0));
                let ctx = draw_ctx;
                if let Some(layout) = crate::completion_component::derive_completion_layout(
                    &ctx,
                    matches,
                    selected,
                    n_lines,
                    cursor,
                    self.popup_max_rows,
                    self.popup_width_scale,
                ) {
                    completion_layout = Some(layout);
                    let verts = self.build_completion_vertices(matches, selected, hovered, layout);
                    if routes_glass(crate::glass_overlay::GlassSurface::Completion) {
                        overlay_vertices.extend_from_slice(&verts);
                    } else {
                        vertices.extend_from_slice(&verts);
                    }
                }
            }
        }

        // Paint Compact drawer above terminal-local overlays; modals stay above it.
        if let Some(p) = panel {
            let verts = self.build_panel_vertices(p);
            if routes_glass(crate::glass_overlay::GlassSurface::PanelSearch) {
                overlay_vertices.extend_from_slice(&verts);
            } else {
                vertices.extend_from_slice(&verts);
            }
        }

        // Command Palette overlay (v0.7) — centered floating window.
        if let Some(p) = palette {
            // v1.14.0 (T1): alpha post-pass — every layer's fg/bg alpha is
            // scaled by the reveal factor in one place (miss-proof; see
            // `scale_vertex_alpha`).
            let mut verts = self.build_palette_vertices(p);
            crate::paint::primitives::scale_vertex_alpha(&mut verts, p.reveal);
            if routes_glass(crate::glass_overlay::GlassSurface::Palette) {
                overlay_vertices.extend_from_slice(&verts);
            } else {
                vertices.extend_from_slice(&verts);
            }
        }

        // v1.0 S1: Settings panel (Cmd+,) — centered modal overlay.
        if let Some(s) = settings {
            let mut verts = self.build_settings_vertices(*s);
            crate::paint::primitives::scale_vertex_alpha(&mut verts, s.reveal);
            if routes_glass(crate::glass_overlay::GlassSurface::Settings) {
                overlay_vertices.extend_from_slice(&verts);
            } else {
                vertices.extend_from_slice(&verts);
            }
        }

        // Context menu overlay (F7) — drawn at mouse position.
        if let Some((x, y, _block_id, selection)) = &self.context_menu_target {
            let verts = self.build_context_menu_vertices(*x, *y, *selection);
            if routes_glass(crate::glass_overlay::GlassSurface::ContextMenu) {
                overlay_vertices.extend_from_slice(&verts);
            } else {
                vertices.extend_from_slice(&verts);
            }
        }

        // FindInGrid bar (v0.8 B3) — top banner with query + match count,
        // plus a yellow translucent highlight on the current match. Drawn
        // last so it composites above all other overlays.
        if let Some(find) = self.find_state.as_ref() {
            let mut verts = self.build_find_vertices(find);
            // v1.14.0 (T1): alpha post-pass (palette/settings twin).
            crate::paint::primitives::scale_vertex_alpha(&mut verts, find.reveal);
            if routes_glass(crate::glass_overlay::GlassSurface::Find) {
                overlay_vertices.extend_from_slice(&verts);
            } else {
                vertices.extend_from_slice(&verts);
            }
        }

        // v1.7.3-C: Inline note editor — top-center card with "Note: [buffer|]".
        // Drawn after find so it composites above when both are open (rare).
        if let Some(note) = self.note_editor_state.as_ref() {
            let mut verts = self.build_note_editor_vertices(note);
            // v1.14.0 (T1): alpha post-pass (palette/settings twin).
            crate::paint::primitives::scale_vertex_alpha(&mut verts, note.reveal);
            if routes_glass(crate::glass_overlay::GlassSurface::NoteEditor) {
                overlay_vertices.extend_from_slice(&verts);
            } else {
                vertices.extend_from_slice(&verts);
            }
        }

        // v0.9 H1: Tab bar — drawn at the top of the window. The content
        // area is already shifted down by `chrome_top` in the LayoutCtx, so
        // this draws in the space above the content.
        // v1.2: always render the tab bar (even for a single tab) so the
        // "+" button is always available. Previously single-tab mode hid
        // the bar entirely, making "+" inaccessible without first opening a
        // second tab via menu/keyboard.
        if tab_bar.tab_count >= 1 {
            let tab_verts = self.build_tab_bar_vertices(tab_bar);
            vertices.extend_from_slice(&tab_verts);
        }
        // v1.11.0: the `else` branch (single-tab titlebar strip with a bg
        // brightness heuristic) was removed — it was unreachable since the
        // flag was hardcoded false (AUDIT_v1.10.39 / PLAN_v111).

        // v1.3.1 Batch 7: pane dividers + active-pane focus ring, drawn last
        // so they stay visible atop the panes. No-op in single-pane tabs.
        // content_rect x0 includes chrome_left so horizontal dividers don't
        // over-extend across the sidebar push region.
        crate::paint::pane_dividers::push_pane_overlays(
            vertices,
            pane_layouts,
            active_pane_id,
            [
                self.padding_x + chrome_left,
                self.padding_y,
                self.viewport.0 - self.padding_x,
                self.viewport.1 - self.padding_y,
            ],
            color_to_normalized(self.theme.separator),
            color_to_normalized(self.theme.accent),
            self.increase_contrast,
        );

        // v1.20.19 (round-4 UI): grid-view overlay scrollbar (V-A: 4pt rounded
        // semi-transparent thumb, no track — Block view has its own scrollbar,
        // so this is skipped while show_blocks). Skipped on alt screen
        // (scrollback viewport is meaningless in TUI fullscreen) and with no
        // scrollback. Active pane only: dimmed inactive panes should not
        // compete for attention, and the overlay stack only holds the active
        // grid. Drawn at the very end of the overlay stack = topmost layer.
        if !show_blocks && !terminal.is_alt_screen_active() {
            let scrollback = grid.scrollback_len();
            if scrollback > 0 {
                // FrameDrawCore already carries active_pane_rect (same
                // SplitTree value as pane_layouts) — read it directly, no
                // runtime lookup (review P3). Rect = [f32;4]: [x0, y0, x1, y1],
                // y-down.
                let rect = frame.active_pane_rect;
                let s = self.scale as f32;
                // track = active pane's right edge, 4pt wide, 3pt inset, full
                // pane height (vertical: no pad — scratch
                // ctx.top()..ctx.bottom() semantics; horizontal: scratch
                // constants bar_w 4pt / inset 3pt).
                let track: crate::layout::Rect =
                    [rect[2] - 7.0 * s, rect[1], rect[2] - 3.0 * s, rect[3]];
                // 最小 thumb 高 24pt，短 scrollback 下也可抓视；None → 不画。
                if let Some(thumb) = crate::paint::grid_scrollbar::grid_scrollbar_thumb(
                    track,
                    scrollback + grid.num_rows,
                    grid.num_rows,
                    scrollback,
                    grid.scroll_offset(),
                    24.0 * s,
                ) {
                    // 主题派生色：thumb = theme.foreground RGB + 0.35 alpha
                    // (暗主题 fg 近白 → V-A 选型截图观感；浅色主题自动变深)。
                    let fg = color_to_normalized(self.theme.foreground);
                    let thumb_color = [fg[0], fg[1], fg[2], 0.35];
                    let (su, sv, suw, svh) = self.space_uv();
                    let bg_uv = [su, sv + svh, su + suw, sv];
                    // 全圆角(pill) 2pt — scratch V-A 档逐值。
                    crate::paint::grid_scrollbar::push_grid_scrollbar(
                        vertices,
                        track,
                        thumb,
                        thumb_color,
                        bg_uv,
                        2.0 * s,
                    );
                }
            }
        }

        // v1.20.20: 玻璃域 rect 发布 + sync（方案 §5.4）。rect 纯函数与
        // builder 同源（§4 表）；玻璃域 = 外扩 + 修②内容区钳制后 rect
        // （expand_glass_rect）。
        // sync 的 alpha = reveal（有动画浮层），与内容 scale_vertex_alpha
        // 的 reveal 各管各的（方案 §2 sibling 决策——避免 reveal² 双重淡入）；
        // is_dark 供修①外观跟随（DarkAqua/Aqua）。
        if let Some(surface) = glass_owner {
            let cw = self.cell_width() as f32;
            let ch = self.cell_height() as f32;
            let rect = match surface {
                crate::glass_overlay::GlassSurface::Palette => palette.map(|p| {
                    crate::palette_component::derive_palette_layout(
                        &draw_ctx,
                        p.entries.len(),
                        p.selection,
                        p.form.map(|form| form.fields.len()),
                        self.popup_max_rows,
                        self.popup_width_scale,
                    )
                    .popup_rect()
                }),
                crate::glass_overlay::GlassSurface::Settings => settings.and_then(|s| {
                    let footer_pair_widths = crate::settings_component::settings_footer_widths(cw);
                    crate::layout::layout_settings(
                        self.viewport.0,
                        self.viewport.1,
                        cw,
                        ch,
                        crate::overlay::SettingsTab::ALL.len(),
                        s.error.is_some(),
                        &footer_pair_widths,
                        s.is_narrow,
                        s.drill_down,
                    )
                    .map(|layout| layout.box_rect)
                }),
                crate::glass_overlay::GlassSurface::Find => self
                    .find_state
                    .as_ref()
                    .map(|find| crate::layout::layout_find(&draw_ctx, find.total).popup_rect),
                crate::glass_overlay::GlassSurface::NoteEditor => Some(
                    crate::paint::text::note_card_rect(draw_ctx.viewport.0, draw_ctx.top(), cw, ch),
                ),
                crate::glass_overlay::GlassSurface::ContextMenu => {
                    self.context_menu_target.as_ref().map(|(x, y, _, _)| {
                        crate::layout::layout_context_menu(&draw_ctx, *x, *y, self.scale as f32)
                            .menu_rect
                    })
                }
                crate::glass_overlay::GlassSurface::PanelSearch => panel.map(|p| {
                    crate::paint::panel::panel_drawer_rect(
                        draw_ctx.chrome_top,
                        p.width_px,
                        self.viewport.1,
                    )
                }),
                crate::glass_overlay::GlassSurface::Completion => {
                    completion_layout.map(|layout| layout.popup_rect)
                }
                crate::glass_overlay::GlassSurface::Prompt => prompt.map(|p| {
                    // v1.20.20 M1（rust-reviewer 处方）：与 builder 同源——
                    // 直接取 prompt_layout_for_buffer 返回的滚动后 layout
                    // （元组 .1 = layout_prompt(scroll 后)）的 box_rect，
                    // 不再以 scroll=0 重算（旧等值仅因 box_rect 不依赖
                    // scroll_offset，该隐式耦合已消除）。
                    crate::paint::prompt::prompt_layout_for_buffer(&draw_ctx, p.lines, p.cursor)
                        .1
                        .box_rect
                }),
            };
            let reveal = match surface {
                crate::glass_overlay::GlassSurface::Palette => {
                    palette.map(|p| p.reveal).unwrap_or(1.0)
                }
                crate::glass_overlay::GlassSurface::Settings => {
                    settings.map(|s| s.reveal).unwrap_or(1.0)
                }
                crate::glass_overlay::GlassSurface::Find => self
                    .find_state
                    .as_ref()
                    .map(|find| find.reveal)
                    .unwrap_or(1.0),
                crate::glass_overlay::GlassSurface::NoteEditor => self
                    .note_editor_state
                    .as_ref()
                    .map(|note| note.reveal)
                    .unwrap_or(1.0),
                // ContextMenu / PanelSearch / Completion / Prompt：无 reveal
                // 动画，玻璃 alpha 恒 1。
                _ => 1.0,
            };
            if let Some(rect) = rect {
                // 修②：内容区钳制域 = [0, vp_w] × [chrome_top, vp_h]（find
                // 条外扩越顶取证）。玻璃域 Cell 存钳制后终值——drawableSize
                // 与 translate 偏移自动同源。
                let bounds: crate::layout::Rect = [
                    0.0,
                    draw_ctx.chrome_top,
                    draw_ctx.viewport.0,
                    draw_ctx.viewport.1,
                ];
                let expanded =
                    crate::glass_overlay::expand_glass_rect(rect, surface.tier(), bounds);
                self.glass_rect.set(Some(expanded));
                if let Some(handles) = self.glass_handles.borrow_mut().as_mut() {
                    crate::glass_overlay::sync_glass(
                        handles,
                        surface,
                        rect,
                        bounds,
                        self.scale,
                        f64::from(reveal),
                        self.theme.is_dark(),
                    );
                }
            } else {
                // 异常几何（rect 纯函数不可得）：回退隐藏，维持恒等协议。
                self.glass_rect.set(None);
                if let Some(handles) = self.glass_handles.borrow().as_ref() {
                    crate::glass_overlay::set_glass_visible(handles, false);
                }
            }
        } else {
            self.glass_rect.set(None);
            if let Some(handles) = self.glass_handles.borrow().as_ref() {
                crate::glass_overlay::set_glass_visible(handles, false);
            }
        }
        // encode 侧 glass pass 在 present 前 drain 这条流（glass_pass.rs）。
        *self.glass_overlay_vertices.borrow_mut() = overlay_vertices;
    }

    /// v1.12.27b (P1-01): verbatim move of draw()'s present segment
    /// (baseline :1111-1175) — frame-trace counters, build_end/encode_start,
    /// then `encode_and_present`. The `hit_regions` assignment (baseline
    /// :1176-1180) stays in the `draw()` skeleton (bare field write).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_present_frame(
        &self,
        frame: &FrameDrawCore,
        drawable: &metal::MetalDrawableRef,
        vertices: &mut Vec<f32>,
        bg_stream: &mut Vec<f32>,
        glyph_stream: &mut Vec<f32>,
        // v1.12.27b (P1-01): the three [`ActivePaneOutput`] counters — passed
        // individually so the skeleton can consume `active_vertices` /
        // `hit_regions` by value without a partial move.
        dirty_row_count: usize,
        session_block_count: usize,
        bv_rows_count: usize,
    ) {
        let FrameDrawCore {
            view_switched,
            bg_r,
            bg_g,
            bg_b,
            clear_a,
            drawable_tex_size,
            vp_mismatch,
            ..
        } = *frame;
        // R3 task 6: BUILD-VERTICES segment ends; ENCODE segment starts.
        // Step 1: drain per-frame block layout cache hit/miss counters.
        let (cache_hits, cache_misses) =
            self.block_layout_cache.borrow_mut().take_hit_miss_counts();
        // M6-c (PLAN_M6 §三): layout-table budget observability — total
        // cached table bytes + blocks still deferred above the sync band.
        let (layout_table_bytes, deferred_blocks) = {
            let cache = self.block_layout_cache.borrow();
            (cache.table_bytes_total() as u64, cache.deferred_blocks())
        };
        let (styled_cache_hits, styled_cache_misses) =
            self.styled_line_cache.borrow_mut().take_hit_miss_counts();
        let styled_cache_bytes = self.styled_line_cache.borrow().bytes() as u64;
        let visible_block_count = self.last_expanded_block_count.get();
        let styled_line_lookups = self.styled_lookup_counter.get();
        let styled_paint_us = self.styled_paint_us_counter.get();
        // v1.4.2 Phase B3: dual-stream grid counters (bg=8 floats/run,
        // glyph=16 floats/cell; upload_bytes = (verts+bg+glyph)·4).
        // v1.20.20 口径注记：玻璃 overlay 流（renderer.glass_overlay_vertices，
        // #2 CAMetalLayer pass）不计入 vertex_count / grid_upload_bytes——
        // 与既有 frame_trace 口径保持不变（方案 §7 风险表末行「注记口径
        // 差异」选项）；玻璃帧的额外上传量暂无独立计数。
        let grid_bg_instances = bg_stream.len() / 8;
        let grid_glyph_instances = glyph_stream.len() / 16;
        let grid_upload_bytes = (vertices.len() + bg_stream.len() + glyph_stream.len()) as u64 * 4;
        let grid_build_us = self.grid_build_us_counter.get();
        // v1.18.2 WP3 (PLAN_v1182 §4-A2): one-shot read-and-clear — the
        // FIRST draw after a force_full_grid_redraw() request carries
        // `grid_force_full=true`; further draws read false until a new
        // request arms the latch again (idempotent arming collapses
        // several requests before one draw into a single `true` frame).
        // If no draw happened since the last request, the bit survives to
        // THIS draw — correct semantics: that draw is the rebuild frame.
        let grid_force_full = self.grid_force_full_pending.replace(false);
        self.frame_trace
            .borrow_mut()
            .build_end(crate::frame_trace::FrameCounters {
                vertex_count: vertices.len() / 12,
                instance_count: grid_glyph_instances,
                dirty_rows: dirty_row_count,
                session_block_count,
                visible_block_count,
                bv_rows_count,
                block_layout_cache_hits: cache_hits,
                block_layout_cache_misses: cache_misses,
                styled_line_lookups,
                styled_paint_us,
                // R5 task 4: resident_bytes is captured at begin() and
                // preserved by build_end(); 0 here is overwritten.
                resident_bytes: 0,
                grid_bg_instances,
                grid_glyph_instances,
                grid_upload_bytes,
                styled_cache_hits,
                styled_cache_misses,
                styled_cache_bytes,
                grid_build_us,
                layout_table_bytes,
                deferred_blocks,
                grid_force_full,
            });
        self.frame_trace.borrow_mut().encode_start();

        // PLAN_zoom Z-f: the three streams are handed to the zoom frame cache
        // inside `encode_and_present` (mem::take at its present->flush gaps),
        // so they come back EMPTY. Nothing below re-reads them: the frame
        // counters above were captured before the call, and only hit regions
        // are assigned afterwards.
        self.encode_and_present(
            drawable,
            vertices,
            bg_stream,
            glyph_stream,
            (bg_r, bg_g, bg_b, clear_a),
            drawable_tex_size,
            vp_mismatch,
            view_switched,
        );
    }
}

#[cfg(test)]
mod glass_open_guard_tests {
    use super::*;
    use crate::glass_overlay::{glass_owner, GlassSurface, GLASS_SURFACE_COUNT};

    /// 修④守卫（2026-12-17 实机验收裁定）：prompt 槽在 draw 路径恒
    /// false——即使唯一开态就是 prompt（玻璃域分配永不选中 Prompt）。
    #[test]
    fn prompt_slot_is_never_open_in_draw_path() {
        let open = glass_open_for_frame(false, false, false, false, false, false, false);
        assert_eq!(open.len(), GLASS_SURFACE_COUNT);
        assert!(
            !open[GlassSurface::Prompt.slot()],
            "prompt slot must stay closed in the draw path"
        );
        assert_eq!(
            glass_owner(open),
            None,
            "prompt-only frame must not own the glass group"
        );
    }

    /// 全开帧：prompt 槽仍 false，其余七槽全开，最高优先级照常胜出。
    #[test]
    fn prompt_slot_stays_closed_even_when_everything_else_is_open() {
        let open = glass_open_for_frame(true, true, true, true, true, true, true);
        assert!(!open[GlassSurface::Prompt.slot()]);
        assert_eq!(
            open.iter().filter(|open_slot| **open_slot).count(),
            GLASS_SURFACE_COUNT - 1,
            "exactly the prompt slot stays closed"
        );
        assert_eq!(glass_owner(open), Some(GlassSurface::NoteEditor));
    }

    /// 槽位对齐：七个实参槽与 GlassSurface::slot() 一一对应（变体重排会
    /// 在此暴露，而不是静默改写玻璃分配语义）。
    #[test]
    fn slot_mapping_matches_surface_order() {
        let open = glass_open_for_frame(true, false, true, false, true, false, true);
        assert!(open[GlassSurface::NoteEditor.slot()]);
        assert!(!open[GlassSurface::Palette.slot()]);
        assert!(open[GlassSurface::Settings.slot()]);
        assert!(!open[GlassSurface::Find.slot()]);
        assert!(open[GlassSurface::ContextMenu.slot()]);
        assert!(!open[GlassSurface::PanelSearch.slot()]);
        assert!(open[GlassSurface::Completion.slot()]);
        assert!(!open[GlassSurface::Prompt.slot()]);
    }
}
