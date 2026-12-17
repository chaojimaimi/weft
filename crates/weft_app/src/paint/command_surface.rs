// arch-gate: allow-over-800
// F4 command_surface: shell + row + state + keyboard + focus restore.
// All pieces are pure functions with unit tests; splitting would scatter
// one cohesive API across files. ~30 tests account for ~460 lines.
//! F4: Shared shell, row, state and keyboard protocol for command surfaces.
//!
//! Completion, Command Palette, Find and ContextMenu all render a floating
//! popup with the same visual language: drop shadow + tinted background +
//! 1px border + optional resize handles, plus a list of rows that respond to
//! hover/selected/disabled states. This module collects those shared pieces
//! so every surface paints them the same way and responds to the keyboard
//! with the same Up/Down/PageUp/PageDown/Enter/Esc/Tab contract.
//!
//! The shell/row builders are **pure vertex emitters** — they take a
//! `&mut Vec<f32>` and the resolved colors, and push raw vertex data. They
//! do not depend on `MetalRenderer` so they can be unit-tested without a
//! GPU. Text rasterization stays on the renderer (it needs the glyph atlas).
//!
//! See `docs/FRONTEND_DESIGN_OPTIMIZATION_PLAN.md` §4.5/4.6/4.9.

use crate::layout::Rect;
use crate::paint::primitives::{push_quad, push_rounded_rect, push_triangle};
use crate::scene::FocusId;
use weft_core::input::{KeyCode, Modifiers};

// ── Shell ──────────────────────────────────────────────────────────────

/// Visual configuration for a command-surface shell. Built by each surface
/// from its own layout + the active theme, then handed to
/// [`build_command_surface_shell`] to emit the shared background/border/shadow.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CommandSurfaceShell {
    /// Outer popup rectangle `[x0, y0, x1, y1]` in physical pixels.
    pub popup_rect: Rect,
    /// v1.14.0 (PLAN_v1140 T5): surface material tokens (radius + dual-layer
    /// shadow + border alpha), already resolved to physical px by the caller
    /// (`SurfaceTokens::*().scaled(scale).for_environment(..)`).
    pub tokens: crate::ui_tokens::SurfaceTokens,
    /// Whether to paint Warp-style resize handles on the top + right
    /// borders. Completion + Palette opt in; Find does not.
    pub with_resize_handles: bool,
    /// Border RGB (already normalized; alpha comes from the tokens).
    pub border_color: [f32; 4],
    /// Background RGBA (already normalized). Typically the theme background
    /// lifted by 8% toward white.
    pub bg_color: [f32; 4],
    /// UV rect sampling the space glyph (`mask = 0` → solid bg color).
    pub bg_uv: [f32; 4],
}

impl CommandSurfaceShell {
    /// Construct a shell with the canonical Weft styling: 8% lifted
    /// background, the token-derived border, and the given material tokens
    /// + resize-handle flag.
    ///
    /// The caller still picks `popup_rect` and `bg_uv` because those derive
    /// from the surface's layout + the renderer's glyph atlas.
    pub(crate) fn canonical(
        popup_rect: Rect,
        tokens: crate::ui_tokens::SurfaceTokens,
        with_resize_handles: bool,
        theme_bg: [f32; 4],
        bg_uv: [f32; 4],
    ) -> Self {
        let bg_color = crate::paint::color_math::lighten_to_white(theme_bg, 0.08);
        Self {
            popup_rect,
            tokens,
            with_resize_handles,
            border_color: [0.5, 0.5, 0.5, 1.0],
            bg_color,
            bg_uv,
        }
    }
}

