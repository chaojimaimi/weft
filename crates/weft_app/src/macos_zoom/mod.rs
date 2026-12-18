//! Programmatic-zoom sequence ownership (PLAN_zoom_sequence_ownership Z-d)
//! and the displayLayer pull wiring (Appendix E-2, Z-f).
//!
//! Double-clicking the titlebar zooms the window programmatically. The zoom
//! runs INSIDE a live-resize window (`inLiveResize == true` at the old
//! windowWillResize callback -- 1.12.6 field diagnostics), so a stamp taken
//! there is both wrong and exempted; and the drawable pre-sizing that used
//! to live in that callback created a REVERSE mismatch (new drawable / old
//! bounds). Z-d moves the drawable sync to the point where the bounds are
//! actually applied: the NSView `setFrameSize:` callback.
//!
//! winit 0.30.13's `WinitView` does not implement `setFrameSize:` (verified
//! against the registry sources -- the base NSView implementation is reached
//! through inheritance), so `class_addMethod` adds exactly that method to
//! the view class and AppKit's setFrame flow calls it synchronously with the
//! new size. The IMP forwards to super FIRST (`[super setFrameSize:]` is the
//! primitive that applies the new size AND emits `frameDidChange:` -- the
//! source of winit's Resized events; omitting the forward would stall the
//! whole resize pipeline), then sizes the Metal layer's drawable to
//! `size × contentsScale` -- the `warp_view_set_frame_size` trick (Warp
//! window.rs:1361) -- so the drawable and the bounds change in the same
//! callback and the compositor never sees a mismatched pair.
//!
//! The zoom-sequence marker itself lives in the Resized path: a PROGRAMMATIC
//! zoom arrives as a one-shot size jump with inLiveResize already false
//! (`is_programmatic_resize_jump`), while a drag streams small steps inside
//! a live-resize gesture -- the guard separates the two cleanly.
//!
//! Every ObjC interaction is wrapped in `catch_unwind` + `tracing::error!`
//! (VULN-005 house style): any failure degrades to the pre-fix behaviour
//! (stretch for a frame), never aborts. The IMP bodies additionally wrap
//! their ObjC segments in `objc2::exception::catch` (review MEDIUM,
//! dock_progress precedent): an NSException escaping an extern "C" IMP
//! aborts the process before Rust unwinding, so it is caught and degraded to
//! a logged segment skip instead.

