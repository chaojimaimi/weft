//! v1.20.22 (PLAN_v12022 §5): VoiceOver/AX audit probe — WEFT_AX_PROBE_STATE
//! gated, debug builds only (P3 review: release builds never carry it).
//!
//! WHY this ships: the 5-state AX tree dumps produced by this probe are the
//! acceptance artifacts AND the future regression baseline for the AX bridge
//! (docs/superpowers/plans/2026-12-18-v1.20.22-ax-fixes.md §6.7). It is a
//! DEMO-ONLY harness: it stages synthetic terminal content, dumps the AX
//! tree, and EXITS the process — it must never run in normal use.
//!
//! Gating (defense in depth):
//! 1. `#[cfg(debug_assertions)]` on the `mod` declaration and the redraw
//!    hook — release builds have no probe code at all;
//! 2. `WEFT_AX_PROBE_STATE` env (name deliberately loud; the
//!    `WEFT_ALLOW_SECOND_INSTANCE` hatch precedent). Unset → the tick is a
//!    single env read and inert.
//!
//! `WEFT_AX_PROBE_STATE` selects a staging scenario:
//!   base | palette | settings | find | sidebar
//! On the first redraw after a live session exists, the probe stages the
//! scenario (seeds 30 history lines + one completed block via OSC 133, then
//! opens the requested overlay through the normal execute_action path),
//! lets the AX bridge rebuild for a settle window, then dumps BOTH:
//!   1. the app's own AX tree via AXUIElementCreateApplication(own pid)
//!      (self-inspection is TCC-exempt) — what an AT client would see, and
//!   2. the direct AppKit tree by walking the winit content view with the
//!      NSAccessibility protocol getters (no AX server involved),
//!      to `$WEFT_AX_PROBE_DIR/<state>.json` (default /tmp/weft-ax-probe),
//!      then exits the process.
//!
//! Companion env: `WEFT_ALLOW_SECOND_INSTANCE=1` + `XDG_CACHE_HOME` isolate
//! the probe run from a live Weft instance (audit harness §1.1).

#[cfg(debug_assertions)]
use std::sync::{Mutex, OnceLock};
#[cfg(debug_assertions)]
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(debug_assertions)]
use objc2::msg_send;
#[cfg(debug_assertions)]
use objc2::rc::Retained;
#[cfg(debug_assertions)]
use objc2::runtime::AnyObject;
#[cfg(debug_assertions)]
use objc2::ClassType;
#[cfg(debug_assertions)]
use objc2_foundation::{NSArray, NSRect, NSString};
#[cfg(debug_assertions)]
use serde_json::{json, Map, Value};

#[cfg(debug_assertions)]
use crate::App;
#[cfg(debug_assertions)]
use weft_core::config::Action;

#[cfg(debug_assertions)]
use winit::raw_window_handle::HasWindowHandle;

/// Settle window: enough frames for the 50ms-throttled AX rebuilds to have
/// re-synced after staging, and for the 180/150ms overlay animations to land.
#[cfg(debug_assertions)]
const STAGE_SETTLE: Duration = Duration::from_millis(1600);
/// Safety valve: if no live session ever appears, dump after this long.
#[cfg(debug_assertions)]
const STAGE_DEADLINE: Duration = Duration::from_millis(12_000);

/// Output directory for the JSON dumps (overridable so the acceptance runs
/// never clobber the original audit baseline in /tmp/weft-ax-audit).
#[cfg(debug_assertions)]
fn out_dir() -> String {
    std::env::var("WEFT_AX_PROBE_DIR").unwrap_or_else(|_| "/tmp/weft-ax-probe".into())
}

// ── raw AX runtime bindings (HIServices via ApplicationServices umbrella) ──

#[cfg(debug_assertions)]
type CFRef = *mut AnyObject;

