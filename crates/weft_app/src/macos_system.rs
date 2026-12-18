//! macOS system integration kept outside the application orchestrator. ⚠ AT the 800-line architecture ceiling — new logic goes to a sibling module first (v1.11.5 set_dock_badge → macos_notifications.rs is the model).

use objc2::msg_send;
use objc2::runtime::AnyObject;

mod path_scan_backend;

pub(crate) use path_scan_backend::{bins_from_path_strings, resolve_user_shell, scan_path_bins};

/// v1.11.0 (M5, AUDIT_v1.10.39): run an AppKit call inside catch_unwind.
/// A panic is logged and replaced with a caller-chosen safe default (dark
/// for appearance, false/None for flags and clipboard).
fn guarded_unwind<T>(action: &str, default: T, f: impl FnOnce() -> T) -> T {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|_| {
        tracing::error!(action, "macOS system call panicked; using safe default");
        default
    })
}

/// v0.9 U-D1: Query macOS system appearance via `NSUserDefaults`.
/// Returns `true` when the user has Dark mode selected in System
/// Settings, `false` for Light (the macOS default — `AppleInterfaceStyle`
/// is absent/empty when Light is active). Used by `poll_system_appearance`
/// to follow the system appearance live (throttled to 1Hz by the caller).
///
/// Reads `AppleInterfaceStyle` from `NSUserDefaults.standardUserDefaults`,
/// which is kept in sync by the OS across `AppleInterfaceThemeChangedNotification`.
/// We poll rather than register a distributed-notification observer because
/// winit owns the `NSApplication` and its delegate, making selector-based
/// callbacks awkward; a 1Hz poll is cheap and matches the existing
/// config-mtime poller pattern.
///
/// v1.11.0 (M5): panic-safe default is dark (`guarded_unwind`, AUDIT_v1.10.39).
/// v1.11.12 (PLAN_v11112 D-d): decision logic lives in the pointer-
/// parameterized pure function [`crate::macos_appearance::appearance_from_parts`]
/// (null-pointer unit tests there); ANY broken-query path (null class, nil
/// defaults/key, nil `UTF8String`) now ALSO defaults to DARK, aligned with
/// the panic fallback (previously `false`/light). Legal nil `stringForKey:`
/// stays Light. The wrapper resolves pointers with null-guards (a nil
/// receiver is never messaged) and hands them to the pure function.
///
/// SAFETY: body 只对 objc_getClass / class 方法取得的、逐个 null-guard 的
/// 指针发消息（见块内注释）；调用方约束 = 主线程事件循环（app_runtime/
/// config_controller 的 poll 路径）；guarded_unwind 兜 ObjC 异常。
pub(super) unsafe fn system_appearance_is_dark() -> bool {
    // SAFETY: 每个接收者发消息前都 null-guard（defaults_cls/str_cls 门两处
    // class 消息，defaults/key_ns 门 stringForKey:）；stringWithUTF8String
    // 收到合法 NUL 结尾的 CString；指针全部来自活框架类的 class 方法。
    guarded_unwind("system_appearance_is_dark", true, || unsafe {
        use crate::macos_appearance::appearance_from_parts;
        let defaults_cls = objc2::ffi::objc_getClass(c"NSUserDefaults".as_ptr());
        let str_cls = objc2::ffi::objc_getClass(c"NSString".as_ptr());
        let defaults: *mut AnyObject = if defaults_cls.is_null() {
            std::ptr::null_mut()
        } else {
            msg_send![defaults_cls as *const AnyObject, standardUserDefaults]
        };
        let c_key = std::ffi::CString::new("AppleInterfaceStyle").unwrap_or_default();
        let key_ns: *mut AnyObject = if str_cls.is_null() {
            std::ptr::null_mut()
        } else {
            msg_send![str_cls as *const AnyObject, stringWithUTF8String: c_key.as_ptr()]
        };
        let value_ns: *mut AnyObject = if defaults.is_null() || key_ns.is_null() {
            std::ptr::null_mut()
        } else {
            msg_send![defaults, stringForKey: key_ns]
        };
        appearance_from_parts(defaults_cls, str_cls, defaults, key_ns, value_ns)
    })
}

