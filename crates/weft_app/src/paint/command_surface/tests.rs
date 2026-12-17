use super::*;
use weft_core::input::{KeyCode, Modifiers};

// ── Shell ──────────────────────────────────────────────────────────

#[test]
fn canonical_shell_lifts_background_and_uses_unified_border() {
    let shell = CommandSurfaceShell::canonical(
        [0.0, 0.0, 100.0, 50.0],
        crate::ui_tokens::SurfaceTokens::modal()
            .scaled(1.0)
            .for_environment(true, false),
        true,
        [0.1, 0.1, 0.1, 1.0],
        [0.0, 0.0, 1.0, 1.0],
    );
    // bg = bg + (1 - bg) * 0.08 = 0.1 + 0.9*0.08 = 0.172
    assert!((shell.bg_color[0] - 0.172).abs() < 1e-4);
    assert!((shell.bg_color[3] - 1.0).abs() < 1e-4);
    // Border RGB is fixed; the alpha now rides the tokens (T5).
    assert_eq!(shell.border_color[..3], [0.5, 0.5, 0.5]);
    assert!((shell.tokens.border_alpha - 0.20).abs() < 1e-6);
    assert!((shell.tokens.radius - 10.0).abs() < 1e-6);
    assert!(shell.with_resize_handles);
}

#[test]
fn build_shell_emits_dual_layer_shadows_rounded_shell_and_handles() {
    // v1.14.0 (PLAN_v1140 T5) — INTENTIONAL REWRITE of the pre-T5
    // "1 shadow + 1 bg + 4 border = 6 quads (720 floats)" vertex assertion:
    // the shell now emits the token material — 2 rounded shadow layers +
    // 1 rounded border stroke + 1 rounded bg inset, where one rounded shape
    // = 5 quads (5×6×12 = 360 floats) + 24 corner triangles (24×3×12 = 864
    // floats) = 1224 floats. 4 shapes → 4896; + resize handles 288 → 5184.
    let mut verts = Vec::new();
    let shell = CommandSurfaceShell::canonical(
        [10.0, 10.0, 110.0, 60.0],
        crate::ui_tokens::SurfaceTokens::modal()
            .scaled(1.0)
            .for_environment(true, false),
        true,
        [0.2, 0.2, 0.2, 1.0],
        [0.0, 0.0, 1.0, 1.0],
    );
    build_command_surface_shell(
        &mut verts,
        shell,
        crate::glass_overlay::SurfaceBackdrop::Metal,
    );
    assert_eq!(verts.len(), 5184);

    // First vertex: the ambient shadow's center-column quad top-left —
    // x = x0 - 6 + radius (radius clamped to min(w,h)/2 = 16), y = y0 - 6.
    assert_eq!(verts[0], 10.0 - 6.0 + 16.0);
    assert_eq!(verts[1], 10.0 - 6.0);
    // The ambient layer's alpha rides the bg color slot (vertex offset 11).
    assert!((verts[11] - 0.06).abs() < 1e-6);
    // The key shadow layer starts one full shape later (1224 floats) with
    // alpha 0.14.
    assert!((verts[1224 + 11] - 0.14).abs() < 1e-6);
    // The key layer is offset 3pt downward (its center-quad y0).
    assert!((verts[1224 + 1] - (10.0 - 2.0 + 3.0)).abs() < 1e-6);
}

#[test]
fn build_shell_renders_identical_body_without_handles() {
    let mut verts_with = Vec::new();
    let mut verts_without = Vec::new();
    build_command_surface_shell(
        &mut verts_with,
        CommandSurfaceShell::canonical(
            [0.0, 0.0, 100.0, 50.0],
            crate::ui_tokens::SurfaceTokens::compact()
                .scaled(1.0)
                .for_environment(true, false),
            true,
            [0.2, 0.2, 0.2, 1.0],
            [0.0, 0.0, 1.0, 1.0],
        ),
        crate::glass_overlay::SurfaceBackdrop::Metal,
    );
    build_command_surface_shell(
        &mut verts_without,
        CommandSurfaceShell::canonical(
            [0.0, 0.0, 100.0, 50.0],
            crate::ui_tokens::SurfaceTokens::compact()
                .scaled(1.0)
                .for_environment(true, false),
            false,
            [0.2, 0.2, 0.2, 1.0],
            [0.0, 0.0, 1.0, 1.0],
        ),
        crate::glass_overlay::SurfaceBackdrop::Metal,
    );
    // The only difference is the resize-handle block (4 triangles +
    // 2 connecting quads = 288 floats).
    assert_eq!(verts_with.len() - verts_without.len(), 288);
}