#[cfg(debug_assertions)]
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFStringCreateWithCString(alloc: *const AnyObject, bytes: *const u8, encoding: u32)
        -> CFRef;
    fn CFStringGetCString(
        the_string: CFRef,
        buffer: *mut u8,
        buffer_size: isize,
        encoding: u32,
    ) -> bool;
    fn CFArrayGetCount(the_array: CFRef) -> isize;
    fn CFArrayGetValueAtIndex(the_array: CFRef, idx: isize) -> CFRef;
    fn CFGetTypeID(cf: CFRef) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFBooleanGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFNumberGetValue(number: CFRef, the_type: usize, value_ptr: *mut f64) -> bool;
    fn CFBooleanGetValue(boolean: CFRef) -> bool;
}

#[cfg(debug_assertions)]
#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXUIElementCreateApplication(pid: i32) -> CFRef;
    fn AXUIElementCopyAttributeValue(element: CFRef, attribute: CFRef, value: *mut CFRef) -> i32;
    /// AXValue extraction; `the_type` 3 = kAXValueCGRectType.
    fn AXValueGetValue(value: CFRef, the_type: u32, value_ptr: *mut [f64; 4]) -> bool;
}

#[cfg(debug_assertions)]
const CF_UTF8: u32 = 0x0800_0100;
#[cfg(debug_assertions)]
const AX_VALUE_CGRECT: u32 = 3;
#[cfg(debug_assertions)]
const K_CF_NUMBER_FLOAT64: usize = 6;

#[cfg(debug_assertions)]
fn cfstr(name: &str) -> CFRef {
    let mut buf = name.as_bytes().to_vec();
    buf.push(0);
    // `buf` is NUL-terminated UTF-8 valid for the whole call; the CFRef is
    // deliberately never CFRelease'd — probe-only harness (module header)
    // that exits the process after the dump.
    // SAFETY: CF 拷贝字节不留存指针；NULL allocator = kCFAllocatorDefault
    //（CF 契约），CF_UTF8 是合法编码。
    unsafe { CFStringCreateWithCString(std::ptr::null(), buf.as_ptr(), CF_UTF8) }
}

#[cfg(debug_assertions)]
fn cf_string_to_string(cf: CFRef) -> Option<String> {
    if cf.is_null() {
        return None;
    }
    let mut buf = [0u8; 8192];
    // SAFETY: `cf` 上方 null-check；`buf` 是 8192 字节栈数组且 buffer_size
    // 即其全长——CF 契约保证至多写 buffer_size-1 字节 + NUL，无越界。
    let ok = unsafe { CFStringGetCString(cf, buf.as_mut_ptr(), buf.len() as isize, CF_UTF8) };
    ok.then(|| {
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        String::from_utf8_lossy(&buf[..end]).into_owned()
    })
}

#[cfg(debug_assertions)]
fn ax_attr(element: CFRef, attr: &str) -> Option<CFRef> {
    let name = cfstr(attr);
    let mut out: CFRef = std::ptr::null_mut();
    // `element` 溯源：dump_ax_tree 的 null-check app / ax_attr 自身的非空
    // 返回 / AX server 回填的数组元素（依据：Apple AX API contract）。
    // SAFETY: element 为 AX 运行时签发的活元素，name 是字面量 cfstr，
    // &mut out 是被调用方回填的对齐 CFRef 槽位；err==0 && 非空才使用。
    let err = unsafe { AXUIElementCopyAttributeValue(element, name, &mut out) };
    (err == 0 && !out.is_null()).then_some(out)
}

#[cfg(debug_assertions)]
fn cf_to_json(cf: CFRef) -> Value {
    if cf.is_null() {
        return Value::Null;
    }
    let tid = unsafe { CFGetTypeID(cf) };
    // SAFETY: `cf` 上方 null-check，且按自身 CFTypeID 分派——每个 typed
    // getter 只在类型 id 匹配的对象上调用（CF 前置条件）。
    unsafe {
        if tid == CFStringGetTypeID() {
            return cf_string_to_string(cf)
                .map(Value::String)
                .unwrap_or(Value::Null);
        }
        if tid == CFBooleanGetTypeID() {
            return Value::Bool(CFBooleanGetValue(cf));
        }
        if tid == CFNumberGetTypeID() {
            let mut v = 0f64;
            if CFNumberGetValue(cf, K_CF_NUMBER_FLOAT64, &mut v) {
                return json!(v);
            }
        }
    }
    Value::Null
}

