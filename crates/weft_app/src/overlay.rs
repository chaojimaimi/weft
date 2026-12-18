// Overlay stack builder: z-order + warm-up + hit-testing for all overlay
// layers. v1.11 audit 3C (PLAN_audit_fix_batch3 C1): the parameter-group
// structs moved to overlay/view_params.rs, bringing the file back under the
// default 800-line budget (allowlist entry removed).
//! Unified overlay stack — manages z-order, rendering, warm-up, and hit-testing
//! for all overlay UI layers (history panel, prompt input box, completion
//! dropdown, and future Command Palette / context menu).
//!
//! See `docs/superpowers/App:Renderer Overlay 架构重构设计.md` for the full
//! design rationale.
#![allow(dead_code)]

use std::collections::HashSet;

use weft_core::blocks::BlockId;
use weft_core::complete::Match;

use crate::paint::panel::PanelDrawParams;
use crate::paint::preedit::TuiPreeditDrawParams;
use crate::paint::prompt::PromptDrawParams;

// v1.11 audit (PLAN_audit_fix_batch3 C1): the five view-parameter groups
// replacing build_overlay_stack's flat 60-param signature live in their own
// module (overlay.rs is at its line budget; the new file has zero pressure).
mod stack_builder;
mod view_params;

pub use stack_builder::build_overlay_stack;
pub use view_params::{
    ImeViewParams, PaletteViewParams, PanelViewParams, PromptViewParams, SettingsOwnedSnapshot,
    SettingsViewParams,
};
// overlay/tests.rs reaches the preedit gate through this module's glob.
#[cfg(test)]
use stack_builder::should_show_tui_preedit;

// ── Z-order ───────────────────────────────────────────────────────────

/// Explicit z-order for overlay layers. Lower values render first (bottom),
/// higher values render last (top). This replaces the implicit "code append
/// order" that existed before.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum OverlayZ {
    /// The base block-view or grid content (not an overlay per se, but
    /// conceptually the bottom layer).
    BaseBlockView = 0,
    /// History sidebar panel (Cmd+Shift+B).
    Panel = 1,
    /// Bottom editor input box.
    Prompt = 2,
    /// Tab completion dropdown (floats above the prompt).
    Completion = 3,
    /// Command Palette (Cmd+P) — v0.7.
    Palette = 4,
    /// Right-click context menu (F7) — future.
    ContextMenu = 5,
    /// Settings panel (Cmd+,) — v1.0 S1. Highest z so it sits above all
    /// other overlays when open.
    Settings = 6,
}

/// How an overlay layer participates in keyboard/mouse input routing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayInputPolicy {
    /// No input interaction (for purely decorative overlays).
    None,
    /// Visible but doesn't intercept input (passive overlay).
    Passive,
    /// Receives input when focused (e.g. prompt editor, completion nav).
    Focused,
    /// Captures all input while open (e.g. Command Palette, context menu).
    Modal,
}

/// Identifies the overlay type for dispatch and debugging.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayKind {
    HistoryPanel,
    TuiPreedit,
    Prompt,
    Completion,
    CommandPalette,
    Settings,
    // future: ContextMenu,
}

