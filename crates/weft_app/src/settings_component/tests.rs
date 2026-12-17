//! Settings scene/hit-test tests, moved verbatim out of `settings_component.rs`
//! (v1.13.9 backlog clear zero-behavior file-budget split; repo
//! test-module convention — gate-exempt sibling module).

use super::*;
use crate::layout::FooterButtonRects;

const CELL_H: f32 = 20.0;
const CELL_W: f32 = 9.0;

fn sample_layout() -> SettingsLayout {
    SettingsLayout {
        box_rect: [200.0, 100.0, 1000.0, 700.0],
        sidebar_rect: [200.0, 140.0, 400.0, 660.0],
        sidebar_top: 140.0,
        show_sidebar: true,
        show_content: true,
        tab_bar_y: 140.0,
        tab_width: CELL_H,
        content_x0: 412.0,
        content_x1: 988.0,
        cell_w: CELL_W,
        // v1.5.1: content_top is pushed down by the profile toolbar
        // (toolbar at 180-200, form rows start at 200).
        content_top: 200.0,
        max_rows: 20,
        footer_y: 670.0,
        footer_buttons: FooterButtonRects {
            apply: Some([212.0, 670.0, 280.0, 690.0]),
            close: Some([400.0, 670.0, 460.0, 690.0]),
            save: Some([600.0, 670.0, 680.0, 690.0]),
        },
        // v1.5.1: profile toolbar sits above content_top.
        profile_toolbar_rect: [412.0, 180.0, 988.0, 200.0],
        profile_create_button: Some([938.0, 180.0, 958.0, 200.0]),
        profile_delete_button: Some([968.0, 180.0, 988.0, 200.0]),
    }
}

#[test]
fn sidebar_category_hit_returns_correct_variant() {
    let tabs = SettingsTab::ALL.to_vec();
    let layout = sample_layout();
    let scene = build_settings_scene(
        &layout,
        &tabs,
        SettingsTab::Appearance,
        (0, 0, 0),
        CELL_H,
        0,
    );
    // Row 1 (Terminal) starts at sidebar_top + 1*20 = 140 + 20 = 160
    assert_eq!(
        settings_target_at(&scene, 300.0, 165.0),
        Some(SettingsTarget::SidebarCategory(SettingsTab::Terminal)),
    );
}

#[test]
fn active_sidebar_category_highlighted() {
    let tabs = SettingsTab::ALL.to_vec();
    let layout = sample_layout();
    let scene = build_settings_scene(
        &layout,
        &tabs,
        SettingsTab::Keybindings,
        (0, 0, 0),
        CELL_H,
        0,
    );
    // Row 4 (Keybindings; v1.12.19 inserted Blocks) = 140 + 80 = 220.
    assert_eq!(
        settings_target_at(&scene, 300.0, 225.0),
        Some(SettingsTarget::SidebarCategory(SettingsTab::Keybindings)),
    );
    assert_eq!(scene.semantics[5].state, "selected");
}

#[test]
fn footer_actions_have_accessibility_semantics_with_shared_bounds() {
    let layout = sample_layout();
    let scene = build_settings_scene(
        &layout,
        &SettingsTab::ALL,
        SettingsTab::Appearance,
        (0, 0, 0),
        CELL_H,
        0,
    );
    for (label, bounds) in [
        ("Apply settings", layout.footer_buttons.apply.unwrap()),
        ("Close settings", layout.footer_buttons.close.unwrap()),
        ("Save settings", layout.footer_buttons.save.unwrap()),
    ] {
        let semantic = scene
            .semantics
            .iter()
            .find(|node| node.label == label)
            .expect("footer action must be exposed to accessibility");
        assert_eq!(semantic.bounds, bounds);
    }
}

#[test]
fn theme_row_hit() {
    let tabs = SettingsTab::ALL.to_vec();
    let layout = sample_layout();
    let scene = build_settings_scene(
        &layout,
        &tabs,
        SettingsTab::Appearance,
        (5, 11, 0),
        CELL_H,
        0,
    );
    // Row 2 starts at content_top + 2*20 = 200 + 40 = 240
    assert_eq!(
        settings_target_at(&scene, 500.0, 245.0),
        Some(SettingsTarget::Theme(2)),
    );
}

