//! Repl actor lifecycle, exercised against a fake `guix repl`.

use std::future::Future;
use std::path::Path;
use std::time::Duration;

use libguix::__test_support::{guix_with_binary, search_eval};
use libguix::{Guix, GuixError};

struct Fake {
    dir: tempfile::TempDir,
    guix: Guix,
}

impl Fake {
    fn new(behaviour: &str) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("behaviour"), behaviour).expect("write behaviour");
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake-repl");
        let link = dir.path().join("guix");
        std::os::unix::fs::symlink(script, &link).expect("symlink");
        Self {
            dir,
            guix: guix_with_binary(link),
        }
    }

    fn with_time_limit(mut self, limit: Duration) -> Self {
        self.guix = self.guix.with_repl_timeout(limit);
        self
    }

    fn lines(&self, file: &str) -> Vec<String> {
        std::fs::read_to_string(self.dir.path().join(file))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    async fn wait_for_lines(&self, file: &str, count: usize) {
        soon(async {
            while self.lines(file).len() < count {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
    }

    fn touch(&self, file: &str) {
        std::fs::write(self.dir.path().join(file), "").expect("touch");
    }

    async fn eval(&self, form: &str) -> Result<String, GuixError> {
        let repl = self.guix.repl().await.expect("repl spawn");
        soon(repl.eval(form)).await.map(|v| v.to_string())
    }
}

async fn soon<T>(f: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(20), f)
        .await
        .expect("timed out")
}

#[tokio::test]
async fn dead_repl_is_replaced() {
    let fake = Fake::new("first && { request; exit; }\nwhile request; do value 2; done");

    fake.eval("1").await.expect_err("the first repl exits");
    assert_eq!(fake.eval("2").await.expect("second repl"), "2");
    assert_eq!(fake.lines("starts").len(), 2);
}

#[tokio::test]
async fn repl_that_exits_while_idle_is_replaced() {
    let fake = Fake::new("first && exit\nwhile request; do value 2; done");

    soon(async {
        while fake.lines("starts").len() < 2 {
            fake.guix.repl().await.expect("repl spawn");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert_eq!(fake.eval("2").await.expect("second repl"), "2");
}

#[tokio::test]
async fn queued_requests_fail_when_repl_dies() {
    let fake = Fake::new("first && { request; hold die; exit; }\nwhile request; do value 2; done");
    let repl = fake.guix.repl().await.expect("repl spawn");

    let (a, b, c, ()) = soon(async {
        tokio::join!(repl.eval("1"), repl.eval("2"), repl.eval("3"), async {
            fake.wait_for_lines("requests", 1).await;
            fake.touch("die");
        })
    })
    .await;
    a.expect_err("running request");
    b.expect_err("queued request");
    c.expect_err("queued request");

    assert_eq!(fake.eval("4").await.expect("second repl"), "2");
    assert_eq!(fake.lines("requests").len(), 2, "nothing is replayed");
}

#[tokio::test]
async fn interrupt_leaves_non_search_requests_alone() {
    let fake = Fake::new(
        r#"trap 'echo >> "$dir/sigints"' INT
           while request; do hold go; rm "$dir/go"; value 1; done"#,
    );
    let repl = fake.guix.repl().await.expect("repl spawn");
    let interrupt_request = |n| {
        let (fake, repl) = (&fake, &repl);
        async move {
            fake.wait_for_lines("requests", n).await;
            repl.interrupt().expect("interrupt");
            fake.touch("go");
        }
    };

    let (eval, ()) = soon(async { tokio::join!(repl.eval("1"), interrupt_request(1)) }).await;
    eval.expect("eval");
    assert_eq!(fake.lines("sigints").len(), 0, "eval was interrupted");

    let (search, ()) =
        soon(async { tokio::join!(search_eval(&repl, &[], "1"), interrupt_request(2)) }).await;
    search.expect("search");
    assert_eq!(fake.lines("sigints").len(), 1, "search was not interrupted");
}

const HOLD_WARMUP: &str =
    "while request; do case $line in *fold-packages*) hold go;; esac; value 2; done";

#[tokio::test]
async fn time_limit_starts_when_the_request_runs() {
    let fake = Fake::new(HOLD_WARMUP).with_time_limit(Duration::from_secs(1));
    let repl = fake.guix.repl().await.expect("repl spawn");

    let (_, eval, ()) = soon(async {
        tokio::join!(repl.warmup(), repl.eval("2"), async {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            fake.touch("go");
        })
    })
    .await;
    assert_eq!(eval.expect("queued eval").to_string(), "2");
}

#[tokio::test]
async fn warmup_has_no_time_limit() {
    let fake = Fake::new(HOLD_WARMUP).with_time_limit(Duration::from_millis(100));
    let repl = fake.guix.repl().await.expect("repl spawn");

    let (warmup, ()) = soon(async {
        tokio::join!(repl.warmup(), async {
            tokio::time::sleep(Duration::from_millis(400)).await;
            fake.touch("go");
        })
    })
    .await;
    warmup.expect("warmup");
}

#[tokio::test]
async fn failed_warmup_replaces_the_repl() {
    let fake = Fake::new(
        r#"while request; do if first; then value '(exception "boom")'; else value 2; fi; done"#,
    );

    let repl = fake.guix.repl().await.expect("repl spawn");
    soon(repl.warmup()).await.expect_err("first warmup");
    let repl = fake.guix.repl().await.expect("repl respawn");
    soon(repl.warmup()).await.expect("second warmup");
    assert_eq!(fake.lines("starts").len(), 2);
}

#[tokio::test]
async fn search_warms_up_first() {
    let fake = Fake::new("while request; do value '(#f)'; done");
    let package = fake.guix.package();

    soon(package.search_fast("hello")).await.expect("search");
    soon(package.search_fast("again")).await.expect("search");

    let requests = fake.lines("requests");
    assert_eq!(requests.len(), 3, "{requests:#?}");
    assert!(requests[0].contains(r#"(find-packages-by-name "")"#));
    assert!(requests[1].contains(r#""hello""#));
    assert!(requests[2].contains(r#""again""#));
}

#[tokio::test]
async fn unbalanced_form_is_rejected() {
    let fake = Fake::new("while request; do value 2; done");

    for form in ["(+ 1 2", "(+ 1 2))", "(+ 1 2) ; three"] {
        let err = fake.eval(form).await.expect_err(form).to_string();
        assert!(err.contains("incomplete form"), "{form}: {err}");
    }
    assert_eq!(fake.lines("requests").len(), 0);
    assert_eq!(fake.eval(r"(char->integer #\()").await.expect("char"), "2");
}

const REPLY_ON_SIGINT: &str = r#"
trap 'interrupted=1' INT
while request; do
  case $line in
    *slow*) interrupted=; until [ "$interrupted" ]; do sleep 0.02; done; value 1 ;;
    *) value 2 ;;
  esac
done"#;

#[tokio::test]
async fn timed_out_reply_is_not_delivered_to_the_next_request() {
    let fake = Fake::new(REPLY_ON_SIGINT).with_time_limit(Duration::from_secs(1));
    let repl = fake.guix.repl().await.expect("repl spawn");
    soon(repl.warmup()).await.expect("warmup");

    let err = fake.eval("slow").await.expect_err("slow").to_string();
    assert!(err.contains("did not respond within 1s"), "{err}");
    assert_eq!(fake.eval("2").await.expect("next eval"), "2");
    assert_eq!(fake.lines("starts").len(), 1);
}

#[tokio::test]
async fn timeout_before_warmup_replaces_the_repl() {
    let fake = Fake::new(REPLY_ON_SIGINT).with_time_limit(Duration::from_secs(1));

    fake.eval("slow").await.expect_err("slow");
    assert_eq!(fake.eval("2").await.expect("second repl"), "2");
    assert_eq!(fake.lines("starts").len(), 2);
}

#[tokio::test]
async fn repl_that_ignores_sigint_is_replaced() {
    let fake = Fake::new(
        "trap '' INT\nwhile request; do case $line in *slow*) hold never;; esac; value 2; done",
    )
    .with_time_limit(Duration::from_secs(1));
    let repl = fake.guix.repl().await.expect("repl spawn");
    soon(repl.warmup()).await.expect("warmup");

    fake.eval("slow").await.expect_err("slow");
    assert_eq!(fake.eval("2").await.expect("second repl"), "2");
    assert_eq!(fake.lines("starts").len(), 2);
}

#[tokio::test]
async fn stray_frame_is_not_delivered_to_the_next_request() {
    let fake = Fake::new("value 111\necho >> \"$dir/stray\"\nwhile request; do value 2; done");
    let repl = fake.guix.repl().await.expect("repl spawn");
    fake.wait_for_lines("stray", 1).await;
    tokio::time::sleep(Duration::from_millis(50)).await;

    let v = soon(repl.eval("2")).await.expect("eval");
    assert_eq!(v.to_string(), "2");
}

#[tokio::test]
async fn invalid_utf8_on_stdout_does_not_end_the_repl() {
    let fake = Fake::new(r#"request; printf '(values (value "\377"))\n'; request; value 2"#);

    assert_eq!(fake.eval("1").await.expect("eval"), "\"\u{fffd}\"");
    assert_eq!(fake.eval("2").await.expect("next eval"), "2");
}

#[tokio::test]
async fn stderr_is_read_past_invalid_utf8() {
    let fake = Fake::new(
        r#"printf '\377\nafter\n' >&2
           while request; do value '(exception "boom")'; done"#,
    );

    soon(async {
        loop {
            let err = fake.eval("1").await.expect_err("exception").to_string();
            assert!(err.contains("boom"), "{err}");
            if err.contains("after") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
}
