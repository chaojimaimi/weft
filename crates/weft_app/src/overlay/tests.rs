use super::*;

/// v1.8.3: Minimal `AiSettingsView` for tests — all fields empty/zero so the
/// renderer's LocalAi branch has well-defined inputs when a test exercises
/// `warm_chars` or the modal-z assertion with `SettingsTab::LocalAi`.
fn test_ai_view() -> AiSettingsView<'static> {
    AiSettingsView {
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
    }
}

fn make_layer(z: OverlayZ, policy: OverlayInputPolicy) -> OverlayLayer<'static> {
    OverlayLayer {
        kind: OverlayKind::Prompt,
        z,
        input_policy: policy,
        content: OverlayContent::Prompt(PromptDrawParams {
            focused: true,
            cwd: None,
            lines: &[],
            cursor: (0, 0),
            preedit: None,
            preedit_cursor: None,
            search: None,
            selection: None,
            scroll_offset: 0,
            submit_on_ctrl_enter: false,
        }),
    }
}

#[test]
fn hit_region_contains_point_inside() {
    let r = HitRegion {
        x0: 10.0,
        y0: 20.0,
        x1: 50.0,
        y1: 60.0,
        target: HitTarget::CompletionItem(0),
    };
    assert!(r.contains_half_open(30.0, 40.0));
    assert!(r.contains_half_open(10.0, 20.0)); // top-left corner inclusive
    assert!(!r.contains_half_open(50.0, 60.0)); // bottom-right exclusive (half-open)
}

#[test]
fn hit_region_contains_point_outside() {
    let r = HitRegion {
        x0: 10.0,
        y0: 20.0,
        x1: 50.0,
        y1: 60.0,
        target: HitTarget::CompletionItem(0),
    };
    assert!(!r.contains_half_open(5.0, 30.0)); // left of region
    assert!(!r.contains_half_open(55.0, 30.0)); // right of region
    assert!(!r.contains_half_open(30.0, 10.0)); // above
    assert!(!r.contains_half_open(30.0, 70.0)); // below
}

#[test]
fn overlay_stack_layers_in_insertion_order() {
    // layers_sorted preserves push order (z-ascending).
    let stack = OverlayStack {
        layers: vec![make_layer(OverlayZ::Panel, OverlayInputPolicy::Focused)],
    };
    let mut it = stack.layers_sorted();
    assert_eq!(it.next().unwrap().z, OverlayZ::Panel);
    assert!(it.next().is_none());
}

#[test]
fn overlay_stack_topmost_modal_returns_highest_z_modal() {
    let stack = OverlayStack {
        layers: vec![
            make_layer(OverlayZ::Prompt, OverlayInputPolicy::Focused),
            make_layer(OverlayZ::Palette, OverlayInputPolicy::Modal),
        ],
    };
    let top = stack.topmost_modal();
    assert!(top.is_some());
    assert_eq!(top.unwrap().z, OverlayZ::Palette);
}

#[test]
fn overlay_stack_topmost_modal_none_when_no_modal() {
    let stack = OverlayStack {
        layers: vec![
            make_layer(OverlayZ::Prompt, OverlayInputPolicy::Focused),
            make_layer(OverlayZ::Panel, OverlayInputPolicy::Passive),
        ],
    };
    assert!(stack.topmost_modal().is_none());
}

#[test]
fn overlay_stack_topmost_modal_picks_highest_of_multiple() {
    let stack = OverlayStack {
        layers: vec![
            make_layer(OverlayZ::Completion, OverlayInputPolicy::Modal),
            make_layer(OverlayZ::Palette, OverlayInputPolicy::Modal),
        ],
    };
    let top = stack.topmost_modal();
    assert_eq!(top.unwrap().z, OverlayZ::Palette);
}

#[test]
fn overlay_warmup_prompt_collects_chars() {
    let prompt = PromptDrawParams {
        focused: true,
        cwd: Some("/home"),
        lines: &["hello".to_string()],
        cursor: (0, 0),
        preedit: Some("あ"),
        preedit_cursor: None,
        search: None,
        selection: None,
        scroll_offset: 0,
        submit_on_ctrl_enter: false,
    };
    let mut missing = HashSet::new();
    OverlayContent::Prompt(prompt).warm_chars(&mut missing);
    assert!(missing.contains(&'/'));
    assert!(missing.contains(&'h'));
    assert!(missing.contains(&'あ'));
    assert!(missing.contains(&'❯'));
}