/// The renderable content of an overlay layer. Each variant wraps the
/// existing `*DrawParams` struct, so the refactor doesn't change what data
/// flows into the renderer — only how it's packaged.
pub enum OverlayContent<'a> {
    HistoryPanel(PanelDrawParams<'a>),
    TuiPreedit(TuiPreeditDrawParams<'a>),
    Prompt(PromptDrawParams<'a>),
    Completion(CompletionDrawParams<'a>),
    CommandPalette(PaletteDrawParams<'a>),
    Settings(SettingsDrawParams<'a>),
    // future: ContextMenu(ContextMenuDrawParams<'a>),
}

/// F5: Which category of the Settings panel is active. The old v1.0 tab
/// bar (Appearance / Font / Keybindings / Window / Logo) has been replaced
/// by a 7-entry split sidebar. Logo and Font merged into Appearance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    /// Theme list, logo variant, font family/size/line-height, window opacity.
    Appearance,
    /// Scrollback, padding X/Y, contrast, session recovery.
    Terminal,
    /// v1.12.19 (PLAN_v11217 §3.8 T13b): block retention (Retained limit,
    /// Output cap) — `[blocks]` rows promoted out of config-only territory.
    Blocks,
    /// Editor mode (submit_on_ctrl_enter), IME / mouse settings.
    Input,
    /// Keybinding list + conflict detection + restore defaults.
    Keybindings,
    /// Window size, sidebar width, tab bar.
    Window,
    /// v1.8.3: Local Ollama AI (enable/model/test/toggles/max_tokens/timeout).
    LocalAi,
    /// v1.13.0 (PLAN_v1.13.0_SPARKLE §WP2): update tier / status / Check Now.
    Update,
    /// v1.11.0 隐藏入口（placeholder 无配置支撑，见 docs/PLAN_v111.md 第 1 项）。
    /// 变体与 match 臂保留，仅从 `ALL` 移除；补实配置即加回。
    Advanced,
}

impl SettingsTab {
    /// All visible categories in sidebar display order.
    ///
    /// v1.11.0: `Advanced` 从可见列表移除（空壳 placeholder 无配置支撑，
    /// 见 AUDIT_v1.10.39 P2-M7 / PLAN_v111 第 1 项）。变体仍存在以满足
    /// 各 match 的穷尽性；键盘导航（Tab/↑/↓）与绘制/命中区全部由本列表
    /// 驱动，故移除即全局隐藏。v1.12.19 (T13b): `Blocks` joins right
    /// after `Terminal`; v1.13.0 (PLAN_v1.13.0_SPARKLE §WP2): `Update`
    /// joins after `LocalAi` (8 categories).
    pub const ALL: [SettingsTab; 8] = [
        SettingsTab::Appearance,
        SettingsTab::Terminal,
        SettingsTab::Blocks,
        SettingsTab::Input,
        SettingsTab::Keybindings,
        SettingsTab::Window,
        SettingsTab::LocalAi,
        SettingsTab::Update,
    ];

    /// Human-readable label for the sidebar.
    pub fn label(self) -> &'static str {
        match self {
            SettingsTab::Appearance => "Appearance",
            SettingsTab::Terminal => "Terminal",
            SettingsTab::Blocks => "Blocks",
            SettingsTab::Input => "Input",
            SettingsTab::Keybindings => "Keybindings",
            SettingsTab::Window => "Window",
            SettingsTab::LocalAi => "Local AI",
            SettingsTab::Update => "Update",
            SettingsTab::Advanced => "Advanced",
        }
    }
}

/// v1.0 S1 / v1.12: 主题条目。`name`/`label` 用 `String`（自定义主题名是运行时值）。
#[derive(Debug, Clone)]
pub struct SettingsThemeView {
    /// Theme name as it appears in config (`warp`, `weft-warm`, etc.).
    pub name: String,
    /// Human-readable display label.
    pub label: String,
}

/// v1.0 S1: A keybinding row in the Keybindings tab.
#[derive(Debug, Clone)]
pub struct SettingsKeybindingView {
    /// Human-readable action label (e.g. "Copy", "Paste").
    pub action: String,
    /// The key chord string (e.g. "cmd+c").
    pub binding: String,
    /// F5: True when this chord is also bound to another action (conflict).
    /// The renderer highlights the row and the controller surfaces a summary.
    pub conflict: bool,
}

/// v1.5.1: A profile entry in the Settings profile toolbar. The list is
/// built per-frame by the redraw controller: index 0 is always "Base"
/// (`is_active` = no active profile), followed by sorted profile names.
/// The renderer draws each entry as a clickable tab in the toolbar; the
/// active entry gets an accent underline.
#[derive(Debug, Clone, Copy)]
pub struct SettingsProfileView<'a> {
    /// Display name. The special `"Base"` sentinel means "no active profile".
    pub name: &'a str,
    /// True when this entry is the currently-active profile (or Base when
    /// no profile is active). The renderer highlights it.
    pub is_active: bool,
}

/// v1.8.3: Settings LocalAi tab rendering parameters. Bundled into a single
/// struct so `SettingsDrawParams` and `build_overlay_stack` only grow by one
/// parameter instead of one per AI field. All data is borrowed from `App`'s
/// AI-related fields (`settings.draft.ai`, `ai_models`, `ai_connection_status`).
#[derive(Debug, Clone, Copy)]
pub struct AiSettingsView<'a> {
    /// True when `provider = Some("ollama")` in the draft config.
    pub enabled: bool,
    /// Current model name (empty string when `None`).
    pub model: &'a str,
    /// Effective base URL (defaults to `http://127.0.0.1:11434`).
    pub base_url: &'a str,
    /// Effective max_tokens (defaults to 1024).
    pub max_tokens: u32,
    /// Effective timeout in seconds (defaults to 30).
    pub timeout_secs: u32,
    /// Whether natural-language command generation is enabled.
    pub enable_command_generation: bool,
    /// Whether failed-block diagnosis is enabled.
    pub enable_error_diagnosis: bool,
    /// Cached model names from the last `/api/tags` refresh (for the dropdown).
    pub models: &'a [String],
    /// Human-readable connection status (e.g. "Connected (3 models)").
    pub connection_status: &'a str,
    /// True when a `/api/tags` refresh is in flight (disables the button).
    pub testing: bool,
    /// v1.8.3: Observability summary line (e.g. "12 req · 10 ok · 2 err ·
    /// p95 240ms"). Pre-formatted by the controller so the renderer just
    /// pushes one text run. Empty when no requests have been made.
    pub observability: &'a str,
}

/// F5: Settings panel rendering parameters. The renderer reads these to lay
/// out the panel's sidebar + content form. All data is borrowed from the
/// `App` struct's settings-related fields.
#[derive(Clone, Copy)]
pub struct SettingsDrawParams<'a> {
    /// Which category is active (sidebar selection).
    pub active_tab: SettingsTab,
    /// Row cursor position within the active category's content area.
    pub selection: usize,
    /// v1.13.17 S2: mouse-hovered settings target (`settings_target_at`
    /// resolution). Only SidebarCategory / Theme / ContentRow targets get a
    /// hover background; selection wins when both land on the same row.
    pub hovered: Option<crate::settings_component::SettingsTarget>,
    /// v1.0 fix: vertical scroll offset for list-based categories (Keybindings).
    /// The renderer renders rows `[offset .. offset+max_rows]`.
    pub scroll_offset: usize,
    /// Current theme name (config value, e.g. "warp").
    pub theme_name: &'a str,
    /// All available built-in themes (name + display label).
    pub themes: &'a [SettingsThemeView],
    /// Current font family.
    pub font_family: &'a str,
    /// Current font size (points).
    pub font_size: f32,
    /// Current line height multiplier.
    pub line_height: f32,
    /// Window opacity (0.0–1.0).
    pub window_opacity: f32,
    /// Window horizontal padding (cells).
    pub window_padding_x: u32,
    /// Window vertical padding (cells).
    pub window_padding_y: u32,
    /// Scrollback buffer size (lines).
    pub scrollback_lines: usize,
    /// Paint-time minimum contrast for terminal command/output text.
    pub minimum_contrast: f32,
    /// F5: Window width (px) — Window category.
    pub window_width: u32,
    /// F5: Window height (px) — Window category.
    pub window_height: u32,
    /// F5: Sidebar width override (logical pt) — Window category. None = default.
    pub sidebar_width: Option<f32>,
    /// F5: Submit-on-Ctrl+Enter toggle — Input category.
    pub submit_on_ctrl_enter: bool,
    /// v1.10: Semantic target selection/opening gestures.
    pub smart_select: bool,
    /// v1.11.1 (PLAN_v1111 §4.6): paste-protection values (rows 2-4);
    /// grouped to keep this struct's field list from growing further.
    pub paste_rows: crate::settings_validation::PasteRowsView,
    /// Keybindings to display (with F5 conflict flag).
    pub keybindings: &'a [SettingsKeybindingView],
    /// v1.0 Logo: currently-applied Dock icon variant (Appearance category
    /// displays its label; ←/→ cycles).
    pub logo_variant: weft_core::config::LogoVariant,
    /// v1.0 S2: Last save error message. `None` when the most recent save
    /// succeeded (or no save has been attempted). Surfaced as a red banner
    /// at the top of the panel + field-level errors.
    pub error: Option<&'a str>,
    /// F5: True when the viewport is narrow (<640pt logical). The renderer
    /// switches to single-column drill-down: sidebar only, or content only.
    pub is_narrow: bool,
    /// F5: In narrow mode, true = show content (user drilled into a category),
    /// false = show sidebar. In wide mode this is ignored (both are visible).
    pub drill_down: bool,
    /// F5: Number of keybinding conflicts detected. Shown as a summary badge
    /// in the Keybindings category header.
    pub keybinding_conflict_count: usize,
    /// F5: Field-level validation errors (field_label, message). Rendered
    /// inline next to the offending field AND aggregated in the top summary.
    pub field_errors: &'a [(String, String)],
    /// v1.5.1: Profile entries for the Settings toolbar. Index 0 is always
    /// "Base" (no active profile); 1..N are sorted profile names. Empty when
    /// the content area is hidden (narrow sidebar-only mode) — the toolbar
    /// is zero-sized and the renderer skips it.
    pub profiles: &'a [SettingsProfileView<'a>],
    /// v1.7.0-D: Semantic output fallback classifier toggle (Appearance tab).
    /// When true, unstyled output gets semantic role coloring; when false,
    /// only ANSI-styled output is colored. Defaults to true.
    pub semantic_output_enabled: bool,
    /// v1.8.3: LocalAi tab parameters. Always provided; the renderer only
    /// reads it when `active_tab == SettingsTab::LocalAi`.
    pub ai: AiSettingsView<'a>,
    /// v1.11.5 (PLAN_v1115 §M8): notification + clipboard draft values
    /// (Advanced rows 4-7). Grouped like `paste_rows` to keep the field
    /// list flat.
    pub notify_enabled: bool,
    pub notify_threshold_secs: u64,
    pub notify_sound: bool,
    pub osc52_mode: weft_core::config::Osc52Mode,
    /// v1.12.19 (PLAN_v11217 §3.8 T13a/T13b): Terminal row 5 + Blocks tab
    /// draft values (review P1a: draft projections, not snapshot, so ←/→
    /// steps repaint immediately).
    pub recovery_mode: weft_core::config::RecoveryMode,
    pub blocks_retained_limit: usize,
    pub blocks_output_cap_mib: usize,
    /// T14 (PLAN_v11217 §3.9): Blocks tab history-prune gate draft values
    /// (draft projections like the T13 fields above — never snapshot).
    pub blocks_history_max_age_days: u32,
    pub blocks_history_max_db_mb: u32,
    /// v1.13.0 (PLAN_v1.13.0_SPARKLE §WP2): Update tab draft tier (projection).
    pub update_tier: weft_core::config::UpdateCheckTier,
    /// v1.14.0 (PLAN_v1140 T1): reveal factor [0,1] — every pushed quad/text
    /// alpha is scaled by it (post-pass in `draw_phases`), so the panel
    /// fades in/out with the open/close animation.
    pub reveal: f32,
}

