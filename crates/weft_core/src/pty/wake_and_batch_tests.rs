//! T8 (PLAN_v11217 §3.4) tests — `read_batch` stop conditions and the
//! flood-phase byte-integrity regression. Split from `pty/tests.rs` to
//! keep both files under the 800-line commit-gate cap; declared as a
//! child module of `tests` so `super::*` reaches the same imports.

use super::*;

// ── T8 (PLAN_v11217 §3.4): read_batch stop conditions ─────────────
// Closure injection, same testability shape as the write_all_nonblocking
// anchors above: a pure aggregation function driven by a fake reader.

/// Production scratch shape (the 256KB read buffer) shared by the tests.
fn read_scratch() -> Vec<u8> {
    vec![0u8; EVENT_CAP]
}

/// Soft-target stop: four 16KB reads cross `READ_BATCH_TARGET`; the batch
/// flushes on the read that reaches the target, having consumed exactly
/// four reads.
#[test]
fn read_batch_stops_at_soft_target() {
    let mut scratch = read_scratch();
    let mut calls = 0;
    let (batch, stop) = read_batch(
        &mut |dst: &mut [u8]| {
            calls += 1;
            let n = dst.len().min(16 * 1024);
            dst[..n].fill(b'a');
            Ok(n)
        },
        &mut scratch,
    );
    assert_eq!(calls, 4, "64KB soft target must stop after four 16KB reads");
    assert_eq!(batch.len(), READ_BATCH_TARGET);
    assert_eq!(batch, vec![b'a'; READ_BATCH_TARGET]);
    assert!(matches!(stop, BatchStop::SoftTarget), "got {stop:?}");
}

/// WouldBlock stop: data dries up mid-batch and the accumulated bytes flush
/// immediately — no timer, no hold (the interactive-echo path must have the
/// same latency as the unbatched loop). Also pins the empty-first-read
/// case: a WouldBlock with nothing read yields an empty batch, which the
/// read loop treats as a spurious wakeup.
#[test]
fn read_batch_stops_on_wouldblock_and_flushes() {
    let mut scratch = read_scratch();
    let mut calls = 0;
    let (batch, stop) = read_batch(
        &mut |dst: &mut [u8]| {
            calls += 1;
            if calls == 1 {
                dst[..12].fill(b'b');
                Ok(12)
            } else {
                Err(io::Error::from(io::ErrorKind::WouldBlock))
            }
        },
        &mut scratch,
    );
    assert_eq!(calls, 2, "one data read, one drained read");
    assert_eq!(batch, vec![b'b'; 12], "partial batch must flush, not wait");
    assert!(matches!(stop, BatchStop::WouldBlock), "got {stop:?}");

    let mut scratch = read_scratch();
    let (batch, stop) = read_batch(
        &mut |_dst: &mut [u8]| Err(io::Error::from(io::ErrorKind::WouldBlock)),
        &mut scratch,
    );
    assert!(batch.is_empty(), "drained first read must yield no batch");
    assert!(matches!(stop, BatchStop::WouldBlock), "got {stop:?}");
}

/// Hard-cap stop (fourth-round review P1): the first read lands 1KB short of
/// the soft target, then the closure fills EVERY requested byte — the
/// continuation request must be capped to `EVENT_CAP − batch.len()`
/// (255KB, not the full 256KB scratch), landing the batch exactly on the
/// cap. A "request full scratch, check after" implementation would produce
/// a 256KB+1KB batch and go red here.
#[test]
fn read_batch_never_exceeds_event_cap() {
    let mut scratch = read_scratch();
    let mut calls = 0;
    let mut requests: Vec<usize> = Vec::new();
    let (batch, stop) = read_batch(
        &mut |dst: &mut [u8]| {
            calls += 1;
            requests.push(dst.len());
            // First read: 1KB short of the 64KB soft target so the loop must
            // continue; afterwards fill the whole request.
            let n = if calls == 1 {
                READ_BATCH_TARGET - 1024
            } else {
                dst.len()
            };
            dst[..n].fill(b'c');
            Ok(n)
        },
        &mut scratch,
    );
    assert_eq!(calls, 2, "the capped continuation read must end the batch");
    assert_eq!(requests[0], EVENT_CAP, "first read uses the full scratch");
    assert_eq!(
        requests[1],
        EVENT_CAP - (READ_BATCH_TARGET - 1024),
        "continuation request must be capped to the batch's remaining room"
    );
    assert_eq!(batch.len(), EVENT_CAP, "batch lands exactly on the cap");
    assert!(batch.len() <= EVENT_CAP, "hard cap holds");
    assert!(matches!(stop, BatchStop::SoftTarget), "got {stop:?}");
}

