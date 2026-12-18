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
mod value;

pub(crate) use bridge::{install_event_proxy, AccessibilityBridge};

#[cfg(test)]
use bridge::view_space_frame;

#[cfg(test)]
use crate::accessibility_model::structure_changed;
use crate::accessibility_model::{
    append_keyed_semantics, role_is_pressable, selected_state, stable_id, tree_is_valid,
    AccessibilityAction, AccessibilityNode,
};
use crate::scene::{SemanticNode, SemanticRole};
use crate::{App, CONTEXT_MENU_ITEMS};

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

    fn accessibility_snapshot(&mut self) -> Vec<AccessibilityNode> {
        let mut semantics = Vec::new();
        // v1.20.22 (P1-6, PLAN_v12022 §3.4): the note editor owns keyboard
        // input BEFORE every overlay (the handle_key_event capture order) —
        // its AX branch precedes the modal branches for the same reason.
        if self.note_editor.interactive() {
            if let Some(scene) = self.note_editor_scene() {
                semantics.extend(scene);
            }
            return semantics;
        }
        if self.settings.open {
            if let Some(scene) = self.accessibility_settings_scene() {
                append_keyed_semantics(
                    &mut semantics,
                    "settings/dialog",
                    &scene.semantics,
                    true,
                    true,
                    |_index, node| format!("settings/item/{:016x}", stable_id(&node.label)),
                );
                // v1.20.22 (P1-3): the row's current value rides `state`
                // (→ valueDescription via the bridge's non-text rule); the
                // stamp reads the SAME settings_labels table the paint
                // layer consumes.
                self.stamp_settings_row_values(&mut semantics);
            }
            return semantics;
        }
        if self.palette.open {
            if let Some(mut scene) = self.palette_scene() {
                if let Some(query) = scene.semantics.get_mut(1) {
                    if query.role == SemanticRole::TextField {
                        query.state = self.palette.accessibility_query().to_owned();
                    }
                }
                let selected_bounds = scene.hits.iter().find_map(|hit| {
                    (hit.target
                        == crate::palette_component::PaletteTarget::Item(self.palette.selection))
                    .then(|| hit.bounds())
                });
                if let Some(node) = selected_bounds.and_then(|bounds| {
                    scene
                        .semantics
                        .iter_mut()
                        .find(|node| node.bounds == bounds)
                }) {
                    node.state = "selected".into();
                }
                if let Some(dialog) = scene.semantics.first() {
                    push_semantic(&mut semantics, "palette/dialog", None, dialog, false);
                }
                if let Some(query) = scene.semantics.get(1) {
                    push_semantic(
                        &mut semantics,
                        "palette/query",
                        Some("palette/dialog"),
                        query,
                        false,
                    );
                }
                if scene.semantics.len() > 2 {
                    let list = SemanticNode {
                        role: SemanticRole::List,
                        label: "Palette results".into(),
                        bounds: scene.semantics[0].bounds,
                        focus: None,
                        state: String::new(),
                    };
                    push_semantic(
                        &mut semantics,
                        "palette/list",
                        Some("palette/dialog"),
                        &list,
                        false,
                    );
                    for (index, item) in scene.semantics.iter().skip(2).enumerate() {
                        let target = scene
                            .hits
                            .iter()
                            .find_map(|hit| (hit.bounds() == item.bounds).then_some(hit.target));
                        let identity = match (&self.palette.submode, target) {
                            (
                                crate::palette_state::PaletteSubMode::SelectTheme { .. },
                                Some(crate::palette_component::PaletteTarget::Item(_)),
                            ) => Some(format!("theme/{:016x}", stable_id(&item.label))),
                            (
                                crate::palette_state::PaletteSubMode::Search,
                                Some(crate::palette_component::PaletteTarget::Item(target)),
                            ) => self
                                .palette
                                .results
                                .get(target)
                                .map(crate::palette_state::PaletteEntry::accessibility_key),
                            _ => None,
                        };
                        let (identity, pressable) = identity.map_or_else(
                            || {
                                (
                                    format!("readonly/{index}/{:016x}", stable_id(&item.label)),
                                    false,
                                )
                            },
                            |identity| (identity, true),
                        );
                        push_semantic(
                            &mut semantics,
                            &format!("palette/item/{identity}"),
                            Some("palette/list"),
                            item,
                            pressable,
                        );
                        if pressable {
                            if let Some(node) = semantics.last_mut() {
                                node.action = match &self.palette.submode {
                                    crate::palette_state::PaletteSubMode::Search => {
                                        Some(AccessibilityAction::PaletteEntry(identity))
                                    }
                                    crate::palette_state::PaletteSubMode::SelectTheme {
                                        ..
                                    } => {
                                        Some(AccessibilityAction::PaletteTheme(item.label.clone()))
                                    }
                                    _ => node.action.clone(),
                                };
                            }
                        }
                    }
                }
            }
            return semantics;
        }
        if let Some(menu) = self.interaction.context_menu.as_ref() {
            // Local renderer borrow — the modal branches must not hold it
            // across the terminal-surface call below (v1.20.22 borrow split;
            // value::append_terminal_surface_nodes takes &mut self).
            let Some(renderer) = self.renderer.as_ref() else {
                return semantics;
            };
            let Some(ctx) = renderer.layout_ctx else {
                return semantics;
            };
            let layout =
                crate::layout::layout_context_menu(&ctx, menu.x, menu.y, renderer.scale() as f32);
            let mut scene =
                crate::context_menu_component::build_context_menu_scene(layout, CONTEXT_MENU_ITEMS);
            if let Some(item) = scene.semantics.get_mut(menu.selection + 1) {
                item.state = "selected".into();
            }
            append_keyed_semantics(
                &mut semantics,
                "context-menu/menu",
                &scene.semantics,
                true,
                true,
                |index, _node| format!("context-menu/action/{}", index - 1),
            );
            for (index, node) in semantics.iter_mut().skip(1).enumerate() {
                node.action = Some(AccessibilityAction::ContextMenuItem {
                    session_id: menu.session_id,
                    index,
                });
            }
            return semantics;
        }

        // v1.20.22 (P0-2): the terminal TextArea + sticky header moved to
        // `value::append_terminal_surface_nodes` — the value is assembled
        // from the full session source (tracker + prompt + live), not the
        // viewport-clipped layout channel. Its internal borrows end before
        // the renderer is re-borrowed below.
        self.append_terminal_surface_nodes(&mut semantics);
        let Some(renderer) = self.renderer.as_ref() else {
            return semantics;
        };
        let Some(ctx) = renderer.layout_ctx else {
            return semantics;
        };

        let tab_state = self.tab_bar_state();
        let strip = crate::layout::layout_tab_strip(crate::layout::TabStripInput {
            viewport_width: self.tab_bar_layout_right(),
            bar_height: renderer.tab_bar_height(),
            cell_width: renderer.cell_width() as f32,
            padding_x: renderer.padding_x(),
            chrome_left: ctx.chrome_left,
            traffic_lights_width: renderer.traffic_lights_width(),
            tab_count: self.sessions.len(),
            requested_scroll_offset: self.tab_bar.scroll_offset,
        });
        let mut tab_scene = crate::tab_bar_component::build_tab_bar_scene(
            strip,
            self.sessions.len(),
            renderer.cell_width() as f32,
            renderer.cell_height() as f32,
        );
        let mut tab_index = 0;
        for node in &mut tab_scene.semantics {
            if node.role == SemanticRole::Tab {
                node.label = tab_state
                    .labels
                    .get(tab_index)
                    .cloned()
                    .unwrap_or_else(|| format!("Tab {}", tab_index + 1));
                if tab_index == tab_state.active_tab {
                    node.state = "selected".into();
                }
                tab_index += 1;
            }
        }
        let tab_container = SemanticNode {
            role: SemanticRole::TabList,
            label: "Tabs".into(),
            bounds: [0.0, 0.0, renderer.viewport().0, renderer.tab_bar_height()],
            focus: None,
            state: String::new(),
        };
        push_semantic(
            &mut semantics,
            "tabs/container",
            None,
            &tab_container,
            false,
        );
        let mut session_index = 0;
        for node in &tab_scene.semantics {
            let id = if node.role == SemanticRole::Tab {
                let session_id = self
                    .sessions
                    .tab(session_index)
                    .map_or(session_index as u64, |tab| tab.session_id);
                session_index += 1;
                format!("tabs/session/{session_id}")
            } else {
                format!("tabs/action/{:016x}", stable_id(&node.label))
            };
            push_semantic(
                &mut semantics,
                &id,
                Some("tabs/container"),
                node,
                role_is_pressable(&node.role),
            );
            if let Some(accessibility_node) = semantics.last_mut() {
                accessibility_node.action = if node.role == SemanticRole::Tab {
                    self.sessions
                        .tab(session_index.saturating_sub(1))
                        .map(|tab| AccessibilityAction::SwitchSession(tab.session_id))
                } else if node.label == "New tab" {
                    Some(AccessibilityAction::NewTab)
                } else {
                    accessibility_node.action.clone()
                };
            }
        }

        if self.panel.open {
            let ch = renderer.cell_height() as f32;
            let layout = crate::layout::layout_panel(
                ctx.chrome_top,
                renderer.cell_width() as f32,
                ch,
                renderer.sidebar_width(),
                renderer.viewport().1,
            );
            // v1.13.18 P4: the scene's row set reads the ONE row budget from
            // the PanelLayout geometry (same number as paint / scroll clamp /
            // hit-test — no second approximation). The footer criterion must
            // be known first because the band bounds the rows.
            let has_blocks = self.panel_footer_visible();
            let rows_bottom =
                crate::layout::panel_rows_bottom(&layout, renderer.viewport().1, has_blocks, ch);
            let max_rows = crate::layout::panel_visible_row_budget(
                layout.list_top,
                layout.row_height,
                ch,
                rows_bottom,
            );
            // T10 P1: panel_display lends &Block from the terminal, so the
            // rows are down-owned to (id, command) inside the guard scope.
            let display = self
                .sessions
                .active()
                .and_then(|tab| {
                    tab.with_terminal(|terminal| {
                        crate::paint::ui_helpers::panel_display(
                            terminal.block_tracker().blocks(),
                            &self.panel.query,
                            self.panel.scroll_offset,
                            max_rows,
                        )
                        .into_iter()
                        .map(|block| (block.id, block.command.clone()))
                        .collect::<Vec<_>>()
                    })
                })
                .unwrap_or_default();
            // v1.11.2 X4: footer button only when the tab actually has blocks
            // (has_blocks = panel_footer_visible above).
            let mut scene = crate::panel_component::build_panel_scene(
                layout.panel_rect,
                layout.search_field_rect,
                layout.list_top,
                layout.row_height,
                display.len(),
                has_blocks.then_some(layout.footer_rect),
            );
            if let Some(search) = scene.semantics.first_mut() {
                search.state = self.panel.query.clone();
            }
            for (node, block) in scene.semantics.iter_mut().skip(1).zip(&display) {
                node.label = crate::paint::ui_helpers::strip_prompt_prefix(&block.1);
            }
            // v1.13.18 P3: the selection is list-space; the scene rows are
            // viewport-space (semantics[0] = search, [1..] = visible rows).
            // `checked_sub` skips the marker when the selection is scrolled
            // out ABOVE the window (a bare subtraction would panic on
            // usize underflow); `get_mut`'s None covers below-the-window /
            // past-the-row-count.
            if let Some(selected) = self
                .panel
                .selection
                .checked_sub(self.panel.scroll_offset)
                .and_then(|row| scene.semantics.get_mut(row + 1))
            {
                selected.state = "selected".into();
            }
            if let Some(search) = scene.semantics.first() {
                push_semantic(&mut semantics, "panel/search", None, search, false);
            }
            if scene.semantics.len() > 1 {
                let list = SemanticNode {
                    role: SemanticRole::List,
                    label: "Command history".into(),
                    bounds: layout.panel_rect,
                    focus: None,
                    state: String::new(),
                };
                push_semantic(&mut semantics, "panel/list", None, &list, false);
                for (item, block) in scene.semantics.iter().skip(1).zip(&display) {
                    push_semantic(
                        &mut semantics,
                        &format!("panel/item/{}", block.0 .0),
                        Some("panel/list"),
                        item,
                        true,
                    );
                }
            }
            // v1.11.2 X4: expose the footer button (last node when present).
            if scene
                .semantics
                .last()
                .is_some_and(|n| n.role == SemanticRole::Button)
            {
                if let Some(footer) = scene.semantics.last() {
                    push_semantic(&mut semantics, "panel/load-older", None, footer, false);
                }
            }
        }
        if self.find.open {
            let block_view = self.block_view_active();
            let total = if block_view {
                self.find.block_matches.len()
            } else {
                self.find.matches.len()
            };
            let mut scene =
                crate::find_component::build_find_scene(crate::layout::layout_find(&ctx, total));
            // v1.20.22 (P1-4, PLAN_v12022 §3.2): query text, toggle states
            // and the match count — previously canvas-only (AX-invisible).
            // H-1 (rust-reviewer): the count is the DIALOG's state (its
            // valueDescription channel); the query TextField keeps its
            // AXValue = the query text verbatim (the original draft
            // overwrote [0] twice, wiping the query from AX).
            let count_state = value::decorate_find_scene(
                &mut scene,
                &self.find.query.clone(),
                self.find.query.is_empty(),
                total,
                if block_view {
                    self.find.block_index
                } else {
                    self.find.index
                },
                self.find.case_sensitive,
                self.find.regex_mode,
            );
            let dialog = SemanticNode {
                role: SemanticRole::Dialog,
                label: "Find".into(),
                bounds: scene.semantics[0].bounds,
                focus: Some(crate::scene::FocusId::FindQuery),
                state: count_state,
            };
            push_semantic(&mut semantics, "find/dialog", None, &dialog, false);
            for (index, item) in scene.semantics.iter().enumerate() {
                push_semantic(
                    &mut semantics,
                    &format!("find/node/{index}"),
                    Some("find/dialog"),
                    item,
                    role_is_pressable(&item.role),
                );
            }
        }
        if let Some(mut scene) = self.completion_scene() {
            let selected_index = self
                .sessions
                .active()
                .and_then(|tab| {
                    tab.with_terminal(|terminal| {
                        terminal
                            .editor()
                            .completion_view()
                            .map(|(_, selected)| selected)
                    })
                })
                .flatten();
            if let Some(selected) = selected_index {
                let selected_bounds = scene.hits.iter().find_map(|hit| {
                    (hit.target == crate::completion_component::CompletionTarget::Item(selected))
                        .then(|| hit.bounds())
                });
                if let Some(node) = selected_bounds.and_then(|bounds| {
                    scene
                        .semantics
                        .iter_mut()
                        .find(|node| node.bounds == bounds)
                }) {
                    node.state = "selected".into();
                }
            }
            // Completion mouse acceptance is not implemented; expose readable
            // candidates without AXPress rather than falling through to PTY.
            append_keyed_semantics(
                &mut semantics,
                "completion/container",
                &scene.semantics,
                true,
                false,
                |_index, node| {
                    let target = scene
                        .hits
                        .iter()
                        .find_map(|hit| (hit.bounds() == node.bounds).then_some(hit.target));
                    let item = match target {
                        Some(crate::completion_component::CompletionTarget::Item(item)) => item,
                        _ => usize::MAX,
                    };
                    format!("completion/item/{item}/{:016x}", stable_id(&node.label))
                },
            );
        }
        // v1.20.22 (P1-7): the paste toast / config status hint as read-only
        // nodes — previously paint-only (audit P1 #7: AX-invisible).
        self.append_status_nodes(&mut semantics);
        semantics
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
