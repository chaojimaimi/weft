//! v1.20.20 浮层玻璃容器：HUDWindow + WithinWindow 玻璃组（glass backdrop +
//! overlay 内容层）挂窗口 themeFrame，base Metal 内容之上。
//!
//! 形态来自第 4 轮毛玻璃二次 demo（`/tmp/weft-r4-glass/` report §结论速览，
//! 用户拍板 HUDWindow）：玻璃做背景 + 内容在玻璃之上。AppKit 铁律（demo
//! 实测）：玻璃相关 view 一律挂 themeFrame（contentView 的 superview，普通
//! view 树）——挂 winit layer-hosting view 下会整行镜像 + 堆叠反序；安装即
//! 落最终 frame，不走 autoresizing（收缩后行序颠倒）。
//!
//! 架构（方案 §2）：单窗口单玻璃组，两个 sibling view：
//! ```text
//! themeFrame
//!  ├─ winit NSView (layer-hosting, CAMetalLayer #1，现状不动)
//!  ├─ GlassEffectView  (HUDWindow/WithinWindow/Active, hitTest nil)
//!  └─ GlassOverlayView (layer-hosting CAMetalLayer #2, hitTest nil)
//! ```
//! 分配器（方案 §3）：同时开多个浮层时玻璃归输入属主浮层，其余浮层保持
//! Metal 背景现状（降级不劣化）。回退保证：install 失败 → `glass_active`
//! 保持 false → 全部浮层维持既有 Metal 绘制（逐字节恒等协议）。
//!
//! 探针证据（/tmp/weft-glass-probe，2026-12-17）：hitTest nil 直调断言通过、
//! overlay layer-hosting view 挂 themeFrame 2s 事件泵无 panic、
//! recursiveDescription 层级/帧数学正确、退出码 0。

use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2::{declare_class, msg_send, msg_send_id, mutability, ClassType, DeclaredClass};
use objc2_app_kit::{
    NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState,
    NSVisualEffectView, NSWindow, NSWindowOrderingMode,
};
use objc2_foundation::{MainThreadMarker, NSPoint, NSRect, NSSize};

use crate::layout::Rect;

// ── 表面清单与玻璃分档（方案 §3/§5.1）───────────────────────────────────

/// 玻璃域的表面分档。悬浮 popup 六层外扩 32px + radius 12；贴边二层
/// （panel 左缘全高、prompt 底部）外扩 0 + radius 0——玻璃越出窗口边 /
/// 贴边圆角外溢都必须避免。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GlassTier {
    Popup,
    Edge,
}

/// 八个玻璃浮层槽位。优先级序（方案 §3，逐值沿用
/// `input_router::OverlayInputOwner::resolve` 的真实序，Completion/Prompt
/// 开态判定单独定义并入队尾）：
/// `NoteEditor > Palette > Settings > Find > ContextMenu > PanelSearch > Completion > Prompt`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GlassSurface {
    NoteEditor,
    Palette,
    Settings,
    Find,
    ContextMenu,
    PanelSearch,
    Completion,
    Prompt,
}

/// `glass_owner` 的输入槽位序（与 [`GlassSurface`] 变体声明序一致）。
pub(crate) const GLASS_SURFACE_COUNT: usize = 8;

impl GlassSurface {
    /// 槽位下标（`glass_owner` 的 `open` 数组下标）。
    pub(crate) fn slot(self) -> usize {
        match self {
            Self::NoteEditor => 0,
            Self::Palette => 1,
            Self::Settings => 2,
            Self::Find => 3,
            Self::ContextMenu => 4,
            Self::PanelSearch => 5,
            Self::Completion => 6,
            Self::Prompt => 7,
        }
    }

    /// 玻璃分档：悬浮 popup 外扩 32px + 圆角 12；贴边二层外扩 0 + 圆角 0。
    pub(crate) fn tier(self) -> GlassTier {
        match self {
            Self::PanelSearch | Self::Prompt => GlassTier::Edge,
            _ => GlassTier::Popup,
        }
    }
}