#[test]
fn resize_handles_emit_expected_vertex_count() {
    let mut verts = Vec::new();
    build_command_surface_resize_handles(&mut verts, [0.0, 0.0, 100.0, 50.0], [0.0; 4]);
    // 4 triangles (3 verts × 12 floats = 36) + 2 quads (6 verts × 12 = 72)
    // = 4*36 + 2*72 = 144 + 144 = 288.
    assert_eq!(verts.len(), 288);
}

// ── Row state ──────────────────────────────────────────────────────

#[test]
fn row_state_plain_has_no_background() {
    let state = CommandSurfaceRowState::default();
    assert_eq!(state.background([0.2; 4], [0.8; 4]), None);
}

#[test]
fn row_state_selected_blends_accent_with_bg() {
    let state = CommandSurfaceRowState {
        selected: true,
        ..Default::default()
    };
    let bg = [0.2, 0.2, 0.2, 1.0];
    let accent = [0.8, 0.8, 0.8, 1.0];
    let color = state.background(bg, accent).unwrap();
    // accent*0.35 + bg*0.65 = 0.8*0.35 + 0.2*0.65 = 0.28 + 0.13 = 0.41
    assert!((color[0] - 0.41).abs() < 1e-4);
    assert_eq!(color[3], 1.0);
}

#[test]
fn row_state_hovered_lifts_bg_slightly() {
    let state = CommandSurfaceRowState {
        hovered: true,
        ..Default::default()
    };
    let bg = [0.2, 0.2, 0.2, 1.0];
    let color = state.background(bg, [0.8; 4]).unwrap();
    // bg + (1-bg)*0.04 = 0.2 + 0.8*0.04 = 0.232
    assert!((color[0] - 0.232).abs() < 1e-4);
}

#[test]
fn row_state_disabled_wins_over_selected_and_hovered() {
    let state = CommandSurfaceRowState {
        selected: true,
        hovered: true,
        disabled: true,
    };
    let bg = [0.2, 0.2, 0.2, 1.0];
    let color = state.background(bg, [0.8; 4]).unwrap();
    // disabled formula: bg*0.6 + 0.2 = 0.12 + 0.2 = 0.32
    assert!((color[0] - 0.32).abs() < 1e-4);
    // Must NOT match the selected or hover formula.
    let selected_color = CommandSurfaceRowState {
        selected: true,
        ..Default::default()
    }
    .background(bg, [0.8; 4])
    .unwrap();
    assert_ne!(color, selected_color);
}

#[test]
fn build_row_bg_emits_quad_only_when_state_has_background() {
    let bg_uv = [0.0, 0.0, 1.0, 1.0];
    let theme_bg = [0.2, 0.2, 0.2, 1.0];
    let accent = [0.8, 0.8, 0.8, 1.0];

    // Plain row → no quad.
    let mut verts = Vec::new();
    build_command_surface_row_bg(
        &mut verts,
        [0.0, 0.0, 100.0, 20.0],
        CommandSurfaceRowState::default(),
        theme_bg,
        accent,
        bg_uv,
    );
    assert!(verts.is_empty());

    // Selected row → one quad (72 floats).
    let mut verts = Vec::new();
    build_command_surface_row_bg(
        &mut verts,
        [0.0, 0.0, 100.0, 20.0],
        CommandSurfaceRowState {
            selected: true,
            ..Default::default()
        },
        theme_bg,
        accent,
        bg_uv,
    );
    assert_eq!(verts.len(), 72);
    // Inset by 1px on left/right.
    assert_eq!(verts[0], 1.0); // x0 + 1
}

