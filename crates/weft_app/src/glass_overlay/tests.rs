//! glass_overlay 单元测试（方案 §6 测试 1 / 6 / 7 + rect 纯函数测试 5）。

use super::*;

// ── 测试 1：glass_owner 优先级矩阵穷举 ──────────────────────────────────
//
// 期望矩阵按方案 §3 修正序：NoteEditor > Palette > Settings > Find >
// ContextMenu > PanelSearch > Completion > Prompt。逐槽单独开 + 全部关闭 +
// 判别用例（Palette+ContextMenu 同开 = 玻璃归 Palette）。

fn slots(open: &[GlassSurface]) -> [bool; GLASS_SURFACE_COUNT] {
    let mut open_slots = [false; GLASS_SURFACE_COUNT];
    for surface in open {
        open_slots[surface.slot()] = true;
    }
    open_slots
}

fn expect_owner(open: &[GlassSurface], expected: Option<GlassSurface>) {
    assert_eq!(
        glass_owner(slots(open)),
        expected,
        "open = {open:?} must resolve to {expected:?}"
    );
}

#[test]
fn glass_owner_empty_open_resolves_none() {
    expect_owner(&[], None);
}

#[test]
fn glass_owner_each_slot_alone_resolves_itself() {
    let surfaces = [
        GlassSurface::NoteEditor,
        GlassSurface::Palette,
        GlassSurface::Settings,
        GlassSurface::Find,
        GlassSurface::ContextMenu,
        GlassSurface::PanelSearch,
        GlassSurface::Completion,
        // Prompt 槽：玻璃分配器纯函数仍可解析它（枚举/槽位保留，测试矩阵
        // 不大改），但 draw 路径自 2026-12-17 实机验收裁定起恒不开放该槽
        // （见 draw_overlays::glass_open_for_frame 的守卫测试）——prompt
        // 底栏常驻输入带退出玻璃域。
        GlassSurface::Prompt,
    ];
    for surface in surfaces {
        expect_owner(&[surface], Some(surface));
    }
}

#[test]
fn glass_owner_priority_ladder_prefixes() {
    // 每个高优先级槽压住它之后的任意组合（阶梯抽验）。
    let ladders: [(&[GlassSurface], GlassSurface); 7] = [
        (
            &[GlassSurface::NoteEditor, GlassSurface::Palette],
            GlassSurface::NoteEditor,
        ),
        (
            &[GlassSurface::Palette, GlassSurface::Settings],
            GlassSurface::Palette,
        ),
        (
            &[GlassSurface::Settings, GlassSurface::Find],
            GlassSurface::Settings,
        ),
        (
            &[GlassSurface::Find, GlassSurface::ContextMenu],
            GlassSurface::Find,
        ),
        (
            &[GlassSurface::ContextMenu, GlassSurface::PanelSearch],
            GlassSurface::ContextMenu,
        ),
        (
            &[GlassSurface::PanelSearch, GlassSurface::Completion],
            GlassSurface::PanelSearch,
        ),
        (
            &[GlassSurface::Completion, GlassSurface::Prompt],
            GlassSurface::Completion,
        ),
    ];
    for (open, expected) in ladders {
        expect_owner(open, Some(expected));
    }
}

#[test]
fn glass_owner_palette_beats_context_menu_discriminating_case() {
    // 方案 §3 点名判别用例：评审修正 ContextMenu 第五非第二。
    expect_owner(
        &[GlassSurface::ContextMenu, GlassSurface::Palette],
        Some(GlassSurface::Palette),
    );
}

#[test]
fn glass_owner_full_stack_resolves_note_editor() {
    expect_owner(
        &[
            GlassSurface::NoteEditor,
            GlassSurface::Palette,
            GlassSurface::Settings,
            GlassSurface::Find,
            GlassSurface::ContextMenu,
            GlassSurface::PanelSearch,
            GlassSurface::Completion,
            GlassSurface::Prompt,
        ],
        Some(GlassSurface::NoteEditor),
    );
}