/// 悬浮 popup 的玻璃外扩（物理 px，作用在 rect 外侧四边）。
pub(crate) const POPUP_GLASS_MARGIN_PHYS: f32 = 32.0;
/// 悬浮 popup 的玻璃层圆角（逻辑 pt，CALayer cornerRadius）。
pub(crate) const POPUP_GLASS_RADIUS_PT: f64 = 12.0;

/// 玻璃域 rect：表面 rect 按分档外扩（方案 §5.1 术语钉死——setFrame、#2
/// drawableSize、translate 偏移、圆角分档全部以玻璃域为准；若层 frame 用
/// 外扩 rect 而 drawable/translate 用未外扩 rect，内容按 (w+64)/w 拉伸）。
///
/// v1.20.20 验收修②：外扩后与内容区 `bounds`（`[0, vp_w] × [chrome_top,
/// vp_h]`）求交——防 find 条（锚点 ctx.top()+10）外扩 32 越顶 22px 把玻璃
/// 推上 tab 条。贴边档外扩恒 0，钳制对它是恒等。调用方保证 rect ⊆ 内容区
/// （各 layout 纯函数都夹在视口内），退化交叠实际不可达；退化时原样返回
/// 交集，下游 `max(1.0)` 守卫兜底。
pub(crate) fn expand_glass_rect(rect: Rect, tier: GlassTier, bounds: Rect) -> Rect {
    let expanded = match tier {
        GlassTier::Popup => {
            let m = POPUP_GLASS_MARGIN_PHYS;
            [rect[0] - m, rect[1] - m, rect[2] + m, rect[3] + m]
        }
        GlassTier::Edge => rect,
    };
    // 逐边求交（[x0,y0,x1,y1] 半开区间语义，min/max 各取内缘）。
    [
        expanded[0].max(bounds[0]),
        expanded[1].max(bounds[1]),
        expanded[2].min(bounds[2]),
        expanded[3].min(bounds[3]),
    ]
}

/// 玻璃分配器（方案 §3）：单窗口单玻璃组，`open` 按 [`GLASS_SURFACE_COUNT`]
/// 个槽位（序 = [`GlassSurface`] 变体声明序）传各浮层开态，返回玻璃属主。
/// 纯函数，单测穷举。
pub(crate) fn glass_owner(open: [bool; GLASS_SURFACE_COUNT]) -> Option<GlassSurface> {
    let surfaces = [
        GlassSurface::NoteEditor,
        GlassSurface::Palette,
        GlassSurface::Settings,
        GlassSurface::Find,
        GlassSurface::ContextMenu,
        GlassSurface::PanelSearch,
        GlassSurface::Completion,
        GlassSurface::Prompt,
    ];
    surfaces.into_iter().find(|surface| open[surface.slot()])
}

/// 浮层背景模式（方案 §4 共用切口）：`Metal` = 现状（双层阴影 + 圆角 bg
/// 填充 + 覆盖式描边）；`Glass` = 玻璃域背景由系统材质承担，Metal 只画
/// 内容（无阴影、无 bg 填充，改 1px ring 真描边）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SurfaceBackdrop {
    Metal,
    Glass,
}

// ── 顶点平移纯函数（方案 §5.3 选 (b)）──────────────────────────────────

/// 窗口坐标 → 浮层局部坐标（玻璃域 rect 原点负偏移）。供 #2 层 viewport
/// 复用既有 shader 的 NDC 语义（除以玻璃域尺寸即可，零 shader 改动）。y
/// 语义与 base 同套（物理顶左 → 顶左局部，V-swap 留给 shader）。
pub(crate) fn translate_to_surface_local(vertices: &[f32], rect: Rect) -> Vec<f32> {
    let mut local = Vec::with_capacity(vertices.len());
    local.extend_from_slice(vertices);
    for vertex in local.as_chunks_mut::<12>().0 {
        vertex[0] -= rect[0];
        vertex[1] -= rect[1];
    }
    local
}

// ── 外观随主题（v1.20.20 验收修①）──────────────────────────────────────