/// Add `setFrameSize:` to the winit view class. Call once from the main
/// thread after window creation; a repeated call is a no-op by virtue of the
/// `class_addMethod` return value (see the install log lines).
///
/// Guard semantics (PLAN Z-d, rust-reviewer P0): `class_addMethod` succeeds
/// when the class itself lacks the selector (our case -- the base NSView
/// implementation is reached through inheritance and remains reachable via
/// super) and returns false ONLY when the class itself already implements it
/// (i.e. a future winit implements `setFrameSize:` -- the one case we must
/// not touch). A false return therefore means "hook not installed, behaviour
/// degrades to the 1.12.7 form".
pub(crate) fn install_zoom_sequence_hook(window: &winit::window::Window) {
    use objc2::rc::Retained;
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let Ok(handle) = window.window_handle() else {
        return;
    };
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return;
    };
    // SAFETY: the raw-window-handle AppKit view is the live winit-owned
    // NSView for the window's lifetime; `retain` on a live object is sound.
    let Some(view) =
        (unsafe { Retained::retain(appkit.ns_view.as_ptr().cast::<objc2_app_kit::NSView>()) })
    else {
        return;
    };

    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        use objc2::runtime::AnyObject;

        // SAFETY: `object_getClass` on a live object always returns the
        // initialized class object.
        let view_class = unsafe {
            objc2::ffi::object_getClass(Retained::as_ptr(&view) as *mut AnyObject as *mut _)
        } as *mut _;
        let sel = objc2::sel!(setFrameSize:);
        // SAFETY (类型标注): IMP 的 Rust 签名必须与下方注册的 type encoding
        // 匹配——"v@:{CGSize=dd}" = void 返回, id self, SEL _cmd, NSSize
        // 参数（类自身未实现该 selector，见 `added` 分支）。
        let imp: unsafe extern "C" fn(
            *mut AnyObject,
            objc2::runtime::Sel,
            objc2_foundation::NSSize,
        ) = set_frame_size_imp;
        // SAFETY: transmute between the typed extern "C" fn pointer and the
        // runtime's untyped `Imp` form is sound for the ObjC calling
        // convention (macos_window.rs override 同款).
        let imp_raw: unsafe extern "C" fn() = unsafe { std::mem::transmute(imp) };
        // Type encoding: "v@:{CGSize=dd}" = void return, id self, SEL _cmd,
        // NSSize argument.
        let types: &'static std::ffi::CStr = c"v@:{CGSize=dd}";
        // SAFETY: view_class 是活 winit view 的 class（object_getClass 取得）；
        // class_addMethod 只在该类自身缺少 setFrameSize: 时成功（见 `added`
        // 分支的降级说明），types 编码与 IMP 签名一致。
        let added = unsafe {
            objc2::ffi::class_addMethod(view_class, sel.as_ptr(), Some(imp_raw), types.as_ptr())
        };
        if added {
            tracing::debug!("setFrameSize hook installed on the winit view class");
        } else {
            // Only reachable if a future winit implements the method itself:
            // never replace a winit-owned implementation (PLAN §Z-d guard).
            tracing::debug!(
                "setFrameSize hook not installed: the view class implements it; \
                 zoom channel degrades to the 1.12.7 form"
            );
        }
    }))
    .unwrap_or_else(|_| {
        tracing::error!(
            "setFrameSize hook install panicked; drawable sync is DISABLED this session"
        );
    });
}

/// The drawable-sync + inline-pull segment of the setFrameSize IMP: size the
/// Metal layer's drawable to `size x contentsScale`, then present the cached
/// frame bound to the current CA transaction when the freshen gate opens.
/// Runs inside the IMP's catch_unwind AND `objc2::exception::catch` -- a
/// panic or NSException here degrades to a logged segment skip.
///
/// SAFETY: plain CALayer getters/setters on the live view's layer (attached
/// by `attach_layer_to_nsview`; the typed CAMetalLayer API needs the
/// `CALayer` feature we do not enable, so these stay raw msg_send).
unsafe fn set_frame_size_sync_drawable(
    this: *mut objc2::runtime::AnyObject,
    size: objc2_foundation::NSSize,
) {
    use objc2::msg_send;
    // The bounds just took effect, so size the drawable to match in the
    // SAME main-thread callback -- the compositor never sees a mismatched
    // pair.
    // SAFETY: the layer was attached by `attach_layer_to_nsview` and
    // lives as long as the view; both messages are plain
    // setters/getters.
    let layer: *mut objc2::runtime::AnyObject = unsafe { msg_send![this, layer] };
    if layer.is_null() {
        return;
    }
    // `scale` is hoisted so the inline pull below can convert the
    // logical `size` into physical pixels for the watermark comparison
    // (review M-1: `last_presented` is physical; a logical request
    // would never dedupe on Retina).
    // SAFETY: `layer` 是上方 [this layer] 取得并 null-check 的活 attached
    // layer；contentsScale/setDrawableSize: 都是 plain CALayer getter/setter。
    let scale: f64 = unsafe { msg_send![layer, contentsScale] };
    unsafe {
        let drawable = objc2_foundation::NSSize::new(size.width * scale, size.height * scale);
        let _: () = msg_send![layer, setDrawableSize: drawable]; // best-effort: void 返回绑定（缩放 pull 路径，失败仅延迟一帧）
    }
    // PLAN_zoom appendix G (field round 3): supply the animation frame
    // HERE. `displayLayer:` never dispatched in this environment -- the
    // probe rig proved the chain otherwise complete (makeBackingLayer
    // adoption, delegate == view, needsDisplay == true across ~150
    // commits; field: 41-step zoom, zero pulls, both with and without
    // managed hosting) -- so the trigger cannot be waited on. The
    // injected `setFrameSize:` IS the per-step callback (it runs on
    // every zoom step by construction), so the pull presents from here,
    // bound to the current CA transaction: bounds and pixels commit
    // atomically, no one-beat gap for the compositor to stretch.
    // Gate = the freshen predicate alone (lever / populated cache /
    // stale watermark). NO zoom-window flag: the field burst (41
    // setFrameSize callbacks inside one AppKit animation pass, BEFORE
    // any Resized dispatch -- G-1 timing evidence) would always see the
    // Resized-armed flag false. Drags take one lean 1:1 present per
    // tick ahead of the forced draw (the registered F-3A one-frame-lag
    // semantics; never a stretch), start-up is blocked by the populated
    // leg, and the lever stays authoritative. The displayLayer:
    // delegate + A1 bounds pin remain
    // armed as an inert bonus trigger: should CA ever dispatch it, its
    // watermark dedup makes a double present a no-op.
    // Physical pixels for the watermark comparison (review M-1):
    // `last_presented` is stamped from drawable texture sizes.
    let (pw, ph) = (size.width * scale, size.height * scale);
    let fresh = crate::paint::zoom_render::pull_can_freshen(pw as f32, ph as f32);
    if fresh {
        crate::paint::zoom_render::bind_pull_transaction();
        let presented = crate::paint::zoom_render::redraw_cached_frame(size.width, size.height);
        crate::paint::zoom_render::unbind_pull_transaction();
        tracing::debug!(presented, "setFrameSize inline pull");
    }
}