/// Command Palette rendering parameters (v0.7).
// v1.15.1: Copy lets the warmup pass `*p` into
// `OverlayContent::CommandPalette::warm_chars` (single char source — all
// fields are shared refs / plain ints).
#[derive(Clone, Copy)]
pub struct PaletteDrawParams<'a> {
    pub query: &'a str,
    pub entries: &'a [PaletteEntryView<'a>],
    pub selection: usize,
    /// v1.13.17 S2: mouse-hovered results row (`None` = no hover). Drives the
    /// shared `CommandSurfaceRowState::hovered` background; never affects the
    /// keyboard `selection`.
    pub hovered_row: Option<usize>,
    /// Variable-fill form (Some = form mode, None = search mode).
    pub form: Option<&'a PaletteFormView<'a>>,
    /// Sub-mode banner text (e.g. "New workflow — name:", "Edit deploy:",
    /// "Delete 'sync'? (Enter/Esc)"). Empty string = normal search mode.
    pub banner: &'a str,
    /// Input buffer content for sub-modes (create/edit).
    pub submode_input: &'a str,
    /// v1.8.4: IME preedit text for the palette input (both Search and
    /// banner submodes). Rendered inline after the input buffer.
    pub ime_preedit: &'a str,
    pub ime_preedit_cursor: Option<(usize, usize)>,
    /// v1.14.0 (PLAN_v1140 T1): reveal factor [0,1] — every pushed quad/text
    /// alpha is scaled by it (post-pass in `draw_phases`), so the palette
    /// fades in/out with the open/close animation.
    pub reveal: f32,
}

