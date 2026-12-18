//! v1.20.22 (P1-3, PLAN_v12022 §3.1): the shared settings row definition
//! table — label + value FORMAT, single source for the paint layer AND the
//! AX snapshot.
//!
//! Before this table, every paint page carried its own inline label array
//! (paint/settings/pages.rs, appearance.rs, advanced.rs, local_ai.rs,
//! update.rs, settings.rs) while the AX scene answered "Setting row 18" —
//! a placeholder no drift-proofing could fix because paint and AX shared no
//! data. Now:
//!
//! - the paint pages build their row arrays through the `*_rows` functions
//!   here (identical label + value formatting);
//! - `build_settings_scene_with_labels` labels ContentRow nodes through
//!   [`row_label`] (the placeholder is gone);
//! - the AX snapshot stamps each ContentRow node's CURRENT VALUE into
//!   `state` (→ valueDescription via the bridge's non-text rule) through
//!   [`row_value_draft`] — the same builders, fed from the Settings draft.
//!
//! Keybindings rows are the one dynamic family (per-binding views): the
//! snapshot feeds labels built by [`keybinding_row_label`] through the
//! `_with_labels` scene builder; they carry no value to stamp (the label
//! IS the content).

use crate::accessibility_model::AccessibilityNode;
use crate::overlay::SettingsTab;
use crate::scene::SemanticRole;
use crate::App;
use weft_core::config::{Config, Osc52Mode, RecoveryMode};

/// (label, value, error-field) — the paint pages' row shape. The error
/// field keys `find_field_error`; empty = the row has no field error.
pub(crate) type PaintRow = (&'static str, String, &'static str);

/// The single label table (labels only, no values). `theme_count` offsets
/// the Appearance adjustment rows after the dynamic theme list. Keybindings
/// returns None (dynamic — see [`keybinding_row_label`]).
pub(crate) fn row_label(tab: SettingsTab, row: usize, theme_count: usize) -> Option<&'static str> {
    match tab {
        SettingsTab::Appearance => {
            if row < theme_count {
                return None;
            }
            appearance_adjustment_rows("", "", 0.0, 0.0, 0.0, false)
                .get(row - theme_count)
                .map(|(label, _, _)| *label)
        }
        SettingsTab::Terminal => terminal_rows(0, 0, 0, 0.0, RecoveryMode::Ask)
            .get(row)
            .map(|(label, _, _)| *label),
        SettingsTab::Blocks => blocks_rows(0, 0, 0, 0).get(row).map(|(label, _, _)| *label),
        SettingsTab::Input => {
            // The Input page's table already lives in settings_validation
            // (v1.11.1 §4.6) — re-exported here as the single source (no
            // second literal set).
            crate::settings_validation::input_page_row_values(
                false,
                false,
                crate::settings_validation::PasteRowsView {
                    confirm_large: false,
                    confirm_control_chars: false,
                    size_threshold_kib: 0,
                },
            )
            .get(row)
            .map(|(label, _)| *label)
        }
        SettingsTab::Window => window_rows(0, 0, None).get(row).map(|(label, _, _)| *label),
        SettingsTab::LocalAi => local_ai_rows(false, "", "", 0, 0, false, false)
            .get(row)
            .map(|(label, _, _)| *label),
        SettingsTab::Update => update_rows("Daily").get(row).map(|(label, _, _)| *label),
        SettingsTab::Advanced => advanced_rows(false, 30, false, Osc52Mode::Default)
            .get(row)
            .map(|(label, _, _)| *label),
        SettingsTab::Keybindings => None,
    }
}

/// Keybinding row label (dynamic family): "Action: binding" — the painted
/// row's own content, not a placeholder.
pub(crate) fn keybinding_row_label(action: &str, binding: &str) -> String {
    format!("{action}: {binding}")
}

// ── per-tab row builders (paint consumes; AX mirrors via the draft) ────