/// EOF mid-batch: `Ok(0)` stops the loop and the bytes already read are
/// returned WITH the Eof stop, so the caller can flush them before the
/// exit tail (T8: no byte loss on child exit).
#[test]
fn read_batch_returns_batch_with_mid_batch_eof() {
    let mut scratch = read_scratch();
    let mut calls = 0;
    let (batch, stop) = read_batch(
        &mut |dst: &mut [u8]| {
            calls += 1;
            match calls {
                1 | 2 => {
                    dst[..10 * 1024].fill(b'd');
                    Ok(10 * 1024)
                }
                _ => Ok(0),
            }
        },
        &mut scratch,
    );
    assert_eq!(calls, 3, "two data reads, then EOF");
    assert_eq!(
        batch,
        vec![b'd'; 20 * 1024],
        "bytes read before EOF survive"
    );
    assert!(matches!(stop, BatchStop::Eof), "got {stop:?}");
}

/// A terminal read error mid-batch surfaces the same way as EOF: the batch
/// read so far is returned alongside the error (read_loop flushes it before
/// taking the exit tail).
#[test]
fn read_batch_returns_batch_with_terminal_error() {
    let mut scratch = read_scratch();
    let mut calls = 0;
    let (batch, stop) = read_batch(
        &mut |dst: &mut [u8]| {
            calls += 1;
            if calls == 1 {
                dst[..8].fill(b'e');
                Ok(8)
            } else {
                Err(io::Error::other("boom"))
            }
        },
        &mut scratch,
    );
    assert_eq!(calls, 2);
    assert_eq!(batch, vec![b'e'; 8]);
    match stop {
        BatchStop::Error(e) => assert_eq!(e.to_string(), "boom"),
        other => panic!("expected Error stop, got {other:?}"),
    }
}

// ── T5' (PLAN_v11217 §3.7): hold-decision truth tables ────────────
// Literal millisecond values on purpose: the tables pin the BEHAVIOR, so
// drifting a constant silently re-lights these tests.

/// `stream_active` truth table. `None` (no data has EVER arrived) is never
/// active — review P3a: a naive `0` default would misjudge the session's
/// first 50 ms as active and hold the very first prompt for 4 ms. Active
/// arm: `now − last < 50`; at/past the boundary the stream counts as idle.
#[test]
fn stream_active_truth_table() {
    // None arm: never active, regardless of `now`.
    assert!(!stream_active(None, 0));
    assert!(!stream_active(None, 50));
    assert!(!stream_active(None, 10_000));
    // Inside the 50 ms window: active (zero elapsed included).
    assert!(stream_active(Some(1_000), 1_000));
    assert!(stream_active(Some(1_000), 1_049));
    // At/past the 50 ms boundary: idle — the next small batch must flush
    // immediately ("an idle stream's first batch is never held").
    assert!(!stream_active(Some(1_000), 1_050));
    assert!(!stream_active(Some(1_000), 2_000));
}

/// `hold_expired` truth table: the hold spends exactly at `now − first >= 4`.
#[test]
fn hold_expired_truth_table() {
    // Fresh first byte / inside the window: keep holding.
    assert!(!hold_expired(1_000, 1_000));
    assert!(!hold_expired(1_000, 1_003));
    // At/past 4 ms: the held batch must flush regardless of activity.
    assert!(hold_expired(1_000, 1_004));
    assert!(hold_expired(1_000, 1_100));
}