/// A palette entry, rendered in the dropdown.
#[derive(Clone, Copy)] // v1.15.1: required by PaletteDrawParams: Copy (warmup single-sourcing)
pub struct PaletteEntryView<'a> {
    pub label: &'a str,
    pub description: &'a str,
    pub kind_label: &'a str, // "Workflow" / "Builtin"
}

/// Form mode view for variable filling.
pub struct PaletteFormView<'a> {
    pub workflow_name: &'a str,
    pub fields: &'a [(String, String, bool)], // (name, value, is_current)
    pub current_field: usize,
}

/// Completion popup parameters, split out from `PromptDrawParams`. The popup
/// floats above the prompt input box; its anchor is the prompt box's top edge.
pub struct CompletionDrawParams<'a> {
    /// Tab-completion candidates (from `editor.completion_view()`).
    pub matches: &'a [Match],
    /// Currently highlighted candidate index.
    pub selected: usize,
    /// v1.13.17 S2: mouse-hovered candidate row (`None` = no hover).
    pub hovered: Option<usize>,
    /// The prompt input box's top y-coordinate in physical pixels. The popup
    /// is positioned directly above this anchor (matching the old behavior
    /// where `popup_bottom = box_y0` inside `build_prompt_vertices`).
    pub anchor_y: f32,
}