#[test]
fn appearance_row_budget_is_shared_by_themes_and_adjustments() {
    assert_eq!(visible_appearance_theme_count(11, 16), 10);
    assert_eq!(visible_appearance_theme_count(11, 6), 0);
    assert_eq!(visible_appearance_theme_count(4, 20), 4);
}

#[test]
fn appearance_adjustment_rows_are_mouse_selectable() {
    let layout = sample_layout();
    let scene = build_settings_scene(
        &layout,
        &SettingsTab::ALL,
        SettingsTab::Appearance,
        (5, 11, 0),
        CELL_H,
        0,
    );
    // v1.20.21: row 10 is an adjustable row (Semantic toggle, Bool) — its
    // center now lands in the ValueZone (adjust target), so the SELECT
    // contract is asserted on the label side (行其余部分 → 选中, unchanged).
    let label_x = layout.content_x0 + CELL_W;
    assert_eq!(
        settings_target_at(&scene, label_x, layout.content_top + CELL_H * 10.5),
        Some(SettingsTarget::ContentRow(10)),
    );
    // The center click is the NEW value-zone adjust target.
    let content_x = (layout.content_x0 + layout.content_x1) / 2.0;
    assert_eq!(
        settings_target_at(&scene, content_x, layout.content_top + CELL_H * 10.5),
        Some(SettingsTarget::ContentValueZone(10)),
        "value-zone click → adjust target (Bool: derived toggle)"
    );
}

#[test]
fn theme_row_misses_when_sidebar_hidden() {
    // F5: in narrow drill-down sidebar mode, content is hidden so theme
    // rows should not be hit-testable.
    let tabs = SettingsTab::ALL.to_vec();
    let mut layout = sample_layout();
    layout.show_content = false;
    let scene = build_settings_scene(
        &layout,
        &tabs,
        SettingsTab::Appearance,
        (5, 11, 0),
        CELL_H,
        0,
    );
    // Clicking where a theme row would be returns None (content hidden).
    assert_eq!(settings_target_at(&scene, 500.0, 245.0), None);
}

#[test]
fn footer_button_hit() {
    let tabs = SettingsTab::ALL.to_vec();
    let layout = sample_layout();
    let scene = build_settings_scene(
        &layout,
        &tabs,
        SettingsTab::Appearance,
        (0, 6, 0),
        CELL_H,
        0,
    );
    assert_eq!(
        settings_target_at(&scene, 250.0, 680.0),
        Some(SettingsTarget::ApplyButton),
    );
}

#[test]
fn narrow_drill_down_hides_sidebar_categories() {
    // F5: in narrow content mode, sidebar is hidden so category clicks
    // should not register.
    let tabs = SettingsTab::ALL.to_vec();
    let mut layout = sample_layout();
    layout.show_sidebar = false;
    let scene = build_settings_scene(
        &layout,
        &tabs,
        SettingsTab::Appearance,
        (0, 6, 0),
        CELL_H,
        0,
    );
    // Clicking where a sidebar row would be returns None (sidebar hidden).
    assert_eq!(settings_target_at(&scene, 300.0, 165.0), None);
}

#[test]
fn settings_value_starts_after_long_label() {
    assert_eq!(settings_value_x(140.0, 10.0, 10.0, 20), 220.0);
    assert_eq!(settings_value_x(240.0, 10.0, 10.0, 5), 240.0);
}

#[test]
fn footer_keycaps_use_uniform_pair_spacing() {
    let cell_w = 10.0;
    assert_eq!(
        settings_key_group_width(&["↑", "↓"], cell_w),
        settings_key_group_width(&["←", "→"], cell_w)
    );
    assert_eq!(settings_footer_widths(cell_w).len(), 6);
    assert_eq!(
        settings_keycap_width("↑", cell_w),
        settings_keycap_width("↓", cell_w)
    );
    assert!(settings_key_group_width(&["⌘", "⏎"], cell_w) > cell_w * 2.0);
}

// ── v1.5.1: Profile toolbar hit tests ────────────────────────────