#[cfg(debug_assertions)]
fn truncated(s: &str) -> String {
    truncated_at(s, 600)
}

/// AXValue strings get a bigger budget: the v1.20.22 full-session terminal
/// value is the P0-2 acceptance artifact and must survive the dump intact
/// (600 chars clipped the block history mid-way).
#[cfg(debug_assertions)]
fn truncated_value(s: &str) -> String {
    truncated_at(s, 8000)
}

#[cfg(debug_assertions)]
fn truncated_at(s: &str, limit: usize) -> String {
    if s.len() <= limit {
        return s.to_string();
    }
    let mut end = limit;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…[truncated {} chars total]", &s[..end], s.len())
}

// ── AX-server tree dump (what an AT client sees) ──────────────────────────

#[cfg(debug_assertions)]
const MAX_DEPTH: usize = 12;
#[cfg(debug_assertions)]
const MAX_NODES: usize = 4000;

#[cfg(debug_assertions)]
struct WalkBudget(usize);

#[cfg(debug_assertions)]
fn ax_string_attr(element: CFRef, attr: &str) -> Option<String> {
    ax_attr(element, attr).and_then(cf_string_to_string)
}

#[cfg(debug_assertions)]
fn ax_node(element: CFRef, depth: usize, budget: &mut WalkBudget) -> Value {
    budget.0 += 1;
    let mut obj = Map::new();
    obj.insert(
        "role".into(),
        ax_string_attr(element, "AXRole")
            .map(Value::String)
            .unwrap_or(Value::Null),
    );
    obj.insert(
        "subrole".into(),
        ax_string_attr(element, "AXSubrole")
            .map(Value::String)
            .unwrap_or(Value::Null),
    );
    obj.insert(
        "label".into(),
        ax_string_attr(element, "AXDescription")
            .or_else(|| ax_string_attr(element, "AXTitle"))
            .map(|s| Value::String(truncated(&s)))
            .unwrap_or(Value::Null),
    );
    obj.insert(
        "value".into(),
        ax_attr(element, "AXValue")
            .map(|v| match cf_to_json(v) {
                Value::String(s) => Value::String(truncated_value(&s)),
                other => other,
            })
            .unwrap_or(Value::Null),
    );
    // v1.20.22: non-text roles carry their state via AXValueDescription
    // (settings row values, find match counts) — dump it next to AXValue.
    obj.insert(
        "valueDescription".into(),
        ax_string_attr(element, "AXValueDescription")
            .map(|s| Value::String(truncated(&s)))
            .unwrap_or(Value::Null),
    );
    obj.insert(
        "identifier".into(),
        ax_string_attr(element, "AXIdentifier")
            .map(Value::String)
            .unwrap_or(Value::Null),
    );
    obj.insert(
        "focused".into(),
        ax_attr(element, "AXFocused")
            .map(cf_to_json)
            .unwrap_or(Value::Null),
    );
    obj.insert(
        "selected".into(),
        ax_attr(element, "AXSelected")
            .map(cf_to_json)
            .unwrap_or(Value::Null),
    );
    obj.insert(
        "frame".into(),
        ax_attr(element, "AXFrame")
            .and_then(|v| {
                let mut rect = [0f64; 4];
                // SAFETY: `v` 是 ax_attr 返回的非空 AXFrame 值；AX 契约定义
                // AXFrame 为 CGRect 型 AXValue（type=3），载荷恰为 4 个 f64
                // 读入对齐栈数组（依据: Apple AX API）。false → 丢弃。
                unsafe { AXValueGetValue(v, AX_VALUE_CGRECT, &mut rect) }.then_some(rect)
            })
            .map(|r| json!([r[0].round(), r[1].round(), r[2].round(), r[3].round()]))
            .unwrap_or(Value::Null),
    );
    if depth >= MAX_DEPTH {
        obj.insert("childrenTruncated".into(), json!(DEPTH_LIMIT));
        return Value::Object(obj);
    }
    let children = ax_attr(element, "AXChildren")
        .map(|arr| {
            // SAFETY: `arr` is the non-null CFArray returned by ax_attr
            // (AX's AXChildren attribute — the AX server supplies live
            // arrays); CFArrayGetCount only reads the array header.
            let n = unsafe { CFArrayGetCount(arr) };
            let mut out = Vec::new();
            for i in 0..n {
                if budget.0 >= MAX_NODES {
                    obj.insert("childrenTruncated".into(), json!(budget.0));
                    break;
                }
                // SAFETY: `i` is in 0..n where n = CFArrayGetCount of the
                // same array — the documented valid index range.
                let child = unsafe { CFArrayGetValueAtIndex(arr, i) };
                out.push(ax_node(child, depth + 1, budget));
            }
            out
        })
        .unwrap_or_default();
    obj.insert("children".into(), Value::Array(children));
    Value::Object(obj)
}

