//! v1.20.22 (P0-1, PLAN_v12022 §1): AX-side focus resolution.
//!
//! Two pure layers:
//!
//! 1. [`resolve_focus_id`] — the AX focus truth core. Extends the keyboard
//!    truth (`paint::command_surface::compute_current_focus`, whose base arm
//!    is pinned to `Tab(active)` by the modal save/restore truth table —
//!    P2-2: DO NOT change it) with the two AX-only arms: `Note` (the note
//!    modal owns input before every overlay) and `Terminal` (editor mode's
//!    landing spot so VoiceOver follows typing). The passthrough state falls
//!    back to `Tab(active)` — the resolver maps that to the active tab's
//!    RadioButton node (the truth table's NotIntegrated row).
//! 2. [`resolve_focused_node`] — maps a [`FocusId`] onto the snapshot's
//!    node slice. Group-marker ids (FindQuery / Settings / ContextMenu /
//!    Completion) target the group's container: the container itself does
//!    NOT count — the rule takes its first CHILD node (the scene pushes the
//!    Dialog container first, so a literal "first node" would pin focus on
//!    an AXGroup). Palette takes `palette/query` directly (P2-1: the query
//!    field IS the focus target, not the dialog's first child); tab-bar ids
//!    resolve to the active tab's RadioButton via the AX-side parallel rule.

use crate::accessibility_model::AccessibilityNode;
use crate::scene::FocusId;
use crate::scene::SemanticRole;

/// The AX focus truth core (PLAN_v12022 §1.1). Priority mirrors the input
/// owner: Note > Palette > Settings > Find > ContextMenu > PanelSearch >
/// Completion > base. The base arm is the AX-side parallel resolution:
/// `editor_active` (the caller passes the REAL predicate —
/// `terminal.effective_input_mode() == InputMode::Editor`, hit_testing.rs:346
/// precedent; do NOT hard-code `true`) → [`FocusId::Terminal`], otherwise
/// (passthrough, e.g. `ShellPhase::NotIntegrated`) → `Tab(active_tab)`,
/// which resolves to the active tab's RadioButton (see the truth table's
/// NotIntegrated row in `resolve_focused_node_focus_id` tests).
/// The 9-argument shape is deliberate: it mirrors
/// `command_surface::compute_current_focus`'s truth-table signature (its
/// `#[allow]` precedent) so both cores' test tables read identically.
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_focus_id(
    note_interactive: bool,
    palette_open: bool,
    settings_open: bool,
    find_open: bool,
    context_menu_open: bool,
    panel_search_focused: bool,
    editor_active: bool,
    completion_active: bool,
    active_tab: usize,
) -> FocusId {
    if note_interactive {
        FocusId::Note
    } else if palette_open {
        FocusId::PaletteQuery
    } else if settings_open {
        FocusId::Settings
    } else if find_open {
        FocusId::FindQuery
    } else if context_menu_open {
        FocusId::ContextMenu
    } else if panel_search_focused {
        FocusId::SidebarSearch
    } else if completion_active {
        FocusId::Completion
    } else if editor_active {
        FocusId::Terminal
    } else {
        FocusId::Tab(active_tab)
    }
}

/// Map a [`FocusId`] onto the snapshot node slice. Returns the focused
/// node's index, or `None` when nothing matches (→ the bridge performs NO
/// focus change; "exactly one true or all false" invariant upstream).
///
/// Rules (PLAN_v12022 §1.2):
/// - `Terminal` → the `terminal` TextArea node.
/// - `Note` → the note TextField (id prefix `note/`).
/// - `Tab(i)` → the Tab-role node carrying the `selected` state — the
///   active tab's RadioButton (AX-side parallel rule; snapshot guarantees
///   exactly one such node). A stale index (never produced today) simply
///   misses.
/// - Group markers → container's first child (`find/dialog`,
///   `settings/dialog`, `context-menu/menu`, `completion/container`), or
///   the named field for palette (`palette/query`) and the sidebar search
///   (`panel/search`).
pub(crate) fn resolve_focused_node(nodes: &[AccessibilityNode], focus: FocusId) -> Option<usize> {
    let index = match focus {
        FocusId::Terminal => nodes.iter().position(|node| node.id == "terminal")?,
        FocusId::Note => nodes.iter().position(|node| {
            node.id.starts_with("note/") && node.role == SemanticRole::TextField
        })?,
        FocusId::Tab(_) => nodes
            .iter()
            .position(|node| node.role == SemanticRole::Tab && node.state == "selected")?,
        FocusId::PaletteQuery => nodes.iter().position(|node| node.id == "palette/query")?,
        FocusId::SidebarSearch => nodes.iter().position(|node| node.id == "panel/search")?,
        FocusId::FindQuery => first_child(nodes, "find/dialog")?,
        FocusId::Settings => first_child(nodes, "settings/dialog")?,
        FocusId::ContextMenu => first_child(nodes, "context-menu/menu")?,
        FocusId::Completion => first_child(nodes, "completion/container")?,
    };
    Some(index)
}