#[test]
fn profile_entry_hit_returns_indexed_target() {
    // With 3 profiles (Base + 2), the toolbar should register
    // ProfileEntry(0), ProfileEntry(1), ProfileEntry(2) hit regions
    // equally spaced across the entries area.
    let tabs = SettingsTab::ALL.to_vec();
    let layout = sample_layout();
    let scene = build_settings_scene(
        &layout,
        &tabs,
        SettingsTab::Appearance,
        (0, 6, 0),
        CELL_H,
        3,
    );

    // Compute slot bounds to verify each entry is hit-testable.
    // Toolbar: [412.0, 180.0, 988.0, 200.0] → 576 wide.
    // Buttons: 2 × (1.5 × 20) + 0.5 × 20 = 70 px → entries area = 506 px.
    // 3 slots → each ~168.7 px wide.
    let btn_w = CELL_H * 1.5;
    let gap = CELL_H * 0.5;
    let buttons_total = btn_w * 2.0 + gap;
    let entries_area_w = (988.0 - 412.0 - buttons_total).max(0.0);
    let slot_w = entries_area_w / 3.0;

    // Center of each slot.
    for i in 0..3 {
        let cx = 412.0 + i as f32 * slot_w + slot_w * 0.5;
        assert_eq!(
            settings_target_at(&scene, cx, 190.0),
            Some(SettingsTarget::ProfileEntry(i)),
            "ProfileEntry({i}) should be hit-testable at center ({cx}, 190)"
        );
    }
}

#[test]
fn profile_create_and_delete_buttons_hit_testable() {
    let tabs = SettingsTab::ALL.to_vec();
    let layout = sample_layout();
    let scene = build_settings_scene(
        &layout,
        &tabs,
        SettingsTab::Appearance,
        (0, 6, 0),
        CELL_H,
        2,
    );

    // "+" button at [938.0, 180.0, 958.0, 200.0]
    assert_eq!(
        settings_target_at(&scene, 948.0, 190.0),
        Some(SettingsTarget::ProfileCreate),
    );
    // "−" button at [968.0, 180.0, 988.0, 200.0]
    assert_eq!(
        settings_target_at(&scene, 978.0, 190.0),
        Some(SettingsTarget::ProfileDelete),
    );
}

#[test]
fn profile_toolbar_skipped_when_content_hidden() {
    // In narrow sidebar-only mode (show_content = false), the profile
    // toolbar must not register any hit regions even if profile_count
    // is non-zero — the caller skips the toolbar entirely.
    let tabs = SettingsTab::ALL.to_vec();
    let mut layout = sample_layout();
    layout.show_content = false;
    let scene = build_settings_scene(
        &layout,
        &tabs,
        SettingsTab::Appearance,
        (0, 6, 0),
        CELL_H,
        3,
    );
    // Clicking where the toolbar would be returns None.
    assert_eq!(settings_target_at(&scene, 500.0, 190.0), None);
    assert_eq!(settings_target_at(&scene, 948.0, 190.0), None);
}

#[test]
fn profile_entry_zero_count_skips_entry_hits_but_keeps_buttons() {
    // When profile_count = 0, no ProfileEntry hit regions are
    // registered, but the +/- buttons remain (the toolbar still
    // draws the "Base" label and buttons).
    let tabs = SettingsTab::ALL.to_vec();
    let layout = sample_layout();
    let scene = build_settings_scene(
        &layout,
        &tabs,
        SettingsTab::Appearance,
        (0, 6, 0),
        CELL_H,
        0,
    );

    // No ProfileEntry hits — clicking in the entries area returns None
    // (the toolbar draws the Base label but it's not clickable as a
    // profile entry when there are no profiles).
    assert_eq!(
        settings_target_at(&scene, 500.0, 190.0),
        None,
        "ProfileEntry(0) should NOT be registered when profile_count = 0"
    );
    // But the + and − buttons ARE registered.
    assert_eq!(
        settings_target_at(&scene, 948.0, 190.0),
        Some(SettingsTarget::ProfileCreate),
    );
    assert_eq!(
        settings_target_at(&scene, 978.0, 190.0),
        Some(SettingsTarget::ProfileDelete),
    );
}

