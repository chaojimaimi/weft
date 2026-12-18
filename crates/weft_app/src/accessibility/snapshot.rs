//! The AX snapshot assembly branch walk, moved verbatim from
//! `accessibility.rs` (v1.20.23 governance batch 5 A-class: whole-function
//! relocation, zero body rewrite). The 459-line function outgrew the
//! orchestrator file's budget; only the location, the imports and the
//! `pub(super)` visibility keyword moved — the body (including comments)
//! is byte-identical. The private helpers it calls (`push_semantic`,
//! `note_editor_scene`, `accessibility_settings_scene`) stay in
//! `accessibility.rs`, which this child module can still reach.

use super::push_semantic;
use super::value;
use crate::accessibility_model::{
    append_keyed_semantics, role_is_pressable, stable_id, AccessibilityAction, AccessibilityNode,
};
use crate::scene::{SemanticNode, SemanticRole};
use crate::{App, CONTEXT_MENU_ITEMS};

impl App {
    pub(super) fn accessibility_snapshot(&mut self) -> Vec<AccessibilityNode> {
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
}
