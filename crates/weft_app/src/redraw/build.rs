//! `run_redraw`'s build phase (v1.20.23 governance batch 5 B-class, plan
//! §1 batch 5): the renderer-state preparation segment moved verbatim out of
//! `redraw_controller.rs`, following the `pump_process.rs` precedent —
//! segment body unchanged, wiring newly written. Split into three contiguous
//! slices of the original body (program order preserved):
//! [`redraw_frame_prep`] (:233-398) → [`assemble_overlays`] (:399-464) →
//! [`prepare_draw_state`] (:465-587); the present half (:588-731) lives in
//! `redraw/present.rs`.
//!
//! DECLARED WIRING (the only textual deltas vs the original body; zero logic
//! change):
//! - the bundle reads `self.window_runtime` / `.interaction` / `.palette` /
//!   `.settings` / `.note_editor` / `.find` / `.frame_trace_enabled` /
//!   `.ai_state` / `.ai_connection_status` / `.block_diagnose_state` /
//!   `.config_state` became [`DrawFrame`] field reads; the hoisted locals
//!   (`frame_now` / `tab_changed` / `settings_*` / `palette_snap` /
//!   `terminal_owns_ime` / `footer_*`) are destructured from the bundle at
//!   each function head under their original names (the bundle is assembled
//!   at the call site from disjoint field borrows — the `&mut sessions` tab
//!   borrow forbids a `&mut self` method here);
//! - `self.panel` became a `&PanelState` parameter in the overlay assembler
//!   and three field-level borrows (`panel_query` / `panel_ime_preedit` /
//!   `panel_filtered_cache`) — the overlay stack holds them across phases,
//!   so `prepare_draw_state`'s highlight-expiry write threads
//!   `panel_highlight` / `panel_highlight_until` as separate `&mut` field
//!   params (the original relied on in-body field splitting through
//!   `&mut self.panel`);
//! - `self.frame_id` became the `frame_id: &mut u64` parameter (`*frame_id`);
//! - the pane's ime fields became `ime_preedit: &'a str` /
//!   `ime_preedit_cursor` parameters (the overlay stack borrows them across
//!   phases — field-level borrows again);
//! - the cross-phase locals travel through the returned values: the five
//!   owned overlay-input locals via [`OverlayInputs`], the overlay stack
//!   itself, and `blink_on` / `block_scroll` / `scroll_metrics` via
//!   [`DrawState`] (the pump/process precedent's return-value state
//!   passing). No early return exists in this segment, so no
//!   [`PhaseOutcome`] is involved.

use crate::ai::AiState;
use crate::app_state::{
    AiConnectionStatus, BlockDiagnoseState, FindState, InteractionState, NoteEditorState,
    PanelState, SettingsState, WindowRuntimeState,
};
use crate::config_state::ConfigState;
use crate::frame_trace::FrameGpuComplete;
use crate::layout::Rect;
use crate::overlay::{OverlayStack, PaletteFormView, SettingsOwnedSnapshot, SettingsViewParams};
use crate::paint::tab_bar::TabBarDrawState;
use crate::palette_state::{CreateStep, PaletteEntry, PaletteState, PaletteSubMode};
use crate::pane::Pane;
use crate::redraw::snapshots::{AiSettingsSnapshot, PaletteSnapshot};
use crate::renderer::{MetalRenderer, PaneRenderInfo};
use std::collections::HashSet;
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::Instant;
use weft_core::blocks::{BlockId, ShellPhase};
use weft_core::pane_layout::PaneId;
use weft_core::vt::Terminal;
use winit::window::Window;