#[test]
fn glass_surface_slot_layout_is_stable() {
    // 槽位序 = 变体声明序 = 分配优先级序；slot() 返回值锁死，
    // 防止未来重排变体时 open 数组语义静默漂移。
    let expected = [0, 1, 2, 3, 4, 5, 6, 7];
    let surfaces = [
        GlassSurface::NoteEditor,
        GlassSurface::Palette,
        GlassSurface::Settings,
        GlassSurface::Find,
        GlassSurface::ContextMenu,
        GlassSurface::PanelSearch,
        GlassSurface::Completion,
        GlassSurface::Prompt,
    ];
    for (surface, slot) in surfaces.iter().zip(expected) {
        assert_eq!(surface.slot(), slot, "{surface:?} slot drifted");
    }
}

// ── 测试 6：sync 换算纯函数 ────────────────────────────────────────────
//
// 物理顶左 → Cocoa 底左 + 分档外扩（popup 32px / 贴边 0），移植 scratch
// 数学；含 scale=2、y 翻转、贴边档。

#[test]
fn glass_frame_maps_top_left_phys_to_cocoa_bottom_left() {
    // content_h=600（逻辑），scale=1：rect [100, 100, 300, 300]、margin 0。
    // Cocoa y = content_h - 逻辑底 = 600 - 300 = 300。
    assert_eq!(
        glass_frame(1.0, 600.0, [100.0, 100.0, 300.0, 300.0], 0.0),
        (100.0, 300.0, 200.0, 200.0)
    );
}

#[test]
fn glass_frame_y_flip_matches_scratch_math_at_scale_two() {
    // scale=2、content_h=600：rect 物理 [200, 200, 600, 500] → 逻辑
    // [100, 100, 300, 250]。Cocoa y = 600 - 250 = 350。
    assert_eq!(
        glass_frame(2.0, 600.0, [200.0, 200.0, 600.0, 500.0], 0.0),
        (100.0, 350.0, 200.0, 150.0)
    );
}

#[test]
fn glass_frame_applies_popup_margin_on_every_side() {
    // margin 32 物理 px，scale=1：rect [100, 100, 300, 300] → 外扩
    // [68, 68, 332, 332]，Cocoa y = 600 - 332 = 268，尺寸 264。
    assert_eq!(
        glass_frame(1.0, 600.0, [100.0, 100.0, 300.0, 300.0], 32.0),
        (68.0, 268.0, 264.0, 264.0)
    );
}

#[test]
fn expand_glass_rect_popup_vs_edge_tiers() {
    // 内容区钳制域（修②）：[0, vp_w] × [chrome_top, vp_h]。
    let bounds: Rect = [0.0, 36.0, 840.0, 600.0];
    let rect: Rect = [100.0, 100.0, 300.0, 300.0];
    // popup 六层：四边各外扩 32 物理 px（未触钳制边界 → 纯外扩）。
    assert_eq!(
        expand_glass_rect(rect, GlassTier::Popup, bounds),
        [100.0 - 32.0, 100.0 - 32.0, 300.0 + 32.0, 300.0 + 32.0]
    );
    // 贴边二层（panel 左缘全高 / prompt 底部）：不外扩——玻璃越出窗口边
    // / 贴边圆角外溢都必须避免；钳制对外扩恒 0 的它是恒等。
    assert_eq!(expand_glass_rect(rect, GlassTier::Edge, bounds), rect);
    // 分档归属：panel/prompt = Edge，其余 = Popup。
    assert_eq!(GlassSurface::PanelSearch.tier(), GlassTier::Edge);
    assert_eq!(GlassSurface::Prompt.tier(), GlassTier::Edge);
    for surface in [
        GlassSurface::NoteEditor,
        GlassSurface::Palette,
        GlassSurface::Settings,
        GlassSurface::Find,
        GlassSurface::ContextMenu,
        GlassSurface::Completion,
    ] {
        assert_eq!(
            surface.tier(),
            GlassTier::Popup,
            "{surface:?} must be popup tier"
        );
    }
}