/// 修①纯逻辑：主题暗 → DarkAqua 外观名，浅 → Aqua。玻璃显式
/// `setAppearance` 让 HUDWindow 材质的 tint 与终端主题一致——否则暗主题
/// 下玻璃发灰/浅主题下发暗（NSVisualEffectView 默认跟随 window 外观，
/// 不跟随内容主题）。返回值即 AppKit 常量的字符串字面量，apply 侧经
/// typed static（`NSAppearanceNameDarkAqua`/`NSAppearanceNameAqua`）取用，
/// 单测锁死两名字防漂移。
pub(crate) fn appearance_name_str(is_dark: bool) -> &'static str {
    if is_dark {
        "NSAppearanceNameDarkAqua"
    } else {
        "NSAppearanceNameAqua"
    }
}

/// 修①应用：glass 与 overlay **两个 view 都 setAppearance**。NSView 的
/// appearance setter 在 objc2-app-kit 0.2.2 无 typed 绑定 → msg_send，
/// catch_unwind 兜底（ObjC panic 只降级外观，不崩帧）。外观查询失败
/// （appearanceNamed None）同样只 warn 降级。
fn apply_appearance(handles: &GlassHandles, is_dark: bool) {
    use objc2_app_kit::{
        NSAppearance, NSAppearanceName, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    };
    // SAFETY: handles.glass/overlay 是 install_glass 建立的活主线程 Retained
    // view，appearance 是 appearanceNamed 返回的活对象；setAppearance: 是
    // NSView 属性 setter（两接收者都合法）。外层 catch_unwind 遵循项目规则。
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        // 纯函数名字面量 → typed static 一一对应（字面量漂移会被
        // appearance_name_follows_theme_darkness 单测抓住）。
        let name: &NSAppearanceName = match appearance_name_str(is_dark) {
            "NSAppearanceNameDarkAqua" => NSAppearanceNameDarkAqua,
            "NSAppearanceNameAqua" => NSAppearanceNameAqua,
            other => {
                tracing::warn!("unknown glass appearance name {other}; defaulting to Aqua");
                NSAppearanceNameAqua
            }
        };
        let Some(appearance) = NSAppearance::appearanceNamed(name) else {
            tracing::warn!("appearanceNamed returned nil; glass appearance stale");
            return;
        };
        let _: () = msg_send![&*handles.glass, setAppearance: &*appearance]; // best-effort: void 返回绑定，ObjC 异常由外层 catch_unwind 记 warn
        let _: () = msg_send![&*handles.overlay, setAppearance: &*appearance]; // best-effort: 同上
    }));
    if result.is_err() {
        tracing::warn!("glass appearance msg_send panicked; appearance left stale");
    }
}

// ── objc2 子类（评审 P2：两个 define_class!；P0：hitTest 恒 nil）────────

declare_class!(
    /// 玻璃背景 view：HUDWindow 材质 + WithinWindow 混合 + Active 态。
    /// `hitTest:` 恒返回 nil（P0：不截鼠标，点击落穿回 winit view）；
    /// `isAccessibilityElement` NO（VoiceOver 不误报空元素）。
    struct GlassEffectView;

    unsafe impl ClassType for GlassEffectView {
        // SAFETY: declare_class contract — fresh subclass of NSVisualEffectView
        // declared above with a unique NAME and no ivars; MainThreadOnly
        // mutability matches the superclass; this impl is only written by
        // declare_class for exactly that struct/super pairing.
        type Super = NSVisualEffectView;
        type Mutability = mutability::MainThreadOnly;
        const NAME: &'static str = "WeftGlassEffectView";
    }

    impl DeclaredClass for GlassEffectView {}

    unsafe impl GlassEffectView {
        // SAFETY: each #[method] selector exists on the receiver chain —
        // hitTest:/isAccessibilityElement are NSView methods inherited via
        // the NSVisualEffectView super — and the Rust signatures match the
        // ObjC types (NSPoint in / Option<Retained<NSView>> out; Bool out).
        #[method_id(hitTest:)]
        fn hit_test(&self, _point: NSPoint) -> Option<Retained<NSView>> {
            None
        }

        #[method(isAccessibilityElement)]
        fn is_accessibility_element(&self) -> Bool {
            Bool::NO
        }
    }
);

