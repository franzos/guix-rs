//! REPL-native install/remove/upgrade ops, exercised via a fake-`guix` shim.

use std::os::unix::fs::PermissionsExt;
use std::sync::Mutex;
use std::time::Duration;

use futures_util::StreamExt;
use libguix::{
    __test_support::guix_with_binary, Guix, GuixError, KnownBug, Operation, ProgressEvent,
};

/// A fork while the script is open for writing makes its exec fail with ETXTBSY.
static SPAWN_LOCK: Mutex<()> = Mutex::new(());

/// Keep the directory until the operation ends: `sh` reads the script as it runs.
fn spawn_fake(
    script: &str,
    start: impl FnOnce(&Guix) -> Result<Operation, GuixError>,
) -> (tempfile::TempDir, Operation) {
    let _g = SPAWN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("guix");
    std::fs::write(&path, format!("#!/bin/sh\ncat > /dev/null\n{script}")).expect("write");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let op = start(&guix_with_binary(path)).expect("spawn");
    (dir, op)
}

async fn drain(mut op: Operation) -> Vec<ProgressEvent> {
    let drain_fut = async {
        let mut out = Vec::new();
        while let Some(batch) = op.events_mut().next().await {
            out.extend(batch);
        }
        out
    };
    tokio::time::timeout(Duration::from_secs(15), drain_fut)
        .await
        .expect("drain timed out")
}

fn count_lines(events: &[ProgressEvent], needle: &str) -> usize {
    events
        .iter()
        .filter(|e| matches!(e, ProgressEvent::Line { text, .. } if text.contains(needle)))
        .count()
}

fn count_known_bugs(events: &[ProgressEvent]) -> usize {
    events
        .iter()
        .filter(|e| matches!(e, ProgressEvent::KnownBug(KnownBug::ChannelShadow74396)))
        .count()
}

/// Helper: drain events with a wall-clock deadline so a stuck pipe
/// doesn't hang the test runner.
#[cfg(feature = "live-tests")]
async fn drain_with_timeout(op: &mut libguix::Operation, total: Duration) -> Vec<ProgressEvent> {
    let deadline = tokio::time::Instant::now() + total;
    let mut out = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining, op.events_mut().next()).await {
            Ok(Some(batch)) => out.extend(batch),
            Ok(None) => break,
            Err(_) => break,
        }
    }
    out
}

/// fd-3 plumbing test for `install`. We swap in a fake `guix`
/// binary that prints a handful of build events to fd 3 and exits 0.
/// The fake doesn't parse the Scheme payload — it just demonstrates
/// the parent-side wiring works for an install-shaped invocation the
/// same way it does for pull.
#[tokio::test(flavor = "multi_thread")]
async fn install_fd3_pipe_carries_events() {
    let script = r#"{
  printf '(build-started "/gnu/store/abc-hello.drv" "-" "x86_64-linux" "")\n'
  printf '(download-started "/gnu/store/hello-out" "https://ci/hello" "9999")\n'
  printf '(build-succeeded "/gnu/store/abc-hello.drv")\n'
  printf '(done 0)\n'
} >&3
exit 0
"#;
    let (_dir, op) = spawn_fake(script, |g| g.package().install(&["hello"]));
    let events = drain(op).await;

    for e in &events {
        eprintln!("event: {e:?}");
    }
    let kinds: Vec<&'static str> = events
        .iter()
        .map(|e| match e {
            ProgressEvent::BuildStart { .. } => "BuildStart",
            ProgressEvent::BuildDone { .. } => "BuildDone",
            ProgressEvent::BuildFailed { .. } => "BuildFailed",
            ProgressEvent::SubstituteDownload { .. } => "SubstituteDownload",
            ProgressEvent::Line { .. } => "Line",
            ProgressEvent::ExitSummary { .. } => "ExitSummary",
            _ => "Other",
        })
        .collect();
    eprintln!("got event kinds: {kinds:?}");

    assert!(
        kinds.contains(&"BuildStart"),
        "expected BuildStart, kinds={kinds:?}"
    );
    assert!(
        kinds.contains(&"SubstituteDownload"),
        "expected SubstituteDownload, kinds={kinds:?}"
    );
    assert!(
        kinds.contains(&"BuildDone"),
        "expected BuildDone, kinds={kinds:?}"
    );
    assert!(
        matches!(
            events.last(),
            Some(ProgressEvent::ExitSummary { code: 0, .. })
        ),
        "expected clean ExitSummary, got {:?}",
        events.last()
    );
}