#[test]
fn expand_glass_rect_clamps_expansion_above_content_top() {
    // 修②用例「外扩越顶被钳」：取证场景——find 条锚点 ctx.top()+10，外扩
    // 32 会越内容区顶 22px 把玻璃推上 tab 条。rect y0=46（top=36+10），
    // 外扩后 y0=14 < chrome_top=36 → 钳到 36；y1 未越底不动。
    let bounds: Rect = [0.0, 36.0, 840.0, 600.0];
    let rect: Rect = [400.0, 46.0, 800.0, 92.0];
    assert_eq!(
        expand_glass_rect(rect, GlassTier::Popup, bounds),
        [400.0 - 32.0, 36.0, 800.0 + 32.0, 92.0 + 32.0]
    );
    // x 方向同理受钳：左缘外扩越过窗口左缘（x0<0）钳到 0。
    let left_hugging: Rect = [10.0, 100.0, 300.0, 300.0];
    assert_eq!(
        expand_glass_rect(left_hugging, GlassTier::Popup, bounds)[0],
        0.0
    );
}

#[test]
fn expand_glass_rect_clamp_is_identity_when_within_bounds() {
    // 修②用例「未越界不变」：外扩结果完全在内容区内 → 与无钳制逐值相等。
    let bounds: Rect = [0.0, 36.0, 840.0, 600.0];
    let rect: Rect = [100.0, 100.0, 300.0, 300.0];
    assert_eq!(
        expand_glass_rect(rect, GlassTier::Popup, bounds),
        [68.0, 68.0, 332.0, 332.0]
    );
}

#[test]
fn tier_radius_popup_twelve_edge_zero() {
    // D1（主代理亲审修正，方案 §5.1 分档圆角）：popup 12pt / edge 0——
    // sync_glass 的 tier 分支据此两层重设 cornerRadius；半径映射是纯值，
    // ObjC 写入本身（setCornerRadius）靠 GUI 验收兜底。
    assert_eq!(tier_radius_pt(GlassTier::Popup), POPUP_GLASS_RADIUS_PT);
    assert_eq!(tier_radius_pt(GlassTier::Popup), 12.0);
    assert_eq!(tier_radius_pt(GlassTier::Edge), 0.0);
}

#[test]
fn appearance_name_follows_theme_darkness() {
    // 修①（2026-12-17 实机验收）：外观名纯映射——暗主题 DarkAqua、浅主题
    // Aqua；字符串与 AppKit 常量字面量一致（apply_appearance 的 typed
    // static 分支以此为锚，防两处漂移）。ObjC setAppearance 写入靠 GUI
    // 验收兜底。
    assert_eq!(appearance_name_str(true), "NSAppearanceNameDarkAqua");
    assert_eq!(appearance_name_str(false), "NSAppearanceNameAqua");
}

// ── 测试 7：translate_to_surface_local 往返 ────────────────────────────

#[test]
fn translate_to_surface_local_offsets_by_rect_origin() {
    // 顶点流 12 float/vertex；窗口坐标 (x, y) → 局部 (x - rect[0], y - rect[1])。
    let rect: Rect = [120.0, 80.0, 400.0, 300.0];
    let mut verts = Vec::new();
    crate::paint::primitives::push_quad(
        &mut verts,
        [120.0, 80.0, 200.0, 160.0],
        [0.0; 4],
        [0.1; 4],
        [0.2; 4],
    );
    let local = translate_to_surface_local(&verts, rect);
    assert_eq!(local.len(), verts.len(), "length preserved");
    for vertex in local.as_chunks::<12>().0 {
        assert!((vertex[0] - 0.0).abs() < 1e-5 || (vertex[0] - 80.0).abs() < 1e-5);
        assert!((vertex[1] - 0.0).abs() < 1e-5 || (vertex[1] - 80.0).abs() < 1e-5);
    }
    // 颜色/UV 通道原样保留。
    assert_eq!(&verts[2..12], &local[2..12]);
}

#[test]
fn translate_to_surface_local_roundtrips_with_inverse() {
    let rect: Rect = [37.5, 91.25, 480.0, 260.0];
    let mut verts = Vec::new();
    crate::paint::primitives::push_quad(
        &mut verts,
        [100.0, 200.0, 300.0, 400.0],
        [0.0; 4],
        [0.3; 4],
        [0.4; 4],
    );
    let local = translate_to_surface_local(&verts, rect);
    // 逆平移（+rect 原点）逐字节还原窗口坐标。
    let mut roundtrip = local.clone();
    for vertex in roundtrip.as_chunks_mut::<12>().0 {
        vertex[0] += rect[0];
        vertex[1] += rect[1];
    }
    assert_eq!(verts, roundtrip);
}