/// Terminal page rows (paint/settings/pages.rs).
pub(crate) fn terminal_rows(
    scrollback_lines: usize,
    padding_x: u32,
    padding_y: u32,
    minimum_contrast: f32,
    recovery: RecoveryMode,
) -> [PaintRow; 5] {
    let recovery_label = crate::settings_validation::recovery_mode_label(recovery);
    [
        (
            "Scrollback:",
            format!("{scrollback_lines} lines"),
            "Scrollback",
        ),
        ("Padding X:", format!("{padding_x} cells"), "Padding X"),
        ("Padding Y:", format!("{padding_y} cells"), "Padding Y"),
        (
            "Contrast:",
            format!("{minimum_contrast:.1}:1"),
            "Minimum Contrast",
        ),
        ("Session recovery:", recovery_label.to_string(), ""),
    ]
}

/// Blocks page rows (paint/settings/pages.rs).
pub(crate) fn blocks_rows(
    retained_limit: usize,
    output_cap_mib: usize,
    history_max_age_days: u32,
    history_max_db_mb: u32,
) -> [PaintRow; 4] {
    let retained_label = if retained_limit == 0 {
        "Unlimited".to_string()
    } else {
        format!("{retained_limit} blocks")
    };
    let age_label = if history_max_age_days == 0 {
        "Off".to_string()
    } else {
        format!("{history_max_age_days} days")
    };
    let size_label = if history_max_db_mb == 0 {
        "Off".to_string()
    } else {
        format!("{history_max_db_mb} MiB")
    };
    [
        ("Retained limit:", retained_label, ""),
        ("Output cap:", format!("{output_cap_mib} MiB"), ""),
        ("History max age:", age_label, ""),
        ("History max size:", size_label, ""),
    ]
}

/// Appearance adjustment rows (after the theme list). Labels are String
/// because the loop shape follows the painted `adj_rows` array.
pub(crate) fn appearance_adjustment_rows(
    logo_label: &str,
    font_family: &str,
    font_size: f32,
    line_height: f32,
    window_opacity: f32,
    semantic_output_enabled: bool,
) -> [PaintRow; 6] {
    let semantic_label = if semantic_output_enabled { "On" } else { "Off" };
    [
        ("Variant:", logo_label.to_string(), ""),
        ("Font:", font_family.to_string(), ""),
        ("Size:", format!("{font_size:.1} pt"), "Font Size"),
        ("Line:", format!("{line_height:.2}"), "Line Height"),
        ("Opacity:", format!("{window_opacity:.2}"), "Window Opacity"),
        ("Semantic:", semantic_label.to_string(), "Semantic Output"),
    ]
}

/// Window page rows (paint/settings.rs).
pub(crate) fn window_rows(width: u32, height: u32, sidebar_width: Option<f32>) -> [PaintRow; 3] {
    let sidebar_label = match sidebar_width {
        Some(w) => format!("{w:.0} pt"),
        None => "Default".to_string(),
    };
    [
        ("Width:", format!("{width} px"), "Window Width"),
        ("Height:", format!("{height} px"), "Window Height"),
        ("Sidebar:", sidebar_label, "Sidebar Width"),
    ]
}

/// Advanced page rows (paint/settings/advanced.rs). Rows 0-3 keep their
/// historical painted values (Debug/Experimental are decorative; Import /
/// Export carry the ▶ action glyph exactly as painted).
pub(crate) fn advanced_rows(
    notify_enabled: bool,
    notify_threshold_secs: u64,
    notify_sound: bool,
    osc52_mode: Osc52Mode,
) -> [PaintRow; crate::settings_validation::ADVANCED_ROW_COUNT] {
    let osc52_label = match osc52_mode {
        Osc52Mode::Default => "Default",
        Osc52Mode::Off => "Off",
        Osc52Mode::Unrestricted => "Unrestricted \u{26a0}",
    };
    [
        ("Debug Logging:", "Off".to_string(), ""),
        ("Experimental:", "Disabled".to_string(), ""),
        ("Import Config:", "\u{25b6} Open\u{2026}".to_string(), ""),
        ("Export Config:", "\u{25b6} Save\u{2026}".to_string(), ""),
        (
            "Notify Enabled:",
            if notify_enabled { "On" } else { "Off" }.to_string(),
            "",
        ),
        (
            "Notify Threshold:",
            format!("{notify_threshold_secs} s"),
            "",
        ),
        (
            "Notify Sound:",
            if notify_sound { "On" } else { "Off" }.to_string(),
            "",
        ),
        ("OSC52 Clipboard:", osc52_label.to_string(), ""),
    ]
}

