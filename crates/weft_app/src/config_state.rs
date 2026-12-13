//! v1.5.0: Config runtime state — raw source, effective overlay, and
//! reload fingerprint.
//!
//! Extracted from `app_state.rs` so the v1.5 profile fields
//! (`source_config`, `config_fingerprint`) can grow without pushing
//! `app_state.rs` past its architecture-gate ceiling. The 48 existing
//! `config_state.config.<field>` read sites keep working unchanged: `config`
//! is still the effective runtime config.

use weft_core::config::{Config, KeyBindings};

/// Runtime config state. Owns three views of the on-disk document:
///
/// - `config` — the **effective** config (source + active profile overlay).
///   This is what the renderer, terminal, and Settings UI read. It is
///   **never** persisted: saving `config` would flatten profile overrides
///   into the base document.
/// - `source_config` — the raw config as parsed from disk. The only form
///   that may be passed to `Config::save_to_path`. Profile overrides have
///   **not** been applied.
/// - `config_fingerprint` — stable hash of the raw file bytes. Used by the
///   reload watcher to skip no-op reloads (v1.5.3).
///
/// On startup `source_config == config` (no profile active, or the overlay
/// produces the same values). They diverge only when a profile is active.
#[derive(Clone, Debug)]
pub struct ConfigState {
    /// Effective runtime config (source + active profile overlay). Read by
    /// the 48 existing `config_state.config.<field>` call sites.
    pub config: Config,
    /// Raw source config (no profile overlay applied). The only form that
    /// may be persisted. `None` until the first successful
    /// `load_resolved` load (legacy callers that still use
    /// `Config::load()` leave this as `None`, and `config` is treated as
    /// both source and effective).
    pub source_config: Option<Config>,
    /// Stable fingerprint of the raw file bytes. `0` when no file has been
    /// loaded yet. Used by the reload watcher to skip duplicate applies.
    pub config_fingerprint: u64,
    pub keybindings: KeyBindings,
    pub path_bins: Vec<String>,
    pub theme_is_dark: bool,
    pub preferred_dark_theme: String,
    pub font_scale: f32,
    /// v1.20.14 (audit round-1 ①): non-empty when the on-disk config has
    /// issues the user should know about (keys ignored by the tolerant
    /// parse, a missing active profile, or a whole-load failure). Rendered
    /// on the status badge and in the Settings banner; a reload of a fixed
    /// file recomputes it back to empty (see `set_loaded`).
    pub config_issues: Vec<String>,
}

impl ConfigState {
    /// Build a `ConfigState` from a plain `Config` (legacy path: no
    /// source/effective separation). Used by `Config::load()` startup
    /// compat and by tests that don't care about profiles.
    ///
    /// `source_config` is set to `None` — callers that need to save must
    /// use `from_loaded` instead.
    pub fn new(config: Config, path_bins: Vec<String>) -> Self {
        let preferred_dark_theme =
            if !config.theme.name.contains("light") && !config.theme.name.is_empty() {
                config.theme.name.clone()
            } else {
                config
                    .theme
                    .dark_name
                    .clone()
                    .unwrap_or_else(|| "warp".into())
            };
        let keybindings = config.keybindings();
        Self {
            config,
            source_config: None,
            config_fingerprint: 0,
            keybindings,
            path_bins,
            theme_is_dark: true,
            preferred_dark_theme,
            font_scale: 1.0,
            config_issues: Vec::new(),
        }
    }

    /// v1.5.0: Build a `ConfigState` from a `LoadedConfig` (the preferred
    /// path). `source` and `effective` are both populated, so profile
    /// overrides are preserved across saves.
    pub fn from_loaded(loaded: weft_core::config::LoadedConfig, path_bins: Vec<String>) -> Self {
        let effective = loaded.effective.clone();
        let preferred_dark_theme =
            if !effective.theme.name.contains("light") && !effective.theme.name.is_empty() {
                effective.theme.name.clone()
            } else {
                effective
                    .theme
                    .dark_name
                    .clone()
                    .unwrap_or_else(|| "warp".into())
            };
        let keybindings = effective.keybindings();
        // v1.20.14 (audit round-1 ①): the loader's diagnostics (keys the
        // tolerant parse pruned, a missing active profile) become
        // user-visible issues here instead of being silently dropped like
        // before.
        let config_issues = loaded
            .diagnostics
            .iter()
            .map(|d| d.to_string())
            .collect::<Vec<_>>();
        Self {
            config: effective,
            source_config: Some(loaded.source),
            config_fingerprint: loaded.fingerprint,
            keybindings,
            path_bins,
            theme_is_dark: true,
            preferred_dark_theme,
            font_scale: 1.0,
            config_issues,
        }
    }