#[test]
fn translate_to_surface_local_y_semantics_stays_top_left() {
    // y 不做翻转（V-swap 语义留给 shader，与 base 同套）：局部 y = 窗口 y - rect[1]，
    // 即玻璃域顶边（窗口 y = rect[1]）映到局部 0，底边映到局部高。
    let rect: Rect = [0.0, 100.0, 200.0, 400.0];
    let mut verts = Vec::new();
    crate::paint::primitives::push_quad(
        &mut verts,
        [0.0, 100.0, 10.0, 400.0],
        [0.0; 4],
        [0.0; 4],
        [0.0; 4],
    );
    let local = translate_to_surface_local(&verts, rect);
    let ys: Vec<f32> = local.as_chunks::<12>().0.iter().map(|v| v[1]).collect();
    // push_quad 顶点序 (x0,y0),(x0,y1),(x1,y1),(x0,y0),(x1,y1),(x1,y0)
    // → 局部 y = [0, 300, 300, 0, 300, 0]。
    assert_eq!(ys, vec![0.0, 300.0, 300.0, 0.0, 300.0, 0.0]);
}

// ── 测试 5：8 个 rect 纯函数 ───────────────────────────────────────────
//
// palette/settings/find/context menu/completion/prompt 六个 rect 已由既有
// layout 纯函数发布（draw 与玻璃同步共用同一函数，几何无第二实现）；这里
// 对新增的两个纯函数（note / panel）锁几何，并对既有函数做 0 行/超长/
// 单列边界不 panic + 不退化检查。

#[test]
fn rect_publication_note_card_rect_matches_builder_inline_math() {
    // 抽函数快照：期望值按抽函数前的原内联公式手算（非调用同一函数——
    // 两侧同 fn 会变成恒真断言）。fixture vp_w=840, cw=9, ch=18, top=40：
    //   target_w = clamp(840*0.6, [360,720]) 再 clamp 到 ≤824 = 504
    //   popup_x0 = (840-504)/2 = 168, popup_x1 = 672
    //   popup_y0 = 40 + 10 (NOTE_CARD_TOP_OFFSET) = 50
    //   line_h   = max(18*1.75, 18+16) = 34；hint_h = 18*1.2 = 21.6
    //   popup_y1 = 50 + 34 + 21.6 + 18*0.3 = 111
    let expected: Rect = [168.0, 50.0, 672.0, 111.0];
    let got = crate::paint::text::note_card_rect(840.0, 40.0, 9.0, 18.0);
    // (840-504)*0.5 的 f32 路径带 1e-4 级舍入，按容差对齐快照。
    for (got, expected) in got.iter().zip(expected.iter()) {
        assert!(
            (got - expected).abs() < 1e-2,
            "note_card_rect drifted: {got:?} vs {expected:?}"
        );
    }
}

#[test]
fn rect_publication_note_card_rect_narrow_viewport_clamps() {
    // 超窄视口（单列边界）：宽度夹到下限且不为负/NaN。
    let rect = crate::paint::text::note_card_rect(30.0, 10.0, 9.0, 18.0);
    assert!(rect[0] <= rect[2] && rect[1] <= rect[3]);
    assert!(rect.iter().all(|v| v.is_finite()));
}

#[test]
fn rect_publication_panel_drawer_rect_matches_builder_inline_math() {
    // 复刻 build_panel_vertices 原 :69-71 内联几何（抽函数前的形态）。
    let (chrome_top, width_px, vp_h) = (36.0_f32, 260.0_f32, 600.0_f32);
    assert_eq!(
        crate::paint::panel::panel_drawer_rect(chrome_top, width_px, vp_h),
        [0.0, chrome_top, width_px, vp_h]
    );
}