/// The per-frame bundle of `App` disjoint-field borrows the moved build /
/// present segments read (new wiring for the batch 5 extraction — carries
/// exactly the values the original body read from `self.*`). Deliberately
/// excludes `panel`: the overlay stack borrows panel fields across phases
/// while the highlight expiry mutates two others (field-level threading at
/// the call site).
pub(crate) struct DrawFrame<'a> {
    pub(crate) window: Option<&'a Window>,
    pub(crate) window_runtime: &'a WindowRuntimeState,
    pub(crate) interaction: &'a InteractionState,
    pub(crate) find: &'a FindState,
    pub(crate) note_editor: &'a NoteEditorState,
    pub(crate) palette: &'a PaletteState,
    pub(crate) settings: &'a SettingsState,
    pub(crate) ai_state: &'a AiState,
    pub(crate) ai_connection_status: &'a AiConnectionStatus,
    pub(crate) block_diagnose_state: &'a std::collections::HashMap<BlockId, BlockDiagnoseState>,
    pub(crate) config_state: &'a ConfigState,
    pub(crate) gpu_completion_rx: &'a Receiver<FrameGpuComplete>,
    pub(crate) frame_trace_enabled: bool,
    pub(crate) frame_now: Instant,
    pub(crate) forced: bool,
    pub(crate) had_output: bool,
    pub(crate) tab_bar: &'a TabBarDrawState,
    pub(crate) tab_changed: bool,
    pub(crate) background_panes: &'a [PaneRenderInfo<'a>],
    pub(crate) pane_layouts_snapshot: &'a [(PaneId, Rect)],
    pub(crate) active_pane_rect: Rect,
    pub(crate) active_pane_id: PaneId,
    pub(crate) footer_feedback_snapshot: Option<(String, Instant)>,
    pub(crate) footer_exhausted_snapshot: bool,
    pub(crate) settings_is_narrow: bool,
    pub(crate) terminal_owns_ime: bool,
    pub(crate) overlay_text_input_active: bool,
    pub(crate) settings_ai_snap: Option<AiSettingsSnapshot>,
    pub(crate) settings_owned_snap: Option<SettingsOwnedSnapshot>,
    pub(crate) palette_snap: &'a PaletteSnapshot,
}

/// The owned overlay-input locals of the original body (:252-398), returned
/// by [`redraw_frame_prep`] so [`assemble_overlays`]'s overlay stack can
/// borrow them across the phase boundary (state passing by return value).
pub(crate) struct OverlayInputs<'a> {
    pub(crate) palette_entries: Vec<(String, String, &'static str)>,
    pub(crate) palette_banner: String,
    pub(crate) palette_submode_input: String,
    pub(crate) palette_form_view: Option<PaletteFormView<'a>>,
    pub(crate) settings_params: Option<SettingsViewParams<'a>>,
}

/// The build phase's scalar cross-phase output (:485-564 locals), passed to
/// the present phase (state passing by return value).
pub(crate) struct DrawState {
    pub(crate) blink_on: bool,
    pub(crate) block_scroll: f32,
    pub(crate) scroll_metrics: Option<(usize, usize, usize)>,
}