declare_class!(
    /// 浮层内容 view：layer-hosting，直接托管 CAMetalLayer #2（#2 内无
    /// AppKit 内容，与 winit view 同类，demo 镜像坑不适用）。hitTest 恒
    /// nil 同上。
    struct GlassOverlayView;

    unsafe impl ClassType for GlassOverlayView {
        // SAFETY: declare_class contract — fresh subclass of NSView declared
        // above with a unique NAME and no ivars; MainThreadOnly mutability
        // matches the superclass; same pairing guarantee as the
        // GlassEffectView impl above.
        type Super = NSView;
        type Mutability = mutability::MainThreadOnly;
        const NAME: &'static str = "WeftGlassOverlayView";
    }

    impl DeclaredClass for GlassOverlayView {}

    unsafe impl GlassOverlayView {
        // SAFETY: same selector/signature argument as the GlassEffectView
        // impl — hitTest:/isAccessibilityElement exist directly on the NSView
        // super and the Rust signatures match the ObjC types.
        #[method_id(hitTest:)]
        fn hit_test(&self, _point: NSPoint) -> Option<Retained<NSView>> {
            None
        }

        #[method(isAccessibilityElement)]
        fn is_accessibility_element(&self) -> Bool {
            Bool::NO
        }
    }
);

// ── 句柄与安装/同步 ────────────────────────────────────────────────────

/// 单窗口玻璃组的 AppKit/Metal 句柄 + 逐帧 sync 守卫状态。
pub(crate) struct GlassHandles {
    glass: Retained<GlassEffectView>,
    overlay: Retained<GlassOverlayView>,
    /// overlay view 托管的 CAMetalLayer #2（BGRA8Unorm、双 drawable、
    /// device 复用 renderer 的）。
    pub(crate) overlay_layer: metal::MetalLayer,
    /// 上次 sync 的 themeFrame 坐标系 frame (x, y, w, h)——rect/scale 变化
    /// 才 setFrame。守卫成本口径（M3，rust-reviewer 如实化）：浮层关闭帧
    /// 近零成本（不进 sync）；玻璃开帧为常数个 ObjC 探针消息
    /// （window()/contentView()/superview()/backingScaleFactor()/bounds()/
    /// convertRect），守卫只跳过 setFrame/drawableSize 状态写入。
    last_frame: Option<(f64, f64, f64, f64)>,
    last_scale: f64,
    last_alpha: f64,
    /// 上次 sync 的 #2 drawableSize（物理 px = 玻璃域尺寸）。
    last_drawable: (u64, u64),
    /// 上次 sync 的分档——圆角随档位走（popup 12 / edge 0），tier 变化必须
    /// 重设（panel[Edge] 关闭 → palette[Popup] 开启等切换场景）。
    last_tier: Option<GlassTier>,
    /// 上次 sync 的主题外观（true = 暗主题）——修①：外观随主题（
    /// DarkAqua/Aqua），变更才写（与 last_tier 同守卫模式）；切主题
    /// （toggle_theme → set_theme）下一帧自动生效。
    last_appearance: Option<bool>,
}

/// 分档圆角（逻辑 pt，CALayer cornerRadius）：popup 12 / edge 0——贴边档
/// 不带圆角，玻璃不越出窗口边、圆角不外溢（方案 §5.1 分档）。
pub(crate) fn tier_radius_pt(tier: GlassTier) -> f64 {
    match tier {
        GlassTier::Popup => POPUP_GLASS_RADIUS_PT,
        GlassTier::Edge => 0.0,
    }
}