/// v1.20.26 hold-decision truth table. Literal milliseconds: pins the
/// behavior, so drifting a constant or an arm re-lights it.
#[test]
fn carry_over_holds_truth_table() {
    // Idle stream, plain tail: the echo contract — never held.
    assert!(!carry_over_holds(true, false, false, 1_000, 1_000));
    // Idle stream, erase awaiting its redraw: held (the v1.20.26 arm).
    assert!(carry_over_holds(true, false, true, 1_000, 1_000));
    // Active stream: held with or without an erase tail (T5').
    assert!(carry_over_holds(true, true, false, 1_000, 1_000));
    assert!(carry_over_holds(true, true, true, 1_000, 1_003));
    // Any other stop closes the batch.
    assert!(!carry_over_holds(false, false, true, 1_000, 1_000));
    assert!(!carry_over_holds(false, true, true, 1_000, 1_000));
    // Expired hold flushes regardless.
    assert!(!carry_over_holds(true, false, true, 1_000, 1_004));
    assert!(!carry_over_holds(true, true, true, 1_000, 1_100));
}

// ── T8 (PLAN_v11217 §3.4): flood byte-integrity regression ────────
// Planned in PLAN_v1112 §7.2, first implemented here (fourth-round review
// P1: no pre-existing fixture to reuse). NOT in CI (#[ignore], spawns real
// processes). Run manually:
//   cargo test -p weft_core --lib pty::tests::flood -- --ignored --nocapture

/// A child writes a known 8 MiB stream through a REAL PTY (raw mode, so no
/// ONLCR mangling); the receiving side must reassemble it exactly: hash +
/// total-byte-count double assertion, plus the T8 structural observations —
/// no event may exceed `EVENT_CAP` and the channel depth must stay within
/// `PTY_CHANNEL_CAP` (`queued_event_count`, the pty.rs len accessor).
/// Aggregation granularity depends on kernel scheduling: deliberately NOT
/// asserted (flake discipline).
#[tokio::test]
#[ignore = "functional but slow: 8MiB flood through a real /bin/sh PTY (60s budget) — run with --ignored"]
async fn flood_read_batches_preserve_byte_stream() {
    const TOTAL_BYTES: usize = 8 * 1024 * 1024;
    // `yes <arg>` emits "<arg>\n" forever; head -c truncates to the exact
    // known length. Raw mode keeps the PTY from rewriting \n into \r\n;
    // yes's stderr is silenced because its dying SIGPIPE diagnostic
    // ("yes: stdout: Broken pipe\n", 25 bytes) otherwise rides the same
    // PTY into the stream.
    const PATTERN: &[u8] = b"abcdefgh\n";
    let script = format!(
        "stty raw -echo; /usr/bin/yes abcdefgh 2>/dev/null | /usr/bin/head -c {TOTAL_BYTES}"
    );
    let mut pty = Pty::spawn_with_args(
        "/bin/sh",
        &["-c", script.as_str()],
        (24, 80),
        &[],
        None,
        new_flag(),
    )
    .expect("failed to spawn flood fixture");
    let mut rx = pty.take_event_rx().expect("fresh Pty holds the receiver");

    // FNV-1a 64-bit — dependency-free, deterministic.
    let fnv_init: u64 = 0xcbf2_9ce4_8422_2325;
    let fnv_prime: u64 = 0x0000_0100_0000_01b3;
    let mut received_hash = fnv_init;
    let mut total = 0usize;
    let mut max_event = 0usize;
    let mut max_queue_depth = 0usize;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        assert!(
            tokio::time::Instant::now() < deadline,
            "flood fixture did not finish in time"
        );
        let event = tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .expect("recv stalled for 10s");
        match event {
            Some(PtyEvent::Output(data)) => {
                max_event = max_event.max(data.len());
                // v1.13.6 T10 P2: the receiver moved to the test — `len()` is the
                // same queue-depth snapshot `queued_event_count` used to report.
                max_queue_depth = max_queue_depth.max(rx.len());
                for &byte in &data {
                    received_hash ^= byte as u64;
                    received_hash = received_hash.wrapping_mul(fnv_prime);
                }
                total += data.len();
            }
            Some(PtyEvent::Flush) => continue,
            Some(PtyEvent::Exit(result)) => {
                assert_eq!(result, Ok(0), "flood child must exit cleanly");
                break;
            }
            None => panic!("PTY channel closed before Exit"),
        }
    }

    // Hash the known stream with the same function (no 8MB buffer needed).
    let mut expected_hash = fnv_init;
    let mut remaining = TOTAL_BYTES;
    while remaining > 0 {
        let take = remaining.min(PATTERN.len());
        for &byte in &PATTERN[..take] {
            expected_hash ^= byte as u64;
            expected_hash = expected_hash.wrapping_mul(fnv_prime);
        }
        remaining -= take;
    }

    assert_eq!(total, TOTAL_BYTES, "every byte must arrive exactly once");
    assert_eq!(
        received_hash, expected_hash,
        "received stream must match the known stream byte for byte"
    );
    assert!(
        max_event <= EVENT_CAP,
        "no event may exceed the hard batch cap: {max_event} > {EVENT_CAP}"
    );
    assert!(
        max_queue_depth <= PTY_CHANNEL_CAP,
        "channel peak depth must stay within the bounded cap"
    );
}

