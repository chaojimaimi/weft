//! Glyph lookup + on-demand rasterization (v1.10.12 split to keep
//! `glyph/mod.rs` under the line budget).

use font_kit::loaders::core_text::Font;
use std::sync::Arc;

use super::cluster;
use super::font::{build_script_fallback_pool, is_emoji_char, rasterize_emoji_rgba, resolve_font};
use super::{narrow_font_ladder, wide_font_ladder, GlyphAtlas, GlyphInfo, GlyphStyle};
use tracing::warn;

/// v1.10.4: a cluster renders via the RGBA color atlas only when it is
/// classified emoji **and** the emoji font contains the base scalar.
/// Clusters like `"e\u{fe0f}"` pass the classifier, but the emoji font has
/// no 'e' — CoreText cascades and draws a white text glyph that can't be
/// fg-tinted. Those stay on the A8 mask path. Real emoji keep the color path.
pub(super) fn cluster_wants_color_atlas(is_emoji: bool, emoji_font_has_base: bool) -> bool {
    is_emoji && emoji_font_has_base
}

/// v1.20.3 WP4: TRUE iff every narrow-ladder rung (primary → Apple Symbols →
/// Menlo) lacks `ch` — exactly the condition under which `narrow_font_ladder`
/// returns the blind primary carrying no glyph (the all-zero-bitmap trap the
/// third hop fixed for ✓/✔/✗). Pure field-by-field reads so call sites stay
/// borrow-disjoint (same reason the ladders take `&Option<Font>`).
fn narrow_ladder_blind(
    primary: &Font,
    symbol: &Option<Font>,
    menlo: &Option<Font>,
    ch: char,
) -> bool {
    primary.glyph_for_char(ch).is_none()
        && symbol
            .as_ref()
            .is_none_or(|f| f.glyph_for_char(ch).is_none())
        && menlo
            .as_ref()
            .is_none_or(|f| f.glyph_for_char(ch).is_none())
}

/// v1.20.3 WP4: TRUE iff the wide ladder (cjk → SDG → narrow tail) also ends
/// blind: cjk misses, the SDG fallback is absent-or-missing, and the narrow
/// tail is blind. Only then does the char reach the script fallback pool.
fn wide_ladder_blind(
    cjk: &Option<Font>,
    wide_fallback: &Option<Font>,
    primary: &Font,
    symbol: &Option<Font>,
    menlo: &Option<Font>,
    ch: char,
) -> bool {
    narrow_ladder_blind(primary, symbol, menlo, ch)
        && cjk.as_ref().is_none_or(|f| f.glyph_for_char(ch).is_none())
        && wide_fallback
            .as_ref()
            .is_none_or(|f| f.glyph_for_char(ch).is_none())
}

/// v1.20.3 WP4: pool-first resolution — `Some(pool index)` wins, otherwise
/// the original ladder decides. The pool NEVER changes a non-blind glyph's
/// source font: `pick` is `Some` only after every ladder rung missed. Free
/// function on purpose: taking the pool as `Option<&Vec<Font>>` keeps each
/// call-site borrow field-precise (`&self.script_fallback_pool` plus a
/// disjoint-capture ladder closure), which is what keeps the
/// `&mut self.next_x`-style writes below E0502-clean.
fn pool_or<'a>(
    pick: Option<usize>,
    pool: Option<&'a Vec<Font>>,
    fallback: impl FnOnce() -> &'a Font,
) -> &'a Font {
    pick.and_then(|i| pool.map(|p| &p[i]))
        .unwrap_or_else(fallback)
}