/// LocalAi page rows (paint/settings/local_ai.rs). The scalars come from
/// the paint view (paint side) or the draft's effective values (AX side).
pub(crate) fn local_ai_rows(
    enabled: bool,
    model: &str,
    base_url: &str,
    max_tokens: u32,
    timeout_secs: u64,
    enable_generation: bool,
    enable_diagnosis: bool,
) -> [PaintRow; 8] {
    let on_off = |on: bool| if on { "On" } else { "Off" };
    let model_label = if model.is_empty() {
        "(none — Test Connection to discover)"
    } else {
        model
    };
    [
        ("Enabled:", on_off(enabled).to_string(), ""),
        ("Model:", model_label.to_string(), ""),
        ("URL:", base_url.to_string(), ""),
        ("Max Tokens:", format!("{max_tokens}"), ""),
        ("Timeout:", format!("{timeout_secs} s"), ""),
        ("Cmd Generation:", on_off(enable_generation).to_string(), ""),
        ("Error Diagnosis:", on_off(enable_diagnosis).to_string(), ""),
        ("Test Connection:", "\u{25b6} Test".to_string(), ""),
    ]
}

/// Update page rows (paint/settings/update.rs).
pub(crate) fn update_rows(tier_label: &str) -> [PaintRow; 3] {
    let status = if crate::updater::framework_available() {
        "Sparkle framework: available"
    } else {
        "Sparkle framework: unavailable"
    };
    [
        ("Check:", tier_label.to_string(), ""),
        ("Status:", status.to_string(), ""),
        ("Check Now:", "\u{25b6} Check".to_string(), ""),
    ]
}

/// The AX value stamp source (PLAN_v12022 §3.1): the CURRENT value of a
/// ContentRow read off the Settings draft — the same `*_rows` builders the
/// paint layer consumes, so the formats cannot drift. `None` when the row
/// has no value (theme pick rows / action rows / out-of-range rows).
pub(crate) fn row_value_draft(
    draft: &Config,
    tab: SettingsTab,
    row: usize,
    theme_count: usize,
) -> Option<String> {
    let beyond_themes = row >= theme_count;
    match tab {
        SettingsTab::Appearance if beyond_themes => appearance_adjustment_rows(
            draft.logo.variant.label(),
            &draft.font.family,
            draft.font.size,
            draft.font.line_height,
            draft.window.opacity,
            draft.theme.semantic_output_enabled(),
        )
        .get(row - theme_count)
        .map(|(_, value, _)| value.clone()),
        SettingsTab::Terminal => terminal_rows(
            draft.scrollback.lines,
            draft.window.padding_x,
            draft.window.padding_y,
            draft.theme.minimum_contrast,
            draft.session.recovery,
        )
        .get(row)
        .map(|(_, value, _)| value.clone()),
        SettingsTab::Blocks => blocks_rows(
            draft.blocks.retained_limit,
            draft.blocks.output_cap_mib,
            draft.blocks.history_max_age_days,
            draft.blocks.history_max_db_mb,
        )
        .get(row)
        .map(|(_, value, _)| value.clone()),
        SettingsTab::Input => crate::settings_validation::input_page_row_values(
            draft.editor.submit_on_ctrl_enter,
            draft.editor.smart_select,
            crate::settings_validation::PasteRowsView {
                confirm_large: draft.paste.confirm_large,
                confirm_control_chars: draft.paste.confirm_control_chars,
                size_threshold_kib: draft.paste.size_threshold_kib,
            },
        )
        .get(row)
        .map(|(_, value)| value.clone()),
        SettingsTab::Window => window_rows(
            draft.window.width,
            draft.window.height,
            draft.window.sidebar_width,
        )
        .get(row)
        .map(|(_, value, _)| value.clone()),
        SettingsTab::LocalAi => local_ai_rows(
            draft.ai.is_configured(),
            draft.ai.model.as_deref().unwrap_or(""),
            draft
                .ai
                .base_url
                .as_deref()
                .unwrap_or("http://127.0.0.1:11434"),
            draft.ai.effective_max_tokens(),
            draft.ai.effective_timeout_secs(),
            draft.ai.enable_command_generation,
            draft.ai.enable_error_diagnosis,
        )
        .get(row)
        .map(|(_, value, _)| value.clone()),
        SettingsTab::Update => update_rows(draft.update.check.label())
            .get(row)
            .map(|(_, value, _)| value.clone()),
        SettingsTab::Advanced => advanced_rows(
            draft.notifications.enabled,
            draft.notifications.threshold_secs,
            draft.notifications.sound,
            draft.clipboard.osc52,
        )
        .get(row)
        .map(|(_, value, _)| value.clone()),
        // Keybindings rows carry no adjustable value.
        _ => None,
    }
}

