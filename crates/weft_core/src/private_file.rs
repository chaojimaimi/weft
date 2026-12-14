//! v1.20.14 (audit round-1 ⑤): user-data files land at 0600.
//!
//! Follows the VULN-008 config hardening (`config/io.rs::atomic_write`):
//! `mode` only applies when a file is *created*, so new files are created
//! private and pre-existing 0644 files left by older versions are chmod-ed.
//! Hardening an existing file is best-effort by design — callers warn and
//! continue rather than lose persistence.

use std::io::ErrorKind;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

/// chmod `path` to 0600 if it is currently group- or other-accessible.
/// Never creates the file; a missing file is not an error. An already
/// private mode (e.g. 0400) is left untouched instead of being widened.
pub fn harden_private_file(path: &Path) -> std::io::Result<()> {
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        // Missing file: nothing to harden (the caller creates it later).
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if meta.is_dir() {
        // Never chmod a directory: 0600 strips the execute bit, and without
        // it no process can traverse below the path. A directory at a
        // file-shaped path means the caller's layout expectations are
        // already broken — our job is not to make that worse.
        return Ok(());
    }
    if meta.mode() & 0o077 == 0 {
        // Already private to the owner — don't clobber an intentionally
        // tighter mode (e.g. 0400).
        return Ok(());
    }
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
}

/// Make sure `path` exists at 0600: create it empty and private when
/// missing, otherwise harden it. For files a third-party library (SQLite)
/// opens by path and would otherwise create at 0644 — `create_new` is
/// atomic, so concurrent openers race to exactly one creation.
pub fn ensure_private_file(path: &Path) -> std::io::Result<()> {
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
    {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => harden_private_file(path),
        Err(e) => Err(e),
    }
}

/// `ensure_private_file` plus its SQLite sidecars: a stale `-wal`/`-shm`
/// created while the main file was still 0644 keeps that mode forever —
/// SQLite inherits the main file's mode at sidecar-creation time and never
/// revisits it. Best-effort, like everything here.
pub fn ensure_private_database(path: &Path) -> std::io::Result<()> {
    ensure_private_file(path)?;
    for suffix in ["-wal", "-shm"] {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(suffix);
        // A missing sidecar hardens as a no-op Ok — naturally idempotent.
        // Warn-only: a failed sidecar chmod must never disable persistence.
        if let Err(e) = harden_private_file(Path::new(&sidecar)) {
            tracing::warn!(
                error = %e,
                path = %sidecar.display(),
                "could not harden the SQLite sidecar to 0600; continuing"
            );
        }
    }
    Ok(())
}

/// Open `path` for writing (create or truncate) at 0600. `mode` only
/// applies at creation, so a stale 0644 file from an older version is
/// hardened first — a no-op for files that are already private.
pub fn open_private_write(path: &Path) -> std::io::Result<std::fs::File> {
    harden_best_effort(path);
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
}

/// Open `path` for appending (create if missing) at 0600, hardening any
/// stale world-readable file first. Same rationale as
/// [`open_private_write`] — `mode` does not apply to an existing file.
pub fn open_private_append(path: &Path) -> std::io::Result<std::fs::File> {
    harden_best_effort(path);
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)
}

/// A failed pre-open harden must not fail the write itself (e.g. a
/// filesystem that rejects chmod): the write still proceeds and at least
/// newly-created files land at 0600 via `mode`.
fn harden_best_effort(path: &Path) {
    if let Err(e) = harden_private_file(path) {
        tracing::warn!(
            error = %e,
            path = %path.display(),
            "could not harden file permissions to 0600"
        );
    }
}

// ── Tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::time::{SystemTime, UNIX_EPOCH};

    /// Unique scratch dir for one test (nanosecond stamp: no cross-test
    /// reuse even when the OS reuses pids across runs).
    fn scratch_dir(label: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let dir = std::env::temp_dir().join(format!(
            "weft-private-file-{label}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        dir
    }

    fn mode_of(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn open_private_append_creates_0600() {
        let dir = scratch_dir("append");
        let path = dir.join("append.log");
        let _ = std::fs::remove_file(&path);

        // New file: created at 0600.
        let mut file = open_private_append(&path).expect("create append file");
        assert_eq!(mode_of(&path), 0o600, "newly created append file is 0600");

        // Append never truncates: two opens must both survive on disk.
        write!(file, "first").unwrap();
        drop(file);
        let mut again = open_private_append(&path).expect("reopen append file");
        writeln!(again, "-second").unwrap();
        drop(again);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "first-second\n",
            "append must not truncate prior content"
        );

        // A stale 0644 file left by an older version is hardened on open.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        drop(open_private_append(&path).expect("harden-on-open"));
        assert_eq!(mode_of(&path), 0o600, "stale 0644 file hardened to 0600");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn harden_private_file_ignores_missing_file() {
        let dir = scratch_dir("missing");
        let path = dir.join("does-not-exist");
        harden_private_file(&path).expect("missing file is not an error");
        assert!(
            !path.exists(),
            "harden must never create the file it hardens"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn harden_private_file_leaves_directories_alone() {
        let dir = scratch_dir("dir-target");
        let target = dir.join("a-directory");
        std::fs::create_dir(&target).expect("create target directory");
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755))
            .expect("chmod the directory to 0755");

        harden_private_file(&target).expect("a directory at the target path is not an error");

        assert_eq!(
            mode_of(&target),
            0o755,
            "harden must never chmod a directory — stripping the execute bit breaks traversal"
        );
        assert!(target.is_dir(), "the directory must survive untouched");

        std::fs::remove_dir_all(&dir).ok();
    }

    /// v1.20.14 (GUI acceptance gap 2): SQLite inherits the main file's mode
    /// at sidecar-creation time and never revisits it, so `-wal`/`-shm`
    /// files predating the 0600 policy stay 0644 forever. The database
    /// helper must harden all three. (Non-empty sidecar bytes: a ZERO-length
    /// sidecar gets fchmod-ed to the main file's mode by SQLite itself, so
    /// an end-to-end fixture can't discriminate — this unit test can.)
    #[test]
    fn stale_sqlite_sidecars_are_hardened_by_ensure_private_database() {
        let dir = scratch_dir("db-sidecars");
        let db = dir.join("blocks.db");
        let wal = dir.join("blocks.db-wal");
        let shm = dir.join("blocks.db-shm");
        // Non-empty leftovers: what a real stale sidecar looks like.
        std::fs::write(&wal, b"stale wal frames").unwrap();
        std::fs::write(&shm, b"stale shm index").unwrap();
        std::fs::write(&db, b"").unwrap();
        for path in [&db, &wal, &shm] {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644))
                .expect("seed 0644");
        }

        ensure_private_database(&db).expect("database hardening is not an error");

        for (path, name) in [(&db, "blocks.db"), (&wal, "-wal"), (&shm, "-shm")] {
            assert_eq!(
                mode_of(path),
                0o600,
                "{name} predating the 0600 policy must be hardened"
            );
        }

        std::fs::remove_dir_all(&dir).ok();
    }
}
