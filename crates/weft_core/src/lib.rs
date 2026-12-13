//! Weft Core — Terminal emulation logic (no rendering dependency)

pub mod block_id_sequence;
pub mod blocks;
pub mod complete;
pub mod completion;
pub mod config;
pub mod editor;
pub mod find;
pub mod grapheme;
pub mod grid;
pub mod hyperlink;
pub mod input;
pub mod pane_layout;
pub mod persistence;
// v1.20.14 (audit round-1 ⑤): private module, re-exported — `weft_app` uses
// only the four functions below, never the module path.
mod private_file;
pub use private_file::{
    ensure_private_file, harden_private_file, open_private_append, open_private_write,
};
pub mod pty;
pub mod recovery;
pub mod runbook;
pub mod search;
pub mod secrets;
pub mod selection;
pub mod shell;
pub mod smart_select;
pub mod syntax;
pub mod vt;
pub mod workflow;
pub mod workspace;