/// 宽字符是否落在 PingFang 缺、SD Gothic Neo 可补的区间(v1.13.15 取证定表)。
/// URO/ExtA/全角/CJK 标点等 PingFang 领地直接 false,连 cjk 探测都不做。
/// 门是"触发惰性加载"的启发式,不是覆盖承诺:过门字符仍走 cjk-first
/// (`wide_font_ladder`)。排除项(双法定案,不入门,详见
/// docs/PLAN_v1.13.15.md §二/§五):31F0-31FF 阿伊努假名扩展(SDG 双法 N)、
/// 32A4-32FE 圈号表意/圈号假名(32A4 PingFang 有=领地,32D0 SDG N)、
/// Yi A000-A48F(双法冲突,保守排除)、文恰字 17000+(未过双法)。
/// (crate 内私有;`pub(super)` 仅为让兄弟模块 tests 直调做区间矩阵测试,
/// 与 `cluster_wants_color_atlas` 同模式。)
pub(super) fn may_need_wide_fallback(ch: char) -> bool {
    matches!(ch,
        '\u{3040}'..='\u{30FF}'      // 假名 + ・(30FB)——PingFang 双法 N,SDG Y
      | '\u{1100}'..='\u{11FF}'      // 谚文字母——SDG Y
      | '\u{3130}'..='\u{318F}'      // 兼容字母——SDG Y
      | '\u{A960}'..='\u{A97F}'      // 字母扩展-A(同文字族,SDG 三类字母探针全 Y)
      | '\u{AC00}'..='\u{D7FF}'      // 音节 + 扩展-B——SDG Y
      | '\u{3200}'..='\u{321F}'      // 括号谚文 (가)——PingFang N,SDG Y(双法)
      | '\u{3260}'..='\u{327F}'      // 圈号谚文 ㉠——PingFang N,SDG Y(双法)
      | '\u{1B000}'..='\u{1B16F}'    // 假名补充/扩展-A/小假名扩展——SDG 覆盖版本相关(本机 1B000 亦缺→过门盲区,渲染不变仅一次性加载,见 §五 A-4);1B170+ 努舒字收窄排除
      | '\u{20000}'..='\u{323AF}'    // CJK ExtB-H——SDG 覆盖版本相关(本机 ExtB 亦缺→过门盲区,渲染不变仅一次性加载,见 §五 A-4)
    )
}

impl GlyphAtlas {
    pub fn get(&self, ch: char) -> Option<&GlyphInfo> {
        self.get_style(ch, GlyphStyle::REGULAR)
    }

    /// Look up a cached glyph by character and SGR style variant.
    ///
    /// v1.0 P1.5-B3: ASCII fast path — direct array index beats HashMap
    /// hash + lookup. Terminal output is overwhelmingly ASCII, so this
    /// branch is the hot path. ASCII entries are mirrored in both
    /// `ascii[]` and `cache` (kept in sync in `new()` and
    /// `get_or_rasterize()`), so returning from either is equivalent.
    pub fn get_style(&self, ch: char, style: GlyphStyle) -> Option<&GlyphInfo> {
        let key = style.key();
        if (ch as u32) < 128 {
            return self.ascii[key as usize][ch as usize].as_ref();
        }
        self.cache.get(&(ch, key))
    }

    /// v1.13.11 N2.1: shared grapheme resolution ladder for every text
    /// outlet (block-view `push_text_with_height`, the styled-span canvas
    /// path, and the live grid's `resolve_glyph_uv`).
    ///
    /// - Multi-scalar graphemes resolve through the cluster atlas first
    ///   (`get_cluster`, CoreText shaping) — an ℹ️/⚠️ cluster then renders
    ///   wide + color exactly like the live grid instead of splitting into
    ///   a narrow base char plus an invisible FE0F.
    /// - On a cluster miss (not rasterized yet) or a single-scalar grapheme,
    ///   the CALLER-provided `lead` scalar runs the existing degrade ladder
    ///   `get_style(lead, style)` → `get_style(lead, REGULAR)`. Grid callers
    ///   pass the cell's base character (FFFD/FF1F for multi-scalar cells) so
    ///   a transient cluster miss still renders the lead scalar instead of a
    ///   blank; text callers pass `terminal_grapheme_glyph(grapheme)` to keep
    ///   the FFFD/FF1F placeholder convention.
    ///
    /// Returns the resolved glyph plus its `is_color` flag (feeds the
    /// existing `fg.a = 2.0` color-atlas sentinel). `None` = every rung
    /// missed; callers keep their own terminal state (grid → space UV,
    /// text → skip the quad).
    pub fn resolve_grapheme(
        &self,
        grapheme: &str,
        lead: char,
        style: GlyphStyle,
    ) -> Option<(&GlyphInfo, bool)> {
        if grapheme.chars().count() > 1 {
            if let Some(info) = self.get_cluster(grapheme) {
                return Some((info, info.is_color));
            }
        }
        let info = self.get_style(lead, style).or_else(|| {
            // v1.10.12 ladder: the styled face may not be rasterized yet —
            // degrade to the regular face instead of dropping the grapheme.
            (style != GlyphStyle::REGULAR)
                .then(|| self.get_style(lead, GlyphStyle::REGULAR))
                .flatten()
        })?;
        Some((info, info.is_color))
    }

