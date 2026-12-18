// LocalAi settings content arm — split out of paint/settings.rs to keep
// it within its architecture-gate ceiling (pages.rs v1.12.19 precedent:
// child-module privacy reaches the parent's private helpers).
//! v1.12.27b (P1-03): verbatim move of the `SettingsTab::LocalAi` arm
//! (settings.rs baseline :576-691) — zero behavior change. The arm-leading
//! comment (v1.8.3) moved with the body.

use crate::renderer::MetalRenderer;

impl MetalRenderer {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_local_ai_content(
        &self,
        verts: &mut Vec<f32>,
        s: crate::overlay::SettingsDrawParams<'_>,
        content_top: f32,
        content_x0: f32,
        content_x1: f32,
        value_x: f32,
        cw: f32,
        ch: f32,
        content_cols: usize,
        bg_uv: [f32; 4],
        selection_bg: [f32; 4],
        fg: [f32; 4],
        label_c: [f32; 4],
        accent: [f32; 4],
        warning_c: [f32; 4],
        // v1.13.1 (PLAN_v1.13.1 §二.2): footer bound for the wrapped
        // status/observability lines' vertical clamp.
        footer_y: f32,
    ) {
        // v1.8.3: LocalAi tab — 8 rows: Enabled / Model / URL /
        // Max Tokens / Timeout / Cmd Generation / Error Diagnosis /
        // Test Connection (action button). All rows except row 7 use
        // the standard `push_settings_row` helper; row 7 gets a "▶"
        // glyph like Advanced's action rows and a status line below.
        let enabled_str = if s.ai.enabled { "On" } else { "Off" };
        let model_str = if s.ai.model.is_empty() {
            "(none — Test Connection to discover)"
        } else {
            s.ai.model
        };
        let cmd_gen_str = if s.ai.enable_command_generation {
            "On"
        } else {
            "Off"
        };
        let err_diag_str = if s.ai.enable_error_diagnosis {
            "On"
        } else {
            "Off"
        };
        // Row 7 (Test Connection) — "▶ Test" when idle, "…" when
        // testing. The status line is drawn separately below.
        let test_str = if s.ai.testing {
            "\u{2026}"
        } else {
            "\u{25b6} Test"
        };

        // Rows 0-6 use the standard row helper. Row 7 is an
        // action button — rendered with the same helper but with
        // a "▶" glyph value (matching Advanced's Import/Export).
        // v1.20.22 (P1-3): rows from the shared settings_labels table; the
        // dynamic in-flight "…" Test value stays local (transient state,
        // not part of the draft the AX stamp reads).
        let row_specs = crate::settings_labels::local_ai_rows(
            enabled_str == "On",
            model_str,
            s.ai.base_url,
            s.ai.max_tokens,
            u64::from(s.ai.timeout_secs),
            cmd_gen_str == "On",
            err_diag_str == "On",
        );
        for (i, (label, value, _)) in row_specs.iter().enumerate() {
            // The action row's in-flight glyph overrides the table value.
            let value = if i == 7 { test_str } else { value.as_str() };
            let row_y = content_top + i as f32 * ch;
            let is_sel = i == s.selection;
            self.push_settings_row(
                verts,
                row_y,
                label,
                value,
                is_sel,
                // v1.13.17 S2: hover follows the scene's ContentRow space.
                crate::settings_component::settings_row_hovered(
                    s.hovered,
                    crate::settings_component::SettingsTarget::ContentRow(i),
                    is_sel,
                ),
                // v1.20.21: rows 0-6 adjustable (toggle/cycle/steps); row 7
                // is the Test Connection action — no steppers.
                crate::settings_validation::row_control_kind(
                    crate::overlay::SettingsTab::LocalAi,
                    i,
                    0,
                ),
                s.is_narrow,
                crate::settings_component::settings_row_hovered_sub(s.hovered, i),
                content_x0,
                content_x1,
                value_x,
                cw,
                ch,
                content_cols,
                bg_uv,
                selection_bg,
                fg,
                label_c,
                accent,
                None,
            );
        }

        // Status line below row 7 — shows the connection status
        // label (e.g. "Connected (3 models)", "Failed: …"). Uses
        // `warning_c` for failures and `accent` for success so the
        // user can tell at a glance whether the test succeeded.
        // Only drawn when there's something to show (non-idle).
        // v1.13.1 (G-5): word-wrapped (error strings can be long);
        // status_rows drives the observability line's y so a wrapped
        // status never overlaps it.
        let status_y = content_top + 8.0 * ch;
        let mut status_rows = 0usize;
        if s.ai.connection_status != "Not tested" {
            let status_color = if s.ai.connection_status.starts_with("Connected") {
                accent
            } else if s.ai.connection_status.starts_with("Testing") {
                label_c
            } else {
                warning_c
            };
            let status_cols = content_cols.saturating_sub(2);
            if status_cols > 0 {
                if let Some(budget) = crate::paint::text_wrap::line_budget(status_y, footer_y, ch) {
                    status_rows = self.push_text_wrapped(
                        verts,
                        content_x0 + cw * 2.0,
                        status_y,
                        s.ai.connection_status,
                        status_color,
                        status_cols,
                        Some(budget),
                    );
                }
            }
        }

        // v1.8.3: Observability row — aggregate request counts +
        // p95 latency. Drawn below the connection status line.
        // Only shown when at least one request has been made
        // (empty string on a fresh launch). Uses `label_c` so it
        // reads as secondary diagnostics, not a primary action.
        if !s.ai.observability.is_empty() {
            // v1.13.1 (G-5): follows the wrapped status line's actual row
            // count (falls back to the historical 1-row slot when the
            // status line is absent) and word-wraps within the footer bound.
            let obs_y = status_y + status_rows.max(1) as f32 * ch;
            let obs_cols = content_cols.saturating_sub(2);
            if obs_cols > 0 {
                if let Some(budget) = crate::paint::text_wrap::line_budget(obs_y, footer_y, ch) {
                    self.push_text_wrapped(
                        verts,
                        content_x0 + cw * 2.0,
                        obs_y,
                        s.ai.observability,
                        label_c,
                        obs_cols,
                        Some(budget),
                    );
                }
            }
        }
    }
}