// ── T5' (PLAN_v11217 §3.7): slow-stream hold regression ──────────

/// A child writes one short line every 10 ms × 100 lines through a REAL PTY
/// (raw mode, no ONLCR mangling) — the exact seq shape that made T5'
/// necessary: short writes trickling past `WouldBlock`, the stream staying
/// active (10 ms gaps < the 50 ms window). NOT `#[ignore]` (review P3c):
/// deterministic assertions, ~1 s cost, and the only automated guard against
/// held-byte stranding/loss. The hold must reassemble every byte IN ORDER
/// and the terminal flush must deliver any tail still held at child exit.
///
/// Disclosed discrimination limit (review P2b): this proves delivery
/// completeness + terminal flush, NOT timer liveness — with a dead timer the
/// bytes would still arrive via the soft-target / terminal flushes. Timer
/// wiring is self-certified in the implementation report (select-arm
/// walkthrough) and covered by the GUI acceptance run.
#[tokio::test]
async fn slow_stream_hold_preserves_all_bytes_in_order() {
    const LINES: usize = 100;
    let script = format!(
        "stty raw -echo; i=0; while [ $i -lt {LINES} ]; do echo \"line $i\"; \
         i=$((i+1)); sleep 0.01; done"
    );
    let mut pty = Pty::spawn_with_args(
        "/bin/sh",
        &["-c", script.as_str()],
        (24, 80),
        &[],
        None,
        new_flag(),
    )
    .expect("failed to spawn slow-stream fixture");

    let mut rx = pty.take_event_rx().expect("fresh Pty holds the receiver");
    let mut received: Vec<u8> = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        assert!(
            tokio::time::Instant::now() < deadline,
            "slow-stream fixture did not finish in time"
        );
        let event = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("recv stalled for 5s");
        match event {
            Some(PtyEvent::Output(data)) => received.extend_from_slice(&data),
            Some(PtyEvent::Flush) => continue,
            Some(PtyEvent::Exit(result)) => {
                assert_eq!(result, Ok(0), "slow-stream child must exit cleanly");
                break;
            }
            None => panic!("PTY channel closed before Exit"),
        }
    }

    let expected: Vec<u8> = (0..LINES)
        .flat_map(|i| format!("line {i}\n").into_bytes())
        .collect();
    assert_eq!(
        received, expected,
        "every byte must arrive exactly once, in order"
    );
}