/// Former `run_redraw` draw segment, slice 1 (:233-398 verbatim) —
/// renderer sync + palette entries/banner/submode input + palette form
/// view + settings view params. See the module header for the declared
/// wiring.
pub(crate) fn redraw_frame_prep<'a>(
    frame: &'a DrawFrame<'a>,
    renderer: &mut MetalRenderer,
) -> OverlayInputs<'a> {
    // Bundle destructuring (wiring, batch 5): the moved body kept its
    // local names — each is copied/borrowed out of `frame` here. The
    // Option fields are borrowed (the body only calls `.as_ref()`).
    let frame_now = frame.frame_now;
    let tab_changed = frame.tab_changed;
    let settings_is_narrow = frame.settings_is_narrow;
    let settings_ai_snap = &frame.settings_ai_snap;
    let settings_owned_snap = &frame.settings_owned_snap;
    let palette_snap = frame.palette_snap;
    if tab_changed {
        renderer.force_full_grid_redraw();
    }
    // Sync popup dimensions to renderer (user-adjustable via border drag).
    renderer.set_popup_size(
        frame.interaction.popup_width_scale,
        frame.interaction.popup_max_rows,
    );
    // Sync context menu target to renderer.
    renderer.context_menu_target = frame
        .interaction
        .context_menu
        .as_ref()
        .map(|m| (m.x, m.y, m.block_id, m.selection));

    // Build palette entries as (label, description, kind_label) tuples.
    // v0.9 W2+: in SelectTheme sub-mode, project theme names
    // (filtered from the full list) instead of the generic
    // "Select Theme" builtin label.
    let palette_entries: Vec<(String, String, &str)> =
        if matches!(frame.palette.submode, PaletteSubMode::SelectTheme { .. }) {
            let (buffer, themes) = match &frame.palette.submode {
                PaletteSubMode::SelectTheme { buffer, themes } => (buffer.clone(), themes.clone()),
                _ => unreachable!("variant excluded by matches! above"), // v1.12.23 audit batch 1: message, not bare unreachable
            };
            let q = buffer.to_lowercase();
            themes
                .iter()
                .filter(|n| q.is_empty() || n.to_lowercase().contains(&q))
                .map(|n| (n.clone(), String::new(), "Theme"))
                .collect()
        } else {
            frame
                .palette
                .results
                .iter()
                .map(|e| match e {
                    PaletteEntry::Workflow(wf) => {
                        (wf.name.clone(), wf.description.clone(), "Workflow")
                    }
                    PaletteEntry::Builtin(b) => (b.label().to_string(), String::new(), "Builtin"),
                    // v1.5.1: Profile entries show as
                    // "Switch Profile: <name>" with an active marker
                    // in the description. The kind label is
                    // "Profile" so the renderer can style it.
                    PaletteEntry::Profile { name, active } => {
                        let label = format!("Switch Profile: {name}");
                        let desc = if *active { "active" } else { "" };
                        (label, desc.to_string(), "Profile")
                    }
                    // v1.7.1: Search hits show the document title
                    // (command line for blocks) with the kind label
                    // ("History", "Workflow", etc.).
                    PaletteEntry::SearchHit(hit) => {
                        (hit.doc.title.clone(), String::new(), hit.doc.kind.label())
                    }
                    PaletteEntry::Runbook(entry) => {
                        (entry.command.clone(), entry.description.clone(), "Runbook")
                    }
                    // v1.8.1: AI suggestions show the command with
                    // a risk badge as the kind label.
                    PaletteEntry::AiSuggestion { command, risk } => {
                        (command.clone(), String::new(), risk.label())
                    }
                })
                .collect()
        };

    // Compute palette banner + submode input from the sub-mode state.
    let (palette_banner, palette_submode_input) = match &frame.palette.submode {
        PaletteSubMode::Search => (String::new(), String::new()),
        PaletteSubMode::CreateWorkflow { step, buffer, .. } => {
            let label = match step {
                CreateStep::Name => "New workflow — name:",
                CreateStep::Command => "New workflow — command (use {{var}}):",
                CreateStep::Done => "Creating...",
            };
            (label.to_string(), buffer.clone())
        }
        PaletteSubMode::EditWorkflow { name, buffer, .. } => {
            (format!("Edit '{name}':"), buffer.clone())
        }
        PaletteSubMode::ConfirmDelete { name, .. } => {
            // v1.13.18 P1: the confirm banner now matches the
            // actual keys (`handle_palette_delete_key` handles
            // Enter = confirm, Esc = cancel; y/n were no-ops).
            (format!("Delete '{name}'? (Enter/Esc)"), String::new())
        }
        PaletteSubMode::SelectTheme { buffer, .. } => ("Select theme:".to_string(), buffer.clone()),
        // v1.8.1: AI command generation mode.
        PaletteSubMode::AiCommand {
            buffer,
            pending_id,
            error,
            ..
        } => {
            let banner = if pending_id.is_some() {
                "✨ Generating…".to_string()
            } else if let Some(msg) = error {
                // v1.8.7: Surface the error inline so the user knows
                // why generation failed and can retry with the
                // restored query.
                format!("✨ AI error: {msg}")
            } else {
                "✨ Ask AI (describe command):".to_string()
            };
            (banner, buffer.clone())
        }
    };

    // v1.11 audit (PLAN_audit_fix_batch3 C1/C4): rebuild the
    // borrowed views at their use point from the owned snapshots —
    // `view_params`' receiver is `&SettingsState`, so its borrows
    // project onto `frame.settings` only and stay disjoint from the
    // `&mut sessions` borrow held via `tab`. `palette_entries` and
    // `palette_banner`/`palette_submode_input` above stay built in
    // the pane-borrowed section by design (C4 快照边界).
    let palette_form_view =
        palette_snap
            .form
            .as_ref()
            .map(|form| crate::overlay::PaletteFormView {
                workflow_name: &form.workflow_name,
                fields: &form.fields,
                current_field: form.current_field,
            });
    let settings_params = settings_ai_snap.as_ref().and_then(|ai_snap| {
        settings_owned_snap.as_ref().map(|owned| {
            let settings_ai = crate::overlay::AiSettingsView {
                enabled: frame.settings.draft.ai.is_configured(),
                model: frame.settings.draft.ai.model.as_deref().unwrap_or(""),
                base_url: &ai_snap.base_url,
                max_tokens: frame.settings.draft.ai.effective_max_tokens(),
                timeout_secs: frame.settings.draft.ai.effective_timeout_secs() as u32,
                enable_command_generation: frame.settings.draft.ai.enable_command_generation,
                enable_error_diagnosis: frame.settings.draft.ai.enable_error_diagnosis,
                models: &ai_snap.model_names,
                connection_status: &ai_snap.connection_label,
                testing: frame.ai_connection_status.is_testing(),
                observability: &ai_snap.observability,
            };
            frame.settings.view_params(
                owned,
                settings_ai,
                settings_is_narrow,
                // v1.14.0 (T1): this frame's reveal factor.
                frame.settings.reveal.value(frame_now),
            )
        })
    });
    OverlayInputs {
        palette_entries,
        palette_banner,
        palette_submode_input,
        palette_form_view,
        settings_params,
    }
}