// ── State ──────────────────────────────────────────────────────────

#[test]
fn state_status_text_matches_each_variant() {
    assert_eq!(CommandSurfaceState::Ready.status_text(), "");
    assert_eq!(CommandSurfaceState::Loading.status_text(), "Loading…");
    assert_eq!(CommandSurfaceState::Empty.status_text(), "No results");
    assert_eq!(
        CommandSurfaceState::Error("bad regex".into()).status_text(),
        "Error: bad regex"
    );
    assert_eq!(
        CommandSurfaceState::Error(String::new()).status_text(),
        "Error"
    );
    assert_eq!(CommandSurfaceState::Disabled.status_text(), "Unavailable");
}

#[test]
fn state_shows_results_only_when_ready() {
    assert!(CommandSurfaceState::Ready.shows_results());
    assert!(!CommandSurfaceState::Loading.shows_results());
    assert!(!CommandSurfaceState::Empty.shows_results());
    assert!(!CommandSurfaceState::Error("x".into()).shows_results());
    assert!(!CommandSurfaceState::Disabled.shows_results());
}

#[test]
fn state_is_error_only_for_error_variant() {
    assert!(!CommandSurfaceState::Ready.is_error());
    assert!(!CommandSurfaceState::Loading.is_error());
    assert!(!CommandSurfaceState::Empty.is_error());
    assert!(CommandSurfaceState::Error("x".into()).is_error());
    assert!(!CommandSurfaceState::Disabled.is_error());
}

#[test]
fn find_surface_state_regex_error_takes_priority() {
    let state = find_surface_state("foo", false, 5, Some("unbalanced paren"));
    assert_eq!(state, CommandSurfaceState::Error("unbalanced paren".into()));
}

#[test]
fn find_surface_state_empty_query_is_ready() {
    let state = find_surface_state("", false, 0, None);
    assert_eq!(state, CommandSurfaceState::Ready);
}

#[test]
fn find_surface_state_busy_is_loading() {
    let state = find_surface_state("foo", true, 0, None);
    assert_eq!(state, CommandSurfaceState::Loading);
}

#[test]
fn find_surface_state_no_matches_is_empty() {
    let state = find_surface_state("foo", false, 0, None);
    assert_eq!(state, CommandSurfaceState::Empty);
}

#[test]
fn find_surface_state_matches_is_ready() {
    let state = find_surface_state("foo", false, 3, None);
    assert_eq!(state, CommandSurfaceState::Ready);
}

#[test]
fn palette_surface_state_empty_query_with_results_is_ready() {
    assert_eq!(
        palette_surface_state("", 4, true),
        CommandSurfaceState::Ready
    );
}

#[test]
fn palette_surface_state_query_no_results_is_empty() {
    assert_eq!(
        palette_surface_state("zzz", 0, true),
        CommandSurfaceState::Empty
    );
}

#[test]
fn palette_surface_state_no_store_still_ready_for_builtins() {
    assert_eq!(
        palette_surface_state("", 0, false),
        CommandSurfaceState::Ready
    );
}

#[test]
fn completion_surface_state_empty_when_no_matches() {
    assert_eq!(completion_surface_state(0), CommandSurfaceState::Empty);
    assert_eq!(completion_surface_state(5), CommandSurfaceState::Ready);
}

// ── Keyboard protocol ──────────────────────────────────────────────

#[test]
fn resolve_key_returns_unhandled_for_modifier_chords() {
    assert_eq!(
        resolve_command_surface_key(KeyCode::Enter, Modifiers::SUPER),
        CommandSurfaceKeyAction::Unhandled
    );
    assert_eq!(
        resolve_command_surface_key(KeyCode::Up, Modifiers::CONTROL),
        CommandSurfaceKeyAction::Unhandled
    );
    assert_eq!(
        resolve_command_surface_key(KeyCode::Down, Modifiers::ALT),
        CommandSurfaceKeyAction::Unhandled
    );
}