    /// Load large TTC fallbacks only when output actually needs them. On the
    /// current macOS font set, eagerly opening PingFang + Apple Color Emoji
    /// retained more than 500 MiB of `MALLOC_LARGE` allocations even in an
    /// ASCII-only idle terminal.
    fn ensure_script_font(&mut self, ch: char, is_emoji: bool, is_wide: bool) {
        if is_emoji && self.emoji_font.is_none() {
            self.emoji_font = resolve_font(
                &self.emoji_family,
                &["/System/Library/Fonts/Apple Color Emoji.ttc"],
            );
        } else if is_wide && self.cjk_font.is_none() {
            self.cjk_font = resolve_font(
                &self.cjk_family,
                &[
                    "/System/Library/Fonts/PingFang.ttc",
                    "/System/Library/Fonts/STHeiti Light.ttc",
                ],
            );
        }

        // v1.13.15 FIX-B: wide fallback (Apple SD Gothic Neo) — second rung
        // of `wide_font_ladder`. PingFang lacks the hangul family (kana/ExtB
        // coverage is version-dependent — runtime probing decides, 取证见
        // `may_need_wide_fallback` 与 tests.rs),those wide chars rendered
        // blank under the old `unwrap_or` blind walk. Range gate first:
        // pure function, zero font probing — 纯中文/ASCII 会话永不触达
        // SDG。Per-session at most one load (首次 miss).
        if is_wide && self.wide_fallback_font.is_none() && may_need_wide_fallback(ch) {
            // cjk 加载失败(None)也算 miss → SDG 仍兜底。
            let cjk_misses = self
                .cjk_font
                .as_ref()
                .is_none_or(|f| f.glyph_for_char(ch).is_none());
            if cjk_misses {
                self.wide_fallback_font = resolve_font(
                    "Apple SD Gothic Neo",
                    &["/System/Library/Fonts/AppleSDGothicNeo.ttc"],
                );
            }
        }
    }

    /// v1.20.3 WP4: probe the tail-inserted script fallback pool for a blind
    /// char. `Some(pool index)` = a pool font carries the glyph; `None` =
    /// nothing in the pool has it (the char is memoized in `probed_missing`).
    ///
    /// N2 semantics (v1.20.3 plan, per review批注):
    /// - per-char probing — one ladder miss triggers one pool scan; never a
    ///   global upfront sweep of the whole pool;
    /// - only misses are cached — font coverage is mutable (fonts can be
    ///   installed/removed while weft runs), so hits re-probe the live pool
    ///   every time and only the "nothing anywhere" verdict is memoized;
    /// - the pool itself is built lazily exactly once (first blind miss); a
    ///   failed enumeration lands as an empty pool + one `warn!`, and the
    ///   failed build is never retried (behavior = pre-WP4 five-rung world);
    /// - `probed_missing` is in-memory only and never persisted — a restart
    ///   naturally re-probes, which is the self-heal path after the user
    ///   installs a font covering the char.
    fn probe_script_fallback_pool(&mut self, ch: char) -> Option<usize> {
        // Memoized miss: the full scan already came up empty once — do not
        // re-scan. (The ladder rungs still run above; only the pool scan is
        // skipped, so a newly loaded rung font keeps its priority.)
        if self.probed_missing.contains(&ch) {
            return None;
        }
        if self.script_fallback_pool.is_none() {
            // Exclude the ladder's own families so the pool holds only NEW
            // candidate fonts; duplicate faces dedupe inside the builder.
            let mut excluded = vec![
                self.primary_font.family_name(),
                self.cjk_family.clone(),
                self.emoji_family.clone(),
            ];
            for f in [
                self.symbol_font.as_ref(),
                self.menlo_font.as_ref(),
                self.cjk_font.as_ref(),
                self.wide_fallback_font.as_ref(),
            ]
            .into_iter()
            .flatten()
            {
                excluded.push(f.family_name());
            }
            self.script_fallback_pool =
                Some(build_script_fallback_pool(&excluded).unwrap_or_else(|| {
                    warn!(
                        "script fallback pool enumeration failed; falling back to the five-rung ladder"
                    );
                    Vec::new()
                }));
        }
        let pool_pick = self.script_fallback_pool.as_ref().and_then(|pool| {
            self.fallback_pool_scans
                .set(self.fallback_pool_scans.get() + 1);
            pool.iter().position(|f| f.glyph_for_char(ch).is_some())
        });
        if pool_pick.is_none() {
            // Char-level miss memo — the full pool scan came up empty once.
            self.probed_missing.insert(ch);
        }
        pool_pick
    }