/// Former `run_redraw` draw segment, slice 2 (:399-464 verbatim) — the
/// overlay stack construction. The stack borrows the frame bundle, the
/// panel fields, the terminal, the pane ime fields and the owned
/// [`OverlayInputs`] — everything the original stack borrowed, now
/// parameter-level. See the module header for the declared wiring.
#[allow(clippy::too_many_arguments)]
pub(crate) fn assemble_overlays<'a>(
    frame: &'a DrawFrame<'a>,
    panel: &PanelState,
    panel_query: &'a str,
    panel_ime_preedit: &'a str,
    panel_filtered_cache: &'a std::cell::RefCell<crate::paint::ui_helpers::PanelFilteredCache>,
    renderer: &MetalRenderer,
    terminal: &'a Terminal,
    ime_preedit: &'a str,
    ime_preedit_cursor: Option<(usize, usize)>,
    inputs: &'a OverlayInputs<'a>,
) -> OverlayStack<'a> {
    // Bundle destructuring (wiring, batch 5): local names preserved.
    let terminal_owns_ime = frame.terminal_owns_ime;
    let footer_feedback_snapshot = &frame.footer_feedback_snapshot;
    let footer_exhausted_snapshot = frame.footer_exhausted_snapshot;
    let overlays = crate::overlay::build_overlay_stack(
        terminal,
        crate::overlay::PanelViewParams {
            panel_width: renderer.sidebar_width(),
            panel_open: panel.open,
            panel_query,
            panel_query_cursor: panel.query_cursor,
            panel_ime_preedit,
            panel_selection: panel.selection,
            panel_hovered_row: panel.hovered_row,
            panel_expanded: panel.expanded,
            panel_search_focused: panel.search_focused,
            panel_scroll_offset: panel.scroll_offset,
            // v1.15.0 (T3): frame-local footer feedback
            // projection off the pre-borrow snapshot above.
            panel_footer_feedback: footer_feedback_snapshot
                .as_ref()
                .map(|(text, at)| (text.as_str(), *at)),
            panel_footer_exhausted: footer_exhausted_snapshot,
            panel_filtered_cache,
        },
        crate::overlay::ImeViewParams {
            ime_preedit,
            ime_preedit_cursor,
            terminal_owns_ime,
        },
        crate::overlay::PaletteViewParams {
            palette_open: frame.palette.open,
            palette_query: &frame.palette.query,
            palette_selection: frame.palette.selection,
            palette_hovered_row: frame.palette.hovered_row,
            palette_entries: &inputs.palette_entries,
            palette_banner: &inputs.palette_banner,
            palette_submode_input: &inputs.palette_submode_input,
            palette_ime_preedit: &frame.palette.ime_preedit,
            palette_ime_preedit_cursor: frame.palette.ime_preedit_cursor,
            palette_form: inputs.palette_form_view.as_ref(),
            // v1.14.0 (T1): this frame's reveal factor.
            palette_reveal: frame.palette.reveal.value(frame.frame_now),
        },
        crate::overlay::PromptViewParams {
            prompt_selection: terminal.editor().buffer.selection_range(),
            // v1.13.17 S2 (review P3): the stored hover must
            // never outlive the popup instance it was
            // computed for — the popup closes/reopens on
            // typing while the pointer may not move (no
            // update_surface_row_hover pass in between). Gate
            // the draw value on the CURRENT completion_view:
            // closed popup → None; reopened with fewer
            // matches → a stale out-of-range index is dropped
            // instead of painting a wrong row.
            completion_hovered_row: terminal
                .editor()
                .completion_view()
                .and_then(|(matches, _)| {
                    frame
                        .interaction
                        .completion_hovered_row
                        .filter(|index| *index < matches.len())
                }),
            submit_on_ctrl_enter: frame.config_state.config.editor.submit_on_ctrl_enter,
        },
        inputs.settings_params.as_ref(),
    );
    overlays
}