#[cfg(debug_assertions)]
const DEPTH_LIMIT: &str = "depth limit";

#[cfg(debug_assertions)]
/// The plain NSAccessibility getter sweep for one walk node (v1.20.23 batch
/// 5: moved verbatim out of `direct_node`).
///
/// M-3 (rust-reviewer): every msg_send executed during the walk is
/// wrapped in catch_unwind per the project's ObjC discipline
/// (macos_window.rs precedent — a nounwind-abort ObjC exception must not
/// kill the process mid-dump): the attribute block below, the
/// is_kind/ns_string_value helpers (each guards its own sends), and the
/// accessibilityChildren fetch further down. Probe-quality containment:
/// on a trapped exception the node keeps whatever attributes were
/// collected and its children walk stops.
/// SAFETY: `obj` 是 walk 传入的活节点；下方均为 plain NSAccessibility
/// getter（裸返回指针经 ns_string_value 的 kind-check 消费）。
#[cfg(debug_assertions)]
fn fill_ax_attributes(obj: &AnyObject, obj_out: &mut Map<String, Value>) {
    let fill = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        // Raw-pointer returns: our probe objects always answer these with
        // NSString/NSArray; kind-check before touching the payload.
        let role: *mut AnyObject = msg_send![obj, accessibilityRole];
        obj_out.insert(
            "role".into(),
            if !role.is_null() {
                ns_string_value(&*role)
            } else {
                Value::Null
            },
        );
        let subrole: *mut AnyObject = msg_send![obj, accessibilitySubrole];
        obj_out.insert(
            "subrole".into(),
            if !subrole.is_null() {
                ns_string_value(&*subrole)
            } else {
                Value::Null
            },
        );
        let label: *mut AnyObject = msg_send![obj, accessibilityLabel];
        obj_out.insert(
            "label".into(),
            if !label.is_null() {
                ns_string_value(&*label)
            } else {
                Value::Null
            },
        );
        let value: *mut AnyObject = msg_send![obj, accessibilityValue];
        obj_out.insert(
            "value".into(),
            if !value.is_null() {
                ns_string_value(&*value)
            } else {
                Value::Null
            },
        );
        let identifier: *mut AnyObject = msg_send![obj, accessibilityIdentifier];
        obj_out.insert(
            "identifier".into(),
            if !identifier.is_null() {
                ns_string_value(&*identifier)
            } else {
                Value::Null
            },
        );
        let focused: bool = msg_send![obj, isAccessibilityFocused];
        obj_out.insert("focused".into(), json!(focused));
        let selected: bool = msg_send![obj, isAccessibilitySelected];
        obj_out.insert("selected".into(), json!(selected));
        let element: bool = msg_send![obj, isAccessibilityElement];
        obj_out.insert("isElement".into(), json!(element));
        let frame: NSRect = msg_send![obj, accessibilityFrame];
        obj_out.insert(
            "screenFrame".into(),
            json!([
                frame.origin.x.round(),
                frame.origin.y.round(),
                frame.size.width.round(),
                frame.size.height.round()
            ]),
        );
    }));
    if fill.is_err() {
        obj_out.insert(
            "childWalkError".into(),
            json!("objc exception contained by catch_unwind"),
        );
    }
}