/// v1.20.26: the openclaw-updater tick shape on an IDLE stream — erase, a
/// ~0.15 ms pause (long enough that the reader observes the erase alone; far
/// inside the 4 ms hold), then the redraw; ticks 120 ms apart (past the
/// 50 ms activity window). Every tick's erase and redraw must arrive in
/// ONE `Output` batch, so the erased-not-redrawn state never reaches the
/// parser. Before v1.20.26 the idle-first-batch rule flushed each erase
/// alone (93–95% of real ticks).
///
/// The pause is a pure-builtin busy loop, NOT `sleep 0.002`: forking
/// `/bin/sleep` costs 3–5 ms on macOS, so a sleep-based pause made the
/// reader observe the redraw 5–8 ms after the erase — past the 4 ms hold —
/// and the pair split EVERY tick (measured 2026-12-22). ~45 loop
/// iterations ≈ 0.15 ms of in-process pause (measured ~3.3 µs/iteration) —
/// the same order as the real spinner's 0.156 ms write gap (E1), leaving
/// the reader's wake latency most of the 4 ms budget.
///
/// Disclosed discrimination limit: the pre-fix red relies on the reader
/// waking inside the pause and observing the erase alone; a reader
/// stalled past the pause would read erase + redraw together and pass
/// without the fix (all five ticks merging is needed for a false green).
/// Post-fix both interleavings are deterministically green.
#[tokio::test]
async fn idle_stream_erase_then_redraw_flushes_as_one_batch() {
    let script = "stty raw -echo; i=0; while [ $i -lt 5 ]; do printf '\\033[1G\\033[J'; \
                  n=0; while [ $n -lt 45 ]; do n=$((n+1)); done; printf \"frame $i\"; \
                  sleep 0.12; i=$((i+1)); done";
    let mut pty = Pty::spawn_with_args("/bin/sh", &["-c", script], (24, 80), &[], None, new_flag())
        .expect("failed to spawn erase-redraw fixture");
    let mut rx = pty.take_event_rx().expect("fresh Pty holds the receiver");

    let mut batches: Vec<Vec<u8>> = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        assert!(
            tokio::time::Instant::now() < deadline,
            "erase-redraw fixture did not finish in time"
        );
        let event = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("recv stalled for 5s");
        match event {
            Some(PtyEvent::Output(data)) => batches.push(data),
            Some(PtyEvent::Flush) => continue,
            Some(PtyEvent::Exit(result)) => {
                assert_eq!(result, Ok(0), "erase-redraw child must exit cleanly");
                break;
            }
            None => panic!("PTY channel closed before Exit"),
        }
    }

    // Assertion 1: the reassembled stream is exactly the five atomic ticks.
    let expected: Vec<u8> = (0..5)
        .flat_map(|i| {
            let mut tick = b"\x1b[1G\x1b[J".to_vec();
            tick.extend_from_slice(format!("frame {i}").as_bytes());
            tick
        })
        .collect();
    let mut joined: Vec<u8> = Vec::new();
    for batch in &batches {
        joined.extend_from_slice(batch);
    }
    assert_eq!(
        joined, expected,
        "every byte must arrive exactly once, in order"
    );

    // Assertion 2: each tick's erase shows up (five erase-bearing batches —
    // nothing merged across ticks and nothing lost).
    let erase_batches: Vec<&Vec<u8>> = batches
        .iter()
        .filter(|b| b.windows(3).any(|w| w == b"\x1b[J"))
        .collect();
    assert_eq!(
        erase_batches.len(),
        5,
        "each tick's erase must appear in exactly one batch, got {batches:?}"
    );

    // Assertion 3: the i-th erase-bearing batch is the WHOLE tick i — the
    // erase and its redraw parsed atomically (pre-fix it would be the bare
    // `\x1b[1G\x1b[J`, the blank frame the painter blinked on).
    for (i, &batch) in erase_batches.iter().enumerate() {
        let mut tick = b"\x1b[1G\x1b[J".to_vec();
        tick.extend_from_slice(format!("frame {i}").as_bytes());
        assert_eq!(
            batch, &tick,
            "tick {i}: the erase and its redraw must land in ONE batch"
        );
    }
}