/// v1.5.2: When the Advanced tab is active, the Import Config and
/// Export Config rows (at content_top + 2*cell_h and + 3*cell_h)
/// must register `AdvancedImport` / `AdvancedExport` hit targets.
/// The first two rows (Debug Logging, Experimental) are not
/// clickable — Enter on them is a no-op, matching pre-v1.5.2
/// behavior.
#[test]
fn advanced_tab_registers_import_export_hit_regions() {
    let tabs = SettingsTab::ALL.to_vec();
    let layout = sample_layout();
    let scene = build_settings_scene(&layout, &tabs, SettingsTab::Advanced, (0, 4, 0), CELL_H, 0);
    // sample_layout() has content_top = 200, CELL_H = 20.
    // Row 0 (Debug Logging): y = 200 — no hit region.
    // Row 1 (Experimental): y = 220 — no hit region.
    // Row 2 (Import Config):  y = 240 — AdvancedImport.
    // Row 3 (Export Config): y = 260 — AdvancedExport.
    let content_x = (layout.content_x0 + layout.content_x1) / 2.0;
    assert_eq!(
        settings_target_at(&scene, content_x, 205.0),
        None,
        "Debug Logging row should not be clickable"
    );
    assert_eq!(
        settings_target_at(&scene, content_x, 225.0),
        None,
        "Experimental row should not be clickable"
    );
    assert_eq!(
        settings_target_at(&scene, content_x, 245.0),
        Some(SettingsTarget::AdvancedImport),
    );
    assert_eq!(
        settings_target_at(&scene, content_x, 265.0),
        Some(SettingsTarget::AdvancedExport),
    );
}

/// v1.11.5 (PLAN_v1115 §M8): the Advanced tab's new rows 4-7 (Notify
/// Enabled / Threshold / Sound / OSC52 Clipboard) register ContentRow
/// hit targets so click-to-select works like every standard row.
#[test]
fn advanced_rows_4_to_7_register_content_row_hits() {
    let tabs = SettingsTab::ALL.to_vec();
    let layout = sample_layout();
    let scene = build_settings_scene(&layout, &tabs, SettingsTab::Advanced, (0, 8, 0), CELL_H, 0);
    let content_x = (layout.content_x0 + layout.content_x1) / 2.0;
    // Labels sit above cell centers in sample_layout (content_top=200):
    // row 4 → y≈285, row 5 → y≈305, row 6 → y≈325, row 7 → y≈345.
    assert_eq!(
        settings_target_at(&scene, content_x, 285.0),
        Some(SettingsTarget::ContentRow(4)),
    );
    assert_eq!(
        settings_target_at(&scene, content_x, 305.0),
        Some(SettingsTarget::ContentRow(5)),
    );
    assert_eq!(
        settings_target_at(&scene, content_x, 325.0),
        Some(SettingsTarget::ContentRow(6)),
    );
    assert_eq!(
        settings_target_at(&scene, content_x, 345.0),
        Some(SettingsTarget::ContentRow(7)),
    );
}

/// v1.5.2: Non-Advanced tabs must NOT register AdvancedImport /
/// AdvancedExport hit regions (the action rows only exist in the
/// Advanced category). This guards against the hit regions leaking
/// into other categories when the active tab changes.
#[test]
fn non_advanced_tabs_do_not_register_import_export_hits() {
    let tabs = SettingsTab::ALL.to_vec();
    let layout = sample_layout();
    let scene = build_settings_scene(&layout, &tabs, SettingsTab::Terminal, (0, 4, 0), CELL_H, 0);
    let content_x = (layout.content_x0 + layout.content_x1) / 2.0;
    // Rows 2 and 3 in the Terminal tab are Padding X and Padding Y —
    // they must not be mapped to AdvancedImport / AdvancedExport.
    assert_ne!(
        settings_target_at(&scene, content_x, 245.0),
        Some(SettingsTarget::AdvancedImport)
    );
    assert_ne!(
        settings_target_at(&scene, content_x, 265.0),
        Some(SettingsTarget::AdvancedExport)
    );
}