fn dump_ax_tree(errors: &mut Vec<String>) -> Value {
    // SAFETY: plain constructor — allocates a new AXUIElement for our own
    // pid (self-inspection is TCC-exempt, module header §1); the u32→i32
    // pid cast preserves the value (pids < 2^31). NULL is checked below.
    let app = unsafe { AXUIElementCreateApplication(std::process::id() as i32) };
    if app.is_null() {
        errors.push("AXUIElementCreateApplication returned NULL".into());
        return Value::Null;
    }
    let mut budget = WalkBudget(0);
    let mut windows = Vec::new();
    match ax_attr(app, "AXWindows") {
        Some(arr) => {
            // SAFETY: `arr` is the non-null AXWindows array from ax_attr;
            // CFArrayGetCount only reads the array header.
            let n = unsafe { CFArrayGetCount(arr) };
            if n == 0 {
                errors.push("AXWindows: empty array".into());
            }
            for i in 0..n {
                // SAFETY: `i` < n = CFArrayGetCount(arr) — documented valid
                // index range on that same array.
                let w = unsafe { CFArrayGetValueAtIndex(arr, i) };
                windows.push(ax_node(w, 0, &mut budget));
            }
        }
        None => errors.push("AXWindows: attribute unavailable (no windows or AX error)".into()),
    }
    let focused = ax_attr(app, "AXFocusedUIElement")
        .map(|f| ax_node(f, 0, &mut budget))
        .unwrap_or(Value::Null);
    let menu_bar = ax_attr(app, "AXMenuBar")
        .map(|m| ax_node(m, 0, &mut budget))
        .unwrap_or(Value::Null);
    json!({
        "windows": windows,
        "focusedElement": focused,
        "menuBar": menu_bar,
        "nodeCount": budget.0,
    })
}

// ── direct AppKit tree (no AX server; NSAccessibility protocol getters) ────

#[cfg(debug_assertions)]
fn is_kind(obj: &AnyObject, class: &objc2::runtime::AnyClass) -> bool {
    // SAFETY: `obj` 是 AppKit walk 传来的非空 &AnyObject，`class` 是已注册
    // 运行时类；isKindOfClass: 是 plain NSObject 查询。catch_unwind 是
    // AGENTS.md ObjC 规则（nounwind abort 不许杀进程），false → Value::Null。
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        msg_send![obj, isKindOfClass: class]
    }))
    .unwrap_or_else(|_| {
        tracing::debug!("ax-probe: isKindOfClass msg_send panicked; treating as unknown kind");
        false
    })
}

/// objc NSString pointer -> serde_json string (checked kind, probe-quality).
#[cfg(debug_assertions)]
fn ns_string_value(obj: &AnyObject) -> Value {
    if !is_kind(obj, NSString::class()) {
        return Value::Null;
    }
    let s: Option<Retained<NSString>> =
        // SAFETY: `obj` 上方已 kind-check 为 NSString，[obj self] 返回接收者
        // 自身（非空、活），Retained::retain 使 `s` 绑定期持有引用；外层
        // catch_unwind 遵循 AGENTS.md ObjC 规则。
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
            let ptr: *mut AnyObject = msg_send![obj, self];
            Retained::retain(ptr.cast::<NSString>())
        }))
        .unwrap_or_else(|_| {
            tracing::debug!("ax-probe: NSString msg_send panicked; value dropped");
            None
        });
    s.map(|s| Value::String(truncated(&s.to_string())))
        .unwrap_or(Value::Null)
}