/// F3-2: Query the macOS "Reduce Motion" accessibility setting.
/// Returns `true` when the user has enabled System Settings → Accessibility →
/// Display → Reduce Motion. When true, the running-command spinner uses a
/// static `●` instead of the animated braille glyphs. Polled at 1Hz alongside
/// `system_appearance_is_dark` (see `poll_system_appearance`).
///
/// SAFETY: body 只对 objc_getClass 取得的类对象（null-guard）与
/// sharedWorkspace 单例（null-guard）发消息，两个选择器都是 NSWorkspace
/// 文档化的属性 getter；调用方约束 = 主线程事件循环 1Hz poll。
pub(super) unsafe fn system_reduce_motion() -> bool {
    // SAFETY: workspace_cls null-guard 后才发 sharedWorkspace；shared
    // null-guard 后才发 accessibilityDisplayShouldReduceMotion（plain
    // bool getter）。
    guarded_unwind("system_reduce_motion", false, || unsafe {
        let workspace_cls = objc2::ffi::objc_getClass(c"NSWorkspace".as_ptr());
        if workspace_cls.is_null() {
            return false;
        }
        let shared: *mut AnyObject = msg_send![workspace_cls as *const AnyObject, sharedWorkspace];
        if shared.is_null() {
            return false;
        }
        let reduce: bool = msg_send![shared, accessibilityDisplayShouldReduceMotion];
        reduce
    })
}

/// F6: Query the macOS "Increase Contrast" accessibility setting.
/// Returns `true` when the user has enabled System Settings → Accessibility →
/// Display → Increase Contrast. When true, the renderer strengthens borders,
/// selection highlights and focus rings so state is perceivable without
/// relying on subtle color differences. Polled at 1Hz alongside
/// `system_appearance_is_dark` (see `poll_system_appearance`).
///
/// SAFETY: 同 system_reduce_motion——null-guard 的类对象/单例链 +
/// NSWorkspace 文档化的 bool getter；调用方 = 主线程事件循环。
pub(super) unsafe fn system_increase_contrast() -> bool {
    // SAFETY: workspace_cls null-guard 后发 sharedWorkspace；shared
    // null-guard 后发 accessibilityDisplayShouldIncreaseContrast。
    guarded_unwind("system_increase_contrast", false, || unsafe {
        let workspace_cls = objc2::ffi::objc_getClass(c"NSWorkspace".as_ptr());
        if workspace_cls.is_null() {
            return false;
        }
        let shared: *mut AnyObject = msg_send![workspace_cls as *const AnyObject, sharedWorkspace];
        if shared.is_null() {
            return false;
        }
        let contrast: bool = msg_send![shared, accessibilityDisplayShouldIncreaseContrast];
        contrast
    })
}

/// Copy text to macOS system clipboard using NSPasteboard. v1.11.0 (M5):
/// panic → log + drop; `guarded_unwind`.
pub(super) fn clipboard_copy(text: &str) {
    // SAFETY: null-guard 链（类对象 → generalPasteboard 单例 → value_ns/
    // type_ns）；CString 提供 NUL 结尾合法 C 串；clearContents/setString:
    // forType: 是文档化方法，返回按 arm64 type code 绑定（见行内注释）。
    guarded_unwind("clipboard_copy", (), || unsafe {
        let pb_cls = objc2::ffi::objc_getClass(c"NSPasteboard".as_ptr());
        let str_cls = objc2::ffi::objc_getClass(c"NSString".as_ptr());
        if pb_cls.is_null() || str_cls.is_null() {
            return;
        }
        let pasteboard: *mut AnyObject = msg_send![pb_cls as *const AnyObject, generalPasteboard];
        if pasteboard.is_null() {
            return;
        }

        // NSPasteboardTypeString == "public.utf8-plain-text". Build NSStrings
        // for the value and the type, then use the real setters (the old code
        // called non-existent `setString:` and `string` selectors, so the
        // clipboard never actually worked). v1.11.5 (F13): NUL must not EMPTY it.
        let Ok(c_text) = std::ffi::CString::new(text.replace('\x00', "").as_str()) else {
            return tracing::warn!("clipboard_copy: invalid C string");
        };
        let value_ns: *mut AnyObject =
            msg_send![str_cls as *const AnyObject, stringWithUTF8String: c_text.as_ptr()];
        let c_type = std::ffi::CString::new("public.utf8-plain-text").unwrap();
        let type_ns: *mut AnyObject =
            msg_send![str_cls as *const AnyObject, stringWithUTF8String: c_type.as_ptr()];
        if value_ns.is_null() || type_ns.is_null() {
            return;
        }

        // clearContents returns NSInteger (objc2 verifies the return type code
        // against the method signature at runtime in debug, so this must be
        // `isize` = 'q', not `()`).
        let _: isize = msg_send![pasteboard, clearContents]; // best-effort: 剪贴板清空失败罕见且无恢复手段
                                                             // `setString:forType:` returns BOOL (arm64 macOS: `_Bool` = type code
                                                             // 'B', matching Rust `bool`); we ignore it.
        let _: bool = msg_send![pasteboard, setString: value_ns forType: type_ns];
        // best-effort: 剪贴板写入失败仅影响本次复制
    })
}