/// The restore-frame refresh segment of the setFrameSize IMP (Appendix I,
/// review round 2 P1): every REAL resize outside a self-managed animation
/// refreshes the persisted zoom-restore frame, so zoom-out follows a window
/// the user dragged/resized meanwhile. Runs inside the IMP's catch_unwind
/// AND `objc2::exception::catch` like the drawable sync.
///
/// SAFETY: plain NSWindow/NSScreen getters on the live view's window.
unsafe fn set_frame_size_refresh_restore(this: *mut objc2::runtime::AnyObject) {
    use objc2::msg_send;
    // The non-zoomed gate is MANDATORY: a zoom-in's trailing Resized
    // dispatches on the pass AFTER the anim is cleared with frame ==
    // visibleFrame -- without the gate the refresh would overwrite the
    // restore frame with the zoomed-in frame and zoom-out would die. A
    // restore-direction anim's trailing Resized refreshes to the same
    // value (harmless -- pinned in the truth table). Checked FIRST so an
    // active animation skips the whole block (zero msg_sends per step).
    if !zoom_anim_active() {
        // SAFETY: `window` on a live view returns its NSWindow
        // (unretained); frame/screen/visibleFrame are plain NSWindow and
        // NSScreen getters returning by-value geometry.
        let window: *mut objc2::runtime::AnyObject = unsafe { msg_send![this, window] };
        if !window.is_null() {
            // SAFETY: `window` 是上一条 [this window] 取得并 null-check 的
            // 活 NSWindow；frame/screen 是 plain NSWindow getter。
            let wframe: objc2_foundation::NSRect = unsafe { msg_send![window, frame] };
            let screen: *mut objc2::runtime::AnyObject = unsafe { msg_send![window, screen] };
            if !screen.is_null() {
                // SAFETY: `screen` 是上方 null-check 的活 NSScreen；
                // visibleFrame 是 plain NSScreen getter（by value）。
                let vis: objc2_foundation::NSRect = unsafe { msg_send![screen, visibleFrame] };
                let f = (
                    wframe.origin.x,
                    wframe.origin.y,
                    wframe.size.width,
                    wframe.size.height,
                );
                let v = (vis.origin.x, vis.origin.y, vis.size.width, vis.size.height);
                if should_refresh_restore(false, f, v, ZOOM_EPSILON_PT) {
                    set_zoom_restore_frame(f);
                }
            }
        }
    }
}

