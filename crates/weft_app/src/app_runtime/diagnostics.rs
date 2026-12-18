//! Startup runtime diagnostics + log-hygiene family, moved verbatim out
//! of `app_runtime.rs` (v1.13.9 backlog clear zero-behavior file-budget
//! split). Free-function family; the log fns that `log_rotate_tests.rs`
//! exercises are `pub(super)` so the sibling test module keeps access.

use std::time::Duration;

pub(crate) fn install_runtime_diagnostics() {
    // v1.10.4: write to ~/Library/Logs/Weft/weft.log (macOS standard location)
    // and APPEND across launches so a crash/relaunch doesn't wipe the prior
    // session's diagnostics. Previously this truncated /tmp/weft.log on every
    // start, which erased the exact现场 dogfood bugs need.
    // v1.4.0: honor RUST_LOG, default to `info`.
    let log_path = runtime_log_path(std::env::var_os("HOME").as_deref());
    if let Some(parent) = log_path.parent() {
        let _ = std::fs::create_dir_all(parent); // best-effort: tracing 未初始化无处记日志；失败由下方 open 失败走 stderr 回退
    }
    harden_log_files(
        &log_path,
        &panic_log_path(std::env::var_os("HOME").as_deref()),
    );
    // v1.12.24: precedes the open — renaming an open handle would write into the rotated file.
    rotate_log_if_huge(&log_path);
    // T15e (PLAN_v11217 §3.10): drop rotated generations past 7 days —
    // v1.12.24's rotation never cleaned them (field residue: 167MB .log.1).
    remove_stale_rotated_log(&log_path);
    // v1.20.14 (audit round-1 ⑤): append at 0600 — `mode` only applies at
    // creation, so a stale world-readable weft.log is hardened inside.
    let file = match weft_core::open_private_append(&log_path) {
        Ok(f) => f,
        Err(_) => {
            // v1.10.6: local-time timestamps even in the stderr fallback.
            tracing_subscriber::fmt()
                .with_timer(tracing_subscriber::fmt::time::LocalTime::rfc_3339())
                .init();
            let default_hook = std::panic::take_hook();
            setup_panic_hook(default_hook);
            return;
        }
    };
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    // v1.10.6: timestamp in LOCAL time (CST) instead of the default UTC.
    // The default SystemTime formatter emits RFC3339 UTC, which read as
    // "8 hours in the past" for Asia/Shanghai users and made logs confusing.
    let subscriber = tracing_subscriber::fmt()
        .with_writer(std::sync::Arc::new(file))
        .with_ansi(false)
        .with_timer(tracing_subscriber::fmt::time::LocalTime::rfc_3339())
        .with_env_filter(filter)
        .finish();
    let _ = tracing::subscriber::set_global_default(subscriber); // best-effort: 重复初始化才失败，保留首个订阅者
                                                                 // v1.10.4: session separator so multiple appended launches stay readable.
    tracing::info!(
        pid = std::process::id(),
        version = env!("CARGO_PKG_VERSION"),
        hash = option_env!("WEFT_BUILD_HASH").unwrap_or("dev"),
        "=== Weft session start ==="
    );
    setup_panic_hook(std::panic::take_hook());
}

// `PanicInfo` was renamed to `PanicHookInfo` in Rust 1.81, but our MSRV is
// 1.75 (`rust-version` in Cargo.toml). Stay on the old name until the MSRV
// bump and silence the deprecation at the use sites below.
#[allow(deprecated)]
fn setup_panic_hook(default_hook: Box<dyn Fn(&std::panic::PanicInfo<'_>) + Send + Sync + 'static>) {
    std::panic::set_hook(Box::new(move |info: &std::panic::PanicInfo<'_>| {
        let path = panic_log_path(std::env::var_os("HOME").as_deref());
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent); // best-effort: panic 处理器内无法安全记日志
        }
        // v1.10.4: append (not truncate) so multiple panics across launches
        // don't overwrite each other's backtrace — essential for dogfood.
        // v1.20.14 (audit round-1 ⑤): append at 0600 like the main log.
        if let Ok(mut file) = weft_core::open_private_append(&path) {
            use std::io::Write;
            let _ = writeln!(
                // best-effort: panic 处理器内无后续手段，失败只能放弃
                file,
                "\n=== Weft panic pid={} at {:?} ===\n{}\n{}",
                std::process::id(),
                std::time::SystemTime::now(),
                info,
                std::backtrace::Backtrace::force_capture()
            );
        }
        default_hook(info);
    }));
}

