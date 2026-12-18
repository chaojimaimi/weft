//! Native NSAccessibility element class and tree-sync bridge.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::OnceLock;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObjectProtocol};
use objc2::{declare_class, msg_send_id, mutability, ClassType, DeclaredClass};
use objc2_app_kit::{
    NSAccessibility, NSAccessibilityButtonRole, NSAccessibilityElement,
    NSAccessibilityFocusedUIElementChangedNotification, NSAccessibilityFrameInView,
    NSAccessibilityGroupRole, NSAccessibilityListRole, NSAccessibilityMenuItemRole,
    NSAccessibilityMenuRole, NSAccessibilityPostNotification, NSAccessibilityRadioButtonRole,
    NSAccessibilityRowRole, NSAccessibilityTabGroupRole, NSAccessibilityTextAreaRole,
    NSAccessibilityTextFieldRole, NSView,
};
use objc2_foundation::{NSArray, NSPoint, NSRect, NSSize, NSString};
use winit::event_loop::EventLoopProxy;
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

use super::announcement::{post_announcement, AnnouncementQueue};
use super::value::TerminalValueKey;
use crate::accessibility_model::{
    role_exposes_text_value, stable_id, structure_changed, AccessibilityAction, AccessibilityNode,
};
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
    // ivars 全是 Cell，在 AX 客户端并发读取的同时被同步路径改写，objc2 要求声明内部可变。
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

    pub(crate) fn update(
        &mut self,
        window: &Window,
        nodes: Vec<AccessibilityNode>,
        scale: f64,
        viewport_height: f32,
    ) {
        if self.previous_nodes == nodes
            && self.previous_scale == scale
            && self.previous_height == viewport_height
        {
            return;
        }

        // SAFETY: 主线程（只在 redraw 路径调用）；ns_view 来自 winit RawWindowHandle，
        // &Window 借用保证窗口存活，Retained::retain 先取引用；全部 setter 是类型安全 API，
        // &NSView→&AnyObject 只是 ObjC 对象的类型擦除；panic 由外层 catch_unwind 兜底。
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
            let raw = window.window_handle().ok().map(|handle| handle.as_raw()); // None 由下方 let-else 早退处理
            let Some(RawWindowHandle::AppKit(appkit)) = raw else {
                return false;
            };
            let Some(view): Option<Retained<NSView>> =
                Retained::retain(appkit.ns_view.as_ptr().cast())
            else {
                return false;
            };
            let view_object: &AnyObject = &*((&*view as *const NSView).cast::<AnyObject>());
            let structure_changed = structure_changed(&self.previous_nodes, &nodes);
            if structure_changed {
                self.generation = self.generation.wrapping_add(1).max(1);
                let mut previous = std::mem::take(&mut self.elements);
                for node in &nodes {
                    let node_id = stable_id(&node.id);
                    let element = previous
                        .remove(&node_id)
                        .unwrap_or_else(|| WeftAccessibilityElement::new(node, self.generation));
                    element.ivars().generation.set(self.generation);
                    element.ivars().pressable.set(node.action.is_some());
                    self.elements.insert(node_id, element);
                }
            }

            for node in &nodes {
                // Parent resolved before the entry() insert below: the read
                // borrow must end before the entry's &mut borrow starts, and
                // a node is never its own parent, so ordering is value-neutral.
                let parent = node
                    .parent
                    .as_ref()
                    .and_then(|id| self.elements.get(&stable_id(id)))
                    .map(|element| {
                        &*(element.as_ref() as *const WeftAccessibilityElement).cast::<AnyObject>()
                    })
                    .unwrap_or(view_object);
                let element = self.elements.entry(stable_id(&node.id)).or_insert_with(|| {
                    // Invariant hole (structure_changed missed a node):
                    // synthesize in-frame like the rebuild branch instead of
                    // panicking inside the per-redraw path (panic.log ×6
                    // lesson domain).
                    tracing::warn!(id = %node.id, "AX element missing for stable node; synthesizing");
                    WeftAccessibilityElement::new(node, self.generation)
                });
                element.setAccessibilityElement(true);
                element.setAccessibilityEnabled(true);
                element.setAccessibilityRole(Some(native_role(&node.role)));
                let label = NSString::from_str(&node.label);
                element.setAccessibilityLabel(Some(&label));
                element.setAccessibilityIdentifier(Some(&NSString::from_str(&node.id)));
                element.setAccessibilityParent(Some(parent));
                // WinitView is flipped (top-left origin). Let AppKit convert
                // that exact view-space rect to the screen-space AXFrame;
                // hierarchy and geometry then remain independent.
                element.setAccessibilityFrame(NSAccessibilityFrameInView(
                    &view,
                    view_space_frame(node.bounds, scale),
                ));
                // v1.20.22 (P1-5): the caret line rides the element ivar
                // (the AX client reads accessibilityInsertionPointLineNumber).
                element
                    .ivars()
                    .insertion_line
                    .set(node.insertion_line.map_or(-1, |line| line as isize));
                let state = NSString::from_str(&node.state);
                if role_exposes_text_value(&node.role) {
                    let value: &AnyObject = &*((&*state as *const NSString).cast::<AnyObject>());
                    element.setAccessibilityValue(Some(value));
                    // v1.20.22 (P1-5, PLAN_v12022 §3.5): the old rule
                    // force-cleared valueDescription on text roles; the new
                    // contract = "no selection → cleared, selection → the
                    // selected text".
                    let selection = node.selected_text.as_deref().map(NSString::from_str);
                    element.setAccessibilityValueDescription(selection.as_deref());
                    element.setAccessibilitySelected(false);
                } else {
                    element.setAccessibilityValue(None);
                    element.setAccessibilityValueDescription(
                        (!node.state.is_empty()).then_some(&state),
                    );
                    element.setAccessibilitySelected(node.state.contains("selected"));
                }
                // v1.20.22 (P0-1, PLAN_v12022 §1.4): the focus channel —
                // the setter path. The snapshot stamps exactly one node;
                // `false` on every element each sync keeps stale focus from
                // surviving a re-target.
                element.setAccessibilityFocused(node.focused);
            }

            // v1.20.22 (P0-1): focus migration. ORDER (rust-reviewer 顺手
            // fix): the app-level resolution override is SET FIRST, then the
            // FocusedUIElementChanged notification is POSTED — an AT client
            // re-resolving on the notification must already see the new
            // override, not a stale one.
            let focused_now = nodes
                .iter()
                .find(|node| node.focused)
                .map(|node| stable_id(&node.id));
            // App-level resolution fallback (PLAN_v12022 §1.4). PROBE
            // ADJUDICATION (first probe round): the default resolution
            // reached only the root Group "Weft terminal window", never the
            // element — the fallback is justified. The override point is the
            // APPLICATION's AX element (NSApp), NOT the content view: an
            // earlier view-receiver attempt made the AX server resolve
            // AXFocusedUIElement to the AXApplication itself (probe
            // finding, first fallback round) — the documented receiver is
            // the app. 顺手 fix: a no-match snapshot (all false) clears a
            // previously-installed override — a stale pointer to a removed
            // element must not survive.
            if let Some(id) = focused_now {
                if let Some(element) = self.elements.get(&id) {
                    if let Some(mtm) = objc2_foundation::MainThreadMarker::new() {
                        let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
                        let element_object: &AnyObject = &*(element.as_ref()
                            as *const WeftAccessibilityElement)
                            .cast::<AnyObject>();
                        app.setAccessibilityApplicationFocusedUIElement(Some(element_object));
                        self.app_focus_fallback = true;
                    }
                }
            } else if self.app_focus_fallback {
                if let Some(mtm) = objc2_foundation::MainThreadMarker::new() {
                    let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
                    app.setAccessibilityApplicationFocusedUIElement(None);
                    self.app_focus_fallback = false;
                }
            }
            if focused_now != self.focused_node_id {
                if let Some(node) = nodes.iter().find(|node| node.focused) {
                    if let Some(element) = self.elements.get(&stable_id(&node.id)) {
                        let element_object: &AnyObject = &*(element.as_ref()
                            as *const WeftAccessibilityElement)
                            .cast::<AnyObject>();
                        let _: () = NSAccessibilityPostNotification(
                            // best-effort: VoiceOver 焦点通知，无失败返回值
                            element_object,
                            NSAccessibilityFocusedUIElementChangedNotification,
                        );
                    }
                }
                self.focused_node_id = focused_now;
            }

            if structure_changed {
                for node in &nodes {
                    let child_objects: Vec<Retained<AnyObject>> = nodes
                        .iter()
                        .filter(|child| child.parent.as_deref() == Some(&node.id))
                        .filter_map(|child| self.elements.get(&stable_id(&child.id)).cloned())
                        .map(|element| Retained::cast(element))
                        .collect();
                    let children = NSArray::from_vec(child_objects);
                    self.elements[&stable_id(&node.id)].setAccessibilityChildren(Some(&children));
                }
            }
            let root_children = NSArray::from_vec(
                nodes
                    .iter()
                    .filter(|node| node.parent.is_none())
                    .filter_map(|node| self.elements.get(&stable_id(&node.id)).cloned())
                    .map(|element| Retained::cast(element))
                    .collect(),
            );
            view.setAccessibilityElement(true);
            view.setAccessibilityRole(Some(NSAccessibilityGroupRole));
            view.setAccessibilityLabel(Some(&NSString::from_str("Weft terminal window")));
            view.setAccessibilityChildren(Some(&root_children));
            true
        }));

        if matches!(result, Ok(true)) {
            self.previous_nodes = nodes;
            self.previous_scale = scale;
            self.previous_height = viewport_height;
        } else if result.is_err() {
            tracing::warn!("failed to update AppKit accessibility tree");
        }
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