#[cfg(debug_assertions)]
fn direct_node(obj: &AnyObject, depth: usize, budget: &mut WalkBudget) -> Value {
    budget.0 += 1;
    let mut obj_out = Map::new();
    // v1.20.23 governance batch 5 (C-class <90 fn budget): the plain-getter
    // attribute sweep moved verbatim to `fill_ax_attributes` (body and
    // comments unchanged — only the location). Containment contract
    // unchanged: a trapped exception records `childWalkError` inside the
    // helper and the node keeps whatever was collected.
    fill_ax_attributes(obj, &mut obj_out);
    if depth >= MAX_DEPTH {
        obj_out.insert("childrenTruncated".into(), json!(DEPTH_LIMIT));
        return Value::Object(obj_out);
    }
    let children: *mut NSArray =
        // SAFETY: `obj` 是 AppKit walk 的活节点；accessibilityChildren 返回
        // nil（合法）或 NSArray 指针，下方 null-check；catch_unwind 遵循
        // M-3 规则（panic → "无 children" + dump 标记）。
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
            msg_send![obj, accessibilityChildren]
        }))
        .unwrap_or_else(|_| {
            tracing::debug!("ax-probe: accessibilityChildren msg_send panicked; walk skipped");
            obj_out.insert(
                "childWalkError".into(),
                json!("accessibilityChildren msg_send panicked"),
            );
            std::ptr::null_mut()
        });
    let mut out = Vec::new();
    if !children.is_null() {
        // SAFETY: `children` 是上一条 getter 刚返回的主线程指针（AppKit 事件
        // 循环 autorelease 作用域内，仍活）；Retained::retain 是接管 +0
        //（autoreleased）getter 返回值的文档化方式。
        let arr: Option<Retained<NSArray>> = unsafe { Retained::retain(children) };
        if let Some(arr) = arr {
            for child in arr.iter() {
                if budget.0 >= MAX_NODES {
                    obj_out.insert("childrenTruncated".into(), json!(budget.0));
                    break;
                }
                out.push(direct_node(child, depth + 1, budget));
            }
        }
    }
    obj_out.insert("children".into(), Value::Array(out));
    Value::Object(obj_out)
}

#[cfg(debug_assertions)]
fn dump_direct_tree(app: &App, errors: &mut Vec<String>) -> Value {
    let Some(window) = app.window.as_ref() else {
        errors.push("direct tree: no winit window".into());
        return Value::Null;
    };
    let raw = window.window_handle().ok().map(|handle| handle.as_raw()); // None 由下方 let-else 记入 errors（探针自报）
    let Some(winit::raw_window_handle::RawWindowHandle::AppKit(appkit)) = raw else {
        errors.push("direct tree: not an AppKit window handle".into());
        return Value::Null;
    };
    let Some(view): Option<Retained<objc2_app_kit::NSView>> =
        // SAFETY: appkit.ns_view 是 `app.window`（Some）的活 winit-owned
        // content NSView（窗口生命期有效，调用不越其界）；retain 活对象
        // sound（macos_window.rs house precedent），失败降级到下方错误分支。
        (unsafe { Retained::retain(appkit.ns_view.as_ptr().cast()) })
    else {
        errors.push("direct tree: NSView retain failed".into());
        return Value::Null;
    };
    let mut budget = WalkBudget(0);
    direct_node(&view, 0, &mut budget)
}

// ── staging ────────────────────────────────────────────────────────────────

