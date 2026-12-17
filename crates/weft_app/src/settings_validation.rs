//! Pure Settings draft validation shared by the controller and tests.

use std::collections::{HashMap, HashSet};

use font_kit::family_name::FamilyName;
use font_kit::properties::Properties;
use font_kit::source::SystemSource;
use weft_core::config::{
    Action, Config, ConfigSectionMask, EditorConfig, FontConfig, PasteConfig, RecoveryMode,
    PASTE_SIZE_TIERS_KIB, SCROLLBACK_MAX_LINES, SCROLLBACK_MIN_LINES, SIDEBAR_MAX_WIDTH,
    SIDEBAR_MIN_WIDTH,
};
use weft_core::input::{KeyCode, Modifiers};

pub(crate) type FieldError = (String, String);

const PROGRAMMING_FONT_FAMILIES: &[&str] = &[
    "Menlo",
    "Hack",
    "JetBrains Mono",
    "SF Mono",
    "Monaco",
    "Fira Code",
    "Cascadia Mono",
    "Cascadia Code",
    "Iosevka",
    "Berkeley Mono",
    "MesloLGS NF",
    "Hack Nerd Font Mono",
    "Source Code Pro",
    "IBM Plex Mono",
    "Ubuntu Mono",
    "Courier New",
];

fn filtered_programming_fonts(
    current: &str,
    mut is_available: impl FnMut(&str) -> bool,
) -> Vec<String> {
    let mut families: Vec<String> = PROGRAMMING_FONT_FAMILIES
        .iter()
        .copied()
        .filter(|family| *family == "Menlo" || *family == current || is_available(family))
        .map(str::to_owned)
        .collect();
    if !current.is_empty() && !families.iter().any(|family| family == current) {
        families.push(current.to_owned());
    }
    families
}

pub(crate) fn available_programming_fonts(current: &str) -> Vec<String> {
    let source = SystemSource::new();
    filtered_programming_fonts(current, |family| {
        source
            .select_best_match(&[FamilyName::Title(family.to_owned())], &Properties::new())
            .is_ok()
    })
}

pub(crate) fn runtime_font_config(config: &FontConfig) -> FontConfig {
    let defaults = FontConfig::default();
    let mut safe = config.clone();
    if !(8.0..=24.0).contains(&safe.size) {
        safe.size = defaults.size;
    }
    if !(1.0..=1.5).contains(&safe.line_height) {
        safe.line_height = defaults.line_height;
    }
    safe
}

pub(crate) fn runtime_scaled_font_config(config: &FontConfig, scale: f32) -> FontConfig {
    let mut safe = runtime_font_config(config);
    let scale = if (0.5..=3.0).contains(&scale) {
        scale
    } else {
        1.0
    };
    safe.size *= scale;
    safe
}

pub(crate) fn runtime_atlas_font_config(config: &FontConfig) -> FontConfig {
    let mut safe = config.clone();
    if !(4.0..=72.0).contains(&safe.size) {
        safe.size = FontConfig::default().size;
    }
    if !(1.0..=1.5).contains(&safe.line_height) {
        safe.line_height = FontConfig::default().line_height;
    }
    safe
}

pub(crate) fn runtime_opacity(opacity: f32) -> f32 {
    if (0.5..=1.0).contains(&opacity) {
        opacity
    } else {
        1.0
    }
}

pub(crate) fn runtime_minimum_contrast(minimum_contrast: f32) -> f32 {
    if minimum_contrast.is_finite() {
        minimum_contrast.clamp(1.0, 12.0)
    } else {
        weft_core::config::ThemeConfig::default().minimum_contrast
    }
}

pub(crate) fn runtime_sidebar_width(width: Option<f32>) -> Option<f32> {
    width.filter(|value| (SIDEBAR_MIN_WIDTH..=SIDEBAR_MAX_WIDTH).contains(value))
}