/// Emit the shared shell (dual-layer soft shadow + rounded background +
/// rounded 1px border + optional resize handles) for a command surface.
/// Pure vertex emitter — pushes raw `f32` data into `verts`, no renderer
/// dependency.
///
/// v1.14.0 (PLAN_v1140 T5): the single hard 15% shadow quad + square 4-edge
/// border became the token-driven material — two rounded shadow layers
/// (ambient + key), then the rounded border stroke (outer rounded rect in
/// border color over-painted by an inset rounded rect in bg color), then
/// the rounded shell background. Geometry only — hit tests and resize
/// handles keep the original rect.
///
/// v1.20.20: `backdrop` 切口（方案 §4）。Glass 模式跳过 2 层阴影 + border
/// 覆盖块 + bg 填充（背景由 NSVisualEffectView 系统材质承担；保留 border
/// 覆盖块会变成整片半透明灰罩盖住玻璃），改用 `push_rounded_rect_ring`
/// 画 1px 真描边（focus ring 同款）；resize handles 保留（palette/
/// completion 拖拽调宽高的视觉锚）。Metal 模式逐字节不变（恒等协议，
/// 单元测试 3 锁定）。
pub(crate) fn build_command_surface_shell(
    verts: &mut Vec<f32>,
    shell: CommandSurfaceShell,
    backdrop: crate::glass_overlay::SurfaceBackdrop,
) {
    let [x0, y0, x1, y1] = shell.popup_rect;
    let tokens = shell.tokens;
    let border_color = [
        shell.border_color[0],
        shell.border_color[1],
        shell.border_color[2],
        tokens.border_alpha,
    ];

    match backdrop {
        crate::glass_overlay::SurfaceBackdrop::Glass => {
            // 玻璃域：无阴影（系统材质自带质感，双阴影会脏）、无 bg 填充，
            // 1px ring 真描边（外缘 = popup_rect，内缩 1px，圆角同 token）。
            crate::paint::primitives::push_rounded_rect_ring(
                verts,
                shell.popup_rect,
                tokens.radius,
                1.0,
                border_color,
                shell.bg_uv,
            );
        }
        crate::glass_overlay::SurfaceBackdrop::Metal => {
            // Dual-layer soft shadow (ambient occlusion + key light from
            // above).
            for layer in [tokens.ambient, tokens.key] {
                if layer.alpha <= 0.0 {
                    continue;
                }
                push_rounded_rect(
                    verts,
                    [
                        x0 - layer.expand,
                        y0 - layer.expand + layer.offset_y,
                        x1 + layer.expand,
                        y1 + layer.expand + layer.offset_y,
                    ],
                    tokens.radius + layer.expand,
                    [0.0, 0.0, 0.0, layer.alpha],
                    shell.bg_uv,
                );
            }

            // Rounded border stroke: outer rounded rect in border color, over-
            // painted by the bg-colored rounded rect inset 1px — the surviving
            // 1px rim follows the rounded outline.
            push_rounded_rect(
                verts,
                shell.popup_rect,
                tokens.radius,
                border_color,
                shell.bg_uv,
            );
            push_rounded_rect(
                verts,
                [x0 + 1.0, y0 + 1.0, x1 - 1.0, y1 - 1.0],
                (tokens.radius - 1.0).max(0.0),
                shell.bg_color,
                shell.bg_uv,
            );
        }
    }

    if shell.with_resize_handles {
        build_command_surface_resize_handles(verts, shell.popup_rect, shell.bg_uv);
    }
}

/// Emit Warp-style resize handles on the top + right borders. Pure vertex
/// emitter extracted from `MetalRenderer::draw_resize_handles` so any
/// command surface can opt in without depending on the renderer.
pub(crate) fn build_command_surface_resize_handles(
    verts: &mut Vec<f32>,
    popup_rect: Rect,
    bg_uv: [f32; 4],
) {
    let [x0, y0, x1, y1] = popup_rect;
    let handle_color = [0.55, 0.55, 0.55, 0.85];
    let s = 4.0_f32; // triangle half-size
    let gap = 6.0_f32; // gap between the two triangles (line length)

    // Right border: two triangles pointing inward (◀ ▶) + connecting line.
    let mid_y = (y0 + y1) / 2.0;
    let rx = x1;
    push_triangle(
        verts,
        [rx - s, mid_y - gap - s],
        [rx, mid_y - gap],
        [rx - s, mid_y - gap],
        handle_color,
        bg_uv,
    );
    push_triangle(
        verts,
        [rx - s, mid_y + gap + s],
        [rx, mid_y + gap],
        [rx - s, mid_y + gap],
        handle_color,
        bg_uv,
    );
    push_quad(
        verts,
        [rx - 1.5, mid_y - gap, rx, mid_y + gap],
        bg_uv,
        [0.0; 4],
        handle_color,
    );

    // Top border: two triangles pointing inward + connecting line.
    let mid_x = (x0 + x1) / 2.0;
    let ty = y0;
    push_triangle(
        verts,
        [mid_x - gap - s, ty],
        [mid_x - gap - s, ty + s],
        [mid_x - gap, ty + s / 2.0],
        handle_color,
        bg_uv,
    );
    push_triangle(
        verts,
        [mid_x + gap + s, ty],
        [mid_x + gap + s, ty + s],
        [mid_x + gap, ty + s / 2.0],
        handle_color,
        bg_uv,
    );
    push_quad(
        verts,
        [mid_x - gap, ty, mid_x + gap, ty + 1.5],
        bg_uv,
        [0.0; 4],
        handle_color,
    );
}