/// Validation: package names with control characters are rejected
/// before the REPL is even spawned.
#[test]
fn install_rejects_invalid_arg() {
    let err = guix_with_binary("/nonexistent/fake-guix".into())
        .package()
        .install(&["bad\nname"])
        .err()
        .expect("must reject newline");
    let msg = err.to_string();
    assert!(msg.contains("invalid package name"), "got: {msg}");
}

#[tokio::test(flavor = "multi_thread")]
async fn invalid_byte_does_not_cut_off_stderr() {
    let (_dir, op) = spawn_fake(r"printf 'bad \377 byte\nafter\n' >&2", |g| {
        g.package().install(&["hello"])
    });
    let events = drain(op).await;
    assert_eq!(count_lines(&events, "bad \u{fffd} byte"), 1, "{events:?}");
    assert_eq!(count_lines(&events, "after"), 1, "{events:?}");
}

const STDERR_SHADOW: &str = "echo 'no code for module (some-channel mod)' >&2\nexit 1\n";
const BUILD_LOG_SHADOW: &str = r#"printf '%s\n' '(build-log 1 "no code for module (some-channel mod)\n")' >&3
exit 1
"#;

async fn assert_pull_reports_shadow(script: &str) {
    let (_dir, op) = spawn_fake(script, |g| g.pull().user());
    let events = drain(op).await;
    assert_eq!(count_lines(&events, "no code for module"), 1, "{events:?}");
    assert_eq!(count_known_bugs(&events), 1, "{events:?}");

    let (_dir, op) = spawn_fake(script, |g| g.pull().user());
    let err = op.await_completion().await.expect_err("pull must fail");
    assert!(
        matches!(err, GuixError::KnownBug(KnownBug::ChannelShadow74396)),
        "got {err:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn pull_stderr_shadow_line_is_a_known_bug() {
    assert_pull_reports_shadow(STDERR_SHADOW).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn pull_build_log_shadow_line_is_a_known_bug() {
    assert_pull_reports_shadow(BUILD_LOG_SHADOW).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn install_shadow_line_is_not_a_known_bug() {
    for script in [STDERR_SHADOW, BUILD_LOG_SHADOW] {
        let (_dir, op) = spawn_fake(script, |g| g.package().install(&["hello"]));
        let events = drain(op).await;
        assert_eq!(count_lines(&events, "no code for module"), 1, "{events:?}");
        assert_eq!(count_known_bugs(&events), 0, "{events:?}");

        let (_dir, op) = spawn_fake(script, |g| g.package().install(&["hello"]));
        let err = op.await_completion().await.expect_err("install must fail");
        assert!(
            matches!(err, GuixError::OperationFailed { code: 1, .. }),
            "got {err:?}"
        );
    }
}

/// Forgiving smoke test against a real `guix`. We start `install`
/// for the tiny `hello` package, give it a brief moment to emit
/// *something*, then cancel — same pattern as
/// `pull_repl_spawns_against_real_guix`. The install targets a temporary
/// profile.
///
/// We assert only that the plumbing produced at least one event and
/// reaches an `ExitSummary`. Skipped if `guix` is unavailable.
#[cfg(feature = "live-tests")]
#[tokio::test(flavor = "multi_thread")]
async fn install_spawns_against_real_guix() {
    let g = match Guix::discover().await {
        Ok(g) => g,
        Err(e) => {
            eprintln!("skipping: `guix` not available: {e}");
            return;
        }
    };
    let tmp = tempfile::tempdir().expect("tempdir");
    let g = g.with_profile(tmp.path().join("profile"));

    let mut op = match g.package().install(&["hello"]) {
        Ok(op) => op,
        Err(e) => {
            eprintln!("skipping: install spawn failed: {e}");
            return;
        }
    };
    let cancel = op.take_cancel().expect("cancel handle");

    let events = drain_with_timeout(&mut op, Duration::from_secs(2)).await;

    // Kill the REPL child so we don't leave `guix-package` running.
    let _ = cancel.cancel().await;

    let mut tail = Vec::new();
    while let Some(batch) = op.events_mut().next().await {
        tail.extend(batch);
    }
    let mut all = events;
    all.extend(tail);

    eprintln!("install produced {} events", all.len());
    for e in all.iter().take(5) {
        eprintln!("  - {e:?}");
    }

    assert!(
        matches!(all.last(), Some(ProgressEvent::ExitSummary { .. })),
        "expected ExitSummary as final event, got {:?}",
        all.last()
    );
}