/// Paste text from macOS system clipboard using NSPasteboard.
///
/// v1.11.0 (M5, AUDIT_v1.10.39): panic → log + `None`; `guarded_unwind`.
pub(super) fn clipboard_paste() -> Option<String> {
    // SAFETY: null-guard 链（类对象 → generalPasteboard → stringForType: →
    // UTF8String，每步合法 nil 即早退）；UTF8String 指针只在 ns_string 存活
    // 的本作用域内经 CStr::from_ptr 读取（read_double_click_pref_raw 同形）。
    guarded_unwind("clipboard_paste", None, || unsafe {
        let pb_cls = objc2::ffi::objc_getClass(c"NSPasteboard".as_ptr());
        let str_cls = objc2::ffi::objc_getClass(c"NSString".as_ptr());
        if pb_cls.is_null() || str_cls.is_null() {
            return None;
        }
        let pasteboard: *mut AnyObject = msg_send![pb_cls as *const AnyObject, generalPasteboard];
        if pasteboard.is_null() {
            return None;
        }

        let c_type = std::ffi::CString::new("public.utf8-plain-text").unwrap();
        let type_ns: *mut AnyObject =
            msg_send![str_cls as *const AnyObject, stringWithUTF8String: c_type.as_ptr()];

        // stringForType: returns a nullable NSString (nil if no string of that
        // type is on the pasteboard).
        let ns_string: *mut AnyObject = msg_send![pasteboard, stringForType: type_ns];
        if ns_string.is_null() {
            return None;
        }

        let c_str: *const i8 = msg_send![ns_string, UTF8String];
        if c_str.is_null() {
            return None;
        }

        std::ffi::CStr::from_ptr(c_str)
            .to_str()
            .ok() // 非 UTF-8 剪贴板内容 → None，调用方按“无可粘贴文本”处理
            .map(|s| s.to_owned())
    })
}

/// Error returned by [`open_url`]. Carries enough context for the caller
/// to surface a user-visible message via the status hint mechanism.
#[derive(Debug)]
pub struct OpenUrlError {
    /// The URL that failed to open.
    pub url: String,
    /// Human-readable reason.
    pub reason: String,
}

impl std::fmt::Display for OpenUrlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Failed to open {}: {}", self.url, self.reason)
    }
}

impl std::error::Error for OpenUrlError {}

/// Open `url` using the system default handler (macOS `open`).
/// Used by OSC 8 Cmd+Click. Returns `Err` on failure so the caller can
/// surface a user-visible error via the status hint mechanism.
pub(super) fn open_url(url: &str) -> Result<(), OpenUrlError> {
    // Sanity-check the scheme before handing it to `open` — we don't want
    // `open file:///etc/passwd` surprises or arbitrary `open <path>` shells.
    let is_safe = url
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"))
        || url
            .get(..7)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("http://"));
    if !is_safe {
        tracing::warn!(url, "OSC 8 Cmd+Click refused non-http(s) URL");
        return Err(OpenUrlError {
            url: url.to_string(),
            reason: "Only http(s) URLs can be opened".into(),
        });
    }
    match std::process::Command::new("open").arg(url).status() {
        Ok(status) if !status.success() => {
            tracing::warn!(?status, url, "open exited non-zero");
            Err(OpenUrlError {
                url: url.to_string(),
                reason: format!("open command exited with status {}", status),
            })
        }
        Err(e) => {
            tracing::warn!(error = %e, url, "open spawn failed");
            Err(OpenUrlError {
                url: url.to_string(),
                reason: format!("Failed to spawn open: {e}"),
            })
        }
        Ok(_) => Ok(()),
    }
}