#[test]
fn rect_publication_existing_layout_fns_survive_edge_inputs() {
    use crate::layout::LayoutCtx;
    let ctx = LayoutCtx {
        viewport: (840.0, 600.0),
        cell_w: 9.0,
        cell_h: 18.0,
        padding_x: 8.0,
        padding_y: 8.0,
        chrome_top: 36.0,
        chrome_left: 0.0,
        pane_origin: (0.0, 0.0),
        clip: None,
    };
    // 0 行（find 无匹配 / palette 无条目）。
    let find = crate::layout::layout_find(&ctx, 0);
    assert!(find.popup_rect[0] <= find.popup_rect[2]);
    let palette = crate::palette_component::derive_palette_layout(&ctx, 0, 0, None, 10, 0.6);
    let [px0, py0, px1, py1] = palette.popup_rect();
    assert!(px0 <= px1 && py0 <= py1);
    // 超长（palette 1000 条目 → 行数被 max_rows 截断，rect 有界）。
    let palette = crate::palette_component::derive_palette_layout(&ctx, 1000, 999, None, 10, 0.6);
    let rect = palette.popup_rect();
    assert!(rect[3] <= ctx.viewport.1 + 1.0);
    // 单列（超窄 viewport）。
    let narrow = LayoutCtx {
        viewport: (40.0, 60.0),
        cell_w: 9.0,
        cell_h: 18.0,
        ..ctx
    };
    let menu = crate::layout::layout_context_menu(&narrow, 5.0, 5.0, 2.0);
    assert!(menu.menu_rect[0] <= menu.menu_rect[2]);
    let prompt = crate::layout::layout_prompt(&narrow, 1, 0, 0, 0);
    assert!(prompt.box_rect[0] <= prompt.box_rect[2]);
    let settings =
        crate::layout::layout_settings(40.0, 60.0, 9.0, 18.0, 6, false, &[0.0; 6], true, false)
            .expect("positive geometry");
    assert!(settings.box_rect[0] <= settings.box_rect[2]);
    // completion 0 matches → None（builder 侧同判定）。
    assert!(crate::completion_component::derive_completion_layout(
        &ctx,
        &[],
        0,
        1,
        (0, 0),
        10,
        0.6
    )
    .is_none());
}

// ── 测试 4：settings / prompt / panel 切口（headless renderer fixture，
// constructor.rs:456 new_headless_paint 先例）＋ 测试 8（回退恒等）───────
//
// 红字纪律：这些断言把切口行为钉死——settings/prompt/panel 的 Glass 分支
// 若退回背景填充（M1/M4 同型变异），「无背景 quad / ring 几何」断言即红；
// Metal 恒等由「glass_active=false 输出 == glass_owner=None 输出」+ shell
// 金值测试兜底。

#[cfg(test)]
mod surface_cuts {
    use crate::renderer::MetalRenderer;
    use weft_core::config::Theme;

    fn headless() -> Option<MetalRenderer> {
        if metal::Device::system_default().is_none() {
            eprintln!("skipping glass surface-cut test: no Metal device available");
            return None;
        }
        Some(MetalRenderer::new_headless_paint(Theme::weft_dark()))
    }

    /// 每个基元（72 float = 6 顶点 × 12 float）的包围盒面积。
    fn quad_areas(verts: &[f32]) -> Vec<f32> {
        verts
            .as_chunks::<72>()
            .0
            .iter()
            .map(|quad| {
                let mut x_min = f32::MAX;
                let mut y_min = f32::MAX;
                let mut x_max = f32::MIN;
                let mut y_max = f32::MIN;
                for vertex in quad.as_chunks::<12>().0 {
                    x_min = x_min.min(vertex[0]);
                    y_min = y_min.min(vertex[1]);
                    x_max = x_max.max(vertex[0]);
                    y_max = y_max.max(vertex[1]);
                }
                (x_max - x_min) * (y_max - y_min)
            })
            .collect()
    }

