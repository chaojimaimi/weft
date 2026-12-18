//! Native AppKit accessibility bridge for Metal-rendered UI.
//!
//! Weft has no `NSControl` hierarchy: Scene nodes are painted directly into a
//! Metal layer. This module mirrors the current Scene semantics as
//! `NSAccessibilityElement` children of winit's `NSView`. Press actions are
//! sent back through the winit event loop and reuse the normal mouse router.
//!
//! v1.20.22 (PLAN_v12022 §5) split: this file keeps ONLY the snapshot
//! orchestration (branch order + node pushing). The specialized layers live
//! in child modules —
//! - `value`   (P0-2): full-session terminal value assembly + rebuild key;
//! - `focus`   (P0-1): AX focus truth core + node resolution;
//! - `bridge`  : the NSAccessibilityElement class + tree sync;
//! - `key`     : rebuild fingerprint + 50ms throttle kernels;
//! - `announcement` (P1-7): the AX announcement queue + real post.

mod announcement;
mod bridge;
// v1.14.2 (A4/PLAN §2): the rebuild fingerprint + throttle kernels — kept in
// a sibling file so this module stays clear of the module-size gate.
mod focus;
mod key;
// v1.20.23 governance batch 5 (A-class): the 459-line snapshot assembly
// (branch walk) moved to `snapshot.rs` whole-function verbatim.
mod snapshot;
// v1.20.23 governance batch 5 (A-class): the terminal TextArea + sticky
// header value assembly moved here from `value.rs` whole-function verbatim.
mod terminal_surface;
mod value;

pub(crate) use bridge::{install_event_proxy, AccessibilityBridge};

#[cfg(test)]
use bridge::view_space_frame;

#[cfg(test)]
use crate::accessibility_model::structure_changed;
// v1.20.23 batch 5: `stable_id` / `role_is_pressable` live in `snapshot.rs`
// now (moved with the snapshot fn); the inline test module still reaches
// them through `super::`, hence this test-only re-import.
#[cfg(test)]
use crate::accessibility_model::{role_is_pressable, stable_id};
use crate::accessibility_model::{
    selected_state, tree_is_valid, AccessibilityAction, AccessibilityNode,
};
use crate::scene::{SemanticNode, SemanticRole};
use crate::App;

fn push_semantic(
    output: &mut Vec<AccessibilityNode>,
    id: &str,
    parent: Option<&str>,
    semantic: &SemanticNode,
    pressable: bool,
) {
    output.push(AccessibilityNode::from_semantic(
        id, parent, semantic, pressable,
    ));
}

/// WP2 A1 P4 threshold (PLAN_v1181_WP2 §4-A1): a snapshot+update segment at
/// or above this is logged. The 50ms AX rebuild throttle already caps
/// rebuilds at ≤20Hz, so the warn marks segments that saturate that cap —
/// the T4 evidence F2 (zoom-window AX defer) is judged on.
const AX_REBUILD_WARN: std::time::Duration = std::time::Duration::from_millis(50);