/// 分档圆角写入：glass 层与 overlay 托管的 CAMetalLayer #2 **两层同步**
/// （内容圆角裁剪与玻璃一致，方案 §2）。CALayer setter 无 typed 绑定，
/// msg_send 走对象指针（MetalLayer 须按 repr(transparent) 规则取 ZST Ref
/// 的对象指针，见 install_glass 注释），catch_unwind 兜底——ObjC panic 只
/// 降级圆角（半径保持旧值），不崩帧。
fn apply_tier_radius(handles: &GlassHandles, radius: f64) {
    // SAFETY: handles.glass 活（install_glass 建），其 layer getter 返回
    // null-check 后用；overlay_layer 为 repr(transparent) MetalLayer，
    // &*layer 引用值即对象指针（SIGTRAP 注）；setCornerRadius: plain setter。
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        let glass_layer: *mut objc2::runtime::AnyObject = msg_send![&*handles.glass, layer];
        if !glass_layer.is_null() {
            let _: () = msg_send![glass_layer, setCornerRadius: radius]; // best-effort: void 返回绑定，ObjC 异常由外层 catch_unwind 记 warn
        }
        let overlay_layer: *mut objc2::runtime::AnyObject =
            (&*handles.overlay_layer) as *const _ as *mut objc2::runtime::AnyObject;
        let _: () = msg_send![overlay_layer, setCornerRadius: radius]; // best-effort: 同上
    }));
    if result.is_err() {
        tracing::warn!("glass tier radius msg_send panicked; corner radius left stale");
    }
}

/// 物理顶左 rect + 外扩 → Cocoa 逻辑 frame `(x, y, w, h)`（contentView
/// 本地，底左原点）。移植 scratch `demo_glass_frame` 数学（round-4 glass
/// demo，macos_window.rs:511-524）：install 与 sync 共用同一换算。
fn glass_frame(
    scale: f64,
    content_h: f64,
    rect_phys: [f64; 4],
    margin_phys: f64,
) -> (f64, f64, f64, f64) {
    let [x0, y0, x1, y1] = rect_phys;
    let lx0 = (x0 - margin_phys) / scale;
    let ly0 = (y0 - margin_phys) / scale;
    let lx1 = (x1 + margin_phys) / scale;
    let ly1 = (y1 + margin_phys) / scale;
    // y 翻转：Cocoa 原点 = 容器高 - 逻辑底。
    (lx0, content_h - ly1, lx1 - lx0, ly1 - ly0)
}

/// contentView 本地 frame → themeFrame 坐标系（contentView 在 themeFrame
/// 中的偏移；scratch `demo_container_frame_in_theme` 移植）。
///
/// SAFETY: 调用方约束 = 传入活的主线程 NSWindow（唯一调用点传
/// `handles.glass.window()`，sync 路径）；body 只在该 window 上调 typed
/// objc2-app-kit getter，unsafe 标记是 ObjC helper 惯例（macos_window.rs）。
unsafe fn glass_frame_in_theme(
    window: &NSWindow,
    rect_phys: [f64; 4],
    margin_phys: f64,
) -> Option<(NSRect, f64)> {
    let content = window.contentView()?;
    let theme = content.superview()?;
    let scale = window.backingScaleFactor();
    let content_h = content.bounds().size.height;
    let (fx, fy, fw, fh) = glass_frame(scale, content_h, rect_phys, margin_phys);
    let content_in_theme = content.convertRect_toView(content.bounds(), Some(&theme));
    Some((
        NSRect::new(
            NSPoint::new(
                content_in_theme.origin.x + fx,
                content_in_theme.origin.y + fy,
            ),
            NSSize::new(fw, fh),
        ),
        scale,
    ))
}

/// 安装玻璃组到窗口 themeFrame（contentView 的 superview，普通 view 树；
/// 不挂 winit layer-hosting Metal view——demo 实测整行镜像）。两个 view
/// 安装时隐藏、零 frame，首次 [`sync_glass`] 才落到最终 frame（安装即落
/// 最终 frame、不走 autoresizing 的铁律由 sync 保证：plain setFrame）。
/// 失败（非主线程 / Retain 失败 / ObjC panic）返回 None——回退开关，
/// 全部浮层维持既有 Metal 绘制。
pub(crate) fn install_glass(
    window: &winit::window::Window,
    device: &metal::Device,
) -> Option<GlassHandles> {
    use winit::raw_window_handle::HasWindowHandle;
    let Ok(handle) = window.window_handle() else {
        return None;
    };
    let winit::raw_window_handle::RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return None;
    };
    // SAFETY: appkit.ns_view 是活 winit-owned content NSView（窗口生命期有
    // 效，调用不越其界）；retain 活对象 sound（install_zoom_sequence_hook
    // precedent），null → `?` → install 降级 None（Metal 回退）。
    let ns_view = unsafe { Retained::retain(appkit.ns_view.as_ptr().cast::<NSView>()) }?;
    let mtm = MainThreadMarker::new()?;
    // v1.20.23 governance batch 5 (C-class <90-line fn budget): the builder
    // body moved verbatim to `build_glass_handles` (body and comments
    // unchanged — only the location); this call site keeps the window-handle
    // plumbing and the catch_unwind fallback (`None` → Metal drawing).
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        build_glass_handles(mtm, &ns_view, device)
    }))
    .unwrap_or_else(|err| {
        tracing::warn!("glass overlay install panicked: {err:?}");
        None
    })
}