    /// v1.5.0: Borrow the saveable source config. Returns `&config` when
    /// `source_config` is `None` (legacy startup path), so save call sites
    /// work regardless of which constructor was used.
    pub fn source(&self) -> &Config {
        self.source_config.as_ref().unwrap_or(&self.config)
    }

    /// v1.5.0: Replace the effective config in place (e.g. after a profile
    /// switch). `source_config` is untouched — profile switches only
    /// change which overlay is applied, not the base document.
    #[allow(dead_code)] // v1.5.1: consumed by profile switch transaction
    pub fn set_effective(&mut self, effective: Config) {
        self.keybindings = effective.keybindings();
        self.config = effective;
    }

    /// v1.5.0: Replace both source and effective (e.g. after a successful
    /// reload). Resets the fingerprint so the next watcher tick doesn't
    /// re-apply the same content.
    pub fn set_loaded(&mut self, loaded: weft_core::config::LoadedConfig) {
        self.keybindings = loaded.effective.keybindings();
        self.config = loaded.effective;
        self.source_config = Some(loaded.source);
        self.config_fingerprint = loaded.fingerprint;
        // v1.20.14 (audit round-1 ①): recompute on every apply — reloading a
        // fixed file must clear the badge, reloading a still-broken file
        // must refresh the message.
        self.config_issues = loaded
            .diagnostics
            .iter()
            .map(|d| d.to_string())
            .collect::<Vec<_>>();
    }

    /// v1.20.14 (audit round-1 ①): one-line summary for the status badge /
    /// Settings banner. One issue → the full text; several → the first plus
    /// a count of the rest, so a very broken file can't flood the badge.
    pub fn config_issue_message(&self) -> Option<String> {
        match self.config_issues.as_slice() {
            [] => None,
            [only] => Some(format!("Config: {only}")),
            [first, rest @ ..] => Some(format!("Config: {first} (+{} more)", rest.len())),
        }
    }

