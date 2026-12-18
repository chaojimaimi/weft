# Weft

A modern macOS terminal emulator with block-based command history, Metal GPU rendering, and a Warp-inspired UI.

## Features

- **Metal GPU rendering** — instance-based cell rendering with dirty-row tracking and GPU scroll blit
- **Block view** — commands and their output are grouped into navigable blocks (à la Warp), with grid-faithful live rendering for interactive commands (sudo, ssh, REPLs) and in-place line editing (caret tracking) since v1.19
- **OSC 8 hyperlinks** — URLs advertised by shells/CLI tools render styled and open on click
- **Shell integration** — OSC 133 markers from zsh integration split commands into blocks
- **Find** — async regex/case-sensitive search across full scrollback (FindWorker background thread)
- **Multi-tab** — Cmd+T new tab, Cmd+W close, Cmd+Shift+[/] cycle
- **Split panes + workspaces** — nested pane layouts, save/open workspace, crash recovery
- **Themes** — 12 built-in themes (Tokyo Night, Solarized, One Dark, Gruvbox, Catppuccin, Nord, Dracula, Monokai Pro, Warp Light/Dark, Weft Light/Warm) + custom theme files
- **System theme follow** — auto-switch light/dark with macOS appearance
- **Settings UI** — Cmd+, opens 8 tabs (Appearance / Terminal / Blocks / Input / Keybindings / Window / Local AI / Update) with profiles; the legacy Advanced tab is hidden since v1.11.0
- **Command palette** — Cmd+P fuzzy command runner + workflow execution
- **History sidebar** — Cmd+Shift+B searchable, click-to-scroll command history
- **Context menu** — right-click a block for Copy Command / Copy Output / **Copy Block** (cwd + `$ command` + output in one paste) / Toggle Fold / Send to Input / Bookmark / Note / Export / AI Diagnose; keyboard navigation and mouse hover both track selection
- **Logo variants** — 4 Dock icon variants (Cool/Warm/Light/Transparent) switchable in Settings
- **IME + CJK** — full Unicode-width-aware glyph layout
- **Smart Select** — Cmd+Shift+Click selects URLs, paths, locations, hosts and hashes consistently in Grid/Block view; Cmd+Option+Click explicitly opens safe http(s) URLs or reveals existing local paths
- **Session restore** — tab metadata + editor drafts persisted across restarts
- **Local AI** — loopback-only Ollama command generation and failed-block diagnosis; suggestions are inserted, never auto-executed

## Performance

Interactive throughput (2026-08-17 manual 3-run avg; both columns same methodology, single-session measurement — see `docs/perf/warp-comparison/2026-08-18-baseline.md` for caveats):

| Scenario | Weft | Warp |
|----------|------|------|
| `seq 1 10000` | ~17ms | ~10ms |
| `seq 1 100000` | ~150ms | ~50ms |
| `ls -la /usr/bin` | ~7.6ms | ~5ms |

Automated baselines (2026-08-29, Apple M2 Max, macOS 26.6.2, release build — full data in `docs/perf/v1.11.9-baseline.md`): VT parse 14.6–20.6 MB/s (100k/1M lines), block visible-window render p95 ≤0.15ms at 100k lines, 10k history filter 15.3ms, offscreen Metal frame p95 ≤0.68ms, GUI idle CPU frame p95 0.48ms. Cold start ~0.39s to first frame (bundled, warm; gate protocol p95 456ms on the bare binary); waiver and attribution recorded in the baseline doc. Current gate budgets (v1.20): cold start 485ms p95, interactive throughput and CJK 50k render median ≤130ms enforced by `scripts/performance_gate.sh`.

> **Data vintage**: both tables above are 2026-08 measurements from the v1.11.9 era, kept as historical baselines — not re-measured since. The current enforced budgets are the gate figures in the preceding paragraph.

