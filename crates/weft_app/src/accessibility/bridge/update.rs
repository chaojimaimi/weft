//! `AccessibilityBridge::update` — the AppKit tree-sync pass, moved
//! verbatim from `bridge.rs` (v1.20.23 governance batch 5 A-class:
//! whole-function relocation, zero body rewrite). Only the location and
//! the imports moved; the body (including comments) is byte-identical.
//! `native_role` stays private in the parent and is reached through
//! `super::` — this module is its descendant, so visibility is unchanged.

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::DeclaredClass;
use objc2_app_kit::{
    NSAccessibility, NSAccessibilityFocusedUIElementChangedNotification,
    NSAccessibilityFrameInView, NSAccessibilityGroupRole, NSAccessibilityPostNotification, NSView,
};
use objc2_foundation::{NSArray, NSString};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

use super::{native_role, view_space_frame, AccessibilityBridge, WeftAccessibilityElement};
use crate::accessibility_model::{
    role_exposes_text_value, stable_id, structure_changed, AccessibilityNode,
};

impl AccessibilityBridge {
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
}