/// Build the glass backdrop + overlay view pair (v1.20.23 batch 5: moved
/// verbatim out of `install_glass`).
/// 闭包内只触碰本作用域建立/retain 的对象——retain 的 winit NSView、其
/// window/contentView/theme_frame（活主线程 AppKit 状态）、两个新建 view
/// 与 MetalLayer；裸消息是 alloc/initWithFrame 与属性 setter。
/// SAFETY: 上述对象全部在主线程（调用方 MainThreadMarker）建立或 retain，
/// 生命期覆盖函数体；调用方 catch_unwind 兜 ObjC 异常 → None → 回退
/// Metal 绘制（回退开关）。
fn build_glass_handles(
    mtm: MainThreadMarker,
    ns_view: &NSView,
    device: &metal::Device,
) -> Option<GlassHandles> {
    unsafe {
        let ns_window = ns_view.window()?;
        let content = ns_window.contentView()?;
        let theme_frame = content.superview()?;

        let zero_frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0));

        // ── glass backdrop（HUDWindow + WithinWindow + Active，demo v1 配方）──
        let glass: Retained<GlassEffectView> =
            msg_send_id![mtm.alloc::<GlassEffectView>(), initWithFrame: zero_frame];
        glass.setMaterial(NSVisualEffectMaterial::HUDWindow);
        glass.setBlendingMode(NSVisualEffectBlendingMode::WithinWindow);
        glass.setState(NSVisualEffectState::Active);
        glass.setHidden(true);
        // 圆角 + 裁剪走 CALayer setter（objc2-quartz-core 未开 NSView.layer
        // 绑定 feature）——msg_send 由外层 catch_unwind 兜底（demo 同款）。
        glass.setWantsLayer(true);
        let glass_layer: *mut objc2::runtime::AnyObject = msg_send![&*glass, layer];
        if !glass_layer.is_null() {
            let _: () = msg_send![glass_layer, setCornerRadius: POPUP_GLASS_RADIUS_PT]; // best-effort: void 返回绑定，安装期由外层 catch_unwind 兜底
            let _: () = msg_send![glass_layer, setMasksToBounds: true]; // best-effort: 同上
        }

        // ── overlay 内容 view + CAMetalLayer #2 ──
        let overlay: Retained<GlassOverlayView> =
            msg_send_id![mtm.alloc::<GlassOverlayView>(), initWithFrame: zero_frame];
        let overlay_layer = metal::MetalLayer::new();
        overlay_layer.set_pixel_format(metal::MTLPixelFormat::BGRA8Unorm);
        overlay_layer.set_maximum_drawable_count(2);
        overlay_layer.set_device(device);
        // 透明合成叠在玻璃上（clear alpha 0）。
        overlay_layer.set_opaque(false);
        overlay_layer.set_contents_scale(ns_window.backingScaleFactor());
        // Layer-hosting：AppKit 不创建/不管理该层内容。MetalLayer 是
        // repr(transparent) NonNull 包装——须取 &*layer（ZST Ref，引用值 =
        // 对象指针），直接 cast &struct 会把「指针字段地址」当对象传
        // （探针 SIGTRAP 实证）。
        overlay.setWantsLayer(true);
        let layer_ptr: *mut objc2::runtime::AnyObject =
            (&*overlay_layer) as *const _ as *mut objc2::runtime::AnyObject;
        let _: () = msg_send![&*overlay, setLayer: layer_ptr]; // best-effort: void 返回绑定，安装期由外层 catch_unwind 兜底
                                                               // v1.20.20 D2（主代理亲审补齐，方案 §2）：#2 层同样圆角裁剪——
                                                               // 内容圆角与玻璃一致（分档初值 = popup 12pt；tier 变化由
                                                               // sync_glass → apply_tier_radius 两层同步校正）。masksToBounds
                                                               // 只在安装时设一次（不随 tier 变化）。
        let overlay_layer_ptr: *mut objc2::runtime::AnyObject =
            (&*overlay_layer) as *const _ as *mut objc2::runtime::AnyObject;
        let _: () = msg_send![overlay_layer_ptr, setCornerRadius: POPUP_GLASS_RADIUS_PT]; // best-effort: void 返回绑定，安装期由外层 catch_unwind 兜底
        let _: () = msg_send![overlay_layer_ptr, setMasksToBounds: true]; // best-effort: 同上
        overlay.setHidden(true);

        // Sibling 序：glass 先、overlay 后 → overlay 在玻璃之上；都晚于
        // winit content view 加入 → 在其上（普通 view 树，非 layer-hosting
        // 子 view——demo 铁律）。
        theme_frame.addSubview_positioned_relativeTo(
            &glass,
            NSWindowOrderingMode::NSWindowAbove,
            None,
        );
        theme_frame.addSubview_positioned_relativeTo(
            &overlay,
            NSWindowOrderingMode::NSWindowAbove,
            None,
        );

        Some(GlassHandles {
            glass,
            overlay,
            overlay_layer,
            last_frame: None,
            last_scale: 0.0,
            last_alpha: -1.0,
            last_drawable: (0, 0),
            last_tier: None,
            last_appearance: None,
        })
    }
}