// ── Row ────────────────────────────────────────────────────────────────

/// Per-row visual state. Drives the background treatment. Multiple states
/// can be combined (e.g. a disabled row that happens to be selected still
/// renders as disabled). `disabled` wins over `selected`/`hovered`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CommandSurfaceRowState {
    pub selected: bool,
    pub hovered: bool,
    pub disabled: bool,
}

impl CommandSurfaceRowState {
    /// Effective background color for the row, derived from the theme.
    /// Returns `None` when the row has no special background (plain).
    pub(crate) fn background(self, theme_bg: [f32; 4], accent: [f32; 4]) -> Option<[f32; 4]> {
        if self.disabled {
            // Dim: blend theme_bg toward mid-gray so disabled rows read as
            // inert without disappearing against the popup background.
            return Some([
                theme_bg[0] * 0.6 + 0.2,
                theme_bg[1] * 0.6 + 0.2,
                theme_bg[2] * 0.6 + 0.2,
                1.0,
            ]);
        }
        if self.selected {
            // Selection: accent * 0.35 + bg * 0.65 — matches Settings/Palette.
            return Some([
                accent[0] * 0.35 + theme_bg[0] * 0.65,
                accent[1] * 0.35 + theme_bg[1] * 0.65,
                accent[2] * 0.35 + theme_bg[2] * 0.65,
                1.0,
            ]);
        }
        if self.hovered {
            // Hover: bg lifted 4% toward white — subtle.
            return Some(crate::paint::color_math::lighten_to_white(theme_bg, 0.04));
        }
        None
    }
}

/// Emit the background quad for a single command-surface row, honoring
/// selected/hover/disabled states. Pure vertex emitter — text is left to
/// the caller (it needs the glyph atlas). The quad is inset by 1px on the
/// left/right so it doesn't paint over the shell's border.
pub(crate) fn build_command_surface_row_bg(
    verts: &mut Vec<f32>,
    row_rect: Rect,
    state: CommandSurfaceRowState,
    theme_bg: [f32; 4],
    accent: [f32; 4],
    bg_uv: [f32; 4],
) {
    let Some(color) = state.background(theme_bg, accent) else {
        return;
    };
    let [x0, y0, x1, y1] = row_rect;
    push_quad(verts, [x0 + 1.0, y0, x1 - 1.0, y1], bg_uv, [0.0; 4], color);
}

// ── State ──────────────────────────────────────────────────────────────

/// Formal state of a command surface's result set. Replaces implicit
/// "blank space" rendering with an explicit, accessible status. Each
/// surface derives its state from its own inputs (Find: query/matches/
/// regex_error; Palette: query/results/store; Completion: matches).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum CommandSurfaceState {
    /// Results are ready to display (the normal case).
    #[default]
    Ready,
    /// Search is in flight (e.g. the async Find worker is still scanning).
    Loading,
    /// Search completed with no results.
    Empty,
    /// Search failed (e.g. invalid regex, store error). Carries the
    /// human-readable reason so the surface can show it in-place.
    Error(String),
    /// Surface is temporarily disabled (e.g. no terminal attached, or the
    /// command store couldn't be opened). Distinct from Empty because the
    /// user's query is not at fault.
    #[allow(dead_code)] // exercised by tests; awaiting production wiring
    Disabled,
}

