//! v1.20.14 (audit round-1 ①): tests for the per-key tolerant config parse
//! (`tolerant.rs` + its `io.rs` integration). Table in PLAN
//! 2026-12-12-v1.20.14-round1-robustness-batchA §3.3.3.
//!
//! Two TOML traps respected here (plan §3.3.1):
//! - top-level scalars are written before any `[table]` header (otherwise
//!   they land in the current table);
//! - "two bad keys in one section" uses keys verified individually invalid
//!   in isolation (`font.weight = []` would be legal — `FontConfig` ignores
//!   unknown fields).

use super::*;

fn tmp(tag: &str) -> std::path::PathBuf {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static C: AtomicUsize = AtomicUsize::new(0);
    let id = C.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "weft-tolerant-{tag}-{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::UNIX_EPOCH
            .elapsed()
            .unwrap_or_default()
            .as_nanos(),
        id
    ))
}

/// Load `text` through the real entry point (`load_resolved_from_path`).
fn load(text: &str) -> LoadedConfig {
    let path = tmp("load");
    let _ = std::fs::remove_file(&path);
    std::fs::write(&path, text).unwrap();
    let loaded = load_resolved_from_path(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    loaded
}

/// The one invalid key in a document, as a (key, message) pair.
fn only_invalid_key(diagnostics: &[ConfigDiagnostic]) -> (&str, &str) {
    assert_eq!(diagnostics.len(), 1, "exactly one diagnostic expected");
    match &diagnostics[0] {
        ConfigDiagnostic::InvalidKey { key, message } => (key, message),
        other => panic!("expected InvalidKey, got {other:?}"),
    }
}

#[test]
fn bad_type_in_one_key_keeps_sibling_keys() {
    let loaded = load("[font]\nsize = \"big\"\nfamily = \"Mono\"\n");
    assert_eq!(loaded.source.font.family, "Mono", "sibling key survives");
    assert_eq!(
        loaded.source.font.size,
        FontConfig::default().size,
        "pruned key falls back to the default"
    );
    let (key, _message) = only_invalid_key(&loaded.diagnostics);
    assert_eq!(key, "font.size");
}

#[test]
fn bad_key_in_one_section_keeps_other_sections() {
    let loaded = load("[font]\nsize = \"big\"\n\n[window]\nopacity = 0.5\n");
    assert_eq!(loaded.source.window.opacity, 0.5, "other section survives");
    let (key, _message) = only_invalid_key(&loaded.diagnostics);
    assert_eq!(key, "font.size");
}

#[test]
fn two_bad_keys_in_same_section_are_both_reported() {
    // `size` (f32 ← string) and `line_height` (f32 ← bool) are each invalid
    // in isolation; `family` is the legal sibling that must survive.
    let loaded = load("[font]\nsize = \"big\"\nline_height = true\nfamily = \"Mono\"\n");
    assert_eq!(loaded.diagnostics.len(), 2);
    let keys: Vec<&str> = loaded
        .diagnostics
        .iter()
        .map(|d| match d {
            ConfigDiagnostic::InvalidKey { key, .. } => key.as_str(),
            other => panic!("expected InvalidKey, got {other:?}"),
        })
        .collect();
    assert!(keys.contains(&"font.size"), "keys: {keys:?}");
    assert!(keys.contains(&"font.line_height"), "keys: {keys:?}");
    assert_eq!(loaded.source.font.family, "Mono", "legal sibling survives");
}

#[test]
fn two_bad_keys_in_different_sections_are_both_reported() {
    let loaded = load("[font]\nsize = \"big\"\n\n[window]\nopacity = \"opaque\"\n");
    assert_eq!(loaded.diagnostics.len(), 2);
    let keys: Vec<&str> = loaded
        .diagnostics
        .iter()
        .map(|d| match d {
            ConfigDiagnostic::InvalidKey { key, .. } => key.as_str(),
            other => panic!("expected InvalidKey, got {other:?}"),
        })
        .collect();
    assert!(keys.contains(&"font.size"), "keys: {keys:?}");
    assert!(keys.contains(&"window.opacity"), "keys: {keys:?}");
    // Everything else in both sections is untouched (defaults apply).
    assert_eq!(loaded.source.font.family, FontConfig::default().family);
    assert_eq!(loaded.source.window.title, WindowConfig::default().title);
}

#[test]
fn unknown_action_drops_only_that_chord() {
    let loaded =
        load("[keybindings]\n\"cmd+shift+k\" = \"no_such_action\"\n\"cmd+shift+j\" = \"copy\"\n");
    assert!(
        !loaded.source.keybindings.contains_key("cmd+shift+k"),
        "the chord with the unknown action is pruned"
    );
    assert!(
        loaded.source.keybindings.contains_key("cmd+shift+j"),
        "the legal chord survives"
    );
    let (key, _message) = only_invalid_key(&loaded.diagnostics);
    assert_eq!(key, "keybindings.cmd+shift+k");
}

#[test]
fn unknown_profile_field_drops_only_that_field() {
    let loaded = load(
        "[profiles.work.ai]\nprovider = \"x\"\n\n[profiles.work.font]\nfamily = \"Profile-Mono\"\n",
    );
    let work = loaded
        .source
        .profiles
        .get("work")
        .expect("the profile itself is kept");
    assert!(work.font.is_some(), "the legal profile override survives");
    let (key, _message) = only_invalid_key(&loaded.diagnostics);
    assert_eq!(key, "profiles.work.ai");
}

#[test]
fn syntax_error_is_still_a_parse_error() {
    let path = tmp("syntax");
    let _ = std::fs::remove_file(&path);
    std::fs::write(&path, "not = valid = toml").unwrap();
    match load_resolved_from_path(&path) {
        Err(ConfigLoadError::Parse(_)) => {}
        other => panic!("expected Err(Parse), got {other:?}"),
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn valid_config_takes_the_strict_path() {
    const TEXT: &str = "[font]\nfamily = \"Mono\"\nsize = 15.0\n\n[scrollback]\nlines = 5000\n";
    let loaded = load(TEXT);
    assert!(
        loaded.diagnostics.is_empty(),
        "a valid file must produce no diagnostics: {:?}",
        loaded.diagnostics
    );
    // Same result the strict derive produces, field by field.
    let strict: Config = toml::from_str(TEXT).unwrap();
    assert_eq!(loaded.source.font.family, strict.font.family);
    assert_eq!(loaded.source.font.size, strict.font.size);
    assert_eq!(loaded.source.scrollback.lines, strict.scrollback.lines);
}

#[test]
fn pruned_parse_preserves_profile_overlay() {
    // `active_profile` is a top-level scalar → written before any table
    // header (TOML trap, plan §3.3.1).
    let loaded = load(
        "active_profile = \"work\"\n\n[font]\nsize = \"big\"\nfamily = \"Base-Mono\"\n\n[profiles.work.font]\nfamily = \"Profile-Mono\"\n",
    );
    assert_eq!(
        loaded.source.active_profile.as_deref(),
        Some("work"),
        "a correctly-typed top-level scalar survives the tolerant path"
    );
    assert_eq!(
        loaded.effective.font.family, "Profile-Mono",
        "the profile overlay still applies to effective"
    );
    let (key, _message) = only_invalid_key(&loaded.diagnostics);
    assert_eq!(key, "font.size");
}

#[test]
fn tolerant_and_profile_diagnostics_coexist() {
    let loaded = load("active_profile = \"missing\"\n\n[font]\nsize = \"big\"\n");
    assert_eq!(loaded.diagnostics.len(), 2);
    let has_invalid_key = loaded.diagnostics.iter().any(
        |d| matches!(d, ConfigDiagnostic::InvalidKey { key, .. } if key.as_str() == "font.size"),
    );
    let has_missing_profile = loaded
        .diagnostics
        .iter()
        .any(|d| matches!(d, ConfigDiagnostic::MissingActiveProfile(name) if name == "missing"));
    assert!(has_invalid_key, "the InvalidKey diagnostic must be present");
    assert!(
        has_missing_profile,
        "the MissingActiveProfile diagnostic must be present"
    );
    // Base config is in force (missing profile falls back, bad key pruned).
    assert_eq!(loaded.effective.font.size, FontConfig::default().size);
}

#[test]
fn invalid_key_diagnostic_display_names_the_key() {
    let diagnostic = ConfigDiagnostic::InvalidKey {
        key: "font.size".into(),
        message: "invalid type: string \"big\"".into(),
    };
    let text = diagnostic.to_string();
    assert!(
        text.contains("font.size"),
        "display must name the key: {text}"
    );
    assert!(
        text.contains("using the default"),
        "display must say the default applies: {text}"
    );
}

#[test]
fn active_profile_of_wrong_type_falls_back_to_base() {
    let loaded = load("active_profile = 5\n\n[font]\nfamily = \"Mono\"\n");
    assert!(
        loaded.source.active_profile.is_none(),
        "the pruned scalar falls back to the default (None)"
    );
    assert_eq!(loaded.source.font.family, "Mono");
    let (key, _message) = only_invalid_key(&loaded.diagnostics);
    assert_eq!(key, "active_profile");
}

// v1.20.14 review P3 boundary pin: an unknown top-level section is
// SILENTLY IGNORED by serde (`Config` has no `deny_unknown_fields`), so
// the strict parse succeeds and the tolerant path never runs. If a future
// change adds `deny_unknown_fields` to `Config`, the unknown section's
// empty shell would make even the pruned table fail and this test goes
// red — that would be a behavior change needing an explicit decision.
#[test]
fn unknown_top_level_section_is_silently_ignored() {
    let loaded = load("[fon]\nsize = 1\n\n[font]\nfamily = \"Mono\"\n");
    assert!(
        loaded.diagnostics.is_empty(),
        "unknown sections must not enter the tolerant path: {:?}",
        loaded.diagnostics
    );
    assert_eq!(loaded.source.font.family, "Mono");
}