/// Reveal an existing local path in Finder without invoking a shell.
pub(super) fn reveal_path_in_finder(path: &std::path::Path) -> Result<(), OpenUrlError> {
    if !path.is_absolute() || !path.exists() {
        return Err(OpenUrlError {
            url: path.display().to_string(),
            reason: "Path must be absolute and exist".into(),
        });
    }
    match std::process::Command::new("open")
        .arg("-R")
        .arg(path)
        .status()
    {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(OpenUrlError {
            url: path.display().to_string(),
            reason: format!("Finder reveal exited with status {status}"),
        }),
        Err(error) => Err(OpenUrlError {
            url: path.display().to_string(),
            reason: format!("Failed to spawn Finder reveal: {error}"),
        }),
    }
}

/// Load the weft window icon from the embedded 256×256 PNG. Returns `None`
/// (winit default icon) if decode fails — best-effort, not a hard error.
/// The PNG is embedded at compile time via `include_bytes!`, so there's no
/// runtime file dependency.
pub(super) fn load_window_icon() -> Option<winit::window::Icon> {
    // Use the Cool variant (default) for the window title-bar icon. Set once
    // at window creation; runtime Dock icon switching via set_dock_icon() does
    // not update this (would need window recreation — acceptable trade-off).
    let png_bytes = include_bytes!("../../../assets/logo/variants/png/cool-256.png");
    let img = image::load_from_memory(png_bytes).ok()?;
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    winit::window::Icon::from_rgba(rgba.into_raw(), w, h).ok() // 内置资产解码失败 → None → 系统默认图标
}

/// High-resolution PNG bytes used for runtime Dock variants.
///
/// Unlike the bundled icon, an image installed with
/// `setApplicationIconImage` does not receive the bundle icon's automatic
/// visual inset. These rasters therefore include a transparent 12.5% margin
/// on every side so Dock magnification cannot overlap the running indicator.
fn logo_image_bytes(variant: weft_core::config::LogoVariant) -> &'static [u8] {
    use weft_core::config::LogoVariant;
    match variant {
        LogoVariant::Cool => include_bytes!("../../../assets/logo/variants/png/cool-1024.png"),
        LogoVariant::Warm => include_bytes!("../../../assets/logo/variants/png/warm-1024.png"),
        LogoVariant::Light => include_bytes!("../../../assets/logo/variants/png/light-1024.png"),
        LogoVariant::Transparent => {
            include_bytes!("../../../assets/logo/variants/png/transparent-1024.png")
        }
    }
}

fn should_use_bundle_dock_icon(
    variant: weft_core::config::LogoVariant,
    executable: &std::path::Path,
) -> bool {
    variant == weft_core::config::LogoVariant::Cool
        && executable
            .to_string_lossy()
            .contains(".app/Contents/MacOS/")
}