/// v1.11.1 (PLAN_v1111 §4.2): clamp a hand-edited `[paste]` section to safe
/// runtime values. A `size_threshold_kib` outside the legal tier list
/// (hand-edited TOML — the Settings row only cycles the six documented
/// steps) falls back to 16 KiB instead of being rejected, matching the
/// fallback-not-reject philosophy of `runtime_font_config`.
pub(crate) fn runtime_paste_config(config: &PasteConfig) -> PasteConfig {
    let mut safe = config.clone();
    if !PASTE_SIZE_TIERS_KIB.contains(&safe.size_threshold_kib) {
        safe.size_threshold_kib = weft_core::input::DEFAULT_PASTE_SIZE_THRESHOLD_KIB;
    }
    safe
}

/// v1.11.1 (PLAN_v1111 §4.6): next `size_threshold_kib` after cycling `delta`
/// steps through the six legal tiers. An out-of-tier stored value (hand-edited
/// TOML) re-anchors at the default tier first so the cycle stays predictable.
pub(crate) fn cycled_paste_threshold(current_kib: u32, delta: i32) -> u32 {
    let tiers = PASTE_SIZE_TIERS_KIB;
    let idx = tiers
        .iter()
        .position(|tier| *tier == current_kib)
        .unwrap_or_else(|| {
            tiers
                .iter()
                .position(|tier| *tier == weft_core::input::DEFAULT_PASTE_SIZE_THRESHOLD_KIB)
                .unwrap_or(0)
        });
    let next = (idx as i32 + delta).rem_euclid(tiers.len() as i32) as usize;
    tiers[next]
}

/// v1.11.5 (PLAN_v1115 §M8): legal Settings cycles for the Advanced page.
/// Notify threshold tiers (seconds, X7). An out-of-tier stored value
/// (hand-edited TOML, e.g. 45) re-anchors at the default (30) so the cycle
/// stays predictable.
pub(crate) const NOTIFY_THRESHOLD_TIERS_SECS: [u64; 4] = [10, 30, 60, 120];

/// v1.11.5 (PLAN_v1115 §M8, reviewer P2-5): single source for the Advanced
/// tab's row count (4 legacy rows + 4 notification/clipboard rows). Every
/// site that lays out, paints, hit-tests, or key-navigates the tab must
/// consume THIS — numeric literals drifted across five call sites were the
/// exact coupling hazard F15 warned about.
pub(crate) const ADVANCED_ROW_COUNT: usize = 8;

/// v1.11.5 (PLAN_v1115 §M8): next notify threshold after cycling `delta`
/// steps through the four tiers (10s/30s/60s/120s).
pub(crate) fn cycled_notify_threshold(current_secs: u64, delta: i32) -> u64 {
    let idx = NOTIFY_THRESHOLD_TIERS_SECS
        .iter()
        .position(|tier| *tier == current_secs)
        .unwrap_or(1); // 30 = default tier
    let next = (idx as i32 + delta).rem_euclid(NOTIFY_THRESHOLD_TIERS_SECS.len() as i32) as usize;
    NOTIFY_THRESHOLD_TIERS_SECS[next]
}

/// v1.11.5 (PLAN_v1115 §M8): next OSC 52 mode after cycling `delta` steps
/// through the three states (default → off → unrestricted). `unrestricted`
/// carries the silent-read warning in the UI rendering, not here.
pub(crate) fn cycled_osc52_mode(
    current: weft_core::config::Osc52Mode,
    delta: i32,
) -> weft_core::config::Osc52Mode {
    use weft_core::config::Osc52Mode;
    const MODES: [Osc52Mode; 3] = [Osc52Mode::Default, Osc52Mode::Off, Osc52Mode::Unrestricted];
    let idx = MODES.iter().position(|m| *m == current).unwrap_or(0);
    let next = (idx as i32 + delta).rem_euclid(MODES.len() as i32) as usize;
    MODES[next]
}

/// v1.11.1 (PLAN_v1111 §4.6): the Input page's paste-protection values,
/// grouped so the (already huge) `SettingsDrawParams` /
/// `build_overlay_stack` signatures gain one member instead of three.
#[derive(Clone, Copy)]
pub(crate) struct PasteRowsView {
    pub confirm_large: bool,
    pub confirm_control_chars: bool,
    pub size_threshold_kib: u32,
}