#[cfg(debug_assertions)]
fn seed_terminal(app: &mut App) {
    let Some(tab) = app.sessions.active() else {
        return;
    };
    // v1.20.22 acceptance: phase 1 opens the block ONLY (tagged 133;A/B/C).
    // The 30 history lines are fed by `seed_block_close` in a LATER batch —
    // INSIDE the block — so the P0-2 criterion ("the AX value contains
    // scrollback the viewport cannot show") runs against real block output.
    // Same-batch B+output raced the ZLE-echo/bootstrap gates (the audit's
    // first-run blocks=0 artifact) — two-phase staging mirrors a real
    // command (open → run → close).
    let seed =
        "\x1b]133;A;weft-shell\x07\x1b]133;B;weft-shell\x07\x1b]133;C;weft-shell\x07".to_string();
    tab.with_terminal(|t| t.process(seed.as_bytes()));
    app.request_redraw();
}

#[cfg(debug_assertions)]
fn seed_block_close(app: &mut App) {
    let Some(tab) = app.sessions.active() else {
        return;
    };
    let mut batch = String::new();
    for i in 1..=30 {
        batch.push_str(&format!("seed history line {i:02} — AX audit staging\r\n"));
    }
    batch.push_str("$ echo hello-from-ax-audit\r\n");
    batch.push_str("hello-from-ax-audit output\r\n");
    batch.push_str("\x1b]133;D;0;weft-shell\x07\x1b]133;A;weft-shell\x07$ ");
    tab.with_terminal(|t| t.process(batch.as_bytes()));
    app.request_redraw();
}

#[cfg(debug_assertions)]
fn stage(app: &mut App, state: &str) {
    seed_terminal(app);
    let action = match state {
        "palette" => Some(Action::ToggleCommandPalette),
        "settings" => Some(Action::ToggleSettings),
        "find" => Some(Action::FindInGrid),
        "sidebar" => Some(Action::ToggleBlockPanel),
        _ => None,
    };
    if let Some(action) = action {
        app.execute_action(action);
    }
    app.request_redraw();
}

// ── tick ───────────────────────────────────────────────────────────────────

#[cfg(debug_assertions)]
struct ProbeState {
    staged_at: Option<Instant>,
    block_closed: bool,
    started_at: Instant,
    /// v1.20.22: the block-open batch waits this long after the first live
    /// session — the shell's ZLE-echo gate drops 133;B within 200ms of the
    /// bootstrap precmd (the audit's first-run artifact), so staging must
    /// land well past it.
    booted_at: Option<Instant>,
}

/// Delay between the first live session and the block-open batch.
const BOOT_WAIT: Duration = Duration::from_millis(600);

#[cfg(debug_assertions)]
static PROBE: OnceLock<Mutex<ProbeState>> = OnceLock::new();

/// Called from the redraw path after `update_accessibility_tree`.
/// Inert (single env read) when WEFT_AX_PROBE_STATE is unset — the normal
/// app is unaffected.
#[cfg(debug_assertions)]
pub(crate) fn tick(app: &mut App) {
    let Ok(env_state) = std::env::var("WEFT_AX_PROBE_STATE") else {
        return;
    };
    let state = match env_state.as_str() {
        "palette" => "palette",
        "settings" => "settings",
        "find" => "find",
        "sidebar" => "sidebar",
        _ => "base",
    };
    let mutex = PROBE.get_or_init(|| {
        Mutex::new(ProbeState {
            staged_at: None,
            block_closed: false,
            started_at: Instant::now(),
            booted_at: None,
        })
    });
    let mut guard = match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };

    if guard.booted_at.is_none() {
        guard.booted_at = Some(Instant::now());
    }
    let staged_at = match guard.staged_at {
        Some(staged_at) => staged_at,
        None => {
            if app.sessions.is_empty() {
                if guard.started_at.elapsed() < STAGE_DEADLINE {
                    app.request_redraw();
                    return;
                }
                // Deadline hit without a live session: dump whatever exists.
                guard.started_at
            } else if guard.booted_at.is_some_and(|b| b.elapsed() < BOOT_WAIT) {
                // Inside the ZLE-echo gate window — hold the open batch.
                app.request_redraw();
                return;
            } else {
                stage(app, state);
                guard.staged_at = Some(Instant::now());
                app.request_redraw();
                return;
            }
        }
    };
    if staged_at.elapsed() < STAGE_SETTLE {
        // Past the 200ms ZLE-echo gate: close the seeded block so it
        // finalizes into the tracker before the dump.
        if staged_at.elapsed() >= Duration::from_millis(300) && !guard.block_closed {
            seed_block_close(app);
            guard.block_closed = true;
        }
        app.request_redraw();
        return;
    }

    let mut errors = Vec::new();
    dump_terminal_evidence(app);
    let ax_tree = dump_ax_tree(&mut errors);
    let direct_tree = dump_direct_tree(app, &mut errors);
    // v1.20.23 governance batch 5 (C-class <90 fn budget): the DEMO-ONLY
    // evidence dump and the report write split out of `tick` verbatim (body
    // unchanged, only the location); `write_probe_report` still ends in
    // `process::exit`, so the tail call never returns.
    write_probe_report(state, errors, ax_tree, direct_tree);
}