#[test]
fn resolve_key_maps_navigation_keys() {
    assert_eq!(
        resolve_command_surface_key(KeyCode::Escape, Modifiers::empty()),
        CommandSurfaceKeyAction::Cancel
    );
    assert_eq!(
        resolve_command_surface_key(KeyCode::Up, Modifiers::empty()),
        CommandSurfaceKeyAction::MoveUp
    );
    assert_eq!(
        resolve_command_surface_key(KeyCode::Down, Modifiers::empty()),
        CommandSurfaceKeyAction::MoveDown
    );
    assert_eq!(
        resolve_command_surface_key(KeyCode::PageUp, Modifiers::empty()),
        CommandSurfaceKeyAction::PageUp
    );
    assert_eq!(
        resolve_command_surface_key(KeyCode::PageDown, Modifiers::empty()),
        CommandSurfaceKeyAction::PageDown
    );
    assert_eq!(
        resolve_command_surface_key(KeyCode::Enter, Modifiers::empty()),
        CommandSurfaceKeyAction::Accept
    );
    assert_eq!(
        resolve_command_surface_key(KeyCode::Tab, Modifiers::empty()),
        CommandSurfaceKeyAction::CycleFocus
    );
}

#[test]
fn resolve_key_shift_does_not_block_navigation() {
    // Shift is allowed through — surfaces decide (Shift+Enter = prev).
    assert_eq!(
        resolve_command_surface_key(KeyCode::Enter, Modifiers::SHIFT),
        CommandSurfaceKeyAction::Accept
    );
    assert_eq!(
        resolve_command_surface_key(KeyCode::Tab, Modifiers::SHIFT),
        CommandSurfaceKeyAction::CycleFocus
    );
}

#[test]
fn resolve_key_unhandled_for_printable_and_misc() {
    assert_eq!(
        resolve_command_surface_key(KeyCode::Char('a'), Modifiers::empty()),
        CommandSurfaceKeyAction::Unhandled
    );
    assert_eq!(
        resolve_command_surface_key(KeyCode::Backspace, Modifiers::empty()),
        CommandSurfaceKeyAction::Unhandled
    );
    assert_eq!(
        resolve_command_surface_key(KeyCode::Left, Modifiers::empty()),
        CommandSurfaceKeyAction::Unhandled
    );
}

#[test]
fn apply_page_selection_forward_advances_by_page_size() {
    // selection=5, len=20, page_size=8 → 5+8=13
    assert_eq!(apply_page_selection(5, 20, 8, true), 13);
}

#[test]
fn apply_page_selection_backward_decreases_by_page_size() {
    // selection=13, len=20, page_size=8 → 13-8=5
    assert_eq!(apply_page_selection(13, 20, 8, false), 5);
}

#[test]
fn apply_page_selection_clamps_to_last() {
    // selection=18, len=20, page_size=8 → 18+8=26 → clamp to 19
    assert_eq!(apply_page_selection(18, 20, 8, true), 19);
}

#[test]
fn apply_page_selection_clamps_to_first() {
    // selection=3, len=20, page_size=8 → 3-8 → 0
    assert_eq!(apply_page_selection(3, 20, 8, false), 0);
}

#[test]
fn apply_page_selection_zero_len_returns_zero() {
    assert_eq!(apply_page_selection(5, 0, 8, true), 0);
    assert_eq!(apply_page_selection(5, 0, 8, false), 0);
}

#[test]
fn apply_page_selection_step_is_at_least_one() {
    // page_size=0 → step clamps to 1.
    assert_eq!(apply_page_selection(5, 20, 0, true), 6);
    assert_eq!(apply_page_selection(5, 20, 0, false), 4);
}

// ── Focus restore ──────────────────────────────────────────────────

#[test]
fn compute_focus_returns_none_when_nothing_active() {
    assert_eq!(
        compute_current_focus(false, false, false, false, false, false, false, 0),
        None
    );
}

