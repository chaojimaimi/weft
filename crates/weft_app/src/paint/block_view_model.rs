//! Immutable per-frame inputs for BlockView painting.

use std::collections::HashMap;
use std::time::SystemTime;

use weft_core::blocks::{Block, BlockId, InFlightBlock};
use weft_core::grid::Color;

use crate::app_state::BlockDiagnoseState;

pub(crate) struct BlockViewPaintModel<'a> {
    pub(crate) blocks: &'a [Block],
    /// v1.10.26 (rust-reviewer S1): lines prepended to the live composed
    /// document's head (`screen_history_lines + screen_prefix_lines`). The
    /// block-selection fingerprint keys on it — a preserved-frame append
    /// head-grow clears a live-segment selection (anchors are indices into
    /// the composed document and would silently drift).
    pub(crate) live_head_lines: usize,
    pub(crate) region_bottom_y: f32,
    pub(crate) cwd: Option<&'a str>,
    pub(crate) git_branch: Option<&'a str>,
    pub(crate) live: Option<InFlightBlock<'a>>,
    pub(crate) block_scroll: f32,
    /// Terminal rows represented by a completed `clear` command's blank band.
    pub(crate) viewport_rows: usize,
    /// F3-1: Block currently hovered by the mouse. The header row for this
    /// block renders inline copy/fold action buttons.
    pub(crate) block_hovered: Option<BlockId>,
    pub(crate) block_selected: Option<BlockId>,
    pub(crate) block_action_hovered: Option<crate::block_component::BlockHeaderAction>,
    /// F3-2: Normalized phase (0..1) for the running-command spinner.
    /// Advances ~once per 80ms; the renderer maps it to a braille spinner
    /// glyph. `-1.0` disables the spinner (reduce-motion or not running).
    pub(crate) spinner_phase: f32,
    /// Active-pane find highlight. Background panes always pass `None`.
    pub(crate) find_block_highlight: Option<(u64, usize, bool, usize, usize)>,
    /// v1.20.21: all-match buckets (block_id → [(line, is_command, col, len)])
    /// borrowed from the frame's `FindDrawState`. Background panes always
    /// pass `None` (same contract as `find_block_highlight`).
    pub(crate) find_block_all:
        Option<&'a crate::paint::overlays::find_draw_state::BlockMatchBuckets>,
    pub(crate) palette: &'a [Color; 256],
    /// v1.4.1: pane-scoped namespace for the styled-line vertex cache.
    /// Uses `Pane::pane_session_id` (global, monotonic) so entries from a
    /// closed pane naturally miss without explicit invalidation.
    pub(crate) cache_namespace: u64,
    /// v1.8.2: Per-block AI diagnose state. An entry exists when a diagnose
    /// request is in flight or a result is being displayed. The renderer
    /// injects extra rows below the block's output to show the panel.
    pub(crate) block_diagnose_state: &'a HashMap<BlockId, BlockDiagnoseState>,
    /// v1.8.2: Whether the local Ollama backend is configured. When false,
    /// the diagnose button is not rendered on block headers and the
    /// `Action::DiagnoseBlock` keybinding is a no-op.
    pub(crate) ai_configured: bool,
    /// v1.10.5: BlockView-mode TUI caret — the grid cursor mapped into the
    /// live block's snapshot text `(line, col)`. Primary-screen TUIs kept
    /// in the BlockView (openclaw/pi) input at their own bottom row; the
    /// grid cursor is invisible while the document renders, so the caret
    /// (blinking bar) and IME preedit are drawn directly on the live block
    /// row. `None` for Editor-mode / non-TUI block views.
    pub(crate) tui_cursor: Option<(usize, usize)>,
    /// v1.20.26: whether the TUI caret quad is drawn (DECTCEM + preedit
    /// override, see `terminal_geometry::tui_caret_visible`). The anchor
    /// (`tui_cursor`) and the IME caret area are still published when false.
    pub(crate) tui_cursor_visible: bool,
    /// v1.10.26 (FIX_IME_PREEDIT): are we inside an alt-screen TUI this
    /// frame? The renderer suppresses the BlockView caret on alt-screen
    /// history peeks; carrying the flag into the B-path preedit diagnostic
    /// (`PREEDIT_DIAG`) distinguishes "suppressed by alt" from "no in-flight
    /// block".
    pub(crate) is_alt: bool,
    /// v1.10.5: active IME preedit for a BlockView-mode TUI, drawn at the
    /// mapped caret. `(text, caret_byte_range)`.
    pub(crate) tui_preedit: Option<(&'a str, Option<(usize, usize)>)>,
    /// v1.10.5: reserved for future blink-driven TUI caret animation.
    /// Currently unused — the BlockView TUI caret is steady-on (the blink
    /// timer only wakes for AtPrompt, so in CommandExecuting this flag is
    /// stale and would hide the caret permanently).
    #[allow(dead_code)]
    pub(crate) cursor_blink_on: bool,
    /// P1: per-frame clock for the live elapsed label. Filled once per frame
    /// at model construction; the paint and hit-test double build share the
    /// same model, which self-proves the label can't diverge between the two
    /// paths. Golden/bench fixtures pass fixed values so output stays
    /// clock-independent.
    pub(crate) now: SystemTime,
    /// v1.19.0 (PLAN_v1190 §4 P1-1): flag-ON region track — grid-region
    /// source (borrows the pane's grid). `None` on the capture path (flag
    /// OFF) and in golden/bench fixtures; the synced snapshot travels via
    /// the renderer's `RegionLiveCache` (not through the model).
    pub(crate) region: Option<crate::paint::region_cache::RegionSource<'a>>,
}