    #[test]
    fn settings_cut_glass_drops_shadows_and_bg_fill_keeps_ring() {
        let Some(renderer) = headless() else {
            return;
        };
        let themes = vec![crate::overlay::SettingsThemeView {
            name: "weft-dark".into(),
            label: "Weft Dark".into(),
        }];
        let kbs = vec![crate::overlay::SettingsKeybindingView {
            action: "Copy".to_string(),
            binding: "cmd+c".to_string(),
            conflict: false,
        }];
        let ai = crate::overlay::AiSettingsView {
            enabled: false,
            model: "",
            base_url: "",
            max_tokens: 1024,
            timeout_secs: 30,
            enable_command_generation: false,
            enable_error_diagnosis: false,
            models: &[],
            connection_status: "",
            testing: false,
            observability: "",
        };
        let s = crate::overlay::SettingsDrawParams {
            active_tab: crate::overlay::SettingsTab::Appearance,
            selection: 0,
            hovered: None,
            scroll_offset: 0,
            theme_name: "weft-dark",
            themes: &themes,
            font_family: "Menlo",
            font_size: 14.0,
            line_height: 1.2,
            window_opacity: 1.0,
            window_padding_x: 0,
            window_padding_y: 0,
            scrollback_lines: 10_000,
            minimum_contrast: 7.0,
            window_width: 800,
            window_height: 600,
            sidebar_width: None,
            submit_on_ctrl_enter: false,
            smart_select: true,
            paste_rows: crate::settings_validation::PasteRowsView {
                confirm_large: true,
                confirm_control_chars: true,
                size_threshold_kib: 16,
            },
            keybindings: &kbs,
            logo_variant: weft_core::config::LogoVariant::Cool,
            error: None,
            is_narrow: false,
            drill_down: false,
            keybinding_conflict_count: 0,
            field_errors: &[],
            profiles: &[],
            semantic_output_enabled: true,
            ai,
            notify_enabled: true,
            notify_threshold_secs: 30,
            notify_sound: false,
            osc52_mode: weft_core::config::Osc52Mode::Default,
            recovery_mode: weft_core::config::RecoveryMode::Ask,
            blocks_retained_limit: 2000,
            blocks_output_cap_mib: 1,
            blocks_history_max_age_days: 90,
            blocks_history_max_db_mb: 512,
            update_tier: weft_core::config::UpdateCheckTier::Daily,
            reveal: 1.0,
        };

        // Metal 基线（玻璃关）。
        renderer.glass_active.set(false);
        renderer.glass_owner.set(None);
        let metal_verts = renderer.build_settings_vertices(s);

        // Glass 属主。
        renderer.glass_active.set(true);
        renderer
            .glass_owner
            .set(Some(crate::glass_overlay::GlassSurface::Settings));
        let glass_verts = renderer.build_settings_vertices(s);
        renderer.glass_active.set(false);
        renderer.glass_owner.set(None);

        // 玻璃模式更短（少了 2 阴影 + bg 填充三个大 rounded rect）。
        assert!(
            glass_verts.len() < metal_verts.len(),
            "glass stream must drop shadow+fill shapes ({} vs {})",
            glass_verts.len(),
            metal_verts.len()
        );
        // 无阴影 alpha（ambient 0.06 / key 0.14，Increase Contrast 档另测）。
        for vertex in glass_verts.as_chunks::<12>().0 {
            let bg_alpha = vertex[11];
            assert!(
                (bg_alpha - 0.06).abs() > 1e-4 && (bg_alpha - 0.14).abs() > 1e-4,
                "shadow leaked into glass settings stream: alpha={bg_alpha}"
            );
        }
        // ring 几何：box = 72% × 78% viewport（layout_settings），无任何基元
        // 覆盖其 >50% 面积（覆盖式 border/bg 填充会以全 rect quad 出现）。
        let box_area = (840.0 * 0.72) * (600.0 * 0.78);
        for area in quad_areas(&glass_verts) {
            assert!(
                area <= box_area * 0.5,
                "glass settings contains a near-full-box quad ({area} vs {box_area})"
            );
        }
        // 内容仍在（标题/sidebar/行），非空流。
        assert!(!glass_verts.is_empty());
    }