impl App {
    /// P1-3: write each ContentRow's current value into `state` (the
    /// bridge maps non-text-role state → valueDescription). Nodes are
    /// matched by their (table-sourced) labels — unique per tab, pinned by
    /// the tests below.
    pub(super) fn stamp_settings_row_values(&mut self, semantics: &mut [AccessibilityNode]) {
        let tab = self.settings.tab;
        let theme_count = self.settings_scene_theme_count();
        let draft = self.settings.draft.clone();
        let total = self.settings_tab_row_count();
        let mut stamped = 0usize;
        for row in 0..total {
            let Some(label) = row_label(tab, row, theme_count) else {
                continue;
            };
            let Some(value) = row_value_draft(&draft, tab, row, theme_count) else {
                continue;
            };
            for node in semantics
                .iter_mut()
                .filter(|node| node.role == SemanticRole::ListItem && node.label == label)
            {
                node.state = value.clone();
                stamped += 1;
            }
        }
        // v1.20.22 (P1-3) diagnostics: the value stamp is the only path
        // feeding ContentRow valueDescriptions — log when it produced
        // nothing so a table/scene drift is visible in probe runs.
        tracing::debug!(
            tab = ?tab,
            total,
            theme_count,
            nodes = semantics.len(),
            stamped,
            "ax settings value stamp"
        );
    }