#[test]
fn compute_focus_palette_wins_over_settings_and_find() {
    let focus = compute_current_focus(true, true, true, false, false, true, false, 2);
    assert_eq!(focus, Some(FocusId::PaletteQuery));
}

#[test]
fn compute_focus_settings_when_palette_closed() {
    let focus = compute_current_focus(false, true, true, false, false, false, false, 1);
    assert_eq!(focus, Some(FocusId::Settings));
}

#[test]
fn compute_focus_find_when_no_palette_or_settings() {
    let focus = compute_current_focus(false, false, true, false, false, false, false, 0);
    assert_eq!(focus, Some(FocusId::FindQuery));
}

#[test]
fn compute_focus_context_menu_beats_panel_and_editor() {
    let focus = compute_current_focus(false, false, false, true, true, true, false, 3);
    assert_eq!(focus, Some(FocusId::ContextMenu));
}

#[test]
fn compute_focus_panel_search_when_no_modal() {
    let focus = compute_current_focus(false, false, false, false, true, true, false, 1);
    assert_eq!(focus, Some(FocusId::SidebarSearch));
}

#[test]
fn compute_focus_completion_when_editor_and_popup_active() {
    let focus = compute_current_focus(false, false, false, false, false, true, true, 0);
    assert_eq!(focus, Some(FocusId::Completion));
}

#[test]
fn compute_focus_tab_index_when_only_editor_active() {
    let focus = compute_current_focus(false, false, false, false, false, true, false, 4);
    assert_eq!(focus, Some(FocusId::Tab(4)));
}

#[test]
fn save_focus_keeps_existing_prev_when_already_saved() {
    // Re-entry into a second modal must not overwrite the original focus.
    let prev = Some(FocusId::Tab(0));
    let result = save_focus_for_modal(Some(FocusId::FindQuery), prev, FocusId::PaletteQuery);
    assert_eq!(result, Some(FocusId::Tab(0)));
}

#[test]
fn save_focus_returns_prev_when_current_differs_from_opening() {
    let result = save_focus_for_modal(Some(FocusId::Tab(2)), None, FocusId::PaletteQuery);
    assert_eq!(result, Some(FocusId::Tab(2)));
}

#[test]
fn save_focus_returns_none_when_current_equals_opening() {
    // Opening the same surface again (e.g. re-focusing palette while
    // already open) shouldn't save palette as its own prev.
    let result = save_focus_for_modal(Some(FocusId::PaletteQuery), None, FocusId::PaletteQuery);
    assert_eq!(result, None);
}

#[test]
fn save_focus_returns_none_when_no_current_focus() {
    let result = save_focus_for_modal(None, None, FocusId::Settings);
    assert_eq!(result, None);
}

// ── v1.20.20 浮层玻璃容器：shell backdrop 切口（方案 §6 测试 2/3）──────

/// Deterministic FNV-1a over the raw f32 bits — the byte-identity golden
/// for the Metal path (恒等协议).
fn fnv1a64_f32s(verts: &[f32]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for value in verts {
        for byte in value.to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x100000001b3);
        }
    }
    hash
}

fn identity_fixture(with_handles: bool) -> CommandSurfaceShell {
    CommandSurfaceShell::canonical(
        [10.0, 10.0, 110.0, 60.0],
        crate::ui_tokens::SurfaceTokens::modal()
            .scaled(1.0)
            .for_environment(true, false),
        with_handles,
        [0.2, 0.2, 0.2, 1.0],
        [0.0, 0.0, 1.0, 1.0],
    )
}