#[test]
fn overlay_warmup_tui_preedit_collects_marked_text() {
    let mut missing = HashSet::new();
    OverlayContent::TuiPreedit(TuiPreeditDrawParams {
        text: "shen'ru",
        cursor: Some((7, 7)),
    })
    .warm_chars(&mut missing);
    assert!(missing.contains(&'s'));
    assert!(missing.contains(&'\''));
}

#[test]
fn tui_preedit_requires_passthrough_terminal_ime_ownership() {
    use weft_core::input::InputMode;

    assert!(should_show_tui_preedit(
        InputMode::Passthrough,
        "shen'ru",
        true
    ));
    assert!(!should_show_tui_preedit(InputMode::Editor, "shen'ru", true));
    assert!(!should_show_tui_preedit(InputMode::Passthrough, "", true));
    assert!(!should_show_tui_preedit(
        InputMode::Passthrough,
        "shen'ru",
        false
    ));
}

#[test]
fn overlay_warmup_palette_collects_query_and_entries() {
    let views: Vec<PaletteEntryView> = vec![PaletteEntryView {
        label: "git",
        description: "vcs",
        kind_label: "Builtin",
    }];
    let p = PaletteDrawParams {
        query: "gi",
        entries: &views,
        selection: 0,
        hovered_row: None,
        form: None,
        banner: "",
        submode_input: "",
        ime_preedit: "",
        ime_preedit_cursor: None,
        reveal: 1.0,
    };
    let mut missing = HashSet::new();
    OverlayContent::CommandPalette(p).warm_chars(&mut missing);
    assert!(missing.contains(&'g'));
    assert!(missing.contains(&'i'));
    // v1.15.1: entry chars are warmed too (label/description/kind_label) —
    // before this the arm only guaranteed the query.
    assert!(missing.contains(&'v'), "description char");
    assert!(missing.contains(&'B'), "kind_label char");
    assert!(missing.contains(&'t'), "label char");
}

#[test]
fn overlay_warmup_palette_collects_form_workflow_and_field_chars() {
    // v1.15.1: the form submode renders workflow_name + each field's name
    // and value (paint/palette.rs) — CJK workflow names were the last char
    // source missing from the CommandPalette warm arm.
    let views: Vec<PaletteEntryView> = vec![];
    let fields = vec![
        ("环境".to_string(), "production".to_string(), true),
        ("区域".to_string(), "us-east".to_string(), false),
    ];
    let form = PaletteFormView {
        workflow_name: "部署",
        fields: &fields,
        current_field: 0,
    };
    let p = PaletteDrawParams {
        query: "",
        entries: &views,
        selection: 0,
        hovered_row: None,
        form: Some(&form),
        banner: "",
        submode_input: "",
        ime_preedit: "",
        ime_preedit_cursor: None,
        reveal: 1.0,
    };
    let mut missing = HashSet::new();
    OverlayContent::CommandPalette(p).warm_chars(&mut missing);
    // CJK workflow name + field names.
    assert!(missing.contains(&'部'), "workflow name char");
    assert!(missing.contains(&'环'), "field name char");
    assert!(missing.contains(&'区'), "second field name char");
    // Field values.
    assert!(missing.contains(&'p'), "field value char");
    assert!(missing.contains(&'-'), "field value dash char");
}

// ── v1.0 S1: Settings overlay tests ────────────────────────────────

#[test]
fn settings_tab_labels_are_distinct() {
    let labels: Vec<&str> = SettingsTab::ALL.iter().map(|t| t.label()).collect();
    let unique: std::collections::HashSet<&str> = labels.iter().copied().collect();
    assert_eq!(labels.len(), unique.len(), "tab labels must be distinct");
    assert!(labels.contains(&"Appearance"));
    assert!(labels.contains(&"Terminal"));
    assert!(labels.contains(&"Input"));
    assert!(labels.contains(&"Keybindings"));
    assert!(labels.contains(&"Window"));
    // v1.11.0: Advanced is hidden from the visible tab list (no config
    // backing — see SettingsTab::Advanced doc), so its label must NOT
    // appear among the visible sidebar categories.
    assert!(!labels.contains(&"Advanced"));
}