    /// Look up a cached glyph by character, or rasterize on demand.
    ///
    /// Called from the render path so the grid's characters always have an
    /// atlas entry. Rasterizes exactly once per new character (per style)
    /// and uploads the pixels to the Metal texture.
    ///
    /// Style variants only apply to the primary (Latin) font: CJK / emoji /
    /// symbol fallbacks render regular, so styled CJK gracefully degrades.
    ///
    /// Returns None only if the atlas is full or the character can't be rasterized.
    pub fn get_or_rasterize(&mut self, ch: char, style: GlyphStyle) -> Option<&GlyphInfo> {
        // v1.0 P1.5-B3: ASCII fast path — direct array index check instead
        // of HashMap contains_key. ASCII entries are mirrored in both
        // `ascii[]` and `cache`, so a hit here means a hit in `cache` too.
        let key = style.key();
        if (ch as u32) < 128 {
            if self.ascii[key as usize][ch as usize].is_some() {
                return self.ascii[key as usize][ch as usize].as_ref();
            }
        } else if self.cache.contains_key(&(ch, key)) {
            return self.cache.get(&(ch, key));
        }

        // Determine which font to use
        let is_wide = weft_core::grid::terminal_char_width(ch) > 1;
        let is_emoji = is_emoji_char(ch);
        self.ensure_script_font(ch, is_emoji, is_wide);

        // v1.20.3 WP4: blind-miss gate. After `ensure_script_font` gave the
        // eager rungs (cjk/SDG) their chance, decide whether the ladder this
        // char is about to walk ends blind (every rung it consults lacks a
        // glyph — the pre-WP4 world rasterized an all-zero bitmap from the
        // blind primary and permanently cached a blank). Only blind chars
        // reach the tail-inserted script fallback pool; every non-blind char
        // keeps its exact pre-WP4 source font (golden-zero-drift invariant).
        // Emoji never enters the pool (Apple Color Emoji is its own ladder).
        let pool_pick = if is_emoji {
            None
        } else {
            let blind = if is_wide {
                wide_ladder_blind(
                    &self.cjk_font,
                    &self.wide_fallback_font,
                    &self.primary_font,
                    &self.symbol_font,
                    &self.menlo_font,
                    ch,
                )
            } else {
                narrow_ladder_blind(&self.primary_font, &self.symbol_font, &self.menlo_font, ch)
            };
            if blind {
                self.probe_script_fallback_pool(ch)
            } else {
                None
            }
        };

        // v1.10.12: styled glyphs use the primary font's variant face when
        // available; fallback fonts (CJK/emoji/symbol) and missing variants
        // degrade to the regular ladder. The `filter` keeps the borrow of a
        // single field alive through the fallback — no `expect`, no
        // two-phase borrow that could drift.
        let font = if style != GlyphStyle::REGULAR && !is_emoji && !is_wide {
            match style.key() {
                1 => self.bold_font.as_ref(),
                2 => self.italic_font.as_ref(),
                // v1.10.12-fix: no bold-italic face → bold + synthesized
                // skew, matching the prewarmed ASCII path (previously this
                // fell back to the regular face → italic-but-not-bold).
                3 => self.bold_italic_font.as_ref().or(self.bold_font.as_ref()),
                _ => None,
            }
            .filter(|f| f.glyph_for_char(ch).is_some())
            .unwrap_or_else(|| {
                // Edition 2021 disjoint capture: the closure borrows the font
                // fields individually, so it never borrows `self` whole and
                // stays compatible with the `&mut self.*cursor` uses below.
                // v1.20.3 WP4: a styled miss degrades to the narrow ladder —
                // a blind one consults the script fallback pool first.
                pool_or(pool_pick, self.script_fallback_pool.as_ref(), || {
                    narrow_font_ladder(&self.primary_font, &self.symbol_font, &self.menlo_font, ch)
                })
            })
        } else if is_emoji {
            self.emoji_font.as_ref().unwrap_or(&self.primary_font)
        } else if is_wide {
            // v1.13.15 FIX-A: wide ladder — PingFang 缺的宽字符(假名/韩文/
            // ExtB-H)不再盲走 cjk 的全零位图,由 wide_fallback(SDG)兜底;
            // cjk-first 保序,既有 PingFang 墨迹零漂移。
            // v1.20.3 WP4: blind wide miss → script fallback pool tail.
            pool_or(pool_pick, self.script_fallback_pool.as_ref(), || {
                wide_font_ladder(
                    &self.cjk_font,
                    &self.wide_fallback_font,
                    &self.primary_font,
                    &self.symbol_font,
                    &self.menlo_font,
                    ch,
                )
            })
        } else {
            // Narrow text: the shared ladder — monospace primary, then the
            // lightweight symbol fallback, then Menlo (third hop, see
            // `narrow_font_ladder`). CJK and emoji fonts are loaded by script
            // class above instead of probing both large TTCs for every
            // missing glyph.
            // v1.20.3 WP4: blind narrow miss → script fallback pool tail.
            pool_or(pool_pick, self.script_fallback_pool.as_ref(), || {
                narrow_font_ladder(&self.primary_font, &self.symbol_font, &self.menlo_font, ch)
            })
        };

        // Step 1: Allocate atlas slot (layout only, no pixel work). Color
        // emoji get a slot in the RGBA color atlas (independent allocator);
        // everything else uses the R8 mask atlas.
        // v1.20.16 (B3): chained allocation — page 0 first, page 1 (lazy
        // texture) on exhaustion; `None` only when BOTH pages are full.
        let info = Self::allocate_slot_chain(
            is_wide,
            is_emoji,
            self.cell_width,
            self.cell_height,
            self.atlas_w,
            self.atlas_h,
            // Disjoint-field cursor pairs keep the live `&Font` ladder
            // borrow (taken above) borrow-check-clean (E0502).
            if is_emoji {
                (
                    &mut self.color_next_x,
                    &mut self.color_next_y,
                    &mut self.color_row_height,
                )
            } else {
                (&mut self.next_x, &mut self.next_y, &mut self.row_height)
            },
            if is_emoji {
                (
                    &mut self.color_next_x1,
                    &mut self.color_next_y1,
                    &mut self.color_row_height1,
                )
            } else {
                (&mut self.next_x1, &mut self.next_y1, &mut self.row_height1)
            },
            if is_emoji {
                &mut self.color_texture_p1
            } else {
                &mut self.texture_p1
            },
            &self.device,
        )?;

        // Step 2: Rasterize the glyph once. Color emoji go through the
        // CoreText RGBA path (their own RGB is stored in the color atlas);
        // everything else through the font-kit A8 mask path.
        let glyph_w = if is_wide {
            self.cell_width * 2
        } else {
            self.cell_width
        };
        let pixels = if is_emoji {
            // Fall back to a fully transparent slot if CoreText can't draw
            // the emoji — a blank is safer than a garbage atlas sample.
            crate::glyph::font::rasterize_emoji_rgba(
                font,
                ch,
                self.scaled_size,
                glyph_w,
                self.cell_height,
                self.primary_descent_px,
            )
            .unwrap_or_else(|| vec![0u8; (glyph_w * self.cell_height * 4) as usize])
        } else {
            // v1.10.12-fix: synthesize italic by skewing the base face when
            // the family has no true italic variant (e.g. Fira Code).
            let synthesize_italic = match style.key() {
                2 => self.synthesize_italic,
                3 => self.synthesize_bold_italic,
                _ => false,
            };
            Self::rasterize_glyph(
                font,
                ch,
                self.scaled_size,
                glyph_w,
                self.cell_height,
                is_wide,
                self.primary_descent_px,
                synthesize_italic,
            )
        };

        // Step 3: Upload to Metal texture — color emoji into the RGBA atlas
        // (4 B/px), everything else into the R8 mask atlas (1 B/px).
        // v1.20.16 (B3): the slot's page selects the texture (page-1 slots
        // upload into the lazily created page-1 pair).
        if is_emoji {
            Self::upload_region(
                self.color_texture_for_page(info.page),
                &pixels,
                info.size.0,
                info.uv_origin,
                self.atlas_w,
                self.atlas_h,
                4,
            );
        } else {
            Self::upload_region(
                self.mask_texture_for_page(info.page),
                &pixels,
                info.size.0,
                info.uv_origin,
                self.atlas_w,
                self.atlas_h,
                1,
            );
        }

        // v1.0 P1.5-B3: ASCII chars are mirrored into the direct-index array
        // (alongside `cache`) so future `get()` calls hit the O(1) fast path
        // instead of hashing into `cache`. Non-ASCII chars go into `cache`
        // only — the array covers just 0..=127.
        let is_ascii = (ch as u32) < 128;
        if is_ascii {
            self.ascii[key as usize][ch as usize] = Some(info);
        }
        self.cache.insert((ch, key), info);

        // Return from the same source the corresponding `get()` will use, so
        // the caller's reference stays valid regardless of which path served
        // it: ASCII from `ascii[]`, otherwise from `cache`.
        if is_ascii {
            self.ascii[key as usize][ch as usize].as_ref()
        } else {
            self.cache.get(&(ch, key))
        }
    }