pub(crate) fn terminal_capability_env() -> Vec<(String, String)> {
    vec![
        ("TERM".into(), "xterm-256color".into()),
        ("COLORTERM".into(), "truecolor".into()),
        // v1.10: BSD `ls` only colorizes with `-G` or CLICOLOR=1. Setting it
        // here makes plain `ls` color directories (SGR 34 → theme palette[4])
        // while regular files keep the default foreground, so directory tint
        // follows the active theme automatically. LSCOLORS is deliberately
        // NOT set: the macOS default already matches, keeping us minimally
        // invasive — user dotfiles stay free to override either variable.
        ("CLICOLOR".into(), "1".into()),
        ("TERM_PROGRAM".into(), "Weft".into()),
        (
            "TERM_PROGRAM_VERSION".into(),
            env!("CARGO_PKG_VERSION").into(),
        ),
    ]
}

pub(super) fn panic_log_path(home: Option<&std::ffi::OsStr>) -> std::path::PathBuf {
    home.map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("Library/Logs/Weft/panic.log")
}

/// Harden both startup log files where they stand. Factored out of
/// `install_runtime_diagnostics` (which itself is untestable — global
/// tracing side effects) so the stale-file behavior has a unit test.
///
/// v1.20.14 (GUI acceptance gap 1): only `weft.log` was hardened at
/// startup; `panic.log` was touched solely by the panic hook, so a 0644
/// panic.log left by an older version stayed world-readable until the
/// first real panic — and a panic backtrace is exactly the kind of
/// content (paths, environment detail) that must not be readable.
fn harden_log_files(log_path: &std::path::Path, panic_path: &std::path::Path) {
    // v1.20.14 (audit round-1 ⑤): harden BEFORE the rotation — rename(2)
    // keeps the inode's permissions, so hardening first is what makes the
    // rotated-out generation inherit 0600. Warn on failure like every other
    // harden site — a silent no-op here costs field diagnosis real time.
    if let Err(e) = weft_core::harden_private_file(log_path) {
        tracing::warn!(
            error = %e,
            path = %log_path.display(),
            "could not harden the log file to 0600"
        );
    }
    if let Err(e) = weft_core::harden_private_file(panic_path) {
        tracing::warn!(
            error = %e,
            path = %panic_path.display(),
            "could not harden the panic log to 0600"
        );
    }
}

/// v1.10.4: runtime tracing log path under the macOS-standard location.
/// Falls back to `/tmp/weft.log` only when `$HOME` is unavailable.
fn runtime_log_path(home: Option<&std::ffi::OsStr>) -> std::path::PathBuf {
    match home {
        Some(h) => std::path::PathBuf::from(h).join("Library/Logs/Weft/weft.log"),
        None => std::path::PathBuf::from("/tmp/weft.log"),
    }
}

/// v1.12.24: rotate the append-only runtime log at startup — it grew to
/// 175 MB in the field with no cap. Keeps one generation (.log.1).
pub(super) fn rotate_log_if_huge(log_path: &std::path::Path) {
    const WEFT_LOG_ROTATE_BYTES: u64 = 32 * 1024 * 1024;
    if let Ok(meta) = std::fs::metadata(log_path) {
        if meta.len() > WEFT_LOG_ROTATE_BYTES {
            let mut rotated = log_path.to_path_buf();
            rotated.set_extension("log.1");
            let _ = std::fs::remove_file(&rotated); // best-effort: 失败由下方 rename 失败的 debug 日志暴露
            let _ = std::fs::rename(log_path, &rotated) // 非丢弃：失败已由下方 map_err 记 debug
                .map_err(|e| tracing::debug!(error = %e, "log rotate: rename failed"));
        }
    }
}