#[test]
fn build_shell_metal_mode_is_byte_identical_to_pre_glass_behavior() {
    // 测试 3（恒等协议）：Metal 模式输出与玻璃切口引入前的行为逐字节一致。
    // 金值为引入切口当帧捕获的 HEAD 输出 FNV-1a（Metal 分支代码原样保留，
    // 此测试把「未来回归不得改 Metal 字节」钉死）。变异验证：改 Metal 分支
    // 任一常量（阴影 expand/alpha、border inset、bg lighten）即红。
    let mut verts = Vec::new();
    build_command_surface_shell(
        &mut verts,
        identity_fixture(true),
        crate::glass_overlay::SurfaceBackdrop::Metal,
    );
    assert_eq!(
        fnv1a64_f32s(&verts),
        0xd580_b6b6_3e28_10a1,
        "Metal-mode shell bytes drifted from the pre-glass golden"
    );
    let mut no_handles = Vec::new();
    build_command_surface_shell(
        &mut no_handles,
        identity_fixture(false),
        crate::glass_overlay::SurfaceBackdrop::Metal,
    );
    assert_eq!(
        verts.len() - no_handles.len(),
        288,
        "handles block preserved"
    );
}

#[test]
fn build_shell_glass_mode_is_exactly_ring_plus_handles() {
    // 测试 2（ring 几何断言）：Glass 模式输出必须**恰好等于**
    // 1px ring 真描边 + resize handles 的拼接（字节级全等）。该断言同时杀：
    // - M1（Glass 分支仍 push bg：多出 bg 填充 quad → 不等）；
    // - M4（border 走覆盖式填充而非 ring：输出含全 rect 填充 → 不等）；
    // - 双阴影残留（多出阴影 quad → 不等）。
    let mut glass = Vec::new();
    build_command_surface_shell(
        &mut glass,
        identity_fixture(true),
        crate::glass_overlay::SurfaceBackdrop::Glass,
    );

    let mut ring = Vec::new();
    crate::paint::primitives::push_rounded_rect_ring(
        &mut ring,
        [10.0, 10.0, 110.0, 60.0],
        10.0,
        1.0,
        [0.5, 0.5, 0.5, 0.20],
        [0.0, 0.0, 1.0, 1.0],
    );
    let mut handles = Vec::new();
    build_command_surface_resize_handles(
        &mut handles,
        [10.0, 10.0, 110.0, 60.0],
        [0.0, 0.0, 1.0, 1.0],
    );

    let mut expected = ring;
    expected.extend_from_slice(&handles);
    assert_eq!(
        glass, expected,
        "Glass shell must be exactly ring + handles"
    );
}

#[test]
fn build_shell_glass_mode_emits_no_shadow_or_fill_quads() {
    // 测试 2 的独立口径（不依赖拼接假设的冗余防线）：流内不存在阴影
    // alpha（ambient 0.06 / key 0.14）与 bg 填充色，且每个基元的覆盖
    // 面积远小于 popup rect 面积（ring 的 1px 带角弧三角都薄）。
    let mut glass = Vec::new();
    build_command_surface_shell(
        &mut glass,
        identity_fixture(true),
        crate::glass_overlay::SurfaceBackdrop::Glass,
    );
    let rect_area = 100.0_f32 * 50.0;
    for vertex in glass.as_chunks::<12>().0 {
        let bg_alpha = vertex[11];
        assert!(
            (bg_alpha - 0.06).abs() > 1e-4 && (bg_alpha - 0.14).abs() > 1e-4,
            "shadow layer leaked into glass stream: bg_alpha={bg_alpha}"
        );
    }
    // 每个 quad（6 顶点）的包围盒面积 ≤ 0.5 × rect 面积——覆盖式描边或
    // bg 填充会以一个全 rect quad 形式出现。
    for chunk in glass.as_chunks::<72>().0 {
        let mut x_min = f32::MAX;
        let mut y_min = f32::MAX;
        let mut x_max = f32::MIN;
        let mut y_max = f32::MIN;
        for vertex in chunk.as_chunks::<12>().0 {
            x_min = x_min.min(vertex[0]);
            y_min = y_min.min(vertex[1]);
            x_max = x_max.max(vertex[0]);
            y_max = y_max.max(vertex[1]);
        }
        let area = (x_max - x_min) * (y_max - y_min);
        assert!(
            area <= rect_area * 0.5,
            "glass stream contains a near-full-rect quad ({area} vs {rect_area})"
        );
    }
}