    /// v1.6.0 step 4: Look up a cached cluster glyph by its full string.
    ///
    /// Returns `None` for clusters that haven't been rasterized yet. Call
    /// [`get_or_rasterize_cluster`](Self::get_or_rasterize_cluster) to
    /// rasterize on demand. The caller is responsible for only consulting
    /// this path when `CellFlags::EXTRA` is set on the source cell — single
    /// scalar cells must continue to use [`get`](Self::get) / the ASCII
    /// direct-index array.
    ///
    /// v1.6.0 step 5: the grid paint path now calls this from the UV
    /// resolver closure in `build_grid_instances` / `build_grid_instances_for_background_pane`.
    ///
    /// v1.13.13 FIX-B: tracks hits/misses for perf diagnostics ONLY — the
    /// LRU bookkeeping this function used to defer is gone (no eviction, no
    /// re-ordering). Interior mutability via `Cell` keeps the `&self`
    /// signature (the paint path holds an immutable borrow during
    /// `push_row`).
    pub fn get_cluster(&self, cluster: &str) -> Option<&GlyphInfo> {
        // P3-2 (rust-reviewer): single hash lookup — `contains_key` + `get`
        // double-hashes. The borrow-scope reason behind `get_or_rasterize_
        // cluster`'s same shape does not apply here: this is a pure `&self`
        // reader with no insert to block.
        if let Some(info) = self.cluster_cache.get(cluster) {
            self.cluster_hits.set(self.cluster_hits.get() + 1);
            Some(info)
        } else {
            self.cluster_misses.set(self.cluster_misses.get() + 1);
            None
        }
    }