/// Former `run_redraw` draw segment, slice 3 (:465-587 verbatim) —
/// scroll metrics + cursor-blink gate + find/note/panel renderer state +
/// spinner phase + frame-trace begin. The panel highlight expiry writes
/// two fields the overlay stack borrows around — hence the field-level
/// `&mut` params. See the module header for the declared wiring.
#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_draw_state(
    frame: &DrawFrame<'_>,
    panel_highlight: &mut Option<BlockId>,
    panel_highlight_until: &mut Option<Instant>,
    frame_id: &mut u64,
    renderer: &mut MetalRenderer,
    terminal: &Terminal,
    pane: &Pane,
    bookmarked_blocks: Arc<HashSet<BlockId>>,
) -> DrawState {
    // Bundle destructuring (wiring, batch 5): local names preserved.
    let frame_now = frame.frame_now;
    let had_output = frame.had_output;
    // v0.8 U6: compute block-content metrics for the dynamic
    // scrollbar thumb (total/visible/max_scroll). None in grid
    // view — the scrollbar only shows in block view anyway.
    // A1: computed live via `Renderer::block_scroll_metrics` (same
    // layout-cache path the wheel handler uses) instead of a second
    // inline copy of the formula.
    let scroll_metrics = if terminal.show_block_view() {
        Some(renderer.block_scroll_metrics(terminal, pane.pane_session_id))
    } else {
        None
    };
    // v0.8 B3: populate find overlay state before draw. None
    // when the bar is closed so the renderer skips the overlay.
    // The total includes block-view matches so the count
    // reflects what the user actually sees (block content
    // isn't in the grid).
    // F2 P1-1: pre-compute cursor visibility so the Find highlight can
    // leave a gap over the cursor cell. `has_selection` / `blink_on`
    // are needed here AND again below for `renderer.draw()`, so we
    // compute them once up front.
    let has_selection = pane.selection_handler.selecting
        || pane.selection_handler.block_view_selection.is_some()
        || pane.selection_handler.selection.is_some();
    let blink_on = frame.window_runtime.cursor_blink_on && !has_selection;
    // v1.20.21 (P1-5): the FindDrawState assembly (原 :490-559
    // 逐字平移) lives in
    // paint/overlays/find_draw_state.rs — this file sat at its
    // 823-line allowlist ceiling; the assembly + the new
    // all-match visible-set call are co-located there. The
    // closed-bar gate (`find.open` → None) lives INSIDE the
    // assembly — the old `if frame.find.open` wrapper came with
    // the move (rust-reviewer C-1).
    let find_state = crate::paint::overlays::find_draw_state::build_find_draw_state(
        frame.find, terminal, blink_on, frame_now,
    );
    renderer.find_state = find_state;
    // v1.7.3-C: Populate note editor overlay state before draw.
    // `None` when the editor is closed so the renderer skips the
    // overlay.
    renderer.note_editor_state = if frame.note_editor.open {
        Some(crate::paint::overlays::NoteEditorDrawState {
            buffer: frame.note_editor.buffer.clone(),
            cursor: frame.note_editor.cursor,
            ime_preedit: frame.note_editor.ime_preedit.clone(),
            // v1.14.0 (T1): this frame's reveal factor.
            reveal: frame.note_editor.reveal.value(frame_now),
        })
    } else {
        None
    };
    // v0.9 W2: expire panel highlight after 1.5s.
    if let Some(until) = *panel_highlight_until {
        if std::time::Instant::now() >= until {
            *panel_highlight = None;
            *panel_highlight_until = None;
        }
    }
    renderer.panel_highlight = *panel_highlight;
    renderer.block_hovered = frame.interaction.block_hovered;
    // v1.14.0 (T6) grid sub-row scroll remainder per-frame; v1.20.0 (D10)
    // same projection carries complete_block_overlay (sync_pane_frame_state).
    renderer.sync_pane_frame_state(pane.grid_scroll_px, pane.complete_block_overlay());
    renderer.block_selected = frame.interaction.block_selected;
    renderer.block_action_hovered = frame.interaction.block_action_hovered;
    // v1.14.0 (PLAN_v1140 T4): hover fade progress snapshot —
    // block buttons + scrollbar thumb read it paint-side.
    renderer.hover_fades = frame.interaction.hover_fades.project(frame_now);
    // v1.7.3-C: assign the pre-computed bookmarked-block set.
    renderer.bookmarked_blocks = bookmarked_blocks;
    // v1.8.2: assign per-block AI diagnose state for inline panel rendering.
    renderer.block_diagnose_state = frame.block_diagnose_state.clone();
    // v1.8.2: mirror AI configured flag for header button rendering.
    renderer.ai_configured = frame.ai_state.is_configured();
    renderer.reduce_motion = frame.window_runtime.reduce_motion;
    renderer.increase_contrast = frame.window_runtime.increase_contrast;
    // F3-2: compute spinner phase for the running-command indicator.
    // Only active when a command is executing in block view and the
    // user hasn't enabled Reduce Motion.
    let is_running = terminal.block_tracker().phase() == ShellPhase::CommandExecuting;
    let spinner_phase = if is_running && !frame.window_runtime.reduce_motion {
        frame.window_runtime.spinner_phase
    } else {
        -1.0
    };
    renderer.spinner_phase = spinner_phase;
    // Pause cursor blink while the user is actively selecting
    // OR while a selection is visible (not yet cleared). A
    // moving or persistent selection is the focus of attention;
    // a blinking caret distracts. Resumes when the selection
    // is cleared (click on empty area / prompt / Esc).
    // (`has_selection` / `blink_on` were computed above before the
    // Find state so the highlight can also use cursor visibility.)
    // M3.5 / v1.3: read block_scroll into a local before the mutable
    // `&mut pane.selection_handler` borrow below — `block_scroll()`
    // takes `&self` and would conflict with the mutable borrow through
    // the shared `pane` reference.
    let block_scroll = pane.block_scroll_anchor.offset_value() as f32 + pane.block_scroll_fraction;
    // R3 task 6: arm the per-frame trace recorder and stamp the frame
    // id on the renderer (read by the Metal command-buffer label so the
    // async GPU-completion handler can correlate). The recorder lives
    // on the renderer in a RefCell so draw()/encode_and_present can
    // mark segment boundaries despite holding an immutable layer borrow.
    if frame.frame_trace_enabled {
        *frame_id = frame_id.wrapping_add(1).max(1);
        renderer.frame_id.set(*frame_id);
        let reason = crate::frame_trace::classify_reason(
            had_output,
            frame.window_runtime.cursor_blink_phase >= 0.0,
            renderer.spinner_phase >= 0.0,
            // Live-resize is not currently tracked as a distinct flag;
            // resize-driven redraws fall into Other until a flag lands.
            false,
        );
        *renderer.frame_trace.borrow_mut() =
            crate::frame_trace::FrameTraceRecorder::begin(true, *frame_id, reason);
    }
    DrawState {
        blink_on,
        block_scroll,
        scroll_metrics,
    }
}
