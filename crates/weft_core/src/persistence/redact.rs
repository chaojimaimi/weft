//! v1.20.14 (audit round-1 ⑤): the text a finished block is PERSISTED with.
//!
//! In-memory blocks stay raw — the live view, rerun and the in-session
//! history panel all read memory. Redaction happens once, where a block
//! crosses into storage, and every storage sink (the `blocks` table and the
//! search index built from it) sees the same text.
//!
//! The rule set is the export redaction ([`redact_for_export`]): the known
//! token formats plus env-style assignments, `Authorization: Bearer` headers
//! and URL credentials. Rows written before v1.20.14 are not backfilled.

use crate::blocks::export::redact_for_export;
use crate::blocks::{Block, StyledOutput};

/// Redacted text of one block, as written to storage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RedactedBlockText {
    pub command: String,
    pub cwd: Option<String>,
    pub output: String,
}

impl RedactedBlockText {
    /// Redact every user-text field of `block` with the export rule set.
    /// Plain text passes through byte-identical, so the common no-secrets
    /// block costs nothing but the scan.
    pub fn redact(block: &Block) -> Self {
        let (command, cwd) = redact_command_and_cwd(block);
        Self {
            command,
            cwd,
            output: redact_for_export(block.output.as_ref()),
        }
    }
}

/// Command and cwd as persisted — for callers that index a block's identity
/// without its output (the bookmark document). No output scan.
pub fn redact_command_and_cwd(block: &Block) -> (String, Option<String>) {
    (
        redact_for_export(&block.command),
        block.cwd.as_deref().map(redact_for_export),
    )
}

/// A copy of `styled` whose link URLs are redacted, or `None` when every URL
/// is already clean (the common case — no clone then). `StyledOutput` holds
/// no text of its own; link URLs are the only user-controlled strings in it.
pub(crate) fn redact_link_urls(styled: &StyledOutput) -> Option<StyledOutput> {
    let needs_redaction = styled.lines.iter().any(|line| {
        line.links
            .iter()
            .any(|link| redact_for_export(&link.url) != link.url)
    });
    if !needs_redaction {
        return None;
    }
    let mut copy = styled.clone();
    for line in &mut copy.lines {
        for link in &mut line.links {
            link.url = redact_for_export(&link.url);
        }
    }
    Some(copy)
}

// ── Tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    const SECRET_VALUE: &str = "hunter2secret";

    /// The export redaction's mask literal (`export.rs` keeps it private);
    /// mirrored here only so assertions stay readable.
    const MASK: &str = "••••••••";

    fn block_with(command: &str, cwd: Option<&str>, output: &str) -> Block {
        Block {
            id: crate::blocks::BlockId(1),
            command: command.into(),
            cwd: cwd.map(str::to_string),
            output: output.into(),
            styled_output: None,
            exit_code: Some(0),
            started_at: SystemTime::UNIX_EPOCH + Duration::from_secs(1000),
            finished_at: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1005)),
            collapsed: false,
            screen_origin: false,
        }
    }

    #[test]
    fn redact_covers_command_cwd_and_output() {
        let block = block_with(
            "deploy && DB_PASSWORD=hunter2secret",
            Some("https://alice:hunter2secret@host/repo"),
            "Authorization: Bearer abc123def456\nok\n",
        );
        let text = RedactedBlockText::redact(&block);
        assert!(
            !text.command.contains(SECRET_VALUE),
            "command must be redacted, got {:?}",
            text.command
        );
        assert!(
            !text.cwd.as_deref().unwrap_or("").contains(SECRET_VALUE),
            "cwd must be redacted, got {:?}",
            text.cwd
        );
        assert!(
            !text.output.contains("abc123def456"),
            "output must be redacted, got {:?}",
            text.output
        );
        // The command/cwd keep their non-secret structure (still greppable).
        assert!(text.command.contains("deploy && DB_PASSWORD="));
        assert!(text
            .cwd
            .as_deref()
            .unwrap_or("")
            .starts_with("https://alice:"));
    }

    #[test]
    fn redact_leaves_plain_blocks_byte_identical() {
        let block = block_with(
            "cargo build --release",
            Some("/Users/me/project"),
            "Compiling weft v1.20.14\nFinished\n",
        );
        let text = RedactedBlockText::redact(&block);
        assert_eq!(text.command, block.command);
        assert_eq!(text.cwd.as_deref(), block.cwd.as_deref());
        assert_eq!(text.output, block.output.as_ref());
    }

    #[test]
    fn redact_is_idempotent() {
        let block = block_with(
            "export API_TOKEN=abc123secret",
            Some("postgres://admin:secretpass@db.local:5432/mydb"),
            "password=letmein1234\n",
        );
        let first = RedactedBlockText::redact(&block);
        // Re-redacting text that is already redacted must not drift it
        // (the bookmark path re-runs the rule over stored rows).
        let second_block = block_with(&first.command, first.cwd.as_deref(), &first.output);
        let second = RedactedBlockText::redact(&second_block);
        assert_eq!(first, second, "redaction must be idempotent");
    }

    #[test]
    fn redact_command_and_cwd_masks_credentials() {
        let block = block_with(
            "deploy --env PASSWORD=hunter2secret",
            Some("https://alice:hunter2secret@host/repo"),
            "irrelevant",
        );
        let (command, cwd) = redact_command_and_cwd(&block);
        assert!(
            !command.contains(SECRET_VALUE),
            "command must be redacted, got {command:?}"
        );
        assert!(
            !cwd.as_deref().unwrap_or("").contains(SECRET_VALUE),
            "cwd must be redacted, got {cwd:?}"
        );
    }

    #[test]
    fn redact_link_urls_clones_only_when_needed() {
        let mut styled = StyledOutput::default();
        styled.lines.push(crate::blocks::StyledLine {
            line: 0,
            links: vec![crate::blocks::LinkSpan {
                start: 0,
                end: 4,
                url: "https://example.com/docs".into(),
            }],
            ..Default::default()
        });
        styled.lines.push(crate::blocks::StyledLine {
            line: 1,
            foregrounds: vec![crate::blocks::ForegroundSpan {
                start: 0,
                end: 3,
                color: crate::grid::CellColor::Palette(2),
            }],
            ..Default::default()
        });
        // Every URL clean → None, no clone.
        assert!(redact_link_urls(&styled).is_none());

        // One credential URL → a copy with every URL redacted; the other
        // line's styling is untouched.
        let mut dirty = styled.clone();
        dirty.lines[0].links[0].url = "https://bob:hunter2secret@example.com".into();
        let redacted = redact_link_urls(&dirty).expect("dirty URL must produce a copy");
        assert_eq!(
            redacted.lines[0].links[0].url,
            format!("https://bob:{MASK}@example.com")
        );
        assert_eq!(
            redacted.lines[1], styled.lines[1],
            "lines without links must pass through unchanged"
        );
        // The input is not mutated.
        assert!(dirty.lines[0].links[0].url.contains(SECRET_VALUE));
    }
}