    /// v1.6.0 step 4: Look up a cached cluster glyph, or rasterize on demand.
    ///
    /// `cluster` is the full grapheme cluster string (e.g. `"e\u{0301}"`,
    /// `"👩\u{200d}🔬"`). `base_char` is the lead scalar (the cell's
    /// `character` field) — used to pick the right font (emoji vs CJK vs
    /// primary) when the cluster contains characters from multiple scripts.
    /// `is_wide` indicates whether the cluster occupies a double-width slot.
    ///
    /// Returns `None` if the atlas is full or the cluster cannot be shaped
    /// by CoreText. Callers should fall back to the lead scalar's atlas
    /// entry (via [`get`](Self::get)) in that case — the cell will render
    /// with the lead scalar only, which is the v1.5 behavior.
    ///
    /// [plan]: ../../docs/V16_IMPLEMENTATION_PLAN.md
    pub fn get_or_rasterize_cluster(
        &mut self,
        cluster: &str,
        base_char: char,
        is_wide: bool,
    ) -> Option<&GlyphInfo> {
        // Fast path: already rasterized. Use contains_key + get to keep the
        // immutable borrow scoped to this block — a direct `if let Some(info)
        // = self.cluster_cache.get(cluster)` would extend the borrow to the
        // end of the function and block the insert below.
        // v1.13.13 FIX-B: no LRU touch on hits — every unique cluster is
        // rasterized exactly once and never evicted.
        if self.cluster_cache.contains_key(cluster) {
            return self.cluster_cache.get(cluster);
        }

        // Pick the font for the cluster's base scalar. Emoji clusters (ZWJ
        // sequences, flag pairs, skin tone modifiers) need Apple Color Emoji;
        // wide CJK clusters use the CJK fallback; everything else uses the
        // primary font with the same fallback ladder as `get_or_rasterize`.
        let is_emoji = is_emoji_char(base_char)
            || cluster.contains('\u{fe0f}')
            || cluster.contains('\u{200d}');
        self.ensure_script_font(base_char, is_emoji, is_wide);

        // v1.20.3 WP4: same blind-miss gate as `get_or_rasterize` — only a
        // char every ladder rung lacks consults the tail-inserted script
        // fallback pool; all other clusters keep their pre-WP4 source font.
        // Emoji never enters the pool.
        let pool_pick = if is_emoji {
            None
        } else {
            let blind = if is_wide {
                wide_ladder_blind(
                    &self.cjk_font,
                    &self.wide_fallback_font,
                    &self.primary_font,
                    &self.symbol_font,
                    &self.menlo_font,
                    base_char,
                )
            } else {
                narrow_ladder_blind(
                    &self.primary_font,
                    &self.symbol_font,
                    &self.menlo_font,
                    base_char,
                )
            };
            if blind {
                self.probe_script_fallback_pool(base_char)
            } else {
                None
            }
        };
        let font = if is_emoji {
            self.emoji_font.as_ref().unwrap_or(&self.primary_font)
        } else if is_wide {
            // v1.13.15 FIX-A: same wide ladder as `get_or_rasterize` —
            // cjk-first 保序,SDG 兜底 PingFang 缺的宽字符。
            // v1.20.3 WP4: blind wide miss → script fallback pool tail.
            pool_or(pool_pick, self.script_fallback_pool.as_ref(), || {
                wide_font_ladder(
                    &self.cjk_font,
                    &self.wide_fallback_font,
                    &self.primary_font,
                    &self.symbol_font,
                    &self.menlo_font,
                    base_char,
                )
            })
        } else {
            // Narrow base scalar: same ladder as `get_or_rasterize`.
            // v1.20.3 WP4: blind narrow miss → script fallback pool tail.
            pool_or(pool_pick, self.script_fallback_pool.as_ref(), || {
                narrow_font_ladder(
                    &self.primary_font,
                    &self.symbol_font,
                    &self.menlo_font,
                    base_char,
                )
            })
        };

        // v1.10.4: only emoji clusters whose base scalar the emoji font
        // actually contains go to the RGBA color atlas (see
        // `cluster_wants_color_atlas`). Everything else stays on the R8
        // mask atlas so fg tinting still applies.
        let color_emoji = cluster_wants_color_atlas(
            is_emoji,
            self.emoji_font
                .as_ref()
                .is_some_and(|f| f.glyph_for_char(base_char).is_some()),
        );

        // Allocate atlas slot (layout only). Emoji clusters go into the RGBA
        // color atlas; other clusters (CJK+combining marks) use the R8 atlas.
        // v1.20.16 (B3): chained allocation — page 0 first, page 1 on
        // exhaustion (see `allocate_slot_chain`).
        let info = Self::allocate_slot_chain(
            is_wide,
            color_emoji,
            self.cell_width,
            self.cell_height,
            self.atlas_w,
            self.atlas_h,
            if color_emoji {
                (
                    &mut self.color_next_x,
                    &mut self.color_next_y,
                    &mut self.color_row_height,
                )
            } else {
                (&mut self.next_x, &mut self.next_y, &mut self.row_height)
            },
            if color_emoji {
                (
                    &mut self.color_next_x1,
                    &mut self.color_next_y1,
                    &mut self.color_row_height1,
                )
            } else {
                (&mut self.next_x1, &mut self.next_y1, &mut self.row_height1)
            },
            if color_emoji {
                &mut self.color_texture_p1
            } else {
                &mut self.texture_p1
            },
            &self.device,
        )?;

        let glyph_w = if is_wide {
            self.cell_width * 2
        } else {
            self.cell_width
        };

        // Shape + rasterize the full cluster via CoreText CTLine. Color emoji
        // clusters keep their RGBA pixels for the color atlas; text clusters
        // (combining marks) reduce to an alpha mask for the R8 atlas.
        let pixels = cluster::rasterize_cluster_alpha(
            font,
            cluster,
            self.scaled_size,
            glyph_w,
            self.cell_height,
            self.primary_descent_px,
            color_emoji,
        );

        let pixels = match pixels {
            Some(p) => p,
            None => {
                // Cluster couldn't be shaped — fall back to rasterizing the
                // lead scalar alone so the cell renders something visible
                // (v1.5 behavior) instead of a blank slot. The fallback must
                // produce the same pixel format the upload below expects.
                if color_emoji {
                    rasterize_emoji_rgba(
                        font,
                        base_char,
                        self.scaled_size,
                        glyph_w,
                        self.cell_height,
                        self.primary_descent_px,
                    )
                    .unwrap_or_else(|| vec![0u8; (glyph_w * self.cell_height * 4) as usize])
                } else {
                    Self::rasterize_glyph(
                        font,
                        base_char,
                        self.scaled_size,
                        glyph_w,
                        self.cell_height,
                        is_wide,
                        self.primary_descent_px,
                        false,
                    )
                }
            }
        };

        // v1.20.16 (B3): the slot's page selects the upload texture.
        if color_emoji {
            Self::upload_region(
                self.color_texture_for_page(info.page),
                &pixels,
                info.size.0,
                info.uv_origin,
                self.atlas_w,
                self.atlas_h,
                4,
            );
        } else {
            Self::upload_region(
                self.mask_texture_for_page(info.page),
                &pixels,
                info.size.0,
                info.uv_origin,
                self.atlas_w,
                self.atlas_h,
                1,
            );
        }

        let key = Arc::from(cluster);
        // v1.13.13 FIX-B: insert without LRU bookkeeping — consistent with
        // the scalar cache, each unique cluster enters the map exactly once.
        self.cluster_cache.insert(key, info);

        // Return from cluster_cache so the caller's reference matches what
        // future get_cluster() calls will return.
        // SAFETY: we just inserted `info` under `key`; the lookup below
        // borrows cluster_cache immutably and returns a reference into it.
        // The mutable borrow of self ended with the insert above; the
        // immutable borrow for the lookup is the only outstanding borrow.
        self.cluster_cache.get(cluster)
    }
}