/// v1.13.17 S2: the row-hover predicate — target equality with selection
/// priority (the CommandSurfaceRowState branch order).
#[test]
fn settings_row_hovered_requires_target_equality_and_yields_to_selection() {
    let hovered = Some(SettingsTarget::ContentRow(2));
    assert!(settings_row_hovered(
        hovered,
        SettingsTarget::ContentRow(2),
        false
    ));
    // A different row (or no hover at all) never highlights.
    assert!(!settings_row_hovered(
        hovered,
        SettingsTarget::ContentRow(3),
        false
    ));
    assert!(!settings_row_hovered(
        None,
        SettingsTarget::ContentRow(2),
        false
    ));
    // Selection wins over hover on the same row.
    assert!(!settings_row_hovered(
        hovered,
        SettingsTarget::ContentRow(2),
        true
    ));
    // Non-row targets only match themselves.
    assert!(settings_row_hovered(
        Some(SettingsTarget::SidebarCategory(SettingsTab::Terminal)),
        SettingsTarget::SidebarCategory(SettingsTab::Terminal),
        false
    ));
    assert!(!settings_row_hovered(
        Some(SettingsTarget::SidebarCategory(SettingsTab::Terminal)),
        SettingsTarget::SidebarCategory(SettingsTab::Appearance),
        false
    ));
}

// ── v1.20.21: content_row_subzones geometry + sub-target registration ────

use crate::settings_validation::ControlKind;

/// Truth table: the right-edge stepper zone is the last 2 cells of the row,
/// split into ◀/▶ halves; the value zone is the right half minus the edge
/// (wide) or including the edge (narrow).
#[test]
fn content_row_subzones_geometry_truth_table_wide() {
    let row = [412.0, 200.0, 988.0, 220.0];
    let Some(sub) = content_row_subzones(row, ControlKind::Number, false, CELL_W) else {
        panic!("Number row must host sub-zones");
    };
    let zone_w = 2.0 * CELL_W;
    // ◀ = left half of the right-edge zone.
    assert_eq!(
        sub.stepper_dn,
        [988.0 - zone_w, 200.0, 988.0 - CELL_W, 220.0]
    );
    // ▶ = right half.
    assert_eq!(sub.stepper_up, [988.0 - CELL_W, 200.0, 988.0, 220.0]);
    // Wide value zone: right half, stepper edge carved out.
    assert_eq!(sub.value_zone, [700.0, 200.0, 988.0 - zone_w, 220.0]);
}

/// Narrow board: the stepper zone stays at the right edge INSIDE the value
/// zone (复审 P3-3) — the value zone extends to the row's right edge.
#[test]
fn content_row_subzones_narrow_value_zone_includes_edge() {
    let row = [412.0, 200.0, 988.0, 220.0];
    let sub = content_row_subzones(row, ControlKind::Bool, true, CELL_W).expect("Bool row");
    assert_eq!(
        sub.value_zone[2], 988.0,
        "narrow value zone reaches the edge"
    );
    // Steppers unchanged by the mode.
    let wide = content_row_subzones(row, ControlKind::Bool, false, CELL_W).expect("Bool row");
    assert_eq!(sub.stepper_dn, wide.stepper_dn);
    assert_eq!(sub.stepper_up, wide.stepper_up);
}

/// ReadOnly / Action / Pick rows host NO sub-zones.
#[test]
fn content_row_subzones_rejects_non_adjustable_kinds() {
    let row = [412.0, 200.0, 988.0, 220.0];
    for kind in [
        ControlKind::ReadOnly,
        ControlKind::Action,
        ControlKind::Pick,
    ] {
        assert!(
            content_row_subzones(row, kind, false, CELL_W).is_none(),
            "{kind:?} rows must not register sub-zones"
        );
        assert!(
            content_row_subzones(row, kind, true, CELL_W).is_none(),
            "{kind:?} rows must not register sub-zones (narrow)"
        );
    }
    // Every adjustable kind hosts them in both modes.
    for kind in [ControlKind::Number, ControlKind::Enum, ControlKind::Bool] {
        for narrow in [false, true] {
            assert!(
                content_row_subzones(row, kind, narrow, CELL_W).is_some(),
                "{kind:?} narrow={narrow} must host sub-zones"
            );
        }
    }
}