/// 每帧同步（方案 §5.1）：物理顶左 rect → 玻璃域（分档外扩 + 修②内容区
/// 钳制）→ Cocoa 底左换算；rect/alpha/scale 变化才 setFrame。守卫成本口
/// 径（M3，如实化）：浮层关闭帧近零成本（本函数不被调用）；玻璃开帧为
/// 常数个 ObjC 探针消息（window()/contentView()/superview()/
/// backingScaleFactor()/bounds()/convertRect），守卫跳过的是
/// setFrame/drawableSize 状态写入。返回 true 表示玻璃组可见且已定位。
/// `alpha` = reveal（有动画浮层由调用方传 reveal，无动画浮层传 1.0）。
/// `bounds` = 内容区 rect（`[0, vp_w] × [chrome_top, vp_h]`，修②钳制域）；
/// `is_dark` = 主题暗态（修①外观跟随，与 last_tier 同守卫模式）。
pub(crate) fn sync_glass(
    handles: &mut GlassHandles,
    surface: GlassSurface,
    rect_phys: Rect,
    bounds: Rect,
    scale: f64,
    alpha: f64,
    is_dark: bool,
) -> bool {
    let tier = surface.tier();
    // 玻璃域唯一来源：分档外扩 + 修②内容区钳制。frame/drawableSize/
    // glass_rect（调用方发布）全部以这一个值为准——外扩与钳制分离会造成
    // 帧位置与内容域错位（拉伸/越顶）。展开后 margin 归零：钳制后的
    // 玻璃域就是最终几何，不再二次外扩。
    let expanded = expand_glass_rect(rect_phys, tier, bounds);
    // SAFETY: glass_frame_in_theme（见其 SAFETY 注）只对 handles.glass 持
    // 有的活 view 的 window 调 typed getter；ObjC panic 由外层 catch_unwind
    // 降级为 None（调用方保持上一帧）。
    let frame = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        let window = handles.glass.window()?;
        glass_frame_in_theme(&window, expanded.map(f64::from), 0.0)
    }))
    .unwrap_or_else(|err| {
        tracing::warn!("glass sync ObjC probe panicked: {err:?}");
        None
    });
    let Some((frame, frame_scale)) = frame else {
        return false;
    };
    // v1.20.20 D1（主代理亲审修正，方案 §5.1）：分档圆角。tier 变化时
    // glass + overlay 两层同步重设（panel[Edge] 关闭 → palette[Popup]
    // 开启等切换场景；首次 sync 从 install 初值 12 校正到本帧档位）。
    // 独立于 rect 守卫——切表面但 rect 巧合不变时圆角也必须跟档。
    if handles.last_tier != Some(tier) {
        apply_tier_radius(handles, tier_radius_pt(tier));
        handles.last_tier = Some(tier);
    }
    // v1.20.20 验收修①：外观随主题（DarkAqua/Aqua），两 view 同设；变更
    // 才写（last_appearance 守卫），切主题下一帧自动生效。
    if handles.last_appearance != Some(is_dark) {
        apply_appearance(handles, is_dark);
        handles.last_appearance = Some(is_dark);
    }
    let frame_tuple = (
        frame.origin.x,
        frame.origin.y,
        frame.size.width,
        frame.size.height,
    );
    // #2 drawableSize = 玻璃域（外扩+钳制后）物理尺寸。
    let drawable = (
        (expanded[2] - expanded[0]).round().max(1.0) as u64,
        (expanded[3] - expanded[1]).round().max(1.0) as u64,
    );
    let rect_changed = handles.last_frame != Some(frame_tuple);
    let scale_changed = (handles.last_scale - frame_scale).abs() > f64::EPSILON
        || (handles.last_scale - scale).abs() > f64::EPSILON;
    let alpha_changed = (handles.last_alpha - alpha).abs() > 1e-4;
    let drawable_changed = handles.last_drawable != drawable;

    if rect_changed || scale_changed {
        // 安装即落最终 frame 铁律：plain setFrame，不走 autoresizing。
        // （探针证据：autoresizing 收缩后行序颠倒。）
        // SAFETY: handles.glass / handles.overlay 是 install_glass 用
        // MainThreadMarker 建立并 retain 的活 view（主线程独占），本函数
        // 只在 redraw 路径调用；setFrame: 是 NSView 的几何 setter。
        unsafe {
            handles.glass.setFrame(frame);
            handles.overlay.setFrame(frame);
        }
        handles.last_frame = Some(frame_tuple);
        handles.last_scale = frame_scale;
    }
    if rect_changed || scale_changed || drawable_changed {
        // 尺寸变更强制一次本帧 overlay present（overlay 流每帧重present，
        // sync 与 encode 同帧完成，zoom stash 旧帧拉伸窗口只剩帧内瞬间）。
        handles
            .overlay_layer
            .set_drawable_size(core_graphics_types::geometry::CGSize::new(
                drawable.0 as f64,
                drawable.1 as f64,
            ));
        handles.overlay_layer.set_contents_scale(frame_scale);
        handles.last_drawable = drawable;
    }
    if alpha_changed {
        // SAFETY: 同上——handles.glass 是主线程 Retained 的活 view；
        // setAlphaValue: 是 NSView 的属性 setter。
        unsafe {
            handles.glass.setAlphaValue(alpha);
        }
        handles.last_alpha = alpha;
    }
    handles.glass.setHidden(false);
    handles.overlay.setHidden(false);
    true
}

/// 显隐开关（玻璃组整体；属主消失 / overlay 流空时调用）。
pub(crate) fn set_glass_visible(handles: &GlassHandles, visible: bool) {
    handles.glass.setHidden(!visible);
    handles.overlay.setHidden(!visible);
}

impl crate::renderer::MetalRenderer {
    /// v1.20.20: 该浮层当前应使用的背景模式。玻璃生效（install 成功）且
    /// 本帧玻璃属主即该浮层 → Glass（Metal 只画内容）；否则维持 Metal
    /// 背景现状（降级不劣化；回退开关 false 时恒 Metal）。
    pub(crate) fn glass_backdrop(&self, surface: GlassSurface) -> SurfaceBackdrop {
        if self.glass_active.get() && self.glass_owner.get() == Some(surface) {
            SurfaceBackdrop::Glass
        } else {
            SurfaceBackdrop::Metal
        }
    }
}

#[cfg(test)]
mod tests;