/// The injected `setFrameSize:` IMP. Warp host_view.m:133-145 shape:
/// entry `changed` short-circuit, size validation, super FIRST (applies the
/// new size AND emits `frameDidChange:` -- the source of winit's Resized
/// events; skipping it stalls the whole resize pipeline), then the drawable
/// sync. `self` IS the target view (`setFrameSize:` is an NSView method).
/// The two ObjC segments after the super forward each get their own
/// `objc2::exception::catch` inside the catch_unwind (review MEDIUM).
///
/// SAFETY: 注入 IMP 契约——`this` 是 class_addMethod 挂上 setFrameSize:
/// 的那个活 winit NSView（AppKit 回调传入），`size` 与注册编码
/// "v@:{CGSize=dd}" 匹配；body 内所有 ObjC 段都有 exception::catch /
/// catch_unwind 双层守卫（段级 SAFETY 注见各 helper 与块内）。
unsafe extern "C" fn set_frame_size_imp(
    this: *mut objc2::runtime::AnyObject,
    _cmd: objc2::runtime::Sel,
    size: objc2_foundation::NSSize,
) {
    use objc2::msg_send;
    use objc2::ClassType;

    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // Entry `changed` short-circuit (Warp host_view.m:134): the frame is
        // still the OLD size here -- `[super setFrameSize:]` below applies
        // the new one. NSException guard (review F2): the entry reads and
        // the no-change forward degrade to a logged skip.
        // SAFETY: `frame` on a live view returns a by-value NSRect.
        let entry = unsafe {
            objc2::exception::catch(std::panic::AssertUnwindSafe(|| {
                let frame: objc2_foundation::NSRect = msg_send![this, frame];
                if frame.size == size {
                    // SAFETY: forwarding to super is still required on the
                    // no-change path (NSView bookkeeping), it just skips the
                    // drawable work.
                    let _: () = msg_send![
                        // best-effort: void 返回绑定，异常由外层 exception::catch 记 error
                        super(this, objc2_app_kit::NSView::class()),
                        setFrameSize: size
                    ];
                    true
                } else {
                    false
                }
            }))
        };
        match entry {
            Err(exception) => {
                tracing::error!(?exception, "setFrameSize entry threw; IMP skipped");
                return;
            }
            Ok(true) => return,
            Ok(false) => {}
        }
        // Size validation (Warp host_view.m:138): off-screen windows and
        // degenerate sizes must not reach the drawable.
        if !size.width.is_finite()
            || !size.height.is_finite()
            || size.width <= 0.0
            || size.height <= 0.0
        {
            return;
        }
        // Apply the new size via super FIRST: this is the primitive that
        // updates the view/layer geometry AND emits `frameDidChange:` (the
        // source of winit's Resized events). Skipping or deferring it stalls
        // the whole resize pipeline. NSException guard (review F2): a throw
        // degrades to a logged skip of this pass (resize pipeline stalls one
        // callback) -- strictly better than the abort a foreign unwind would
        // cause at the extern "C" IMP boundary.
        // SAFETY: `super(...)` starts the method lookup at NSView (the
        // superclass), so this forwards to the base implementation instead of
        // recursing into the injected method.
        let forwarded = unsafe {
            objc2::exception::catch(std::panic::AssertUnwindSafe(|| {
                let _: () = msg_send![
                    // best-effort: void 返回绑定，异常由下方 forwarded 分支记 error
                    super(this, objc2_app_kit::NSView::class()),
                    setFrameSize: size
                ];
            }))
        };
        if let Err(exception) = forwarded {
            tracing::error!(
                ?exception,
                "setFrameSize super forward threw; resize pipeline stalled this pass"
            );
        }
        // Now the drawable sync + pull and the restore refresh: each is an
        // ObjC interaction, so each segment gets its own
        // `objc2::exception::catch` INSIDE the catch_unwind (review MEDIUM:
        // an NSException escaping an extern "C" IMP aborts before Rust
        // unwinding -- dock_progress house precedent). A throw degrades to a
        // logged segment skip; the Wake ping below still runs.
        // SAFETY: plain NSView/CALayer/NSWindow/NSScreen getters and setters
        // on live objects (see the segment helpers).
        let drawable_sync = unsafe {
            objc2::exception::catch(std::panic::AssertUnwindSafe(|| {
                // F1 (review): exception::catch's closure must not panic -- a
                // Rust unwind through its extern "C" trampoline aborts before
                // this IMP's catch_unwind could see it. The inner
                // catch_unwind takes panics; the outer only sees NSExceptions.
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    set_frame_size_sync_drawable(this, size);
                }));
                if outcome.is_err() {
                    tracing::error!("setFrameSize drawable sync panicked; segment skipped");
                }
            }))
        };
        if let Err(exception) = drawable_sync {
            tracing::error!(
                ?exception,
                "setFrameSize drawable sync threw; segment skipped"
            );
        }
        // SAFETY: exception::catch 只兜 ObjC NSException（F1 契约：闭包自身
        // 不 panic——内层 catch_unwind 接 Rust panic）；段体
        // set_frame_size_refresh_restore 的活对象论证见其 SAFETY 注。
        let restore_refresh = unsafe {
            objc2::exception::catch(std::panic::AssertUnwindSafe(|| {
                // F1: inner catch_unwind, same contract as the drawable sync.
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    set_frame_size_refresh_restore(this);
                }));
                if outcome.is_err() {
                    tracing::error!("setFrameSize restore refresh panicked; segment skipped");
                }
            }))
        };
        if let Err(exception) = restore_refresh {
            tracing::error!(
                ?exception,
                "setFrameSize restore refresh threw; segment skipped"
            );
        }
        // Appendix H: ping the app so the reflow tracks the animation live
        // (the Resized events for this step will not arrive until the burst
        // ends). The Wake arm dedupes by size comparison.
        notify_resize_wake();
        // PLAN Z-d C-3: callback density + sync timing are observable at
        // `RUST_LOG=debug` for the field acceptance run.
        tracing::debug!(
            width = size.width,
            height = size.height,
            "setFrameSize callback synced drawable"
        );
    }))
    .unwrap_or_else(|_| {
        tracing::error!("setFrameSize IMP panicked; drawable sync skipped for this callback");
    });
}