/// v1.0 Logo: set the macOS Dock app icon at runtime via
/// `NSApp.setApplicationIconImage:`. Constructs an NSImage from PNG bytes
/// using typed `objc2-app-kit` safe methods.
///
/// v1.2 fix: re-enabled using the same typed objc2-app-kit pattern proven
/// in `configure_titlebar` (renderer.rs). The original raw `msg_send!`
/// implementation panicked under an `extern "C"` boundary (nounwind →
/// abort). The typed `NSImage::initWithData:` + `NSApplication` setters
/// are safe and wrapped in `catch_unwind` as a belt-and-suspenders guard.
///
/// On failure (not on main thread, image decode, ObjC call), this is a
/// no-op: the Dock keeps whatever icon it currently has. Safe to call
/// repeatedly.
///
/// SAFETY: body 只用 typed objc2-app-kit API（NSApplication/NSImage/NSData）；
/// MainThreadMarker::new() 主线程门（非主线程早退），guarded_unwind 兜
/// ObjC 异常。unsafe 标记是 ObjC helper 惯例。
pub(super) unsafe fn set_dock_icon(variant: weft_core::config::LogoVariant) {
    use objc2::ClassType;
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::{MainThreadMarker, NSData};

    // NSApplication::sharedApplication requires a MainThreadMarker. If we're
    // not on the main thread (shouldn't happen — both call sites are in the
    // event loop), silently skip.
    let Some(mtm) = MainThreadMarker::new() else {
        tracing::warn!(?variant, "set_dock_icon skipped — not on main thread");
        return;
    };

    // SAFETY: mtm（主线程）门 sharedApplication；icon_bytes 是 include_bytes!
    // 静态数据（进程生命周期有效）；dataWithBytes_length/NSImage::initWithData
    // 是 typed 构造器，setApplicationIconImage 是 typed NSApplication setter。
    guarded_unwind("set_dock_icon", (), || unsafe {
        let app = NSApplication::sharedApplication(mtm);
        if std::env::current_exe()
            .ok() // exe 路径不可得 → 走下方非 bundle 运行时图标路径
            .is_some_and(|path| should_use_bundle_dock_icon(variant, &path))
        {
            // `None` restores CFBundleIconFile. The bundled ICNS contains
            // macOS-native multi-resolution representations and lets Dock own
            // magnification/inset geometry instead of treating a runtime
            // 256px PNG as an unscaled replacement image.
            app.setApplicationIconImage(None);
            tracing::info!("using bundled Dock icon");
            return;
        }
        let icon_bytes = logo_image_bytes(variant);
        let ns_data = NSData::dataWithBytes_length(
            icon_bytes.as_ptr() as *mut std::ffi::c_void,
            icon_bytes.len(),
        );
        let ns_image = NSImage::initWithData(NSImage::alloc(), &ns_data);
        if let Some(image) = ns_image {
            app.setApplicationIconImage(Some(&image));
            tracing::info!(?variant, "dock icon updated");
        } else {
            tracing::warn!(?variant, "NSImage::initWithData returned nil");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{logo_image_bytes, should_use_bundle_dock_icon};
    use std::path::Path;
    use weft_core::config::LogoVariant;

    #[test]
    fn cool_bundle_uses_icns_while_dev_and_custom_variants_override() {
        let bundled = Path::new("/Applications/Weft.app/Contents/MacOS/weft");
        assert!(should_use_bundle_dock_icon(LogoVariant::Cool, bundled));
        assert!(!should_use_bundle_dock_icon(LogoVariant::Warm, bundled));
        assert!(!should_use_bundle_dock_icon(
            LogoVariant::Cool,
            Path::new("/tmp/target/release/weft")
        ));
    }

    #[test]
    fn every_runtime_dock_variant_has_a_high_resolution_safe_area() {
        for variant in LogoVariant::ALL {
            let rgba = image::load_from_memory(logo_image_bytes(variant))
                .expect("embedded Dock icon must decode")
                .to_rgba8();
            assert_eq!(rgba.dimensions(), (1024, 1024));

            let mut bounds = (1024, 1024, 0, 0);
            for (x, y, pixel) in rgba.enumerate_pixels() {
                if pixel.0[3] > 0 {
                    bounds.0 = bounds.0.min(x);
                    bounds.1 = bounds.1.min(y);
                    bounds.2 = bounds.2.max(x);
                    bounds.3 = bounds.3.max(y);
                }
            }
            assert!(
                bounds.0 <= bounds.2 && bounds.1 <= bounds.3,
                "{variant:?} Dock icon must contain visible pixels"
            );
            assert!(
                bounds.0 >= 120 && bounds.1 >= 120 && bounds.2 <= 903 && bounds.3 <= 903,
                "{variant:?} alpha bounds {bounds:?} must preserve the Dock safe area"
            );
        }
    }
}