// ── Overlay layer & stack ─────────────────────────────────────────────

/// A single overlay layer in the stack.
pub struct OverlayLayer<'a> {
    pub kind: OverlayKind,
    pub z: OverlayZ,
    pub input_policy: OverlayInputPolicy,
    pub content: OverlayContent<'a>,
}

/// The complete set of active overlays for a frame, ordered by z (lowest =
/// bottom). Built fresh each frame by [`build_overlay_stack`].
pub struct OverlayStack<'a> {
    pub layers: Vec<OverlayLayer<'a>>,
}

impl<'a> OverlayStack<'a> {
    /// Iterate layers sorted by z-order (ascending = render bottom-to-top).
    pub fn layers_sorted(&self) -> impl Iterator<Item = &OverlayLayer<'a>> {
        // Layers are pushed in z-order during build, so stable order is
        // preserved. If we ever push out-of-order, sort here.
        self.layers.iter()
    }

    /// The topmost Modal overlay (if any) — it captures all keyboard input.
    pub fn topmost_modal(&self) -> Option<&OverlayLayer<'a>> {
        self.layers
            .iter()
            .filter(|l| l.input_policy == OverlayInputPolicy::Modal)
            .max_by_key(|l| l.z)
    }

    pub(crate) fn tui_preedit(&self) -> Option<TuiPreeditDrawParams<'a>> {
        self.layers.iter().find_map(|layer| match &layer.content {
            OverlayContent::TuiPreedit(params) => Some(*params),
            _ => None,
        })
    }
}