/// PLAN_zoom Z-f (Appendix E-2): add `displayLayer:` to the winit view class
/// and wire the view as its Metal layer's delegate -- the Warp pull-model
/// pair (host_view.m:147-151 `displayLayer:` -> `warp_update_layer`). Called
/// AFTER the renderer attached the layer (constructor.rs): the delegate and
/// the redraw policy pin need the live layer, which does not exist yet where
/// `install_zoom_sequence_hook` runs (pre-`MetalRenderer::new`).
///
/// `displayLayer:` is a CALayerDelegate method, NOT an NSView lifecycle
/// method: the base NSView class has no implementation, so there is no super
/// obligation and nothing to forward to (logged pre-install via
/// `class_respondsToSelector` -- the stage-B first acceptance item). Once the
/// class implements it, layer content updates route through the delegate
/// instead of `drawRect:` -- THAT is the real switch; the
/// `layerContentsRedrawPolicy` write below is a defensive pin of the
/// documented default (`RedrawDuringViewResize`), not a behavior change.
pub(crate) fn install_display_layer_hook(window: &winit::window::Window) {
    use objc2::rc::Retained;
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    // M-3: class_addMethod is class-level and idempotent-false on re-call --
    // without this flag a second invocation (a second window/renderer) would
    // misread its OWN earlier install as "winit implements it" and silently
    // skip the delegate/policy arming the new layer needs.
    static INSTALLED_BY_THIS_MODULE: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);

    let Ok(handle) = window.window_handle() else {
        return;
    };
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return;
    };
    // SAFETY: the raw-window-handle AppKit view is the live winit-owned
    // NSView for the window's lifetime; `retain` on a live object is sound.
    let Some(view) =
        (unsafe { Retained::retain(appkit.ns_view.as_ptr().cast::<objc2_app_kit::NSView>()) })
    else {
        return;
    };

    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        use objc2::msg_send;
        use objc2::runtime::AnyObject;
        use objc2_app_kit::NSViewLayerContentsRedrawPolicy;

        if !INSTALLED_BY_THIS_MODULE.load(std::sync::atomic::Ordering::Acquire) {
            // SAFETY: `object_getClass` on a live object always returns the
            // initialized class object.
            let view_class = unsafe {
                objc2::ffi::object_getClass(Retained::as_ptr(&view) as *mut AnyObject as *mut _)
            } as *mut _;
            let sel = objc2::sel!(displayLayer:);
            // Class/selector pair from the live view's class; a pure lookup
            // with no side effects. (objc-sys defines BOOL as `bool` on
            // arm64 -- this tree's only target.)
            // SAFETY: 纯运行时查询，只读上方 object_getClass 取得的活 class
            // 对象与编译期 selector，无副作用。
            let pre_responds: bool =
                unsafe { objc2::ffi::class_respondsToSelector(view_class, sel.as_ptr()) };
            // IMP signature: `- (void)displayLayer:(CALayer *)layer` ->
            // `v@:@` (void return, id self, SEL _cmd, id layer).
            let imp: unsafe extern "C" fn(*mut AnyObject, objc2::runtime::Sel, *mut AnyObject) =
                display_layer_imp;
            // SAFETY: transmute between the typed extern "C" fn pointer and
            // the runtime's untyped `Imp` form is sound for the Objective-C
            // calling convention (same pattern as the setFrameSize hook).
            let imp_raw: unsafe extern "C" fn() = unsafe { std::mem::transmute(imp) };
            let types: &'static std::ffi::CStr = c"v@:@";
            // SAFETY: adding `displayLayer:` to the live winit view class —
            // succeeds only because the class itself lacks the selector (M-3
            // flag checked above); false return = foreign impl, never replaced.
            let added = unsafe {
                objc2::ffi::class_addMethod(view_class, sel.as_ptr(), Some(imp_raw), types.as_ptr())
            };
            if !added {
                tracing::debug!(
                    "displayLayer hook not installed: the view class implements it; \
                     pull degrades to the 1.12.10 push form"
                );
                return;
            }
            INSTALLED_BY_THIS_MODULE.store(true, std::sync::atomic::Ordering::Release);
            tracing::debug!(
                pre_responds,
                "displayLayer hook installed on the winit view class"
            );
        } else {
            tracing::debug!(
                "displayLayer hook already installed by this module; \
                 re-arming delegate/policy for this window's layer"
            );
        }
        // Defensive pin (E-2, review P1 correction): Apple's documented
        // default for layerContentsRedrawPolicy IS RedrawDuringViewResize;
        // this write guards against future changes and documents intent.
        // SAFETY: typed objc2-app-kit setter on the live view.
        unsafe {
            view.setLayerContentsRedrawPolicy(
                NSViewLayerContentsRedrawPolicy::NSViewLayerContentsRedrawDuringViewResize,
            );
        }
        // layer.delegate = view. CALayer.delegate is unretained (assign):
        // the view owns the layer, so the reference can never dangle.
        // SAFETY: `layer` on a live view returns the attached CAMetalLayer
        // (renderer construction has already attached it); plain getter.
        let layer: *mut AnyObject = unsafe { msg_send![Retained::as_ptr(&view), layer] };
        if layer.is_null() {
            tracing::debug!("displayLayer hook: layer not attached; delegate not set");
            return;
        }
        // SAFETY: plain `setDelegate:` on the live layer; the unretained
        // delegate (the view) outlives it.
        unsafe {
            let _: () = msg_send![layer, setDelegate: Retained::as_ptr(&view)]; // best-effort: void 返回绑定，panic 由外层 unwrap_or_else 记 error
        }
        // PLAN_zoom appendix F-3A (A1, the 1.12.11 field-failure ROOT
        // cause): CALayer's needsDisplayOnBoundsChange defaults to NO -- a
        // bounds change does NOT mark the layer dirty, so CA never enters a
        // display cycle and displayLayer: is NEVER dispatched (the stage-B
        // experiment: install logs all green, zero callbacks). Warp pins the
        // same flag inside makeBackingLayer (host_view.m:281) rather than
        // trusting the RedrawDuringViewResize policy alone. Field appendix G:
        // CA stayed silent even with every input in place, so the pull now
        // presents inline from the setFrameSize IMP; this pin remains as the
        // inert trigger should a future macOS dispatch the delegate.
        // SAFETY: plain setter on the live layer.
        unsafe {
            let _: () = msg_send![layer, setNeedsDisplayOnBoundsChange: true]; // best-effort: void 返回绑定（同上兜底）
        }
        tracing::debug!("displayLayer delegate armed: view -> metal layer");
    }))
    .unwrap_or_else(|_| {
        tracing::error!("displayLayer hook install panicked; pull DISABLED this session");
    });
}