impl CommandSurfaceState {
    /// Human-readable status text shown in the surface's empty area or
    /// footer. Empty string for `Ready` (no status to show).
    pub(crate) fn status_text(&self) -> String {
        match self {
            Self::Ready => String::new(),
            Self::Loading => "Loading…".into(),
            Self::Empty => "No results".into(),
            Self::Error(msg) => {
                if msg.is_empty() {
                    "Error".into()
                } else {
                    format!("Error: {msg}")
                }
            }
            Self::Disabled => "Unavailable".into(),
        }
    }

    /// Whether the surface should paint its results list. `false` for
    /// Loading/Empty/Error/Disabled — those show status text instead so
    /// the user never sees an unexplained blank popup.
    pub(crate) fn shows_results(&self) -> bool {
        matches!(self, Self::Ready)
    }

    /// Whether the status should be rendered with the error color. Used
    /// by surfaces to pick between `error` and `text_secondary` tokens.
    pub(crate) fn is_error(&self) -> bool {
        matches!(self, Self::Error(_))
    }
}

/// Derive the surface state for the Find bar from its observable inputs.
/// Pure function — surfaces call this to convert their ad-hoc fields into
/// the unified [`CommandSurfaceState`].
pub(crate) fn find_surface_state(
    query: &str,
    worker_busy: bool,
    total_matches: usize,
    regex_error: Option<&str>,
) -> CommandSurfaceState {
    if let Some(err) = regex_error {
        return CommandSurfaceState::Error(err.to_string());
    }
    if query.is_empty() {
        // No query yet — Ready (the surface shows the placeholder).
        return CommandSurfaceState::Ready;
    }
    if worker_busy {
        return CommandSurfaceState::Loading;
    }
    if total_matches == 0 {
        return CommandSurfaceState::Empty;
    }
    CommandSurfaceState::Ready
}

/// Derive the surface state for the Command Palette from its observable
/// inputs. Pure function.
pub(crate) fn palette_surface_state(
    query: &str,
    results_len: usize,
    store_present: bool,
) -> CommandSurfaceState {
    if !store_present && query.is_empty() {
        // No store attached — the palette can still show builtins, so this
        // is Ready, not Disabled. Disabled is reserved for when the palette
        // truly can't function (e.g. no terminal at all).
        return CommandSurfaceState::Ready;
    }
    if !query.is_empty() && results_len == 0 {
        return CommandSurfaceState::Empty;
    }
    CommandSurfaceState::Ready
}

/// Derive the surface state for the Completion popup. Pure function.
/// Completion is synchronous (no loading state), but it can be Empty.
pub(crate) fn completion_surface_state(matches_len: usize) -> CommandSurfaceState {
    if matches_len == 0 {
        CommandSurfaceState::Empty
    } else {
        CommandSurfaceState::Ready
    }
}

// ── Keyboard protocol ─────────────────────────────────────────────────

/// Unified keyboard action for command surfaces. Each surface (Completion,
/// Palette, Find) maps its key events to this enum via
/// [`resolve_command_surface_key`], then dispatches via its own handler.
/// This guarantees Up/Down/PageUp/PageDown/Enter/Esc/Tab behave
/// consistently across surfaces — the surface-specific differences live in
/// the *effect* of each action, not in which keys produce which action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CommandSurfaceKeyAction {
    /// Move selection up by one row.
    MoveUp,
    /// Move selection down by one row.
    MoveDown,
    /// Move selection up by one page (≈ visible row count).
    PageUp,
    /// Move selection down by one page.
    PageDown,
    /// Accept the current selection / submit.
    Accept,
    /// Close the surface without accepting.
    Cancel,
    /// Move focus to the next field in the surface (e.g. Find query →
    /// buttons, Palette form field → next field).
    CycleFocus,
    /// Key is not part of the unified protocol. The surface may still
    /// handle it (printable chars, Backspace, etc.).
    Unhandled,
}

