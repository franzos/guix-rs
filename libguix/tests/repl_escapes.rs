//! String escapes and exit status against a real `guix repl`. Skipped without `guix`.

use libguix::{__test_support::repl_operation, Guix, GuixError};

async fn guix() -> Option<Guix> {
    match Guix::discover().await {
        Ok(g) => Some(g),
        Err(e) => {
            eprintln!("skipping: `guix` not available: {e}");
            None
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_payload_exits_non_zero() {
    let Some(g) = guix().await else { return };
    let err = repl_operation(&g, "(srfi srfi-1)", "(error \"payload broke\")")
        .expect("spawn")
        .await_completion()
        .await
        .expect_err("payload must fail");
    let GuixError::OperationFailed { code, stderr_tail } = err else {
        panic!("got {err:?}");
    };
    assert_eq!(code, 1);
    assert!(stderr_tail.contains("payload broke"), "got {stderr_tail:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn payload_that_fails_to_load_exits_non_zero() {
    let Some(g) = guix().await else { return };
    let err = repl_operation(&g, "(no such module)", "#t")
        .expect("spawn")
        .await_completion()
        .await
        .expect_err("payload must fail");
    assert!(
        matches!(err, GuixError::OperationFailed { code: 1, .. }),
        "got {err:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn successful_payload_exits_zero() {
    let Some(g) = guix().await else { return };
    repl_operation(&g, "(srfi srfi-1)", "#t")
        .expect("spawn")
        .await_completion()
        .await
        .expect("payload must succeed");
}

#[tokio::test(flavor = "multi_thread")]
async fn reply_with_non_breaking_and_zero_width_space_parses() {
    let Some(g) = guix().await else { return };
    let repl = g.repl().await.expect("repl spawn");
    let v = repl
        .eval("(string (integer->char #xa0) (integer->char #x200b))")
        .await
        .expect("eval");
    assert_eq!(v.as_str(), Some("\u{a0}\u{200b}"));
}

#[tokio::test(flavor = "multi_thread")]
async fn form_runs_with_legacy_escapes() {
    let Some(g) = guix().await else { return };
    let repl = g.repl().await.expect("repl spawn");
    let written = repl
        .eval("(object->string (string (integer->char #xa0)))")
        .await
        .expect("write");
    assert_eq!(written.as_str(), Some(r#""\xa0""#));

    let read = repl
        .eval(r#"(char->integer (string-ref (call-with-input-string "\"\\xa0\"" read) 0))"#)
        .await
        .expect("read");
    assert_eq!(read.as_i64(), Some(0xa0));
}