/// Per-step resize wake (appendix H): the zoom animation batch-delivers
/// winit `Resized` events only after its last setFrameSize callback (field:
/// 41 events inside one 0.4ms burst), so the reflow pipeline cannot track
/// the animation from the event path alone. The IMP pings the app once per
/// callback through the event-loop proxy instead; the Wake arm synthesizes
/// the resize from the live window size, deduped by size comparison.
static RESIZE_WAKE_PROXY: std::sync::Mutex<
    Option<winit::event_loop::EventLoopProxy<crate::AppEvent>>,
> = std::sync::Mutex::new(None);

/// Stash the app's event-loop proxy (once, from `main` before `run_app`).
pub(crate) fn stash_resize_wake_proxy(proxy: winit::event_loop::EventLoopProxy<crate::AppEvent>) {
    *RESIZE_WAKE_PROXY
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(proxy);
}

/// Ping the app that a frame-size change just landed (main thread).
fn notify_resize_wake() {
    let proxy = RESIZE_WAKE_PROXY
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    if let Some(proxy) = proxy {
        // EventLoopClosed after loop teardown is by-design to ignore
        // (allowlist M-C convention: wakeup send failures are silent).
        let _ = proxy.send_event(crate::AppEvent::Wake); // best-effort: EventLoopClosed（上方注释：既定忽略约定）
    }
}