Cold-start budget: 485ms p95 (bare release binary, fresh config; bundled warm typically lower). Protocol: `scripts/performance_gate.sh` samples 20 sequential launches of the bare `target/release/weft` binary, each with an isolated fresh `XDG_CACHE_HOME`/`XDG_CONFIG_HOME`, and takes the nearest-rank p95 of `first_frame_ms`. The 485ms figure was rescaled in v1.11.12 from measured data (max(ceil(p95×1.1), 300), cap 500 — see `scripts/performance_gate.sh`); per-phase attribution lives in the plan report (`docs/PLAN_v11112_SNAPSHOT_COST_COLDSTART.md` M-B).

Optimizations: CPU VT parser fast-path (ASCII batch), GPU instance rendering with triple-buffered vertex ring, dirty-rect culling, glyph atlas ASCII direct-index.

## Build

```bash
cargo build --release
```

The binary is `target/release/weft`.

## Install

### From source (development / personal use)

```bash
./scripts/build-app.sh          # builds Weft.app (Ad-hoc signed)
open target/release/osx/Weft.app
```

First launch: Gatekeeper will warn because the Ad-hoc signature is not trusted by default. Since macOS 15 (Sequoia) the right-click → Open bypass no longer exists — approve the app via System Settings → Privacy & Security → "Open Anyway".

### From release

Download the latest `Weft-*.dmg` from [Releases](https://github.com/chaojimaimi/weft/releases) (SHA256 checksums in `SHA256SUMS`), open the DMG and drag `Weft.app` to `/Applications`.

> **Note**: Public distribution requires an Apple Developer certificate for notarization. Until then, the app ships Ad-hoc signed and the first launch must be approved via System Settings → Privacy & Security → "Open Anyway".

## Configuration

Config file: `~/.config/weft/config.toml`

```toml
[font]
family = "Menlo"
size = 14.0
line_height = 1.2

[theme]
name = "warp"                # 12 built-in themes + custom files (default: warp; "weft-warm" restores the classic look)
minimum_contrast = 7.0        # 1.0 preserves exact ANSI/truecolor RGB
follow_system = false        # auto-switch with macOS appearance

[window]
opacity = 1.0
padding_x = 0
padding_y = 0

[logo]
variant = "Cool"             # Cool | Warm | Light | Transparent

[editor]
smart_select = true           # disable semantic pointer gestures if desired
```

Settings UI (Cmd+,) writes changes back to disk, preserving comments.

## Keyboard Shortcuts

| Action | Shortcut |
|--------|----------|
| New tab | Cmd+T |
| Close tab | Cmd+W |
| Next/prev tab | Cmd+Shift+] / Cmd+Shift+[ |
| Command palette | Cmd+P |
| Find | Cmd+F |
| Toggle regex mode | Cmd+R |
| History sidebar | Cmd+Shift+B |
| Settings | Cmd+, |
| Toggle theme | Cmd+Shift+T |
| Block context menu | Right-click a block |
| Copy/Paste | Cmd+C / Cmd+V |
| Smart Select | Cmd+Shift+Click |
| Open/reveal Smart target | Cmd+Option+Click |

## Shell Integration

**zsh — zero configuration.** Weft generates a `.zshenv` under its cache dir and launches zsh with `ZDOTDIR` pointed there; the shell sources the OSC 133 hooks itself. Your real `~/.zshrc` still loads, and nothing is written to your dotfiles.

**bash — opt-in, one line.** Weft writes a snippet to `~/.cache/weft/bash-integration.sh` (or `$XDG_CACHE_HOME/weft/bash-integration.sh`). Add this to `~/.bashrc`:

```bash
[ -n "$WEFT_SHELL_INTEGRATION" ] && . "$HOME/.cache/weft/bash-integration.sh"
```

Integration emits OSC 133 markers that split commands into blocks (visible in block view + history sidebar).

## Development

```bash
cargo test --workspace
cargo clippy --all-targets -- -D warnings
cargo fmt --all --check
```

## License

MIT