    /// The theme-count input the stamp needs — the same number the
    /// snapshot used for the scene row window (mirrored from the same
    /// inputs, not a second approximation).
    fn settings_scene_theme_count(&self) -> usize {
        let Some(renderer) = self.renderer.as_ref() else {
            return 0;
        };
        let cw = renderer.cell_width() as f32;
        let ch = renderer.cell_height() as f32;
        let (vp_w, vp_h) = renderer.viewport();
        let footer_pair_widths = crate::settings_component::settings_footer_widths(cw);
        let Some(layout) = crate::layout::layout_settings(
            vp_w,
            vp_h,
            cw,
            ch,
            SettingsTab::ALL.len(),
            self.settings.error.is_some(),
            &footer_pair_widths,
            self.settings_is_narrow(),
            self.settings.drill_down,
        ) else {
            return 0;
        };
        let (theme_count, _, _) = crate::settings_component::settings_scene_row_window(
            self.settings.tab,
            self.settings_tab_row_count(),
            self.settings_theme_views().len(),
            layout.max_rows,
            self.settings.scroll_offset,
        );
        theme_count
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use weft_core::config::Config;

    /// 全 tab 全行 label 非占位 (PLAN_v12022 §3.1): every selectable row of
    /// every tab resolves a real label — no "Setting row" placeholder.
    #[test]
    fn every_tab_row_has_a_real_label() {
        let cases: [(SettingsTab, usize, usize); 8] = [
            (SettingsTab::Appearance, 3, 9), // 3 themes + 6 adjustments
            (SettingsTab::Terminal, 0, 5),
            (SettingsTab::Blocks, 0, 4),
            (SettingsTab::Input, 0, 5),
            (SettingsTab::Window, 0, 3),
            (SettingsTab::LocalAi, 0, 8),
            (SettingsTab::Update, 0, 3),
            (
                SettingsTab::Advanced,
                0,
                crate::settings_validation::ADVANCED_ROW_COUNT,
            ),
        ];
        for (tab, theme_count, rows) in cases {
            for row in 0..rows {
                if tab == SettingsTab::Appearance && row < theme_count {
                    continue; // theme rows are dynamic (views)
                }
                let label = row_label(tab, row, theme_count)
                    .unwrap_or_else(|| panic!("{tab:?} row {row} has no label"));
                assert!(
                    !label.starts_with("Setting row"),
                    "{tab:?} row {row} still a placeholder: {label}"
                );
                assert!(!label.trim().is_empty());
            }
        }
    }

    /// Paint/AX 同源 (同表函数): the value the AX stamp reads for a row is
    /// byte-identical to what the paint builder formats for the same input.
    #[test]
    fn paint_and_ax_consume_the_same_table() {
        let draft = Config::default();
        // Terminal row 0 — scrollback line formatting identical.
        let painted = terminal_rows(draft.scrollback.lines, 0, 0, 0.0, RecoveryMode::Ask)[0]
            .1
            .clone();
        let ax = row_value_draft(&draft, SettingsTab::Terminal, 0, 0).unwrap();
        assert_eq!(painted, ax);
        // Blocks row 2 — age gate formatting identical.
        let painted = blocks_rows(0, 0, 90, 512)[2].1.clone();
        let ax = row_value_draft(&draft, SettingsTab::Blocks, 2, 0).unwrap();
        assert_eq!(painted, ax);
    }

    /// Labels are unique within each tab (the AX stamp matches by label).
    #[test]
    fn labels_are_unique_per_tab() {
        let checks: Vec<(&str, Vec<String>)> = vec![
            (
                "Terminal",
                terminal_rows(0, 0, 0, 0.0, RecoveryMode::Ask)
                    .iter()
                    .map(|(l, _, _)| l.to_string())
                    .collect(),
            ),
            (
                "Blocks",
                blocks_rows(0, 0, 0, 0)
                    .iter()
                    .map(|(l, _, _)| l.to_string())
                    .collect(),
            ),
            (
                "Window",
                window_rows(0, 0, None)
                    .iter()
                    .map(|(l, _, _)| l.to_string())
                    .collect(),
            ),
            (
                "LocalAi",
                local_ai_rows(false, "", "", 0, 0, false, false)
                    .iter()
                    .map(|(l, _, _)| l.to_string())
                    .collect(),
            ),
            (
                "Update",
                update_rows("Daily")
                    .iter()
                    .map(|(l, _, _)| l.to_string())
                    .collect(),
            ),
            (
                "Advanced",
                advanced_rows(false, 30, false, Osc52Mode::Default)
                    .iter()
                    .map(|(l, _, _)| l.to_string())
                    .collect(),
            ),
            (
                "Appearance",
                appearance_adjustment_rows("", "", 0.0, 0.0, 0.0, false)
                    .iter()
                    .map(|(l, _, _)| l.to_string())
                    .collect(),
            ),
        ];
        for (tab, labels) in checks {
            let unique = labels.iter().collect::<std::collections::HashSet<_>>();
            assert_eq!(unique.len(), labels.len(), "{tab} has duplicate labels");
        }
    }

    /// Keybinding row labels carry the real content.
    #[test]
    fn keybinding_label_is_content() {
        assert_eq!(keybinding_row_label("Copy", "cmd+c"), "Copy: cmd+c");
    }
}