/// T15e (PLAN_v11217 §3.10): v1.12.24's rotation keeps ONE generation
/// (`weft.log.1`) but nothing ever removed it — the field accumulated a
/// 167MB residue. At startup, delete `weft.log.1` when its mtime is older
/// than 7 days: rename preserves mtime, so the stamp is the old log's
/// LAST-WRITE time, not the rotation moment. The window keeps the newest
/// generation; the worst in-window coexistence (~200MB) is an accepted
/// hygiene tradeoff.
pub(super) fn remove_stale_rotated_log(log_path: &std::path::Path) {
    let mut rotated = log_path.to_path_buf();
    rotated.set_extension("log.1");
    let Ok(meta) = std::fs::metadata(&rotated) else {
        return; // no generation on disk — nothing to clean
    };
    let Ok(mtime) = meta.modified() else {
        return; // unreadable stamp — keep the file
    };
    if rotated_log_is_stale(mtime, std::time::SystemTime::now()) {
        let _ = std::fs::remove_file(&rotated) // 非丢弃：失败已由下方 map_err 记 debug
            .map_err(|e| tracing::debug!(error = %e, "stale log.1 removal failed"));
        return;
    }
    // v1.20.14 (review P3): a survivor can predate the 0600 policy — an
    // older version rotated it out at 0644, and it lingers up to 7 more
    // days before the stale window reaches it. Best-effort harden it while
    // we are here; warn-only, the removal behavior above is unchanged.
    if let Err(e) = weft_core::harden_private_file(&rotated) {
        tracing::warn!(
            error = %e,
            path = %rotated.display(),
            "could not harden the surviving rotated log to 0600; continuing"
        );
    }
}

/// T15e age predicate, factored for the truth-table test (the temp-dir test
/// covers the real path by backdating mtime via `File::set_times`).
pub(super) fn rotated_log_is_stale(
    mtime: std::time::SystemTime,
    now: std::time::SystemTime,
) -> bool {
    const STALE_ROTATED_LOG_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);
    now.duration_since(mtime)
        .is_ok_and(|age| age > STALE_ROTATED_LOG_AGE)
}

#[cfg(test)]
mod rotated_hardening_tests {
    use super::{harden_log_files, remove_stale_rotated_log};
    use std::os::unix::fs::PermissionsExt;

    fn mode_of(path: &std::path::Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    /// v1.20.14 (review P3): an in-window rotated generation predating the
    /// 0600 policy (0644 from an older version) must be hardened where it
    /// stands — it can survive up to 7 more days before the stale window
    /// reaches it.
    #[test]
    fn rotated_log_survivors_are_hardened() {
        let dir = std::env::temp_dir().join(format!(
            "weft-rotated-harden-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        let log_path = dir.join("weft.log");
        let rotated_path = log_path.with_extension("log.1");
        std::fs::write(&rotated_path, b"generation from an older, 0644 world").unwrap();
        std::fs::set_permissions(&rotated_path, std::fs::Permissions::from_mode(0o644))
            .expect("make the survivor 0644");

        // Fresh mtime → inside the 7-day window → the survivor is kept.
        remove_stale_rotated_log(&log_path);

        assert!(
            rotated_path.exists(),
            "an in-window generation must survive"
        );
        assert_eq!(
            mode_of(&rotated_path),
            0o600,
            "the surviving generation must be hardened to 0600"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    /// v1.20.14 (GUI acceptance gap 1): BOTH startup logs harden at startup —
    /// a stale 0644 panic.log must not wait for a real panic; a missing file
    /// is neither an error nor created.
    #[test]
    fn harden_log_files_hardens_stale_0644_logs() {
        let dir = std::env::temp_dir().join(format!(
            "weft-log-harden-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        let log = dir.join("weft.log");
        let panic_log = dir.join("panic.log");
        for path in [&log, &panic_log] {
            std::fs::write(path, b"left by an older, 0644 version").unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644))
                .expect("seed 0644");
        }
        let missing = dir.join("missing.log");
        assert!(!missing.exists());

        harden_log_files(&log, &panic_log);

        assert_eq!(mode_of(&log), 0o600, "the runtime log lands at 0600");
        assert_eq!(
            mode_of(&panic_log),
            0o600,
            "the panic log hardens at startup, not on the first panic"
        );
        // A missing path is a silent no-op: no error, no creation.
        harden_log_files(&log, &missing);
        assert!(!missing.exists(), "harden must never create the file");

        std::fs::remove_dir_all(&dir).ok();
    }
}