#[test]
fn settings_tab_all_has_eight_visible_categories() {
    // F5: Logo merged into Appearance; Font merged into Appearance.
    // v1.8.3: LocalAi added as the 7th category (between Window and Advanced).
    // v1.11.0: Advanced removed from the visible list — placeholder rows have
    // no real config backing (PLAN_v111 item 1); the enum variant is kept.
    // v1.12.19 (PLAN_v11217 §3.8 T13b): Blocks joins right after Terminal.
    // v1.13.0 (PLAN_v1.13.0_SPARKLE §WP2): Update joins after LocalAi.
    // Visible: Appearance, Terminal, Blocks, Input, Keybindings, Window,
    // LocalAi, Update.
    assert_eq!(SettingsTab::ALL.len(), 8);
    assert_eq!(SettingsTab::ALL[0], SettingsTab::Appearance);
    assert_eq!(SettingsTab::ALL[1], SettingsTab::Terminal);
    assert_eq!(SettingsTab::ALL[2], SettingsTab::Blocks);
    assert_eq!(SettingsTab::ALL[3], SettingsTab::Input);
    assert_eq!(SettingsTab::ALL[4], SettingsTab::Keybindings);
    assert_eq!(SettingsTab::ALL[5], SettingsTab::Window);
    assert_eq!(SettingsTab::ALL[6], SettingsTab::LocalAi);
    assert_eq!(SettingsTab::ALL[7], SettingsTab::Update);
}

#[test]
fn settings_z_is_above_palette() {
    // Settings panel must render above the Command Palette so the
    // palette doesn't peek through when both are open (shouldn't happen
    // in practice due to mutual exclusion, but the z-order should be
    // correct regardless).
    assert!(OverlayZ::Settings > OverlayZ::Palette);
    assert!(OverlayZ::Settings > OverlayZ::ContextMenu);
}

