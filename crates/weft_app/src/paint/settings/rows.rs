//! Shared settings-row paint helpers, split out of paint/settings.rs
//! (v1.13.17 S2 line-budget split; pages.rs/keybindings.rs precedent).
//!
//! Provenance (so a future "verbatim" grep is not misled): the
//! `push_settings_row` BODY moved out of paint/settings.rs unchanged, but
//! the function gained the `is_hovered` parameter + hover branch (v1.13.17
//! S2); `settings_hover_bg` is NEW in this release, not a moved item.

use super::ERROR_COLOR;
use crate::paint::primitives::{color_to_normalized, push_filled_triangle, push_quad};
use crate::renderer::MetalRenderer;

impl MetalRenderer {
    /// v1.13.17 S2: hovered-row background — the shared command-surface
    /// hover token (4% lift toward white) resolved against the raw canvas
    /// color, so every settings row family tints identically.
    pub(super) fn settings_hover_bg(&self) -> [f32; 4] {
        let theme_bg =
            color_to_normalized(crate::ui_tokens::UiColors::from_theme(&self.theme).canvas);
        crate::paint::color_math::lighten_to_white(theme_bg, 0.04)
    }

    /// F5: Render a standard label/value row with selection highlight,
    /// right-edge stepper triangles on adjustable rows, and an optional
    /// inline field error.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn push_settings_row(
        &self,
        verts: &mut Vec<f32>,
        row_y: f32,
        label: &str,
        value: &str,
        is_sel: bool,
        // v1.13.17 S2: mouse-hovered row (pre-resolved via
        // `settings_row_hovered`; selection wins when both land on the row).
        is_hovered: bool,
        // v1.20.21: the row's control kind — Number/Enum/Bool rows carry the
        // right-edge ◀▶ stepper affordance (visible on hover, constant when
        // selected) and feed `content_row_subzones`; ReadOnly/Action/Pick
        // rows never draw triangles (the old selected-row value-side
        // triangles misled on ReadOnly rows).
        row_kind: crate::settings_validation::ControlKind,
        // v1.20.21: the panel mode — the ValueZone hit rect is edge-carved in
        // wide mode and edge-inclusive on the narrow board, so the paint side
        // needs the SAME flag the scene used at registration.
        is_narrow: bool,
        // v1.20.21: hovered SUB-zone (stepper/value) — stacked OVER the row
        // highlight, which stays lit under it (review P3).
        hovered_sub: Option<crate::settings_component::SettingsTarget>,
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
        error_msg: Option<&str>,
    ) {
        let value_x = crate::settings_component::settings_value_x(
            value_x,
            content_x0,
            cw,
            Self::text_col_width(label),
        );
        if is_sel {
            push_quad(
                verts,
                [content_x0, row_y, content_x1, row_y + ch],
                bg_uv,
                [0.0; 4],
                selection_bg,
            );
        } else if is_hovered {
            push_quad(
                verts,
                [content_x0, row_y, content_x1, row_y + ch],
                bg_uv,
                [0.0; 4],
                self.settings_hover_bg(),
            );
        }
        // v1.20.21 (rust-reviewer M-1): the paint side REUSES the hit-test
        // geometry product `content_row_subzones` — the hover overlay rects
        // and the triangle anchors are the registered hit rects themselves,
        // so paint and hit-testing cannot drift (the old inline re-derivation
        // drew the wide-mode ValueZone overlay 2 cells wider than its hit
        // rect while the comment claimed "the SAME rects").
        let subzones = crate::settings_component::content_row_subzones(
            [content_x0, row_y, content_x1, row_y + ch],
            row_kind,
            is_narrow,
            cw,
        );
        let sub_rect = match (hovered_sub, subzones) {
            (Some(crate::settings_component::SettingsTarget::ContentStepperDown(_)), Some(sub)) => {
                Some(sub.stepper_dn)
            }
            (Some(crate::settings_component::SettingsTarget::ContentStepperUp(_)), Some(sub)) => {
                Some(sub.stepper_up)
            }
            (Some(crate::settings_component::SettingsTarget::ContentValueZone(_)), Some(sub)) => {
                Some(sub.value_zone)
            }
            _ => None,
        };
        if let Some(rect) = sub_rect {
            push_quad(verts, rect, bg_uv, [0.0; 4], self.settings_hover_bg());
        }
        let label_color = if is_sel { fg } else { label_c };
        self.push_text(verts, content_x0, row_y, label, label_color, content_cols);
        let value_color = if is_sel { accent } else { fg };
        // v1.20.21: the value budget shrinks by the reserved stepper-zone
        // columns so long values truncate (push_text's column budget) before
        // touching the right-edge zone — zero overlap by construction.
        let value_budget = if row_kind.is_adjustable() {
            content_cols.saturating_sub(crate::settings_component::STEPPER_ZONE_COLS as usize)
        } else {
            content_cols
        };
        self.push_text(verts, value_x, row_y, value, value_color, value_budget);
        // v1.20.21: stepper triangles at the ROW RIGHT EDGE (moved from the
        // selected row's value sides), anchored on the subzones' stepper
        // rects — the drawn halves ARE the hit halves. Adjustable rows show
        // them while hovered; the selected adjustable row shows them
        // constantly.
        let steppers_visible = row_kind.is_adjustable() && (is_sel || is_hovered);
        if steppers_visible {
            // For adjustable kinds `content_row_subzones` is Some (only a
            // zero-width row yields None — nothing to anchor on there, and
            // the error-text tail below still runs).
            if let Some(sub) = subzones {
                let tri_h = ch * 0.14;
                let tri_w = ch * 0.10;
                let tri_cy = row_y + ch * 0.5;
                let dn_center = (sub.stepper_dn[0] + sub.stepper_dn[2]) * 0.5;
                let up_center = (sub.stepper_up[0] + sub.stepper_up[2]) * 0.5;
                let dn_apex = dn_center - tri_w * 0.5;
                let up_apex = up_center + tri_w * 0.5;
                push_filled_triangle(
                    verts,
                    dn_apex,
                    tri_cy,
                    dn_apex + tri_w,
                    tri_cy - tri_h,
                    dn_apex + tri_w,
                    tri_cy + tri_h,
                    accent,
                );
                push_filled_triangle(
                    verts,
                    dn_apex,
                    tri_cy,
                    dn_apex + tri_w,
                    tri_cy - tri_h,
                    dn_apex + tri_w,
                    tri_cy + tri_h,
                    accent,
                );
                push_filled_triangle(
                    verts,
                    up_apex,
                    tri_cy,
                    up_apex - tri_w,
                    tri_cy - tri_h,
                    up_apex - tri_w,
                    tri_cy + tri_h,
                    accent,
                );
            }
        }
        // Inline field error (red text after the value/triangles).
        if let Some(err) = error_msg {
            let val_text_w = cw * Self::text_col_width(value) as f32;
            let err_x = value_x + val_text_w + cw * 2.5;
            let err_cols =
                content_cols.saturating_sub(((err_x - content_x0) / cw).max(0.0) as usize);
            if err_cols > 3 {
                let msg = format!("\u{26a0} {}", err);
                self.push_text(verts, err_x, row_y, &msg, ERROR_COLOR, err_cols);
            }
        }
    }
}