// ── Warm-up trait ─────────────────────────────────────────────────────

/// Collects characters that an overlay will render, so the glyph atlas can
/// pre-rasterize them before vertex building. Each `OverlayContent` variant
/// implements this to keep warm-up and rendering in sync.
pub trait OverlayWarmup {
    fn warm_chars(&self, missing: &mut HashSet<char>);
}

impl OverlayWarmup for OverlayContent<'_> {
    fn warm_chars(&self, missing: &mut HashSet<char>) {
        match self {
            OverlayContent::HistoryPanel(p) => {
                missing.extend("Search:".chars());
                missing.extend(p.query.chars());
            }
            OverlayContent::TuiPreedit(p) => {
                missing.extend(p.text.chars());
            }
            OverlayContent::Prompt(p) => {
                missing.extend("❯ ".chars());
                if let Some(cwd) = p.cwd {
                    missing.extend(cwd.chars());
                }
                for line in p.lines {
                    missing.extend(line.chars());
                }
                if let Some(preedit) = p.preedit {
                    missing.extend(preedit.chars());
                }
                if let Some((q, sel)) = p.search {
                    missing.extend("search: ".chars());
                    missing.extend(q.chars());
                    if let Some(m) = sel {
                        missing.extend(m.chars());
                    }
                }
                missing.extend("⏎⇧⌃·RunNewline".chars());
            }
            OverlayContent::Completion(c) => {
                missing.extend(['📁', '📄', '»']);
                for m in c.matches {
                    missing.extend(m.label.chars());
                }
            }
            OverlayContent::CommandPalette(p) => {
                missing.extend(p.query.chars());
                for e in p.entries {
                    missing.extend(e.label.chars());
                    missing.extend(e.description.chars());
                    missing.extend(e.kind_label.chars());
                }
                missing.extend("Workflow Builtin — 填写参数 Enter 下一项 Esc".chars());
                // v1.15.1: form submode — the workflow name and each field's
                // name/value are rendered by the paint path (palette.rs), and
                // CJK workflow names / field values were the last char source
                // missing from this arm.
                if let Some(f) = p.form {
                    missing.extend(f.workflow_name.chars());
                    for (name, value, _) in f.fields {
                        missing.extend(name.chars());
                        missing.extend(value.chars());
                    }
                }
                // v1.8.4: warm up preedit + submode input chars.
                if !p.banner.is_empty() {
                    missing.extend(p.banner.chars());
                }
                missing.extend(p.submode_input.chars());
                if !p.ime_preedit.is_empty() {
                    missing.extend(p.ime_preedit.chars());
                }
            }
            OverlayContent::Settings(s) => {
                // F5: sidebar category labels + status text + theme names + keybinding strings.
                // v1.11.0: "Advanced" removed from the warmup — the tab is
                // hidden from the sidebar (see SettingsTab::ALL).
                // v1.12.19: Blocks tab + Terminal's Session recovery row.
                missing.extend(
                    "Settings Appearance Terminal Blocks Input Keybindings Window Local AI Update"
                        .chars(),
                );
                missing.extend(
                    "Theme: Font: Size: Line: Opacity Padding Scrollback Lines Variant: Width Height Sidebar Submit Debug Experimental Conflict restart Semantic: On Off Enabled: Model: URL: Tokens: Timeout: Cmd Generation: Error Diagnosis: Test Connection Connected models Failed Not tested Testing Session recovery: Retained limit: Output cap: Unlimited MiB applies on next launch Ask after unexpected quit Auto-restore without prompting Skip crash-recovery prompt 0 keeps every block in memory — raise only with care Check: Daily Manual Off Status: Sparkle framework available unavailable Now ▶"
                        .chars(),
                );
                // v1.0 fix: warm up the actual footer glyphs. The footer
                // now uses Unicode symbols ⏎ (U+23CE), ⇥ (U+21E5), ⌘ (U+2318)
                // which are not otherwise present in the atlas — without
                // warming they render as blank cells.
                // v1.0 S1-c/S2: added ←→ (U+2190/U+2192) for the adjust hint
                // and ⚠ (U+26A0) for the save-error banner.
                missing.extend("↑↓⏎⇥⌘←→esc navigate apply switch adjust close save".chars());
                missing.insert('\u{26a0}');
                missing.insert('\u{25cf}'); // ● current-theme marker
                missing.insert('\u{21bb}'); // ↻ restart-required badge
                missing.extend(s.theme_name.chars());
                missing.extend(s.font_family.chars());
                if let Some(err) = s.error {
                    missing.extend(err.chars());
                }
                for t in s.themes {
                    missing.extend(t.label.chars());
                }
                for kb in s.keybindings {
                    missing.extend(kb.action.chars());
                    missing.extend(kb.binding.chars());
                }
                // v1.0 Logo: warm all variant labels (Cool/Warm/Light/Transparent
                // + parenthetical descriptions) so the Appearance category renders correctly.
                for v in weft_core::config::LogoVariant::ALL {
                    missing.extend(v.label().chars());
                }
                // v1.5.1: profile toolbar glyphs: "Base" label, profile names,
                // and the +/− buttons. The minus is U+2212 (not ASCII hyphen)
                // so it must be warmed explicitly.
                missing.extend("Base+".chars());
                missing.insert('\u{2212}'); // − minus sign for delete button
                for p in s.profiles {
                    missing.extend(p.name.chars());
                }
                // v1.8.3: LocalAi tab — warm dynamic strings (model name,
                // base URL, connection status, discovered model names).
                missing.extend(s.ai.model.chars());
                missing.extend(s.ai.base_url.chars());
                missing.extend(s.ai.connection_status.chars());
                for m in s.ai.models {
                    missing.extend(m.chars());
                }
            }
        }
    }
}