impl App {
    pub(super) fn update_accessibility_tree(&mut self) {
        // v1.20.22 (P1-7): drain the announcement queue FIRST — never held
        // hostage by the rebuild gates below (the real
        // NSAccessibilityAnnouncement post happens here, on the main thread).
        self.accessibility.drain_announcements();
        // WP2 F2 (PLAN_v1181_WP2 §5-F2): defer the whole rebuild while the
        // self-zoom window is open and younger than ZOOM_AX_DEFER_MAX — the
        // animation changes cols every step and each AX rebuild pays a full
        // layout pass (T4 evidence: a 690ms segment when a giant block
        // materializes). The guard sits BEFORE the key collect: nothing is
        // read, nothing is recorded. Skipped changes ride the existing
        // "throttled change stays pending" semantics (the AccessibilityKey
        // is recorded only on actual builds), so the window closing on any
        // later frame rebuilds the tree automatically. The 2s cap is the
        // lifecycle guard for an anomalously long-open window (appendix
        // C.4's restored-session suspicion): past it the rebuild force-
        // releases so the AX tree can never freeze.
        if crate::paint::zoom_render::ax_rebuild_deferred(
            crate::paint::zoom_render::self_zoom_window(),
            crate::paint::zoom_render::self_zoom_window_open_for(),
        ) {
            return;
        }
        // v1.14.2 (A4/PLAN §2): gate before the expensive snapshot + ObjC
        // bridge sync — the 50ms rebuild throttle caps drag/output-storm
        // rebuilds at ≤20Hz (the cap also bounds anything the fingerprint
        // cannot see). The per-frame AccessibilityKey fingerprint is
        // collected and recorded on each build; its equality kernels +
        // truth tables live in `accessibility/key.rs` (batch B flips it
        // into the decision once collection turns cheap). The key is
        // recorded ONLY on an actual build, so a throttled change stays
        // pending (由后续帧补建).
        let key = key::AccessibilityKey::collect(self);
        let now = std::time::Instant::now();
        let last_built = self
            .accessibility
            .ax_key
            .as_ref()
            .zip(self.accessibility.ax_built_at);
        if key::should_skip(last_built, &key, now) {
            return;
        }
        // WP2 A1 P4 (`ax rebuild slow`): time the snapshot + bridge-update
        // segment (PLAN_v1181_WP2 §4-A1, T4 evidence for F2). The
        // early-return branches below (invalid tree / missing renderer or
        // window) leave the probe silent by construction — the timer only
        // covers a path that actually executed snapshot AND update.
        // Steady-state cost: one Instant read + one compare (RECONCILE_PROBE
        // shape, block_component.rs).
        let ax_started = std::time::Instant::now();
        let nodes = self.accessibility_snapshot();
        // v1.20.22 (P0-1, PLAN_v12022 §1.3): stamp the AX focus channel —
        // resolve the current FocusId against the node slice and mark
        // exactly one node (or none → no focus change).
        let focus = self.ax_focus_id();
        let nodes = focus::stamp_focus(nodes, focus);
        if !tree_is_valid(&nodes) {
            tracing::error!(node_count = nodes.len(), "invalid accessibility tree");
            return;
        }
        let Some(renderer) = self.renderer.as_ref() else {
            return;
        };
        let Some(window) = self.window.as_ref() else {
            return;
        };
        let node_count = nodes.len();
        self.accessibility
            .update(window, nodes, renderer.scale(), renderer.viewport().1);
        if ax_started.elapsed() >= AX_REBUILD_WARN {
            tracing::warn!(
                elapsed_ms = ax_started.elapsed().as_millis() as u64,
                nodes = node_count,
                "ax rebuild slow"
            );
        }
        self.accessibility.ax_key = Some(key);
        self.accessibility.ax_built_at = Some(now);
    }