/// Registration-order discriminant (复审 P3-3 / mutation M2): on the narrow
/// board the row's right edge overlaps the ValueZone; clicking the edge
/// must resolve to a Stepper (StepperDown on the ◀ half, StepperUp on the
/// ▶ half), never to the ValueZone or the whole-row select.
#[test]
fn narrow_right_edge_click_resolves_to_stepper_not_value_zone() {
    // Narrow sample: fabricate a narrow content layout by copying the
    // sample and flipping the visibility flags (the scene builder reads
    // show_content/show_sidebar for its narrow test).
    let mut narrow = sample_layout();
    narrow.show_sidebar = false;
    narrow.show_content = true;
    let scene = build_settings_scene(
        &narrow,
        &SettingsTab::ALL,
        SettingsTab::Window,
        (0, 3, 0),
        CELL_H,
        0,
    );
    // Row 0 (Window Width, a Number row) spans content_x0..content_x1 at
    // content_top. Right-edge columns:
    let row_y = narrow.content_top;
    let edge_y = row_y + CELL_H / 2.0;
    let zone_w = 2.0 * CELL_W;
    let dn_x = narrow.content_x1 - zone_w + 1.0;
    let up_x = narrow.content_x1 - 1.0;
    let vz_x = narrow.content_x1 - zone_w - CELL_W; // inside value zone, left of steppers
    assert_eq!(
        settings_target_at(&scene, dn_x, edge_y),
        Some(SettingsTarget::ContentStepperDown(0)),
        "◀ half hit → StepperDown"
    );
    assert_eq!(
        settings_target_at(&scene, up_x, edge_y),
        Some(SettingsTarget::ContentStepperUp(0)),
        "▶ half hit → StepperUp"
    );
    assert_eq!(
        settings_target_at(&scene, vz_x, edge_y),
        Some(SettingsTarget::ContentValueZone(0)),
        "value-zone hit (left of the steppers) → ValueZone"
    );
}

/// Sub-targets are only registered for ADJUSTABLE rows: a ReadOnly row's
/// right edge resolves to the whole-row ContentRow select, and Action rows
/// keep their dedicated targets.
#[test]
fn sub_targets_only_registered_for_adjustable_rows() {
    let mut narrow = sample_layout();
    narrow.show_sidebar = false;
    narrow.show_content = true;
    // Keybindings rows are ReadOnly — no sub targets on any row.
    let scene = build_settings_scene(
        &narrow,
        &SettingsTab::ALL,
        SettingsTab::Keybindings,
        (0, 3, 0),
        CELL_H,
        0,
    );
    let has_sub = scene
        .hits
        .iter()
        .any(|hit| matches!(hit.target, SettingsTarget::ContentStepperDown(_)));
    assert!(!has_sub, "ReadOnly rows never register steppers");
    // Window rows are Number — steppers present.
    let scene = build_settings_scene(
        &narrow,
        &SettingsTab::ALL,
        SettingsTab::Window,
        (0, 3, 0),
        CELL_H,
        0,
    );
    assert!(
        scene
            .hits
            .iter()
            .any(|hit| matches!(hit.target, SettingsTarget::ContentStepperDown(_))),
        "Number rows register steppers"
    );
}

/// Hover semantics: a sub-zone hover keeps the ROW background lit
/// (settings_row_hovered matches by row component) AND resolves to the
/// sub overlay (settings_row_hovered_sub).
#[test]
fn sub_zone_hover_keeps_row_highlight() {
    let hovered = Some(SettingsTarget::ContentStepperUp(3));
    assert!(
        settings_row_hovered(hovered, SettingsTarget::ContentRow(3), false),
        "row 3 background must stay lit while its ▶ is hovered"
    );
    assert!(
        !settings_row_hovered(hovered, SettingsTarget::ContentRow(4), false),
        "other rows stay dark"
    );
    assert!(
        !settings_row_hovered(hovered, SettingsTarget::ContentRow(3), true),
        "selection still wins over hover"
    );
    assert_eq!(
        settings_row_hovered_sub(hovered, 3),
        Some(SettingsTarget::ContentStepperUp(3)),
    );
    assert_eq!(settings_row_hovered_sub(hovered, 4), None);
    // Plain row hover unchanged: exact-match for the row target itself.
    assert!(settings_row_hovered(
        Some(SettingsTarget::ContentRow(2)),
        SettingsTarget::ContentRow(2),
        false
    ));
    assert!(!settings_row_hovered(
        Some(SettingsTarget::ContentRow(2)),
        SettingsTarget::ContentRow(3),
        false
    ));
    // Theme rows keep the exact-match semantics (no row-component bleed).
    assert!(!settings_row_hovered(
        Some(SettingsTarget::Theme(1)),
        SettingsTarget::Theme(0),
        false
    ));
}