/// The injected `displayLayer:` IMP (CALayerDelegate). Warp host_view.m
/// shape: synchronous content supply when CA asks for it. Five steps (E-2):
/// reentry guard, watermark dedup, transaction bind, lean present, unbind.
/// `self` is the winit view; the layer argument is its CAMetalLayer. The
/// ObjC pull segment gets its own `objc2::exception::catch` inside the
/// catch_unwind (review MEDIUM).
///
/// SAFETY: 注入 IMP 契约——`this` 是 displayLayer: 被挂上的活 winit NSView，
/// `layer` 是 AppKit 传入的该 view 自己的 CAMetalLayer（body 里 null-check）；
/// pull 段由 exception::catch / catch_unwind 双层守卫（见 pulled 处 SAFETY 注）。
unsafe extern "C" fn display_layer_imp(
    this: *mut objc2::runtime::AnyObject,
    _cmd: objc2::runtime::Sel,
    layer: *mut objc2::runtime::AnyObject,
) {
    let _ = this; // no super obligation: displayLayer: is not an NSView lifecycle method（占位绑定，非失败丢弃）
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if !crate::paint::zoom_render::pull_enabled() || layer.is_null() {
            return;
        }
        // M-1: this check MUST precede any cache access. The cache Mutex is
        // not reentrant and the in-flight lean encode holds it across ObjC
        // calls that can pump a nested displayLayer callback -- a nested
        // `pull_requests_frame` lock would deadlock the main thread.
        if crate::paint::zoom_render::pull_in_progress() {
            tracing::debug!("displayLayer pull skipped: a lean present is in flight");
            return;
        }
        // NSException guard (review MEDIUM): the drawableSize read + the
        // transaction-bound present degrade to a logged skip, never an
        // abort.
        // SAFETY: exception::catch 只兜 ObjC NSException（F1 契约同上）；
        // display_layer_pull 的活 layer 论证见其 SAFETY 注。
        let pulled = unsafe {
            objc2::exception::catch(std::panic::AssertUnwindSafe(|| {
                // F1: inner catch_unwind, same contract as the drawable sync.
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    display_layer_pull(layer);
                }));
                if outcome.is_err() {
                    tracing::error!("displayLayer pull panicked; segment skipped");
                }
            }))
        };
        if let Err(exception) = pulled {
            tracing::error!(?exception, "displayLayer pull threw; segment skipped");
        }
    }))
    .unwrap_or_else(|_| {
        tracing::error!("displayLayer IMP panicked; pull skipped for this callback");
    });
}

