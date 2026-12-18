//! Native NSAccessibility element class and tree-sync bridge.
//!
//! v1.20.23 governance batch 5 (A-class): the tree-sync `update` moved
//! whole-function verbatim to the child module `bridge/update.rs`.

mod update;

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::OnceLock;

use objc2::rc::Retained;
use objc2::runtime::{Bool, NSObjectProtocol};
use objc2::{declare_class, msg_send_id, mutability, ClassType, DeclaredClass};
use objc2_app_kit::{
    NSAccessibilityButtonRole, NSAccessibilityElement, NSAccessibilityGroupRole,
    NSAccessibilityListRole, NSAccessibilityMenuItemRole, NSAccessibilityMenuRole,
    NSAccessibilityRadioButtonRole, NSAccessibilityRowRole, NSAccessibilityTabGroupRole,
    NSAccessibilityTextAreaRole, NSAccessibilityTextFieldRole,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use winit::event_loop::EventLoopProxy;

use super::announcement::{post_announcement, AnnouncementQueue};
use super::value::TerminalValueKey;
use crate::accessibility_model::{stable_id, AccessibilityAction, AccessibilityNode};
use crate::scene::SemanticRole;
use crate::AppEvent;

static EVENT_PROXY: OnceLock<EventLoopProxy<AppEvent>> = OnceLock::new();

pub(crate) fn install_event_proxy(proxy: EventLoopProxy<AppEvent>) {
    let _ = EVENT_PROXY.set(proxy); // best-effort: 重复安装才是失败态，init-once 语义下忽略首个之后的所有
}

pub(super) fn view_space_frame(bounds: [f32; 4], scale: f64) -> NSRect {
    let scale = scale.max(f64::EPSILON);
    let x = f64::from(bounds[0]) / scale;
    let y = f64::from(bounds[1]) / scale;
    let width = f64::from((bounds[2] - bounds[0]).max(0.0)) / scale;
    let height = f64::from((bounds[3] - bounds[1]).max(0.0)) / scale;
    NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
}

#[derive(Debug)]
pub(super) struct ElementIvars {
    generation: Cell<u64>,
    node_id: u64,
    pressable: Cell<bool>,
    /// v1.20.22 (P1-5): the node's caret line within its value (-1 = none),
    /// answered on `accessibilityInsertionPointLineNumber`.
    insertion_line: Cell<isize>,
}

declare_class!(
    #[derive(Debug)]
    pub(super) struct WeftAccessibilityElement;

    // SAFETY: Super=NSAccessibilityElement 正确；NAME 全进程唯一；InteriorMutable 必需——
    // 可变 ivar 全为 Cell（node_id 构造后不可变），在 AX 客户端并发读取的同时被同步路径改写，objc2 要求声明内部可变。
    unsafe impl ClassType for WeftAccessibilityElement {
        type Super = NSAccessibilityElement;
        type Mutability = mutability::InteriorMutable;
        const NAME: &'static str = "WeftAccessibilityElement";
    }

    impl DeclaredClass for WeftAccessibilityElement {
        type Ivars = ElementIvars;
    }

    // SAFETY: 祖先链 NSAccessibilityElement→…→NSObject 本身实现了
    // NSObjectProtocol，子类结构上继承该协议符合性。
    unsafe impl NSObjectProtocol for WeftAccessibilityElement {}

    // SAFETY: 两个 #[method] 与 NSAccessibility 非正式协议方法一一对应（performPress 返回
    // Bool 对应 BOOL；insertionPointLineNumber 的 isize 对应 NSInteger），签名按 objc2 FFI 约定。
    unsafe impl WeftAccessibilityElement {
        #[method(accessibilityPerformPress)]
        fn accessibility_perform_press(&self) -> Bool {
            if !self.ivars().pressable.get() {
                return false.into();
            }
            EVENT_PROXY
                .get()
                .is_some_and(|proxy| {
                    // v1.11.12 (PLAN_v11112 M-C): the result already surfaces
                    // to AX (a failed send reports press-not-performed), so
                    // this is trace-only — no warn, unlike the decision loops.
                    match proxy.send_event(AppEvent::AccessibilityPress {
                        generation: self.ivars().generation.get(),
                        node_id: self.ivars().node_id,
                    }) {
                        Ok(()) => true,
                        Err(error) => {
                            tracing::debug!(%error, "send_event failed: accessibility press not delivered (loop exited)");
                            false
                        }
                    }
                })
                .into()
        }

        /// v1.20.22 (P1-5, PLAN_v12022 §3.5): the caret's line index within
        /// this node's FULL value (not a grid row). -1 means "no insertion
        /// point" — AppKit's AX client hides the attribute for negatives
        /// (the standard NSAccessibility contract for number attributes
        /// without a value).
        #[method(accessibilityInsertionPointLineNumber)]
        fn accessibility_insertion_point_line_number(&self) -> isize {
            self.ivars().insertion_line.get()
        }
    }
);

impl WeftAccessibilityElement {
    fn new(node: &AccessibilityNode, generation: u64) -> Retained<Self> {
        let this = Self::alloc().set_ivars(ElementIvars {
            generation: Cell::new(generation),
            node_id: stable_id(&node.id),
            pressable: Cell::new(node.action.is_some()),
            insertion_line: Cell::new(node.insertion_line.map_or(-1, |line| line as isize)),
        });
        // SAFETY: objc2 declare_class 标准构造——alloc 零化实例内存、
        // set_ivars 写入 ElementIvars 后，沿 NSAccessibilityElement→
        // NSObject 链执行 init。
        unsafe { msg_send_id![super(this), init] }
    }
}

#[derive(Default)]
pub(crate) struct AccessibilityBridge {
    pub(super) previous_nodes: Vec<AccessibilityNode>,
    pub(super) elements: HashMap<u64, Retained<WeftAccessibilityElement>>,
    pub(super) generation: u64,
    pub(super) previous_scale: f64,
    pub(super) previous_height: f32,
    pub(super) block_text_key: Option<TerminalValueKey>,
    pub(super) block_text: String,
    /// v1.20.22 (P1-5): the cached assembly's prompt-line anchor — maps the
    /// editor caret into the full-value line space.
    pub(super) prompt_line_start: Option<usize>,
    /// v1.14.2 (A4): fingerprint of the tree currently installed in AppKit
    /// and the instant it was built — the two `accessibility/key.rs` gates
    /// compare against these. Updated ONLY on an actual build (a throttled
    /// change must stay pending so a later frame rebuilds).
    pub(super) ax_key: Option<super::key::AccessibilityKey>,
    pub(super) ax_built_at: Option<std::time::Instant>,
    /// v1.20.22 (P1-7): pending AX announcements (title, body). Mutation
    /// sites enqueue; the redraw path drains via `drain_announcements` —
    /// the real NSAccessibilityAnnouncement post.
    pub(crate) announcements: AnnouncementQueue,
    /// v1.20.22 (P0-1): the node id the AX focus last landed on — focus
    /// MIGRATION detection for the FocusedUIElementChanged notification.
    pub(super) focused_node_id: Option<u64>,
    /// v1.20.22 (P0-1): whether the app-level
    /// `accessibilityApplicationFocusedUIElement` fallback was engaged
    /// (probe-adjudicated: the default setter path did not resolve
    /// AXFocusedUIElement past the window on this AppKit build).
    pub(super) app_focus_fallback: bool,
}

impl AccessibilityBridge {
    pub(crate) fn resolve_press(
        &self,
        generation: u64,
        node_id: u64,
    ) -> Option<AccessibilityAction> {
        if generation != self.generation {
            return None;
        }
        let node = self
            .previous_nodes
            .iter()
            .find(|node| stable_id(&node.id) == node_id)?;
        node.action.clone()
    }

    /// v1.20.22 (P1-7): post every pending announcement and clear the
    /// queue. Called from the redraw path BEFORE the rebuild gates so an
    /// announcement is never held hostage by the 50ms rebuild throttle.
    pub(crate) fn drain_announcements(&mut self) {
        let drained = self.announcements.drain();
        for (title, body) in drained {
            let text = super::announcement::announcement_text(&title, &body);
            if !post_announcement(&text) {
                tracing::debug!(%text, "ax announcement post failed");
            }
        }
    }
}

fn native_role(role: &SemanticRole) -> &'static objc2_app_kit::NSAccessibilityRole {
    // SAFETY: 这些 NSAccessibility*Role 是 AppKit 导出的进程生命期只读
    // 全局常量（extern 静态），无并发可变状态，按引用返回安全。
    unsafe {
        match role {
            SemanticRole::Button => NSAccessibilityButtonRole,
            SemanticRole::TextField => NSAccessibilityTextFieldRole,
            SemanticRole::List => NSAccessibilityListRole,
            SemanticRole::ListItem => NSAccessibilityRowRole,
            SemanticRole::Dialog => NSAccessibilityGroupRole,
            SemanticRole::Menu => NSAccessibilityMenuRole,
            SemanticRole::MenuItem => NSAccessibilityMenuItemRole,
            SemanticRole::Tab => NSAccessibilityRadioButtonRole,
            SemanticRole::TabList => NSAccessibilityTabGroupRole,
            SemanticRole::TextArea => NSAccessibilityTextAreaRole,
        }
    }
}