/// The container-itself-does-not-count rule: find `container_id`, then the
/// first node whose parent is that container.
fn first_child(nodes: &[AccessibilityNode], container_id: &str) -> Option<usize> {
    nodes
        .iter()
        .position(|node| node.parent.as_deref() == Some(container_id))
}

/// Snapshot assembly stamp (PLAN_v12022 §1.3): resolve and mark exactly one
/// node focused — or none. Pure so the "exactly one true or all false"
/// invariant is truth-table testable without an App.
pub(crate) fn stamp_focus(
    mut nodes: Vec<AccessibilityNode>,
    focus: FocusId,
) -> Vec<AccessibilityNode> {
    if let Some(index) = resolve_focused_node(&nodes, focus) {
        if let Some(node) = nodes.get_mut(index) {
            node.focused = true;
        }
    }
    nodes
}

impl crate::App {
    /// The App adapter (PLAN_v12022 §1.1 纯核+薄壳): thread the REAL
    /// predicates into [`resolve_focus_id`]. The editor-active predicate is
    /// the terminal's `effective_input_mode() == InputMode::Editor`
    /// (hit_testing.rs:346 precedent — the keyboard wrapper's hard-coded
    /// `true` at focus.rs:246 is intentionally NOT copied; P2-2 keeps that
    /// wrapper untouched). A missing session falls back to passthrough
    /// semantics (tab RadioButton landing).
    pub(crate) fn ax_focus_id(&self) -> FocusId {
        let active_tab = self.sessions.active_idx();
        let editor_active = self
            .sessions
            .active()
            .and_then(|tab| {
                tab.with_terminal(|terminal| {
                    terminal.effective_input_mode() == weft_core::input::InputMode::Editor
                })
            })
            .unwrap_or(false); // 无活动 tab/终端锁时按非编辑器兜底
        resolve_focus_id(
            self.note_editor.interactive(),
            self.palette.interactive(),
            self.settings.interactive(),
            self.find.interactive(),
            self.interaction.context_menu.is_some(),
            self.panel.open && self.panel.search_focused,
            editor_active,
            self.sessions
                .active()
                .and_then(|tab| tab.with_terminal(|t| t.editor().is_completing()))
                .unwrap_or(false), // 无活动 tab 时按“补全未打开”兜底
            active_tab,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accessibility_model::AccessibilityNode;
    use crate::scene::{FocusId, SemanticNode, SemanticRole};

    fn node(id: &str, parent: Option<&str>, role: SemanticRole, state: &str) -> AccessibilityNode {
        AccessibilityNode::from_semantic(
            id,
            parent,
            &SemanticNode {
                role,
                label: id.into(),
                bounds: [0.0, 0.0, 10.0, 10.0],
                focus: None,
                state: state.into(),
            },
            false,
        )
    }

    /// A representative base-state slice: tab bar + terminal + a find bar.
    fn base_nodes() -> Vec<AccessibilityNode> {
        vec![
            node("tabs/container", None, SemanticRole::TabList, ""),
            node(
                "tabs/session/1",
                Some("tabs/container"),
                SemanticRole::Tab,
                "selected",
            ),
            node(
                "tabs/session/2",
                Some("tabs/container"),
                SemanticRole::Tab,
                "",
            ),
            node("terminal", None, SemanticRole::TextArea, "body"),
        ]
    }

    // ── resolve_focus_id truth table ─────────────────────────────────

    /// NotIntegrated (passthrough) row: nothing modal, editor inactive →
    /// Tab(active) — the resolver later lands it on the tab RadioButton.
    #[test]
    fn focus_id_passthrough_falls_back_to_tab() {
        assert_eq!(
            resolve_focus_id(false, false, false, false, false, false, false, false, 2),
            FocusId::Tab(2)
        );
    }

    /// Editor-active base row → Terminal (the VO-follows-typing fix).
    #[test]
    fn focus_id_editor_active_is_terminal() {
        assert_eq!(
            resolve_focus_id(false, false, false, false, false, false, true, false, 0),
            FocusId::Terminal
        );
    }

    /// Note owns input before every overlay (keyboard capture order).
    #[test]
    fn focus_id_note_wins_over_palette() {
        assert_eq!(
            resolve_focus_id(true, true, true, true, true, true, true, true, 0),
            FocusId::Note
        );
    }

    /// Modal priority mirrors the input owner (palette first among modals).
    #[test]
    fn focus_id_modal_priority() {
        assert_eq!(
            resolve_focus_id(false, true, true, true, false, false, true, false, 0),
            FocusId::PaletteQuery
        );
        assert_eq!(
            resolve_focus_id(false, false, true, true, false, false, true, false, 0),
            FocusId::Settings
        );
        assert_eq!(
            resolve_focus_id(false, false, false, true, false, false, true, false, 0),
            FocusId::FindQuery
        );
        assert_eq!(
            resolve_focus_id(false, false, false, false, true, false, true, false, 0),
            FocusId::ContextMenu
        );
        assert_eq!(
            resolve_focus_id(false, false, false, false, false, true, true, false, 0),
            FocusId::SidebarSearch
        );
        assert_eq!(
            resolve_focus_id(false, false, false, false, false, false, true, true, 0),
            FocusId::Completion
        );
    }

    // ── resolve_focused_node truth table ─────────────────────────────

    /// Terminal → the terminal TextArea node index.
    #[test]
    fn resolves_terminal_to_text_area_node() {
        let nodes = base_nodes();
        assert_eq!(resolve_focused_node(&nodes, FocusId::Terminal), Some(3));
    }

    /// P2-2 row: Tab(i) in editor-INACTIVE (passthrough) mode lands on the
    /// ACTIVE tab's RadioButton (the `selected`-state node), never the
    /// container.
    #[test]
    fn resolves_tab_to_active_radio_button() {
        let nodes = base_nodes();
        assert_eq!(resolve_focused_node(&nodes, FocusId::Tab(0)), Some(1));
    }

    /// Group-marker rule (P2-1): the container itself does not count — the
    /// FIRST CHILD wins. find/dialog's first child is the query TextField
    /// (index after the container), NOT the AXGroup container at index 0.
    #[test]
    fn group_marker_takes_containers_first_child() {
        let mut nodes = base_nodes();
        nodes.push(node("find/dialog", None, SemanticRole::Dialog, ""));
        nodes.push(node(
            "find/node/0",
            Some("find/dialog"),
            SemanticRole::TextField,
            "",
        ));
        nodes.push(node(
            "find/node/1",
            Some("find/dialog"),
            SemanticRole::Button,
            "",
        ));
        assert_eq!(
            resolve_focused_node(&nodes, FocusId::FindQuery),
            Some(5),
            "the first CHILD of find/dialog (index 5), not the container (4)"
        );
    }

    /// Settings: the scene pushes the Dialog container first, so the rule
    /// must skip it (a literal "first node" would pin focus on the Group).
    #[test]
    fn settings_resolves_past_dialog_container() {
        let mut nodes = base_nodes();
        nodes.push(node("settings/dialog", None, SemanticRole::Dialog, ""));
        nodes.push(node(
            "settings/item/a",
            Some("settings/dialog"),
            SemanticRole::Tab,
            "",
        ));
        assert_eq!(
            resolve_focused_node(&nodes, FocusId::Settings),
            Some(5),
            "the first sidebar item, not the dialog container"
        );
    }

    /// Palette takes palette/query directly (P2-1 精化).
    #[test]
    fn palette_resolves_to_query_field() {
        let mut nodes = base_nodes();
        nodes.push(node("palette/dialog", None, SemanticRole::Dialog, ""));
        nodes.push(node(
            "palette/query",
            Some("palette/dialog"),
            SemanticRole::TextField,
            "q",
        ));
        assert_eq!(resolve_focused_node(&nodes, FocusId::PaletteQuery), Some(5));
    }

    /// Sidebar search resolves to the panel search field.
    #[test]
    fn sidebar_search_resolves_to_panel_field() {
        let mut nodes = base_nodes();
        nodes.push(node("panel/search", None, SemanticRole::TextField, "q"));
        assert_eq!(
            resolve_focused_node(&nodes, FocusId::SidebarSearch),
            Some(4)
        );
    }

    /// Note resolves to the note TextField only (a non-TextField `note/*`
    /// node must not match).
    #[test]
    fn note_resolves_to_text_field() {
        let mut nodes = base_nodes();
        nodes.push(node("note/container", None, SemanticRole::Dialog, ""));
        nodes.push(node(
            "note/field",
            Some("note/container"),
            SemanticRole::TextField,
            "draft",
        ));
        assert_eq!(resolve_focused_node(&nodes, FocusId::Note), Some(5));
        assert_eq!(resolve_focused_node(&base_nodes(), FocusId::Note), None);
    }

    /// No match → None (no focus change), for every id family.
    #[test]
    fn unmatched_focus_yields_none() {
        assert_eq!(resolve_focused_node(&[], FocusId::Terminal), None);
        assert_eq!(resolve_focused_node(&[], FocusId::FindQuery), None);
        assert_eq!(resolve_focused_node(&[], FocusId::Tab(0)), None);
        // ContextMenu/Completion containers absent → None.
        assert_eq!(
            resolve_focused_node(&base_nodes(), FocusId::ContextMenu),
            None
        );
        assert_eq!(
            resolve_focused_node(&base_nodes(), FocusId::Completion),
            None
        );
    }

    // ── stamp_focus invariant ────────────────────────────────────────

    /// Exactly one focused when the target matches; all false when not.
    #[test]
    fn stamp_marks_exactly_one_or_none() {
        let stamped = stamp_focus(base_nodes(), FocusId::Terminal);
        assert_eq!(
            stamped.iter().filter(|n| n.focused).count(),
            1,
            "exactly-one invariant"
        );
        assert!(stamped[3].focused);

        let stamped = stamp_focus(base_nodes(), FocusId::FindQuery);
        assert!(
            stamped.iter().all(|n| !n.focused),
            "no match → all false (bridge performs no focus change)"
        );
    }
}
