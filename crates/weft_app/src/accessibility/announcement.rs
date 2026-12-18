//! v1.20.22 (P1-7, PLAN_v12022 §3.5): the bridge-side announcement queue.
//!
//! VoiceOver users cannot poll a transient paste toast or a 3s footer
//! feedback string; the NSAccessibility announcement contract delivers the
//! text through the screen reader directly. The queue is the testable seam:
//! state-mutation sites ENQUEUE (title, body) pairs; the redraw path DRAINS
//! by posting the real `NSAccessibilityAnnouncementRequestedNotification`
//! with `userInfo[NSAccessibilityAnnouncementKey] = text` (both bindings
//! confirmed present in objc2-app-kit 0.2.2, so no msg_send fallback was
//! needed). Tests assert on the queue; production posts on drain.

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{
    NSAccessibilityAnnouncementKey, NSAccessibilityAnnouncementRequestedNotification,
    NSAccessibilityPostNotificationWithUserInfo, NSApplication,
};
use objc2_foundation::{MainThreadMarker, NSDictionary, NSString};

/// Pending (title, body) pairs awaiting the drain. Order = announcement
/// order; the drain posts in sequence and clears.
#[derive(Default)]
pub(crate) struct AnnouncementQueue {
    pending: Vec<(String, String)>,
}

impl AnnouncementQueue {
    /// Enqueue one announcement. Test-visible seam: callers assert on the
    /// queue contents (展示时恰一条 / 文本正确).
    pub(crate) fn enqueue(&mut self, title: &str, body: &str) {
        self.pending.push((title.to_string(), body.to_string()));
    }

    /// Take everything pending (drain-and-clear). Pure — the caller owns
    /// the real posting.
    pub(crate) fn drain(&mut self) -> Vec<(String, String)> {
        std::mem::take(&mut self.pending)
    }

    /// Queue depth (test assertions).
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.pending.len()
    }

    #[cfg(test)]
    pub(crate) fn pending(&self) -> &[(String, String)] {
        &self.pending
    }
}

/// Shape the posted string from the (title, body) pair. Empty parts
/// collapse: missing body → the bare title; missing title → the bare body
/// (the paste site announces with a bare body — a "Paste:" prefix would
/// double-speak the same words).
pub(crate) fn announcement_text(title: &str, body: &str) -> String {
    match (title.is_empty(), body.is_empty()) {
        (false, false) => format!("{title}: {body}"),
        (false, true) => title.to_string(),
        (true, false) => body.to_string(),
        (true, true) => String::new(),
    }
}

impl crate::App {
    /// The one-line enqueue seam (P1-7): every announcement site calls
    /// this; the redraw path drains through the real AppKit post. Pure
    /// queue push — safe to call before the AX bridge ever built a tree.
    pub(crate) fn announce(&mut self, title: &str, body: &str) {
        self.accessibility.announcements.enqueue(title, body);
    }
}

/// Post ONE announcement through the real AppKit channel. Returns false
/// when the post could not run (off-main thread — the drain lives on the
/// redraw path, so this is a can't-happen guard — or an ObjC exception,
/// which `catch_unwind` contains per the project's msg_send discipline).
pub(crate) fn post_announcement(text: &str) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        tracing::debug!("ax announcement: skipped (off main thread)");
        return false;
    };
    // SAFETY: 主线程（入口 mtm gate 早退）；段内全是 objc2-app-kit 类型安全调用
    // （sharedApplication / NSAccessibilityPostNotificationWithUserInfo），Retained::cast
    // 是同一分配上的类型擦除（NSString 即 AnyObject）；panic 由外层 catch_unwind 兜底。
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        let app = NSApplication::sharedApplication(mtm);
        let payload = NSString::from_str(text);
        // NSAccessibilityNotificationUserInfoKey = NSString (0.2.2 typedef).
        // Build the typed dict, then view it as the
        // NSDictionary<NSString, AnyObject> the post fn takes (NSString IS
        // an AnyObject — same allocation, no runtime check needed).
        let typed = NSDictionary::<NSString, NSString>::from_id_slice(
            &[NSAccessibilityAnnouncementKey],
            &[payload],
        );
        let user_info: Retained<NSDictionary<NSString, AnyObject>> = Retained::cast(typed);
        NSAccessibilityPostNotificationWithUserInfo(
            &app,
            NSAccessibilityAnnouncementRequestedNotification,
            Some(&user_info),
        );
    }));
    match result {
        Ok(()) => true,
        Err(_) => {
            tracing::warn!("ax announcement: ObjC post panicked; contained");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Enqueue accumulates in order; drain empties and returns everything.
    #[test]
    fn queue_accumulates_and_drains() {
        let mut queue = AnnouncementQueue::default();
        queue.enqueue("Paste", "Pasted 1.2 KB");
        queue.enqueue("Command finished", "cargo test — exit 0");
        assert_eq!(queue.len(), 2);
        let drained = queue.drain();
        assert_eq!(
            drained,
            vec![
                ("Paste".to_string(), "Pasted 1.2 KB".to_string()),
                (
                    "Command finished".to_string(),
                    "cargo test — exit 0".to_string()
                ),
            ]
        );
        assert_eq!(queue.len(), 0, "drain clears");
        assert!(queue.drain().is_empty(), "second drain is empty");
    }

    /// Text shaping: bare title when the body is empty, "title: body"
    /// otherwise, bare body when the title is empty (the posted string
    /// contract).
    #[test]
    fn announcement_text_shapes_pair() {
        assert_eq!(announcement_text("Copied", ""), "Copied");
        assert_eq!(announcement_text("Copied", "42 bytes"), "Copied: 42 bytes");
        assert_eq!(announcement_text("", "已粘贴 1.2 KB"), "已粘贴 1.2 KB");
        assert_eq!(announcement_text("", ""), "");
    }
}