#[test]
fn overlay_warmup_settings_collects_label_and_theme_chars() {
    let themes = vec![
        SettingsThemeView {
            name: "weft-warm".into(),
            label: "Weft Warm".into(),
        },
        SettingsThemeView {
            name: "warp".into(),
            label: "Warp Dark".into(),
        },
    ];
    let kbs = vec![SettingsKeybindingView {
        action: "Copy".to_string(),
        binding: "cmd+c".to_string(),
        conflict: false,
    }];
    let s = SettingsDrawParams {
        active_tab: SettingsTab::Appearance,
        selection: 0,
        hovered: None,
        scroll_offset: 0,
        theme_name: "weft-warm",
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
        ai: test_ai_view(),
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
    let mut missing = HashSet::new();
    OverlayContent::Settings(s).warm_chars(&mut missing);
    // Tab labels.
    assert!(missing.contains(&'S'));
    assert!(missing.contains(&'A'));
    // Theme labels.
    assert!(missing.contains(&'W'));
    // Font family.
    assert!(missing.contains(&'M'));
    // Keybinding strings.
    assert!(missing.contains(&'c'));
}

#[test]
fn settings_overlay_is_modal_and_highest_z() {
    // A stack with both a palette and a settings layer should report
    // Settings as the topmost modal.
    let stack = OverlayStack {
        layers: vec![
            make_layer(OverlayZ::Palette, OverlayInputPolicy::Modal),
            OverlayLayer {
                kind: OverlayKind::Settings,
                z: OverlayZ::Settings,
                input_policy: OverlayInputPolicy::Modal,
                content: OverlayContent::Settings(SettingsDrawParams {
                    active_tab: SettingsTab::Appearance,
                    selection: 0,
                    hovered: None,
                    scroll_offset: 0,
                    theme_name: "",
                    themes: &[],
                    font_family: "",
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
                    keybindings: &[],
                    logo_variant: weft_core::config::LogoVariant::Cool,
                    error: None,
                    is_narrow: false,
                    drill_down: false,
                    keybinding_conflict_count: 0,
                    field_errors: &[],
                    profiles: &[],
                    semantic_output_enabled: true,
                    ai: test_ai_view(),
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
                }),
            },
        ],
    };
    let top = stack.topmost_modal().expect("should have a modal");
    assert_eq!(top.z, OverlayZ::Settings);
    assert_eq!(top.kind, OverlayKind::Settings);
}

// ── v1.11 audit (PLAN_audit_fix_batch3 C1): view-param groups ──────

/// Grouped build_overlay_stack must carry every group field into the
/// resulting draw params unchanged (等价断言), and the `Option`-gated
/// settings group must appear only when `Some`.
#[test]
fn build_overlay_stack_groups_carry_params_and_gate_settings() {
    let terminal = weft_core::vt::Terminal::new(24, 80);
    let now = std::time::Instant::now();
    let cache = std::cell::RefCell::new(crate::paint::ui_helpers::PanelFilteredCache::default());

    let panel = PanelViewParams {
        panel_width: 123.0,
        panel_open: true,
        panel_query: "query",
        panel_query_cursor: 4,
        panel_ime_preedit: "preedit",
        panel_selection: 3,
        panel_hovered_row: None,
        panel_expanded: None,
        panel_search_focused: true,
        panel_scroll_offset: 7,
        panel_footer_feedback: Some(("已加载 3 条", now)),
        panel_footer_exhausted: true,
        panel_filtered_cache: &cache,
    };
    let ime = ImeViewParams {
        ime_preedit: "",
        ime_preedit_cursor: None,
        terminal_owns_ime: true,
    };
    let palette = PaletteViewParams {
        palette_open: false,
        palette_query: "",
        palette_selection: 0,
        palette_hovered_row: None,
        palette_entries: &[],
        palette_banner: "",
        palette_submode_input: "",
        palette_ime_preedit: "",
        palette_ime_preedit_cursor: None,
        palette_form: None,
        palette_reveal: 1.0,
    };
    let prompt = PromptViewParams {
        prompt_selection: None,
        completion_hovered_row: None,
        submit_on_ctrl_enter: true,
    };

    // Settings gated OFF (None): no Settings layer may appear.
    let closed = build_overlay_stack(&terminal, panel, ime, palette, prompt, None);
    assert!(!closed
        .layers
        .iter()
        .any(|l| l.kind == OverlayKind::Settings));

    // Settings gated ON: the group's fields must reach the draw params
    // unchanged (the old flat parameters flowed into the same fields).
    let palette = PaletteViewParams {
        palette_open: false,
        palette_query: "",
        palette_selection: 0,
        palette_hovered_row: None,
        palette_entries: &[],
        palette_banner: "",
        palette_submode_input: "",
        palette_ime_preedit: "",
        palette_ime_preedit_cursor: None,
        palette_form: None,
        palette_reveal: 1.0,
    };
    let owned = SettingsOwnedSnapshot {
        themes: vec![SettingsThemeView {
            name: "weft-warm".into(),
            label: "Weft Warm".into(),
        }],
        keybindings: vec![SettingsKeybindingView {
            action: "Copy".to_string(),
            binding: "cmd+c".to_string(),
            conflict: false,
        }],
        keybinding_conflict_count: 0,
        active_profile: None,
        profile_names: vec!["work".to_string()],
    };
    let settings_state = crate::app_state::SettingsState::new();
    let settings_params = settings_state.view_params(&owned, test_ai_view(), false, 1.0);
    let open = build_overlay_stack(
        &terminal,
        panel,
        ime,
        palette,
        prompt,
        Some(&settings_params),
    );

    // Panel layer: group fields projected verbatim into PanelDrawParams.
    let panel_layer = open
        .layers
        .iter()
        .find(|l| l.kind == OverlayKind::HistoryPanel)
        .expect("panel_open=true pushes the panel layer");
    match &panel_layer.content {
        OverlayContent::HistoryPanel(p) => {
            assert_eq!(p.width_px, 123.0);
            assert_eq!(p.query, "query");
            // v1.12.26 (P1-03): the new preedit field rides the same group
            // passthrough contract as every other panel input.
            assert_eq!(p.panel_ime_preedit, "preedit");
            assert_eq!(p.selection, 3);
            assert!(p.search_focused);
            assert_eq!(p.scroll_offset, 7);
        }
        _ => panic!("panel layer must carry PanelDrawParams"),
    }

    // Settings layer: present, modal, topmost, fed by view_params.
    let top = open.topmost_modal().expect("settings layer present");
    assert_eq!(top.kind, OverlayKind::Settings);
    assert_eq!(top.z, OverlayZ::Settings);
    match &top.content {
        OverlayContent::Settings(s) => {
            assert_eq!(s.active_tab, SettingsTab::Appearance);
            assert_eq!(s.theme_name, settings_state.draft.theme.name);
            assert_eq!(s.themes.len(), 1);
            assert_eq!(s.keybindings.len(), 1);
            // view_params rebuilds the profile toolbar from the snapshot:
            // "Base" first (active = no active profile), then each name.
            assert_eq!(s.profiles.len(), 2);
            assert_eq!(s.profiles[0].name, "Base");
            assert!(s.profiles[0].is_active);
            assert_eq!(s.profiles[1].name, "work");
            assert!(!s.profiles[1].is_active);
            assert_eq!(s.field_errors.len(), 0);
        }
        _ => panic!("settings layer must carry SettingsDrawParams"),
    }
}
