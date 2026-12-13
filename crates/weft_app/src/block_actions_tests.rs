//! Tests for `block_actions.rs` free functions. `App` cannot be constructed
//! in a unit test, so the bookmark→search-index path is a pure function
//! ([`bookmark_document`]) of its inputs — these tests pin its redaction
//! contract (v1.20.14 audit round-1 ⑤).

use super::bookmark_document;
use weft_core::blocks::annotations::BlockAnnotation;
use weft_core::blocks::Block;

const SECRET_VALUE: &str = "hunter2secret";

fn credential_block() -> Block {
    Block {
        id: weft_core::blocks::BlockId(7),
        command: "deploy && DB_PASSWORD=hunter2secret".into(),
        cwd: Some("https://alice:hunter2secret@host/repo".into()),
        output: "irrelevant".into(),
        styled_output: None,
        exit_code: Some(0),
        started_at: std::time::SystemTime::UNIX_EPOCH,
        finished_at: None,
        collapsed: false,
        screen_origin: false,
    }
}

fn bookmark_without_note(block_id: weft_core::blocks::BlockId) -> BlockAnnotation {
    BlockAnnotation {
        block_id,
        bookmarked: true,
        note: None,
        tags: Vec::new(),
        updated_at: std::time::SystemTime::UNIX_EPOCH,
    }
}

/// v1.20.14: a bookmarked block's command and cwd enter the search index as
/// persisted (redacted) text — the title falls back to the command when
/// there is no note, so that fallback must be redacted too.
#[test]
fn bookmark_document_redacts_the_block_command() {
    let block = credential_block();
    let annotation = bookmark_without_note(block.id);

    // No note → title falls back to the (redacted) command; cwd is redacted.
    let document = bookmark_document(block.id, &annotation, Some(&block));
    assert!(
        !document.title.contains(SECRET_VALUE),
        "bookmark title must be redacted, got {:?}",
        document.title
    );
    assert!(
        !document.cwd.as_deref().unwrap_or("").contains(SECRET_VALUE),
        "bookmark cwd must be redacted, got {:?}",
        document.cwd
    );
    assert!(
        document.title.contains("DB_PASSWORD="),
        "non-secret command structure stays greppable: {:?}",
        document.title
    );

    // A user-authored note is the title verbatim (never redacted).
    let mut noted = annotation.clone();
    noted.note = Some("deploy the staging cluster".into());
    let noted_doc = bookmark_document(block.id, &noted, Some(&block));
    assert_eq!(noted_doc.title, "deploy the staging cluster");

    // No block row (store read failed) → empty command fallback, no panic.
    let orphan = bookmark_document(block.id, &annotation, None);
    assert_eq!(orphan.title, "");
    assert!(orphan.cwd.is_none());
}