/// Resolve a winit key + modifiers into a unified command-surface action.
/// Pure function — no App state. Surfaces call this first, then fall
/// through to their own handling for [`CommandSurfaceKeyAction::Unhandled`].
///
/// Modifier chords (SUPER/CONTROL/ALT) always return `Unhandled` so
/// app-level shortcuts (Cmd+F, Cmd+P, Cmd+R, etc.) still fire while a
/// surface is open. Shift is allowed through (Shift+Enter = previous match
/// in Find, Shift+Tab = reverse cycle — surfaces decide).
pub(crate) fn resolve_command_surface_key(
    key: KeyCode,
    mods: Modifiers,
) -> CommandSurfaceKeyAction {
    if mods.intersects(Modifiers::SUPER | Modifiers::CONTROL | Modifiers::ALT) {
        return CommandSurfaceKeyAction::Unhandled;
    }
    match key {
        KeyCode::Escape => CommandSurfaceKeyAction::Cancel,
        KeyCode::Up => CommandSurfaceKeyAction::MoveUp,
        KeyCode::Down => CommandSurfaceKeyAction::MoveDown,
        KeyCode::PageUp => CommandSurfaceKeyAction::PageUp,
        KeyCode::PageDown => CommandSurfaceKeyAction::PageDown,
        KeyCode::Enter => CommandSurfaceKeyAction::Accept,
        KeyCode::Tab => CommandSurfaceKeyAction::CycleFocus,
        _ => CommandSurfaceKeyAction::Unhandled,
    }
}

/// Apply a page-up/page-down movement to a selection index. Pure function
/// — returns the new index. Clamps to `[0, len-1]`. `page_size` is the
/// visible row count; the actual step is `page_size.max(1)`.
pub(crate) fn apply_page_selection(
    selection: usize,
    len: usize,
    page_size: usize,
    forward: bool,
) -> usize {
    if len == 0 {
        return 0;
    }
    let step = page_size.max(1);
    let new = if forward {
        selection.saturating_add(step)
    } else {
        selection.saturating_sub(step)
    };
    new.min(len - 1)
}

// ── Focus restore ─────────────────────────────────────────────────────

/// Compute the current logical [`FocusId`] from the overlay state. Pure
/// function — used by `InteractionState` to save the focus before a modal
/// opens so it can be restored (visually / for accessibility) when the
/// modal closes.
///
/// Priority mirrors [`crate::input_router::OverlayInputOwner::resolve`]:
/// Palette > Settings > Find > ContextMenu > PanelSearch > Editor.
#[allow(clippy::too_many_arguments)]
pub(crate) fn compute_current_focus(
    palette_open: bool,
    settings_open: bool,
    find_open: bool,
    context_menu_open: bool,
    panel_search_focused: bool,
    editor_active: bool,
    completion_active: bool,
    active_tab: usize,
) -> Option<FocusId> {
    if palette_open {
        Some(FocusId::PaletteQuery)
    } else if settings_open {
        Some(FocusId::Settings)
    } else if find_open {
        Some(FocusId::FindQuery)
    } else if context_menu_open {
        Some(FocusId::ContextMenu)
    } else if panel_search_focused {
        Some(FocusId::SidebarSearch)
    } else if completion_active {
        Some(FocusId::Completion)
    } else if editor_active {
        Some(FocusId::Tab(active_tab))
    } else {
        None
    }
}

/// Decide whether opening a modal surface should save the previous focus.
/// Returns `Some(prev)` when a focus is already active and the new modal
/// would supersede it, or `None` when there's nothing to save (no prior
/// focus) or the modal is already the active focus (re-entry into the same
/// surface shouldn't overwrite the saved focus).
///
/// Pure function — the caller threads the result into `prev_focus`.
pub(crate) fn save_focus_for_modal(
    current_focus: Option<FocusId>,
    prev_focus: Option<FocusId>,
    opening: FocusId,
) -> Option<FocusId> {
    // If we already saved a prev focus, keep it — don't overwrite the
    // *original* focus when a second modal opens on top of the first.
    if prev_focus.is_some() {
        return prev_focus;
    }
    match current_focus {
        Some(f) if f != opening => Some(f),
        _ => None,
    }
}

#[cfg(test)]
#[path = "command_surface/tests.rs"]
mod tests;
