//! v1.20.14 (revision 3): RIS (`ESC c`) used to restart the fresh grid's
//! position domain at 0. When the old block's begin anchor was also 0 (the
//! tab's first command, or the first command after any reset), the region
//! cache's fast tiers saw "begin unchanged" and kept serving rows captured
//! from the REPLACED grid — `alpha` stayed in the snapshot while the fresh
//! grid's first scrolled-out line was dropped. The fix continues the
//! position domain (`FlatStorage::resume_at`), so every anchor sampled
//! after a reset is strictly beyond every anchor sampled before it and the
//! sync must rebuild wholesale. These three scenarios are the probe
//! outputs from the plan's §10 修订 3 as regression tests: block closed
//! before the RIS, RIS mid-command, and the background-tab shape (a long
//! burst after the RIS, before the next sync).

use super::{feed_lines, live_terminal, snapshot, texts};
use crate::paint::region_cache::RegionLiveCache;

// ── probe B: block 1 closed, then RIS, then a new command ───────────────

#[test]
fn reset_rebuilds_wholesale_when_the_old_anchor_was_the_top() {
    let mut t = live_terminal(2, 20, &["alpha", "beta", "gamma"]);
    let cache = RegionLiveCache::default();
    let pane = 21u64;

    // Block 1's snapshot: the anchor (0) predates `alpha`, which already
    // scrolled into the cached rows.
    {
        let st = snapshot(&cache, &t, pane);
        assert_eq!(texts(&st), ["alpha", "beta", "gamma"]);
    }

    // Close block 1, open block 2, and reset mid-stream.
    t.process(b"\x1b]133;D;0\x07\x1b]133;A\x07\x1b]133;B\x07");
    t.process(b"\x1bc");
    feed_lines(&mut t, &["new-one", "new-two", "new-three"]);

    {
        let st = snapshot(&cache, &t, pane);
        assert_eq!(
            texts(&st),
            ["new-one", "new-two", "new-three"],
            "only rows from the REPLACED grid's successor — `alpha` must be gone"
        );
        assert_eq!(
            cache.rebuilds(),
            2,
            "the RIS'd anchor changed → wholesale rebuild (first build + this one)"
        );
    }
}

// ── probe A: RIS in the middle of an executing command ──────────────────

#[test]
fn reset_mid_command_rebuilds_wholesale() {
    let mut t = live_terminal(2, 20, &["alpha", "beta", "gamma"]);
    let cache = RegionLiveCache::default();
    let pane = 22u64;

    {
        let st = snapshot(&cache, &t, pane);
        assert_eq!(texts(&st), ["alpha", "beta", "gamma"]);
    }

    // Block 1 is still executing (no 133;D) when the RIS lands.
    t.process(b"\x1bc");
    feed_lines(&mut t, &["after-one", "after-two", "after-three"]);

    {
        let st = snapshot(&cache, &t, pane);
        assert_eq!(
            texts(&st),
            ["after-one", "after-two", "after-three"],
            "the re-anchored in-flight region must serve only the fresh grid's rows"
        );
        assert_eq!(
            cache.rebuilds(),
            2,
            "mid-command RIS must also break out of the append fast path"
        );
    }
}

// ── background tab: a long burst between RIS and the next sync ──────────

#[test]
fn reset_then_a_long_burst_before_the_next_sync() {
    let mut t = live_terminal(2, 20, &["alpha", "beta", "gamma"]);
    let cache = RegionLiveCache::default();
    let pane = 23u64;

    {
        let st = snapshot(&cache, &t, pane);
        assert_eq!(texts(&st), ["alpha", "beta", "gamma"]);
    }

    t.process(b"\x1b]133;D;0\x07\x1b]133;A\x07\x1b]133;B\x07");
    t.process(b"\x1bc");
    // A background tab can sleep through the reset and wake to a grid whose
    // revision has long surpassed the cached one — the version fast path
    // must not mask the begin change either.
    for n in 1..=30 {
        feed_lines(&mut t, &[&format!("burst-{n}")]);
        t.process(b"\r\n");
    }
    feed_lines(&mut t, &["burst-final"]);

    {
        let st = snapshot(&cache, &t, pane);
        let got = texts(&st);
        assert!(
            !got.iter().any(|s| s.contains("alpha")),
            "rows from the replaced grid must never survive a reset, however far the burst ran"
        );
        assert_eq!(
            got.last().map(String::as_str),
            Some("burst-final"),
            "the newest fresh-grid line is the snapshot's tail"
        );
        assert_eq!(
            cache.rebuilds(),
            2,
            "the begin change must force the wholesale tier despite the version drift"
        );
    }
}