/// v1.20.26 safety net: an erase with NO redraw behind it must not strand
/// in the hold — the 4 ms timer flushes it long before the child's next
/// write. (A dead timer would only release it when `late` arrives 300 ms
/// later: the two batches would land back-to-back.)
///
/// Disclosed discrimination limit: the measured gap is ~296 ms against a
/// 150 ms threshold — a false red needs the test thread starved ≥146 ms
/// between its two receives.
#[tokio::test]
async fn idle_stream_lone_erase_flushes_within_the_hold() {
    let script = "stty raw -echo; printf '\\033[2J\\033[H'; sleep 0.3; printf 'late\\n'";
    let mut pty = Pty::spawn_with_args("/bin/sh", &["-c", script], (24, 80), &[], None, new_flag())
        .expect("failed to spawn lone-erase fixture");
    let mut rx = pty.take_event_rx().expect("fresh Pty holds the receiver");

    let mut erase_at: Option<std::time::Instant> = None;
    let mut late_at: Option<std::time::Instant> = None;
    let mut same_batch = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        assert!(
            tokio::time::Instant::now() < deadline,
            "lone-erase fixture did not finish in time"
        );
        let event = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("recv stalled for 5s");
        match event {
            Some(PtyEvent::Output(data)) => {
                let has_erase = data.windows(4).any(|w| w == b"\x1b[2J");
                let has_late = data.windows(5).any(|w| w == b"late\n");
                if has_erase && erase_at.is_none() {
                    erase_at = Some(std::time::Instant::now());
                }
                if has_late && late_at.is_none() {
                    late_at = Some(std::time::Instant::now());
                }
                // One batch carrying both means the hold released the erase
                // only when `late` arrived (the dead-timer shape).
                if has_erase && has_late {
                    same_batch = true;
                }
            }
            Some(PtyEvent::Flush) => continue,
            Some(PtyEvent::Exit(result)) => {
                assert_eq!(result, Ok(0), "lone-erase child must exit cleanly");
                break;
            }
            None => panic!("PTY channel closed before Exit"),
        }
    }

    let erase_at = erase_at.expect("the erase batch must arrive");
    let late_at = late_at.expect("the late batch must arrive");
    assert!(
        !same_batch,
        "the lone erase must not ride the same batch as `late`"
    );
    let gap = late_at - erase_at;
    assert!(
        gap >= Duration::from_millis(150),
        "the held erase must flush on the hold timer (~4 ms), not with `late` \
         300 ms later: gap was {gap:?}"
    );
}

// ── T8: wake-throttle decision table (moved from tests.rs) ───────

// ── T8 (PLAN_v11217 §3.4): wake-throttle decision table ──────────
// (Rewritten from v1.11.2 X2's `..._throttles_floods_to_sixty_hz`, which
// pinned the old 16 ms interval; T8 tightened the backlog interval to 2 ms.)

#[test]
fn pty_wake_due_throttles_backlog_wakes_to_two_ms() {
    // Exit always wakes — the throttle never applies.
    assert!(pty_wake_due(true, false, 1_000, 1_000));
    // A caught-up consumer (empty queue) always wakes immediately.
    assert!(pty_wake_due(false, true, 1_000, 1_000));
    // Backlog + inside the 2 ms window: no wake.
    assert!(!pty_wake_due(false, false, 1_000, 1_001));
    // Backlog + at/after the 2 ms boundary: wake.
    assert!(pty_wake_due(false, false, 1_000, 1_002));
    assert!(pty_wake_due(false, false, 1_000, 2_000));
}

#[test]
fn pty_wake_due_wakes_a_caught_up_consumer_immediately() {
    // An empty queue means the consumer is idle — fresh output must be
    // pumped without waiting out the backlog window.
    assert!(pty_wake_due(false, true, 1_000, 1_001));
}

#[test]
fn pty_wake_due_exit_bypasses_the_throttle() {
    assert!(pty_wake_due(true, false, 1_000, 1_001));
}