/// v1.11.1 (PLAN_v1111 §4.6): the Input page's five (label, value) rows in
/// display order — the read model whose indices match `adjust_input_row`'s
/// write mapping (asserted together in the tests below).
pub(crate) fn input_page_row_values(
    submit_on_ctrl_enter: bool,
    smart_select: bool,
    paste: PasteRowsView,
) -> [(&'static str, String); 5] {
    let on_off = |on: bool| if on { "On" } else { "Off" };
    [
        (
            "Submit on Ctrl+Enter:",
            on_off(submit_on_ctrl_enter).to_string(),
        ),
        ("Smart Select:", on_off(smart_select).to_string()),
        (
            "Confirm large paste:",
            on_off(paste.confirm_large).to_string(),
        ),
        (
            "Confirm control-char paste:",
            on_off(paste.confirm_control_chars).to_string(),
        ),
        (
            "Paste size threshold:",
            format!("{} KiB", paste.size_threshold_kib),
        ),
    ]
}

/// v1.11.1 (PLAN_v1111 §4.6): adjust the Settings Input-page row `row` by
/// `delta`. Rows 0-1 are the `[editor]` toggles; rows 2-3 are the `[paste]`
/// confirmation toggles; row 4 cycles the size threshold through the legal
/// tiers. Returns the config section to mark dirty, or `None` when the row is
/// unknown or the value did not change.
pub(crate) fn adjust_input_row(
    editor: &mut EditorConfig,
    paste: &mut PasteConfig,
    row: usize,
    delta: i32,
) -> Option<ConfigSectionMask> {
    let toggle = |value: &mut bool| {
        let next = directional_bool(*value, delta);
        if next != *value {
            *value = next;
            true
        } else {
            false
        }
    };
    match row {
        0 => toggle(&mut editor.submit_on_ctrl_enter).then_some(ConfigSectionMask::EDITOR),
        1 => toggle(&mut editor.smart_select).then_some(ConfigSectionMask::EDITOR),
        2 => toggle(&mut paste.confirm_large).then_some(ConfigSectionMask::PASTE),
        3 => toggle(&mut paste.confirm_control_chars).then_some(ConfigSectionMask::PASTE),
        4 => {
            let next = cycled_paste_threshold(paste.size_threshold_kib, delta);
            if next != paste.size_threshold_kib {
                paste.size_threshold_kib = next;
                Some(ConfigSectionMask::PASTE)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// v1.12.19 (PLAN_v11217 §3.8 T13a/T13c): adjust the Settings Terminal-page
/// row `row` by `delta` — the write-model twin of the page's painted rows,
/// mirroring [`adjust_input_row`] so the mapping stays headless-tested.
/// Rows 0-3 are the legacy scrollback / padding X / padding Y / contrast
/// rows (row 0's clamp now uses the io-layer constants — T13c); row 4 is
/// the Session recovery cycle. Returns the config section to mark dirty,
/// or `None` for an unknown row.
pub(crate) fn adjust_terminal_row(
    scrollback_lines: &mut usize,
    padding_x: &mut u32,
    padding_y: &mut u32,
    minimum_contrast: &mut f32,
    recovery: &mut RecoveryMode,
    row: usize,
    delta: i32,
) -> Option<ConfigSectionMask> {
    match row {
        0 => {
            // Scrollback: ±1000 lines, clamped to the io-layer range
            // (T13c: the old [1_000, 100_000] range fought the 100..=1M
            // load clamp and tripped the validator above 100k).
            *scrollback_lines = ((*scrollback_lines as i64).saturating_add(delta as i64 * 1000))
                .clamp(SCROLLBACK_MIN_LINES as i64, SCROLLBACK_MAX_LINES as i64)
                as usize;
            Some(ConfigSectionMask::SCROLLBACK)
        }
        1 => {
            // Padding X: ±1 cell, clamped to [0, 20].
            *padding_x = ((*padding_x as i32 + delta).max(0) as u32).min(20);
            Some(ConfigSectionMask::WINDOW)
        }
        2 => {
            // Padding Y: ±1 cell, clamped to [0, 20].
            *padding_y = ((*padding_y as i32 + delta).max(0) as u32).min(20);
            Some(ConfigSectionMask::WINDOW)
        }
        3 => {
            *minimum_contrast = adjust_finite_value(*minimum_contrast, delta, 0.5, 1.0, 12.0, 7.0);
            Some(ConfigSectionMask::THEME)
        }
        4 => {
            *recovery = cycled_recovery_mode(*recovery, delta);
            Some(ConfigSectionMask::SESSION)
        }
        _ => None,
    }
}

/// v1.12.19 (PLAN_v11217 §3.8 T13a): what the startup recovery path does
/// when an unclean-shutdown snapshot exists. Pure decision core for
/// `recovery_controller::run_startup_recovery` — headless-tested below; the
/// controller only performs the parked-snapshot state machine the gate
/// prescribes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RecoveryGate {
    /// Show the deferred recovery prompt (factory behavior).
    Prompt,
    /// Skip the prompt; apply `RecoveryChoice::Restore` synchronously.
    AutoRestore,
    /// Skip the prompt; apply `RecoveryChoice::Ignore` synchronously (the
    /// snapshot is superseded by the current session's auto-snapshot, never
    /// deleted — permanent deletion stays a manual action).
    NeverIgnore,
}

/// v1.12.19 (PLAN_v11217 §3.8 T13a): map the user's `[session].recovery`
/// setting onto the startup-recovery action.
pub(crate) fn recovery_gate(mode: RecoveryMode) -> RecoveryGate {
    match mode {
        RecoveryMode::Ask => RecoveryGate::Prompt,
        RecoveryMode::Auto => RecoveryGate::AutoRestore,
        RecoveryMode::Never => RecoveryGate::NeverIgnore,
    }
}

/// v1.12.19 (PLAN_v11217 §3.8 T13a): Terminal-tab value labels for the
/// Session recovery cycle row. Wording note: `never` still performs the
/// NORMAL session-tab restore on launch — it only skips the crash-recovery
/// prompt — so the label must not suggest "fresh start".
pub(crate) fn recovery_mode_label(mode: RecoveryMode) -> &'static str {
    match mode {
        RecoveryMode::Ask => "Ask after unexpected quit",
        RecoveryMode::Auto => "Auto-restore without prompting",
        RecoveryMode::Never => "Skip crash-recovery prompt",
    }
}

/// v1.12.19 (PLAN_v11217 §3.8 T13a): next recovery mode after cycling
/// `delta` steps through ask → auto → never (wraps both ways; out-of-list
/// stored values cannot occur — `RecoveryMode::parse` is never-fail).
pub(crate) fn cycled_recovery_mode(current: RecoveryMode, delta: i32) -> RecoveryMode {
    const MODES: [RecoveryMode; 3] = [RecoveryMode::Ask, RecoveryMode::Auto, RecoveryMode::Never];
    let idx = MODES.iter().position(|m| *m == current).unwrap_or(0);
    let next = (idx as i32 + delta).rem_euclid(MODES.len() as i32) as usize;
    MODES[next]
}

/// v1.12.19 (PLAN_v11217 §3.8 T13b): upper bound for the Settings
/// "Retained limit" row. NEW bound owned by this plan (there is no existing
/// constant — the load path deliberately does not clamp `retained_limit`,
/// the v1.11.2 power-user semantics); 20 000 blocks ≈ 10x the default cap.
pub(crate) const BLOCKS_RETAINED_LIMIT_MAX: usize = 20_000;

/// T14 (PLAN_v11217 §3.9): UI-step ceiling for the "History max age" row —
/// 10 years of days. Hand-edited TOML may exceed it (the prune math is
/// saturating), but ←/→ stops here.
pub(crate) const BLOCKS_HISTORY_MAX_AGE_DAYS_MAX: u32 = 3_650;

/// T14 (PLAN_v11217 §3.9): UI-step ceiling for the "History max size" row —
/// 64 GiB in MiB. Hand-edited TOML may exceed it; ←/→ stops here.
pub(crate) const BLOCKS_HISTORY_MAX_DB_MB_MAX: u32 = 65_536;

/// T14 (PLAN_v11217 §3.9): selectable-row count per Settings tab, extracted
/// from `App::settings_tab_row_count` so the Blocks-tab bump is
/// headless-tested (a missed bump leaves row 3 key-selectable yet
/// unclickable/unpaintable — the T13a silent-site lesson). The two
/// caller-computed dynamic counts (Appearance theme list, Keybindings
/// views) arrive as parameters.
pub(crate) fn settings_tab_row_count(
    tab: crate::overlay::SettingsTab,
    appearance_rows: usize,
    keybinding_rows: usize,
) -> usize {
    use crate::overlay::SettingsTab;
    match tab {
        // Theme list + Variant + Font + Size + Line + Opacity + Semantic toggle.
        SettingsTab::Appearance => appearance_rows,
        // v1.12.19 (T13a): 4 legacy rows + the Session recovery row.
        SettingsTab::Terminal => 5,
        // v1.12.19 (T13b): Retained limit + Output cap; T14 (§3.9): History
        // max age + History max size.
        SettingsTab::Blocks => 4,
        // v1.11.1 (PLAN_v1111 §4.6): 2 editor rows + 3 paste rows.
        SettingsTab::Input => 5,
        SettingsTab::Keybindings => keybinding_rows,
        SettingsTab::Window => 3, // Width + Height + Sidebar Width.
        // v1.8.3: Enabled + Model + URL + Max Tokens + Timeout +
        // Cmd Generation + Error Diagnosis + Test Connection.
        SettingsTab::LocalAi => 8,
        // v1.13.0 (PLAN_v1.13.0_SPARKLE §WP2): Check tier + Status +
        // Check Now (action button).
        SettingsTab::Update => 3,
        // v1.11.5 (PLAN_v1115 §M8): 4 rows added (Notify Enabled /
        // Threshold / Notify Sound / OSC52 Clipboard); Import/Export
        // stay at rows 2/3 so the v1.5.2 Enter mapping never moves.
        SettingsTab::Advanced => ADVANCED_ROW_COUNT,
    }
}

/// v1.20.21: the mouse-control class of a Settings content row. Drives the
/// Scene sub-target registration (Number/Enum/Bool rows get right-edge
/// steppers + a value zone), the hover affordance and the click mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ControlKind {
    /// Numeric step row (±step via `adjust_settings_value`).
    Number,
    /// List-cycle row (Logo/Font/Model/tiers — +1 wraps to the next entry).
    Enum,
    /// Boolean row (`directional_bool`; the mouse value-zone derives its
    /// delta from the current value so a click toggles).
    Bool,
    /// Action button row (Import/Export/Test Connection/Check Now) —
    /// dedicated targets, never steppers.
    Action,
    /// Display-only row (URL, Update status, Keybindings list, Advanced
    /// placeholders) — no sub-zones, click selects only.
    ReadOnly,
    /// Appearance theme pick-list rows (click applies via
    /// `apply_settings_selection`; no steppers).
    Pick,
}

impl ControlKind {
    /// True when the row carries the right-edge stepper affordance
    /// (◀▶ migrate target: value/enum/boolean adjustment rows only).
    pub(crate) fn is_adjustable(self) -> bool {
        matches!(
            self,
            ControlKind::Number | ControlKind::Enum | ControlKind::Bool
        )
    }
}

/// v1.20.21: the full 8-tab × all-rows control-kind table (the mouse twin
/// of `adjust_settings_value`'s dispatch + the action-row targets). The
/// Appearance offset is dynamic (theme rows shift the adjustment rows), so
/// the caller passes `visible_appearance_theme_count` — drift is pinned by
/// the tests module (each arm mirrors the `adjust_*_row` mapping it feeds).
pub(crate) fn row_control_kind(
    tab: crate::overlay::SettingsTab,
    row: usize,
    appearance_theme_count: usize,
) -> ControlKind {
    use crate::overlay::SettingsTab;
    match tab {
        SettingsTab::Appearance => {
            if row < appearance_theme_count {
                return ControlKind::Pick;
            }
            match row - appearance_theme_count {
                0..=1 => ControlKind::Enum,   // Logo Variant / Font family
                2..=4 => ControlKind::Number, // Size / Line height / Opacity
                5 => ControlKind::Bool,       // Semantic output toggle
                _ => ControlKind::ReadOnly,
            }
        }
        // adjust_terminal_row: rows 0-3 numeric (scrollback/padding×2/
        // contrast), row 4 the Session recovery cycle.
        SettingsTab::Terminal => match row {
            0..=3 => ControlKind::Number,
            4 => ControlKind::Enum,
            _ => ControlKind::ReadOnly,
        },
        // adjust_blocks_row: all four rows numeric steps.
        SettingsTab::Blocks => match row {
            0..=3 => ControlKind::Number,
            _ => ControlKind::ReadOnly,
        },
        // adjust_input_row: rows 0-3 toggles, row 4 the paste-threshold tier.
        SettingsTab::Input => match row {
            0..=3 => ControlKind::Bool,
            4 => ControlKind::Enum,
            _ => ControlKind::ReadOnly,
        },
        // Read-only binding list — ←/→ has no meaning here either.
        SettingsTab::Keybindings => ControlKind::ReadOnly,
        // Window width/height/sidebar width — numeric steps.
        SettingsTab::Window => match row {
            0..=2 => ControlKind::Number,
            _ => ControlKind::ReadOnly,
        },
        // LocalAi: 0 enable toggle, 1 model cycle, 2 URL (read-only), 3-4
        // numeric, 5-6 toggles, 7 the Test Connection action.
        SettingsTab::LocalAi => match row {
            0 | 5 | 6 => ControlKind::Bool,
            1 => ControlKind::Enum,
            2 => ControlKind::ReadOnly,
            3 | 4 => ControlKind::Number,
            7 => ControlKind::Action,
            _ => ControlKind::ReadOnly,
        },
        // Update: 0 tier cycle, 1 status display, 2 the Check Now action.
        SettingsTab::Update => match row {
            0 => ControlKind::Enum,
            1 => ControlKind::ReadOnly,
            2 => ControlKind::Action,
            _ => ControlKind::ReadOnly,
        },
        // Advanced: 0-1 placeholders, 2-3 Import/Export actions, 4 toggle,
        // 5 threshold cycle, 6 sound toggle, 7 OSC52 3-state cycle.
        SettingsTab::Advanced => match row {
            0 | 1 => ControlKind::ReadOnly,
            2 | 3 => ControlKind::Action,
            4 | 6 => ControlKind::Bool,
            5 | 7 => ControlKind::Enum,
            _ => ControlKind::ReadOnly,
        },
    }
}

/// v1.20.21: the current value of a Bool-kind row, read off the draft (the
/// mouse value-zone derives its `directional_bool` delta from this — a
/// fixed +1 could never turn a row off, review P1-2). `None` when the row
/// is not a Bool row (callers re-check via [`row_control_kind`]).
pub(crate) fn settings_row_bool_value(
    draft: &Config,
    tab: crate::overlay::SettingsTab,
    row: usize,
    appearance_theme_count: usize,
) -> Option<bool> {
    use crate::overlay::SettingsTab;
    if row_control_kind(tab, row, appearance_theme_count) != ControlKind::Bool {
        return None;
    }
    match tab {
        SettingsTab::Appearance => Some(draft.theme.semantic_output_enabled()),
        SettingsTab::Input => match row {
            0 => Some(draft.editor.submit_on_ctrl_enter),
            1 => Some(draft.editor.smart_select),
            2 => Some(draft.paste.confirm_large),
            3 => Some(draft.paste.confirm_control_chars),
            _ => None,
        },
        SettingsTab::LocalAi => match row {
            0 => Some(draft.ai.is_configured()),
            5 => Some(draft.ai.enable_command_generation),
            6 => Some(draft.ai.enable_error_diagnosis),
            _ => None,
        },
        SettingsTab::Advanced => match row {
            4 => Some(draft.notifications.enabled),
            6 => Some(draft.notifications.sound),
            _ => None,
        },
        _ => None,
    }
}

/// v1.20.21: the ValueZone click delta for a content row — the pure decision
/// core of the mouse mapping (the `mouse_press/settings.rs` arm applies it
/// through the SAME `adjust_settings_value` the keyboard ←/→ uses).
///
/// - Bool rows: derived from the CURRENT value (`directional_bool(current,
///   delta)` is `on` for every positive delta — a fixed +1 could never turn
///   a row off, review P1-2). on → −1, off/unknown → +1.
/// - Number/Enum rows: +1 (数值点值区=步进 +1 / 枚举循环到下一项).
/// - Non-adjustable rows never register a ValueZone; the function still
///   returns the neutral +1 so the mapping is total.
pub(crate) fn value_zone_click_delta(
    draft: &Config,
    tab: crate::overlay::SettingsTab,
    row: usize,
    appearance_theme_count: usize,
) -> i32 {
    if row_control_kind(tab, row, appearance_theme_count) == ControlKind::Bool
        && settings_row_bool_value(draft, tab, row, appearance_theme_count) == Some(true)
    {
        -1
    } else {
        1
    }
}

/// v1.12.19 (PLAN_v11217 §3.8 T13b): adjust the Settings Blocks-page row
/// `row` by `delta`. Row 0 is the per-tab in-memory retention cap
/// (±50, clamped 0..=[`BLOCKS_RETAINED_LIMIT_MAX`]; 0 disables retention);
/// row 1 is the retained-output cap in MiB (±1, clamped to the io-layer
/// `OUTPUT_CAP_MIN/MAX_MIB` range); T14 rows 2-3 are the SQLite history
/// prune gates (row 2 age ±30 days, row 3 budget ±128 MiB, both clamped at
/// 0 = Off on the floor and the T14 UI ceilings above). Returns the config
/// section to mark dirty, or `None` for an unknown row / an unchanged value.
pub(crate) fn adjust_blocks_row(
    retained_limit: &mut usize,
    output_cap_mib: &mut usize,
    history_max_age_days: &mut u32,
    history_max_db_mb: &mut u32,
    row: usize,
    delta: i32,
) -> Option<ConfigSectionMask> {
    let mask = ConfigSectionMask::BLOCKS;
    match row {
        0 => {
            let next = ((*retained_limit as i64) + delta as i64 * 50)
                .clamp(0, BLOCKS_RETAINED_LIMIT_MAX as i64) as usize;
            if next == *retained_limit {
                None
            } else {
                *retained_limit = next;
                Some(mask)
            }
        }
        1 => {
            let next = ((*output_cap_mib as i64) + delta as i64).clamp(
                weft_core::blocks::OUTPUT_CAP_MIN_MIB as i64,
                weft_core::blocks::OUTPUT_CAP_MAX_MIB as i64,
            ) as usize;
            if next == *output_cap_mib {
                None
            } else {
                *output_cap_mib = next;
                Some(mask)
            }
        }
        2 => {
            // Age gate: ±30 days, floor 0 (Off).
            let next = ((*history_max_age_days as i64) + delta as i64 * 30)
                .clamp(0, BLOCKS_HISTORY_MAX_AGE_DAYS_MAX as i64) as u32;
            if next == *history_max_age_days {
                None
            } else {
                *history_max_age_days = next;
                Some(mask)
            }
        }
        3 => {
            // Size gate: ±128 MiB, floor 0 (Off).
            let next = ((*history_max_db_mb as i64) + delta as i64 * 128)
                .clamp(0, BLOCKS_HISTORY_MAX_DB_MB_MAX as i64) as u32;
            if next == *history_max_db_mb {
                None
            } else {
                *history_max_db_mb = next;
                Some(mask)
            }
        }
        _ => None,
    }
}

pub(crate) fn adjust_finite_value(
    current: f32,
    delta: i32,
    step: f32,
    min: f32,
    max: f32,
    fallback: f32,
) -> f32 {
    let base = if current.is_finite() {
        current
    } else {
        fallback
    };
    (base + delta as f32 * step).clamp(min, max)
}

pub(crate) fn directional_bool(current: bool, delta: i32) -> bool {
    match delta.cmp(&0) {
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Equal => current,
    }
}

pub(crate) fn detect_keybinding_conflicts(
    views: &[crate::overlay::SettingsKeybindingView],
) -> HashSet<String> {
    let mut chord_actions: HashMap<&str, HashSet<&str>> = HashMap::new();
    for view in views {
        chord_actions
            .entry(view.binding.as_str())
            .or_default()
            .insert(view.action.as_str());
    }
    chord_actions
        .into_iter()
        .filter(|(_, actions)| actions.len() > 1)
        .map(|(chord, _)| chord.to_string())
        .collect()
}

fn push_float_range(errors: &mut Vec<FieldError>, label: &str, value: f32, min: f32, max: f32) {
    if !(min..=max).contains(&value) {
        errors.push((
            label.to_string(),
            format!("{value} is out of range [{min}, {max}]"),
        ));
    }
}

fn validate_keybindings(config: &Config, errors: &mut Vec<FieldError>) {
    let mut bindings: Vec<_> = config.keybindings.iter().collect();
    bindings.sort_by_key(|(left, _)| *left);
    let mut canonical: HashMap<(KeyCode, Modifiers), (&str, Action)> = HashMap::new();
    for (binding, action) in bindings {
        let Some(chord) = weft_core::config::parse_binding(binding) else {
            errors.push(("Keybindings".into(), format!("Invalid binding: {binding}")));
            continue;
        };
        if let Some((previous_binding, previous_action)) = canonical.get(&chord) {
            if previous_action != action {
                errors.push((
                    "Keybindings".into(),
                    format!("{previous_binding} conflicts with {binding}"),
                ));
            }
        } else {
            canonical.insert(chord, (binding.as_str(), *action));
        }
    }
}

pub(crate) fn validate_settings(config: &Config) -> Vec<FieldError> {
    let mut errors = Vec::new();
    push_float_range(&mut errors, "Font Size", config.font.size, 8.0, 24.0);
    push_float_range(
        &mut errors,
        "Line Height",
        config.font.line_height,
        1.0,
        1.5,
    );
    push_float_range(
        &mut errors,
        "Window Opacity",
        config.window.opacity,
        0.5,
        1.0,
    );
    push_float_range(
        &mut errors,
        "Minimum Contrast",
        config.theme.minimum_contrast,
        1.0,
        12.0,
    );
    // v1.12.19 (PLAN_v11217 §3.8 T13c): align the hard validation with the
    // io-layer clamp constants (100 / 1_000_000) — previously a legal
    // file-side value >100 000 opened the panel already in error, and the
    // ←/→ stepper stopped at the narrower 1_000..=100_000 range.
    if !(SCROLLBACK_MIN_LINES..=SCROLLBACK_MAX_LINES).contains(&config.scrollback.lines) {
        errors.push((
            "Scrollback".into(),
            format!("Must be {SCROLLBACK_MIN_LINES}–{SCROLLBACK_MAX_LINES} lines"),
        ));
    }
    if config.window.padding_x > 20 {
        errors.push(("Padding X".into(), "Must be at most 20 cells".into()));
    }
    if config.window.padding_y > 20 {
        errors.push(("Padding Y".into(), "Must be at most 20 cells".into()));
    }
    if !(400..=4_000).contains(&config.window.width) {
        errors.push(("Window Width".into(), "Must be 400–4000 px".into()));
    }
    if !(300..=4_000).contains(&config.window.height) {
        errors.push(("Window Height".into(), "Must be 300–4000 px".into()));
    }
    if let Some(width) = config.window.sidebar_width {
        push_float_range(
            &mut errors,
            "Sidebar Width",
            width,
            SIDEBAR_MIN_WIDTH,
            SIDEBAR_MAX_WIDTH,
        );
    }
    validate_keybindings(config, &mut errors);
    errors
}

#[cfg(test)]
#[path = "settings_validation/tests.rs"]
mod tests;