/// DEMO-ONLY evidence: what does the active terminal actually hold?
/// (v1.20.23 batch 5: moved verbatim out of `tick`.)
#[cfg(debug_assertions)]
fn dump_terminal_evidence(app: &App) {
    if let Some(tab) = app.sessions.active() {
        tab.with_terminal(|t| {
            eprintln!(
                "probe-dbg: active session={} show_block_view={} blocks={} grid={}x{}",
                tab.session_id,
                t.show_block_view(),
                t.block_tracker().session_blocks().len(),
                t.grid().num_cols,
                t.grid().num_rows,
            );
            for row in 0..t.grid().num_rows.min(6) {
                eprintln!("probe-dbg: row{row}={:?}", t.grid().displayed_row_text(row));
            }
            // Mirror the AX snapshot's block-view branch to see why it yields
            // empty text (None vs filtered-out rows).
            if let Some((rows, _, _, _)) = app.compute_block_view_rows_for(tab, t) {
                let selectable: Vec<_> = rows
                    .iter()
                    .filter(|row| row.is_selectable() && !row.text.is_empty())
                    .collect();
                eprintln!(
                    "probe-dbg: block_rows={} selectable={}",
                    rows.len(),
                    selectable.len()
                );
                for row in selectable.iter().take(4) {
                    eprintln!("probe-dbg: brow {:?}", row.text);
                }
            } else {
                eprintln!("probe-dbg: compute_block_view_rows_for returned None");
            }
        });
    } else {
        eprintln!("probe-dbg: no active session at dump time");
    }
}

/// Serialize the two tree dumps + errors to `$WEFT_AX_PROBE_DIR/<state>.json`
/// and exit the process (the probe's one-shot contract; moved verbatim out of
/// `tick`, v1.20.23 batch 5).
#[cfg(debug_assertions)]
fn write_probe_report(state: &str, errors: Vec<String>, ax_tree: Value, direct_tree: Value) -> ! {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let report = json!({
        "probe": "weft-ax-probe",
        "state": state,
        "pid": std::process::id(),
        "unixSeconds": secs,
        "errors": errors,
        "axServerTree": ax_tree,
        "directAppKitTree": direct_tree,
    });
    let dir = out_dir();
    let path = format!("{dir}/{state}.json");
    match serde_json::to_string_pretty(&report) {
        Ok(text) => {
            if let Err(error) = std::fs::write(&path, text) {
                eprintln!("ax-probe: write {path} failed: {error}");
            } else {
                eprintln!("ax-probe: dumped {path}");
            }
        }
        Err(error) => eprintln!("ax-probe: json encode failed: {error}"),
    }
    std::process::exit(0);
}