// ── T16a (PLAN_v11217 §3.11): WEFT_READ_* tuning resolver ─────────
// The pure resolver is driven with an injected env map (no process env
// mutation — race-free and hermetic). Defaults == the three audited
// constants; fallback is field-by-field.

use super::read_loop::{
    carry_over_holds, read_tuning, resolve_tuning, ReadLoopTuning, HOLD_MAX_MS, READ_BATCH_TARGET,
    STREAM_ACTIVE_WINDOW_MS,
};

fn env_map(entries: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    // Fully owned map: the returned closure must not borrow `entries`, or
    // the `impl Fn` return type would need an explicit lifetime (E0700).
    let map: std::collections::HashMap<String, String> = entries
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    move |key| map.get(key).cloned()
}

#[test]
fn read_tuning_resolver_unset_env_yields_audited_defaults() {
    let t = resolve_tuning(env_map(&[]));
    assert_eq!(t.stream_active_window_ms, STREAM_ACTIVE_WINDOW_MS);
    assert_eq!(t.hold_max_ms, HOLD_MAX_MS);
    assert_eq!(t.read_batch_target, READ_BATCH_TARGET);
}

#[test]
fn read_tuning_resolver_applies_valid_overrides() {
    let t = resolve_tuning(env_map(&[
        ("WEFT_READ_ACTIVE_MS", "8"),
        ("WEFT_READ_HOLD_MS", "16"),
        ("WEFT_READ_BATCH_BYTES", "15360"),
    ]));
    assert_eq!(t.stream_active_window_ms, 8);
    assert_eq!(t.hold_max_ms, 16);
    assert_eq!(t.read_batch_target, 15_360);
}

#[test]
fn read_tuning_resolver_falls_back_per_field() {
    // One malformed key must not discard the other two overrides.
    let t = resolve_tuning(env_map(&[
        ("WEFT_READ_ACTIVE_MS", "not-a-number"),
        ("WEFT_READ_HOLD_MS", "8"),
        ("WEFT_READ_BATCH_BYTES", "0x40"),
    ]));
    assert_eq!(t.stream_active_window_ms, STREAM_ACTIVE_WINDOW_MS);
    assert_eq!(t.hold_max_ms, 8);
    assert_eq!(t.read_batch_target, READ_BATCH_TARGET);
}

#[test]
fn read_tuning_resolver_clamps_batch_target_to_event_cap() {
    // The soft target participates in read_batch's batch-size decision —
    // EVENT_CAP itself is safe (the append check is `>=`, and the request
    // is capped to the batch's remaining room, so `== EVENT_CAP` flushes
    // on the SoftTarget check without ever overshooting), but nothing
    // beyond it can ever be honored.
    let t = resolve_tuning(env_map(&[("WEFT_READ_BATCH_BYTES", "999999999")]));
    assert_eq!(t.read_batch_target, EVENT_CAP);
    let t = resolve_tuning(env_map(&[("WEFT_READ_BATCH_BYTES", "0")]));
    assert_eq!(t.read_batch_target, 1, "0 would degenerate the aggregation");
}

#[test]
fn read_tuning_ms_overrides_are_capped() {
    let t = resolve_tuning(env_map(&[
        ("WEFT_READ_ACTIVE_MS", "99999999"),
        ("WEFT_READ_HOLD_MS", "99999999"),
    ]));
    assert_eq!(t.stream_active_window_ms, 1_000);
    assert_eq!(t.hold_max_ms, 1_000);
}

/// Test-isolation pin (review P2): under `cfg(test)` the env is never
/// read — a user shell's leftover `WEFT_READ_*` must not pollute the
/// exact batch-shape assertions above.
#[test]
fn read_tuning_is_env_immutable_under_test() {
    assert_eq!(
        read_tuning(),
        &ReadLoopTuning {
            stream_active_window_ms: STREAM_ACTIVE_WINDOW_MS,
            hold_max_ms: HOLD_MAX_MS,
            read_batch_target: READ_BATCH_TARGET,
        }
    );
}