/// The pull-supply segment of the displayLayer IMP: drawableSize read,
/// watermark dedup, then the transaction-bound lean present (E-2 steps 2-5).
///
/// SAFETY: `drawableSize` on a live CAMetalLayer returns by value; the
/// caller validated the layer pointer.
unsafe fn display_layer_pull(layer: *mut objc2::runtime::AnyObject) {
    use objc2::msg_send;
    // Requested size = the layer's drawableSize (physical px; the
    // setFrameSize hook keeps it in sync with the bounds).
    // SAFETY: `layer` 是 AppKit 传给 displayLayer: IMP 的该 view 自己的
    // CAMetalLayer（调用方 null-check 过）；drawableSize 是 by-value getter。
    let size: objc2_foundation::NSSize = unsafe { msg_send![layer, drawableSize] };
    if !size.width.is_finite()
        || !size.height.is_finite()
        || size.width <= 0.0
        || size.height <= 0.0
    {
        return;
    }
    // Watermark dedup (E-3): a frame at this drawable size is already on
    // screen -- presenting again would overwrite a fresh frame with the
    // same content (and during a nested flush would rewind one step).
    if !crate::paint::zoom_render::pull_requests_frame(size.width, size.height) {
        tracing::debug!(
            width = size.width,
            height = size.height,
            "displayLayer pull skipped: watermark current"
        );
        return;
    }
    // Bind the lean present to the CURRENT CA transaction so bounds and
    // pixels commit atomically (E-2 pull present semantics), present the
    // cached frame at the requested size, then unbind (IMP-exit reset).
    crate::paint::zoom_render::bind_pull_transaction();
    let presented = crate::paint::zoom_render::redraw_cached_frame(size.width, size.height);
    crate::paint::zoom_render::unbind_pull_transaction();
    // E-4 acceptance: callback density is observable at RUST_LOG=debug.
    tracing::debug!(
        presented,
        width = size.width,
        height = size.height,
        "displayLayer pull"
    );
}

mod anim;
// WP2 Phase A (PLAN_v1181_WP2 §4-A2): the giant rig variants' in-app
// precharge state machine — one cached-env atomic read per pass when
// unarmed (inert), a full injection sequence only under the gate's giant
// envs. Kept out of anim.rs (module-size budget).
mod rig_precharge;
pub(crate) use rig_precharge::{precharge_done, pump, rig_anchor, rig_newtab_ready};
#[cfg(test)]
mod tests;

pub(crate) use anim::{
    ease_in_out_quad, install_zoom_override_hook, lerp, self_zoom_test_tick,
    set_zoom_reduce_motion, zoom_anim_active, zoom_anim_advance, zoom_anim_cancel,
    zoom_anim_finish, zoom_anim_mark_stepped, zoom_anim_peek, zoom_step_due, STEP_MIN_INTERVAL,
    ZOOM_EPSILON_PT,
};
use anim::{set_zoom_restore_frame, should_refresh_restore};