    /// v1.20.22 (P1-6): the note editor's AX scene — a TextField carrying
    /// the live buffer plus typed Save/Cancel buttons (the Enter/Esc twins;
    /// the card itself has no painted buttons, so the AX-only buttons are
    /// synthesized over the card's lower half — documented deviation).
    fn note_editor_scene(&self) -> Option<Vec<AccessibilityNode>> {
        let renderer = self.renderer.as_ref()?;
        let (vp_w, _) = renderer.viewport();
        let cw = renderer.cell_width() as f32;
        let ch = renderer.cell_height() as f32;
        let ctx = renderer.layout_ctx?;
        let card = crate::paint::text::note_card_rect(vp_w, ctx.top(), cw, ch);
        let command = self
            .note_editor
            .target_block_id
            .and_then(|bid| {
                self.sessions
                    .active()
                    .and_then(|tab| {
                        tab.with_terminal(|terminal| {
                            terminal
                                .block_tracker()
                                .session_blocks()
                                .iter()
                                .find(|block| block.id == bid)
                                .map(|block| block.command.clone())
                        })
                    })
                    .flatten()
            })
            .unwrap_or_else(|| "command".into());

        let card_h = card[3] - card[1];
        let field_rect: [f32; 4] = [card[0], card[1], card[2], card[1] + card_h * 0.5];
        let button_row_y0 = card[1] + card_h * 0.5;
        let half_w = (card[2] - card[0]) / 2.0;
        let save_rect: [f32; 4] = [card[0], button_row_y0, card[0] + half_w, card[3]];
        let cancel_rect: [f32; 4] = [card[0] + half_w, button_row_y0, card[2], card[3]];

        let field = SemanticNode {
            role: SemanticRole::TextField,
            label: format!("Note for {command}"),
            bounds: field_rect,
            focus: Some(crate::scene::FocusId::Note),
            state: self.note_editor.buffer.clone(),
        };
        let save = SemanticNode {
            role: SemanticRole::Button,
            label: "Save note".into(),
            bounds: save_rect,
            focus: None,
            state: String::new(),
        };
        let cancel = SemanticNode {
            role: SemanticRole::Button,
            label: "Cancel note".into(),
            bounds: cancel_rect,
            focus: None,
            state: String::new(),
        };
        let mut nodes = Vec::new();
        push_semantic(
            &mut nodes,
            "note/dialog",
            None,
            {
                &SemanticNode {
                    role: SemanticRole::Dialog,
                    label: "Note".into(),
                    bounds: card,
                    focus: None,
                    state: String::new(),
                }
            },
            false,
        );
        push_semantic(&mut nodes, "note/field", Some("note/dialog"), &field, false);
        let mut save_node =
            AccessibilityNode::from_semantic("note/save", Some("note/dialog"), &save, true);
        save_node.action = Some(AccessibilityAction::NoteSave);
        nodes.push(save_node);
        let mut cancel_node =
            AccessibilityNode::from_semantic("note/cancel", Some("note/dialog"), &cancel, true);
        cancel_node.action = Some(AccessibilityAction::NoteCancel);
        nodes.push(cancel_node);
        Some(nodes)
    }

    fn accessibility_settings_scene(
        &self,
    ) -> Option<crate::scene::Scene<crate::settings_component::SettingsTarget>> {
        let renderer = self.renderer.as_ref()?;
        let cw = renderer.cell_width() as f32;
        let ch = renderer.cell_height() as f32;
        let (vp_w, vp_h) = renderer.viewport();
        let footer_pair_widths = crate::settings_component::settings_footer_widths(cw);
        let layout = crate::layout::layout_settings(
            vp_w,
            vp_h,
            cw,
            ch,
            crate::overlay::SettingsTab::ALL.len(),
            self.settings.error.is_some(),
            &footer_pair_widths,
            self.settings_is_narrow(),
            self.settings.drill_down,
        )?;
        let total_rows = self.settings_tab_row_count();
        let row_window = crate::settings_component::settings_scene_row_window(
            self.settings.tab,
            total_rows,
            self.settings_theme_views().len(),
            layout.max_rows,
            self.settings.scroll_offset,
        );
        let theme_count = row_window.0;
        // v1.20.22 (P1-3): Keybindings rows take the views' real labels
        // (the one dynamic family in the shared table).
        let keybinding_labels: Vec<String> =
            if self.settings.tab == crate::overlay::SettingsTab::Keybindings {
                self.settings_keybinding_views()
                    .iter()
                    .map(|view| {
                        crate::settings_labels::keybinding_row_label(&view.action, &view.binding)
                    })
                    .collect()
            } else {
                Vec::new()
            };
        let mut scene = crate::settings_component::build_settings_scene_with_labels(
            &layout,
            crate::overlay::SettingsTab::ALL.as_slice(),
            self.settings.tab,
            row_window,
            ch,
            // v1.5.1: profile_count = number of profiles + 1 (for "Base").
            self.profile_names_sorted().len() + 1,
            &keybinding_labels,
        );
        if theme_count > 0 {
            let themes = self.settings_theme_views();
            for (node, theme) in scene
                .semantics
                .iter_mut()
                .filter(|node| {
                    node.role == SemanticRole::ListItem && node.label.starts_with("Theme ")
                })
                .zip(themes.iter())
            {
                node.label = theme.label.clone();
                node.state = selected_state(theme.name == self.settings.draft.theme.name);
            }
        }
        Some(scene)
    }
}

#[cfg(test)]
#[path = "accessibility_tests.rs"]
mod tests;