/// A rectangular region that responds to mouse input, tagged with its target.
/// Produced by the renderer during vertex building, consumed by the app's
/// mouse handler.
pub type HitRegion = crate::scene::HitRegion<HitTarget>;

/// What a hit region refers to — determines the action taken on click.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitTarget {
    /// A foldable block's command line (click toggles collapse).
    BlockFold(BlockId),
    /// F3-1: Block header hover-action "copy command" button.
    BlockActionCopy(BlockId),
    /// F3-1: Block header hover-action "toggle fold" button.
    BlockActionFold(BlockId),
    /// v1.8.2: Block header hover-action "diagnose failure" button.
    /// Only rendered for failed blocks (non-zero; 130/141 excluded as
    /// user-cancel/SIGPIPE via `classify_exit`) when AI is configured.
    BlockActionDiagnose(BlockId),
    /// v1.8.2: Close button on the AI diagnose panel rendered below a
    /// failed block's output. Clicking it clears `block_diagnose_state`
    /// for that block and removes the panel.
    BlockDiagnoseClose(BlockId),
    /// A completion popup row (click accepts candidate).
    CompletionItem(usize),
    /// Completion popup right border (drag to resize width) — v0.7 W2b.
    CompletionResizeWidth,
    /// Completion popup top border (drag to resize height) — v0.7 W2b.
    CompletionResizeHeight,
    /// F3-3: Sidebar right-edge resize handle (drag to adjust sidebar width).
    SidebarResize,
    // v0.7预留：
    // PaletteItem(usize),
    // PaletteResizeWidth,
    // ContextMenuItem(usize),
}

#[cfg(test)]
#[path = "overlay/tests.rs"]
mod tests;