    #[test]
    fn prompt_cut_glass_drops_box_background() {
        let Some(renderer) = headless() else {
            return;
        };
        let lines = vec!["echo hi".to_string()];
        let p = crate::paint::prompt::PromptDrawParams {
            focused: true,
            cwd: None,
            lines: &lines,
            cursor: (0, 7),
            preedit: None,
            preedit_cursor: None,
            search: None,
            selection: None,
            scroll_offset: 0,
            submit_on_ctrl_enter: true,
        };
        let ctx = renderer.layout_ctx.expect("headless fixture layout_ctx");
        let box_rect = crate::layout::layout_prompt(&ctx, 1, 0, 7, 0).box_rect;
        let box_area = (box_rect[2] - box_rect[0]) * (box_rect[3] - box_rect[1]);

        renderer.glass_active.set(false);
        renderer.glass_owner.set(None);
        let metal_verts = renderer.build_prompt_vertices(&p, 0.0, false);
        renderer.glass_active.set(true);
        renderer
            .glass_owner
            .set(Some(crate::glass_overlay::GlassSurface::Prompt));
        let glass_verts = renderer.build_prompt_vertices(&p, 0.0, false);
        renderer.glass_active.set(false);
        renderer.glass_owner.set(None);

        // Metal：第一个基元就是 box bg（整 box 面积）。
        assert_eq!(quad_areas(&metal_verts).first(), Some(&box_area));
        // Glass：box bg quad 消失，其余内容（prompt 文本/caret）仍在。
        for area in quad_areas(&glass_verts) {
            assert!(
                (area - box_area).abs() > 1.0,
                "glass prompt still paints the full-box background quad"
            );
        }
        assert!(!glass_verts.is_empty());
    }

    #[test]
    fn panel_cut_glass_drops_drawer_bg_keeps_separator_and_content() {
        let Some(renderer) = headless() else {
            return;
        };
        let cache =
            std::cell::RefCell::new(crate::paint::ui_helpers::PanelFilteredCache::default());
        let blocks: Vec<weft_core::blocks::Block> = Vec::new();
        let p = crate::paint::panel::PanelDrawParams {
            blocks: &blocks,
            filtered_cache: &cache,
            width_px: 260.0,
            query: "",
            query_cursor: 0,
            selection: 0,
            hovered_row: None,
            expanded_id: None,
            search_focused: false,
            panel_ime_preedit: "",
            scroll_offset: 0,
            footer_feedback: None,
            footer_exhausted: false,
        };

        renderer.glass_active.set(false);
        renderer.glass_owner.set(None);
        let metal_verts = renderer.build_panel_vertices(&p);
        renderer.glass_active.set(true);
        renderer
            .glass_owner
            .set(Some(crate::glass_overlay::GlassSurface::PanelSearch));
        let glass_verts = renderer.build_panel_vertices(&p);
        renderer.glass_active.set(false);
        renderer.glass_owner.set(None);

        let chrome_top = renderer.layout_ctx.map(|c| c.chrome_top).unwrap_or(0.0);
        let vp_h = renderer.viewport.1;
        let bg_area = 260.0 * (vp_h - chrome_top);
        // Metal：全抽屉 bg quad 存在。
        assert!(
            quad_areas(&metal_verts)
                .iter()
                .any(|a| (*a - bg_area).abs() < 1.0),
            "Metal panel must paint the drawer background"
        );
        // Glass：bg quad 消失。
        assert!(
            !quad_areas(&glass_verts)
                .iter()
                .any(|a| (*a - bg_area).abs() < 1.0),
            "glass panel still paints the drawer background"
        );
        // Glass：内容仍在（分隔线 + 搜索框等）→ 非空且比 Metal 短。
        assert!(!glass_verts.is_empty());
        assert!(glass_verts.len() < metal_verts.len());
    }

    #[test]
    fn fallback_glass_inactive_matches_owner_none_output_byte_for_byte() {
        // 测试 8：回退开关（install 失败 → glass_active=false）时全部切口
        // 不生效——与「玻璃开但无属主」的输出逐字节一致，即 Metal 现状。
        let Some(renderer) = headless() else {
            return;
        };
        let lines = vec!["x".to_string()];
        let p = crate::paint::prompt::PromptDrawParams {
            focused: true,
            cwd: None,
            lines: &lines,
            cursor: (0, 1),
            preedit: None,
            preedit_cursor: None,
            search: None,
            selection: None,
            scroll_offset: 0,
            submit_on_ctrl_enter: true,
        };
        renderer.glass_active.set(false);
        renderer
            .glass_owner
            .set(Some(crate::glass_overlay::GlassSurface::Prompt));
        let off_verts = renderer.build_prompt_vertices(&p, 0.0, false);
        renderer.glass_active.set(true);
        renderer.glass_owner.set(None);
        let none_verts = renderer.build_prompt_vertices(&p, 0.0, false);
        renderer.glass_active.set(false);
        renderer.glass_owner.set(None);
        assert_eq!(off_verts, none_verts);
    }
}