    /// v1.20.14 (audit round-1 ①): startup config construction, moved out of
    /// `main.rs` so the whole policy is unit-testable (`App` can't be built
    /// in tests). Behavior:
    ///
    /// - `Ok`, no diagnostics → `from_loaded`, no issues, `info!("config loaded")`.
    /// - `Ok`, n diagnostics → same plus n issues and one `warn!`.
    /// - `Err(NoPath)` / `Err(Io(NotFound))` → defaults, no issues, `debug!`
    ///   (a fresh install has no config file — not worth a `warn!`; the old
    ///   code warned on a missing file despite its comment saying otherwise).
    /// - Any other `Err` → defaults, one issue, `warn!` (unchanged).
    pub fn from_startup_result(
        result: Result<weft_core::config::LoadedConfig, weft_core::config::ConfigLoadError>,
        path_bins: Vec<String>,
    ) -> Self {
        match result {
            Ok(loaded) => {
                tracing::info!(
                    theme = %loaded.effective.theme.name,
                    font = %loaded.effective.font.family,
                    size = loaded.effective.font.size,
                    active_profile = ?loaded.effective.active_profile,
                    fingerprint = loaded.fingerprint,
                    "config loaded"
                );
                let state = Self::from_loaded(loaded, path_bins);
                if !state.config_issues.is_empty() {
                    tracing::warn!(
                        count = state.config_issues.len(),
                        "config file has ignored keys; see the status badge"
                    );
                }
                state
            }
            Err(e) => {
                // Missing file is the common case (fresh install) — log at
                // debug. Parse / profile errors are louder so the user
                // knows why their config didn't take effect.
                let missing_file = match &e {
                    weft_core::config::ConfigLoadError::NoPath => true,
                    weft_core::config::ConfigLoadError::Io(io) => {
                        io.kind() == std::io::ErrorKind::NotFound
                    }
                    _ => false,
                };
                if missing_file {
                    tracing::debug!("no config file; using defaults");
                    Self::new(Config::default(), path_bins)
                } else {
                    tracing::warn!(error = %e, "config load failed; using defaults");
                    let mut state = Self::new(Config::default(), path_bins);
                    state.config_issues = vec![format!("Config load failed: {e}; using defaults")];
                    state
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_state_preserves_preferred_dark_theme() {
        let mut config = Config::default();
        config.theme.name = "solarized-dark".into();
        let state = ConfigState::new(config, vec!["cargo".into()]);
        assert_eq!(state.preferred_dark_theme, "solarized-dark");
        assert_eq!(state.path_bins, ["cargo"]);
        assert_eq!(state.font_scale, 1.0);
    }

    #[test]
    fn legacy_new_has_no_source() {
        let config = Config::default();
        let state = ConfigState::new(config, Vec::new());
        assert!(state.source_config.is_none());
        assert_eq!(state.config_fingerprint, 0);
        // source() falls back to &config.
        assert_eq!(state.source().font.family, state.config.font.family);
    }

    #[test]
    fn from_loaded_preserves_source_and_effective() {
        // Build a LoadedConfig with a profile override.
        let mut source = Config::default();
        source.font.family = "Base".into();
        source.active_profile = Some("work".into());
        source.profiles.insert(
            "work".into(),
            weft_core::config::ProfileConfig {
                font: Some(weft_core::config::FontConfig {
                    family: "Profile".into(),
                    ..weft_core::config::FontConfig::default()
                }),
                ..weft_core::config::ProfileConfig::default()
            },
        );
        let (effective, _diags) = source.resolve_active_profile().unwrap();
        let loaded = weft_core::config::LoadedConfig {
            source: source.clone(),
            effective,
            fingerprint: 12345,
            diagnostics: Vec::new(),
        };
        let state = ConfigState::from_loaded(loaded, Vec::new());
        // source retains base font.
        assert_eq!(state.source().font.family, "Base");
        // effective has profile font.
        assert_eq!(state.config.font.family, "Profile");
        assert_eq!(state.config_fingerprint, 12345);
        assert!(state.source_config.is_some());
    }

    #[test]
    fn set_effective_does_not_touch_source() {
        let mut state = ConfigState::new(Config::default(), Vec::new());
        let mut new_effective = state.config.clone();
        new_effective.font.family = "NewEffect".into();
        state.set_effective(new_effective);
        assert_eq!(state.config.font.family, "NewEffect");
        // Source is None (legacy path) — set_effective must not create one.
        assert!(state.source_config.is_none());
    }

    #[test]
    fn set_loaded_replaces_all_three() {
        let mut state = ConfigState::new(Config::default(), Vec::new());
        let mut source = Config::default();
        source.font.family = "Reloaded".into();
        let (effective, _) = source.resolve_active_profile().unwrap();
        let loaded = weft_core::config::LoadedConfig {
            source,
            effective,
            fingerprint: 999,
            diagnostics: Vec::new(),
        };
        state.set_loaded(loaded);
        assert_eq!(state.config.font.family, "Reloaded");
        assert_eq!(state.config_fingerprint, 999);
        assert!(state.source_config.is_some());
    }

    // ── v1.20.14 (audit round-1 ①): config issues ──────────────────────

    /// A `LoadedConfig` carrying `count` `InvalidKey` diagnostics.
    fn loaded_with_issues(count: usize) -> weft_core::config::LoadedConfig {
        let source = Config::default();
        let (effective, _) = source.resolve_active_profile().unwrap();
        weft_core::config::LoadedConfig {
            source,
            effective,
            fingerprint: 42,
            diagnostics: (0..count)
                .map(|i| weft_core::config::ConfigDiagnostic::InvalidKey {
                    key: format!("font.size{i}"),
                    message: "invalid type: string \"big\"".into(),
                })
                .collect(),
        }
    }

    #[test]
    fn from_loaded_keeps_diagnostics_as_issues() {
        let state = ConfigState::from_loaded(loaded_with_issues(1), Vec::new());
        assert_eq!(state.config_issues.len(), 1);
        let issue = &state.config_issues[0];
        assert!(
            issue.contains("font.size0") && issue.contains("using the default"),
            "issue must carry the diagnostic text: {issue}"
        );
    }

    #[test]
    fn set_loaded_recomputes_issues() {
        let mut state = ConfigState::from_loaded(loaded_with_issues(1), Vec::new());
        assert_eq!(state.config_issues.len(), 1);
        // A reload of a fixed file (no diagnostics) must clear the issues.
        let source = Config::default();
        let (effective, _) = source.resolve_active_profile().unwrap();
        state.set_loaded(weft_core::config::LoadedConfig {
            source,
            effective,
            fingerprint: 43,
            diagnostics: Vec::new(),
        });
        assert!(
            state.config_issues.is_empty(),
            "issues must be recomputed to empty: {:?}",
            state.config_issues
        );
    }

    #[test]
    fn startup_missing_file_has_no_issue() {
        // A missing file (fresh install) is quiet: defaults, no issue.
        let err = weft_core::config::ConfigLoadError::Io(std::io::Error::from(
            std::io::ErrorKind::NotFound,
        ));
        let state = ConfigState::from_startup_result(Err(err), vec!["sh".into()]);
        assert!(state.config_issues.is_empty());
        assert!(state.source_config.is_none(), "no source on a failed load");
        assert_eq!(state.path_bins, ["sh"]);
        // NoPath (HOME and XDG both unset) lands on the same quiet path.
        let state = ConfigState::from_startup_result(
            Err(weft_core::config::ConfigLoadError::NoPath),
            Vec::new(),
        );
        assert!(state.config_issues.is_empty());
        assert!(state.source_config.is_none());
    }

    #[test]
    fn startup_parse_error_reports_issue_and_defaults() {
        // Build a genuine Parse error without a direct toml dependency in
        // this crate: the loader maps a syntax-broken file to
        // `ConfigLoadError::Parse`.
        let path = std::env::temp_dir().join(format!(
            "weft-config-state-parse-{}-{}",
            std::process::id(),
            std::time::SystemTime::UNIX_EPOCH
                .elapsed()
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_file(&path);
        std::fs::write(&path, "not = valid = toml").unwrap();
        let err = weft_core::config::load_resolved_from_path(&path).unwrap_err();
        let _ = std::fs::remove_file(&path);
        assert!(matches!(err, weft_core::config::ConfigLoadError::Parse(_)));
        let state = ConfigState::from_startup_result(Err(err), Vec::new());
        assert_eq!(state.config_issues.len(), 1);
        let issue = &state.config_issues[0];
        assert!(
            issue.starts_with("Config load failed: ") && issue.ends_with("; using defaults"),
            "issue must wrap the load error: {issue}"
        );
        // Defaults are in force.
        assert!(state.source_config.is_none());
        assert_eq!(
            state.config.font.family,
            weft_core::config::FontConfig::default().family
        );
    }

    #[test]
    fn startup_partial_config_keeps_valid_keys_and_reports() {
        let mut source = Config::default();
        source.font.family = "Kept-Mono".into();
        let (effective, _) = source.resolve_active_profile().unwrap();
        let loaded = weft_core::config::LoadedConfig {
            source: source.clone(),
            effective,
            fingerprint: 7,
            diagnostics: vec![weft_core::config::ConfigDiagnostic::InvalidKey {
                key: "font.size".into(),
                message: "invalid type: string \"big\"".into(),
            }],
        };
        let state = ConfigState::from_startup_result(Ok(loaded), Vec::new());
        // The valid key is in force and the load still counts as a source.
        assert_eq!(state.config.font.family, "Kept-Mono");
        assert!(state.source_config.is_some());
        assert_eq!(state.config_issues.len(), 1);
    }

    #[test]
    fn issue_message_counts_the_rest() {
        let mut state = ConfigState::new(Config::default(), Vec::new());
        assert_eq!(state.config_issue_message(), None);
        state.config_issues = vec!["only issue".into()];
        assert_eq!(
            state.config_issue_message(),
            Some("Config: only issue".to_string())
        );
        state.config_issues = vec!["first".into(), "second".into(), "third".into()];
        assert_eq!(
            state.config_issue_message(),
            Some("Config: first (+2 more)".to_string())
        );
    }
}
