//! Repl actor: long-lived `guix repl -t machine` subprocess.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, oneshot, Mutex};
use tokio::task::JoinHandle;
use tokio::time;

use crate::error::GuixError;
use crate::repl::framer::Framer;
#[allow(unused_imports)]
use crate::{trace_debug, trace_warn};

const STDERR_RING_BYTES: usize = 64 * 1024;

/// How long a timed-out request may take to answer the SIGINT.
const SIGINT_DRAIN_GRACE: Duration = Duration::from_secs(2);

#[derive(Clone)]
pub struct Repl {
    inner: Arc<Inner>,
}

struct Inner {
    tx: mpsc::Sender<Request>,
    stderr_ring: Arc<Mutex<StderrRing>>,
    child_pid: u32,
    /// Held across check and `kill`. See NOTES.md "SIGINT cancellation".
    search_running: Arc<std::sync::Mutex<bool>>,
    _actor_task: JoinHandle<()>,
    _reader_task: JoinHandle<()>,
    _stderr_task: JoinHandle<()>,
}

#[derive(Default)]
struct StderrRing {
    buf: VecDeque<u8>,
}

impl StderrRing {
    fn push_line(&mut self, line: &str) {
        for b in line.as_bytes() {
            self.buf.push_back(*b);
        }
        while self.buf.len() > STDERR_RING_BYTES {
            self.buf.pop_front();
        }
    }

    fn snapshot(&self) -> String {
        let bytes: Vec<u8> = self.buf.iter().copied().collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

#[derive(Clone, Copy)]
enum EvalMode {
    /// Fresh `(make-module)` per request — no state leakage across evals.
    /// Used by search, package metadata, and every other read path.
    Fresh,
    /// Evaluates inside the persistent `libguix-rs` namespace — used by
    /// channels and (Phase 5) config ops, whose Scheme helpers are primed
    /// once at actor bootstrap and called into many times. See NOTES.md
    /// "Fresh-module isolation" for why this is opt-in.
    Persistent,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RequestKind {
    Eval,
    /// The only kind `interrupt()` stops.
    Search,
    /// Has no time limit: interrupting it leaves modules half-loaded.
    Warmup,
}

type Reply = Result<lexpr::Value, GuixError>;

struct Request {
    kind: RequestKind,
    mode: EvalMode,
    modules: Vec<String>,
    form: String,
    reply: oneshot::Sender<Reply>,
}

enum Outcome {
    Reply(Reply),
    /// The REPL can't take another request.
    Dead(GuixError),
}

async fn err_with_tail(msg: String, ring: &Arc<Mutex<StderrRing>>) -> GuixError {
    let tail = ring.lock().await.snapshot();
    GuixError::ReplProtocol {
        message: msg,
        stderr_tail: tail,
    }
}

impl Repl {
    /// `timeout` applies to each request from the moment it runs, except
    /// warmup. See NOTES.md "Time limits and replacement".
    pub(crate) fn spawn(binary: PathBuf, timeout: Duration) -> Result<Self, GuixError> {
        let mut child: Child = Command::new(&binary)
            .arg("repl")
            .arg("-t")
            .arg("machine")
            .env("LC_ALL", "C")
            .env("LANG", "C")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(GuixError::Spawn)?;

        // Grab PID before `child` moves into the writer task.
        let child_pid = child
            .id()
            .ok_or_else(|| GuixError::repl("repl child has no pid"))?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| GuixError::repl("failed to capture repl stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| GuixError::repl("failed to capture repl stdout"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| GuixError::repl("failed to capture repl stderr"))?;

        let (frame_tx, frame_rx) = mpsc::channel::<String>(64);
        let stderr_ring = Arc::new(Mutex::new(StderrRing::default()));

        let reader_task = tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            let mut framer = Framer::new();
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                let mut frames = Vec::new();
                framer.feed(&String::from_utf8_lossy(&buf), &mut frames);
                for f in frames {
                    if frame_tx.send(f).await.is_err() {
                        return;
                    }
                }
            }
        });

        let stderr_task = {
            let ring = stderr_ring.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(stderr);
                let mut buf = Vec::new();
                loop {
                    buf.clear();
                    match reader.read_until(b'\n', &mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            let line = String::from_utf8_lossy(&buf);
                            trace_debug!(target: "libguix::repl", "stderr: {}", line.trim_end());
                            ring.lock().await.push_line(&line);
                        }
                    }
                }
            })
        };

        let (req_tx, req_rx) = mpsc::channel::<Request>(16);
        let search_running = Arc::new(std::sync::Mutex::new(false));
        let actor = Actor {
            stdin,
            _child: child,
            child_pid,
            frames: frame_rx,
            stderr_ring: stderr_ring.clone(),
            timeout,
            search_running: search_running.clone(),
        };
        let actor_task = tokio::spawn(actor.run(req_rx));

        Ok(Repl {
            inner: Arc::new(Inner {
                tx: req_tx,
                stderr_ring,
                child_pid,
                search_running,
                _actor_task: actor_task,
                _reader_task: reader_task,
                _stderr_task: stderr_task,
            }),
        })
    }

    /// Stops the running search. No-op while idle or while another kind of
    /// request runs. See NOTES.md "SIGINT cancellation".
    pub fn interrupt(&self) -> Result<(), GuixError> {
        let search_running = self
            .inner
            .search_running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !*search_running {
            return Ok(());
        }
        sigint(self.inner.child_pid)
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.inner.tx.is_closed()
    }

    /// String literals in `form` are read with `r6rs-hex-escapes` on
    /// (`"\xa0;"`, not `"\xa0"`). The option is off while the form runs.
    pub async fn eval(&self, form: &str) -> Result<lexpr::Value, GuixError> {
        self.eval_with_modules(&[], form).await
    }

    /// Forces every `(gnu packages …)` submodule to load and builds the
    /// `find-packages-by-name` index used by search. ~10-15 s cold, answered
    /// at once afterwards. See NOTES.md "Warmup must fully prime submodules".
    pub async fn warmup(&self) -> Result<(), GuixError> {
        let _ = self
            .eval_dispatch(
                RequestKind::Warmup,
                EvalMode::Fresh,
                &["(gnu packages)", "(guix packages)"],
                "(begin (fold-packages (lambda (_ acc) acc) #t) (find-packages-by-name \"\") #t)",
            )
            .await?;
        Ok(())
    }

    /// Persistent-namespace eval — runs against the `libguix-rs` module
    /// initialised at spawn. State (definitions, imports) persists across
    /// calls. Used by channels.rs and (Phase 5) config.rs.
    pub async fn eval_persistent(&self, form: &str) -> Result<lexpr::Value, GuixError> {
        self.eval_dispatch(RequestKind::Eval, EvalMode::Persistent, &[], form)
            .await
    }

    /// Evaluates in a fresh module — see NOTES.md "Fresh-module isolation".
    pub async fn eval_with_modules(
        &self,
        modules: &[&str],
        form: &str,
    ) -> Result<lexpr::Value, GuixError> {
        self.eval_dispatch(RequestKind::Eval, EvalMode::Fresh, modules, form)
            .await
    }

    pub(crate) async fn eval_search(
        &self,
        modules: &[&str],
        form: &str,
    ) -> Result<lexpr::Value, GuixError> {
        self.eval_dispatch(RequestKind::Search, EvalMode::Fresh, modules, form)
            .await
    }

    async fn eval_dispatch(
        &self,
        kind: RequestKind,
        mode: EvalMode,
        modules: &[&str],
        form: &str,
    ) -> Reply {
        if !Framer::is_complete(form) {
            return Err(GuixError::repl(format!("incomplete form: {form}")));
        }
        let (reply, rx) = oneshot::channel();
        let request = Request {
            kind,
            mode,
            modules: modules.iter().map(|s| (*s).to_owned()).collect(),
            form: form.to_owned(),
            reply,
        };
        if self.inner.tx.send(request).await.is_err() {
            return Err(self.repl_err("repl actor channel closed").await);
        }
        match rx.await {
            Ok(reply) => reply,
            Err(_) => Err(self.repl_err("repl actor dropped reply").await),
        }
    }

    async fn repl_err(&self, message: &str) -> GuixError {
        err_with_tail(message.into(), &self.inner.stderr_ring).await
    }
}

fn sigint(pid: u32) -> Result<(), GuixError> {
    let pid =
        i32::try_from(pid).map_err(|_| GuixError::repl(format!("invalid child pid {pid}")))?;
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(pid),
        nix::sys::signal::Signal::SIGINT,
    )
    .map_err(|e| GuixError::repl(format!("kill: {e}")))
}

struct Actor {
    stdin: ChildStdin,
    /// Killed on drop. Unreaped until then, so `child_pid` stays valid.
    _child: Child,
    child_pid: u32,
    frames: mpsc::Receiver<String>,
    stderr_ring: Arc<Mutex<StderrRing>>,
    timeout: Duration,
    search_running: Arc<std::sync::Mutex<bool>>,
}

impl Actor {
    async fn run(mut self, mut requests: mpsc::Receiver<Request>) {
        let failed = self.serve(&mut requests).await;
        // Close first: a caller that retries on the error must see a closed REPL.
        requests.close();
        if let Some((reply, err)) = failed {
            let _ = reply.send(Err(err));
        }
        while let Some(request) = requests.recv().await {
            let err = self.err("repl exited before the request ran".into()).await;
            let _ = request.reply.send(Err(err));
        }
    }

    /// Returns when the REPL is unusable or every handle is gone, with the
    /// request that is still owed an error.
    async fn serve(
        &mut self,
        requests: &mut mpsc::Receiver<Request>,
    ) -> Option<(oneshot::Sender<Reply>, GuixError)> {
        self.start().await?;
        let mut warm = false;
        loop {
            let request = tokio::select! {
                // Frames first, so a stray one can't answer the next request.
                biased;
                frame = self.frames.recv() => {
                    let frame = frame?;
                    trace_warn!(target: "libguix::repl", "dropped stray frame: {}", frame);
                    let _ = frame;
                    continue;
                }
                request = requests.recv() => request?,
            };
            let is_warmup = request.kind == RequestKind::Warmup;
            if is_warmup && warm {
                let _ = request.reply.send(Ok(lexpr::Value::Null));
                continue;
            }

            self.set_search_running(request.kind == RequestKind::Search);
            let outcome = if is_warmup {
                self.handle_one(&request).await
            } else {
                self.handle_with_limit(&request, warm).await
            };
            self.set_search_running(false);

            match outcome {
                Outcome::Dead(e) => return Some((request.reply, e)),
                Outcome::Reply(Err(e)) if is_warmup => return Some((request.reply, e)),
                Outcome::Reply(reply) => {
                    warm |= is_warmup;
                    let _ = request.reply.send(reply);
                }
            }
        }
    }

    async fn start(&mut self) -> Option<()> {
        // Eat the `(repl-version …)` banner so it isn't mis-delivered.
        let banner = self.frames.recv().await?;
        trace_debug!(target: "libguix::repl", "banner: {}", banner);
        let _ = banner;

        // Guarded SIGINT handler — only raises while %guix-rs-in-eval?
        // is #t. See NOTES.md "SIGINT cancellation".
        //
        // lexpr only reads the R6RS form of `\x…;` string escapes.
        //
        // We also pre-allocate the `libguix-rs` persistent
        // namespace here so persistent-mode evals can target it
        // immediately. The helper scripts are primed into it right
        // after the init reply (see below).
        let init = "(begin \
                    (read-enable 'r6rs-hex-escapes) \
                    (define %guix-rs-in-eval? #f) \
                    (define %libguix-rs-module \
                      (let ((m (make-module))) \
                        (beautify-user-module! m) m)) \
                    (sigaction SIGINT \
                      (lambda (sig) \
                        (when %guix-rs-in-eval? \
                          (scm-error 'signal #f \"Interrupted\" '() #f)))))\n";
        self.send(init).await.ok()?;
        // Eat the init form's `(values …)` reply.
        self.frames.recv().await?;

        // Prime the persistent helpers directly against the TOP
        // module (raw write, not wrap_expr) so `%libguix-rs-module`
        // is bound; `catch #t` keeps a broken guix from bricking the
        // REPL — Fresh-mode search stays independent of this module.
        let channel_helper = include_str!("channel_ops.scm");
        let installed_helper = include_str!("installed_ops.scm");
        let prime = format!(
            "(catch #t \
               (lambda () \
                 (for-each \
                   (lambda (iface) \
                     (module-use! %libguix-rs-module (resolve-interface iface))) \
                   '((guix read-print) (guix channels) (guix profiles) \
                     (guix packages) (guix utils) (guix describe) (gnu packages))) \
                 (eval '(begin {channel_helper} {installed_helper} #t) %libguix-rs-module) \
                 #t) \
               (lambda (key . args) #f))\n"
        );
        self.send(&prime).await.ok()?;
        // Eat the prime form's single (values …) reply.
        self.frames.recv().await?;
        Some(())
    }

    async fn handle_with_limit(&mut self, request: &Request, warm: bool) -> Outcome {
        let limit = self.timeout;
        let child_pid = self.child_pid;
        let replied = {
            let mut outcome = std::pin::pin!(self.handle_one(request));
            if let Ok(outcome) = time::timeout(limit, &mut outcome).await {
                return outcome;
            }
            let _ = sigint(child_pid);
            matches!(
                time::timeout(SIGINT_DRAIN_GRACE, &mut outcome).await,
                Ok(Outcome::Reply(_))
            )
        };
        let err = self
            .err(format!(
                "repl did not respond within {}s",
                limit.as_secs_f64()
            ))
            .await;
        // Before warmup the SIGINT may have left modules half-loaded.
        if replied && warm {
            Outcome::Reply(Err(err))
        } else {
            Outcome::Dead(err)
        }
    }

    async fn handle_one(&mut self, request: &Request) -> Outcome {
        let mut payload = wrap_expr(request.mode, &request.modules, &request.form);
        payload.push('\n');
        if let Err(e) = self.send(&payload).await {
            return Outcome::Dead(self.err(format!("write: {e}")).await);
        }

        // One `(values …)` per request; defensively skip stray banner frames.
        let mut waited = 0;
        while let Some(frame) = self.frames.recv().await {
            waited += 1;
            if waited > 128 {
                return Outcome::Dead(self.err("too many frames waiting for reply".into()).await);
            }
            let parsed = match lexpr::from_str(&frame) {
                Ok(v) => v,
                Err(e) => {
                    let err = self.err(format!("frame parse: {e}; raw: {frame:?}")).await;
                    return Outcome::Reply(Err(err));
                }
            };
            match classify(&parsed) {
                FrameKind::Banner => continue,
                FrameKind::NonSelfQuoting | FrameKind::Empty => {
                    return Outcome::Reply(Ok(lexpr::Value::Null));
                }
                FrameKind::Value(v) => return Outcome::Reply(Ok(v)),
                FrameKind::Exception(s) => {
                    let err = self.err(format!("guile exception: {s}")).await;
                    return Outcome::Reply(Err(err));
                }
                FrameKind::Unknown => {
                    trace_warn!(target: "libguix::repl", "unknown frame: {}", frame);
                    continue;
                }
            }
        }
        Outcome::Dead(self.err("repl stdout closed mid-reply".into()).await)
    }

    async fn send(&mut self, form: &str) -> std::io::Result<()> {
        self.stdin.write_all(form.as_bytes()).await?;
        self.stdin.flush().await
    }

    async fn err(&self, message: String) -> GuixError {
        err_with_tail(message, &self.stderr_ring).await
    }

    fn set_search_running(&self, running: bool) {
        *self
            .search_running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = running;
    }
}

/// Fresh-module isolation + per-eval exception handler + dynamic-wind
/// flag toggle for SIGINT. See NOTES.md.
///
/// Persistent mode targets `%libguix-rs-module` (allocated once at spawn)
/// and skips the per-eval `make-module`, so definitions and `module-use!`
/// imports survive across requests.
///
/// `form` is spliced in verbatim — callers must escape interpolated
/// strings via `scheme_string`. Passing untrusted input here is a
/// code-injection bug at the call site.
fn wrap_expr(mode: EvalMode, modules: &[String], form: &str) -> String {
    let module_expr = match mode {
        EvalMode::Fresh => "(let ((mod (make-module))) (beautify-user-module! mod) mod)",
        EvalMode::Persistent => "%libguix-rs-module",
    };

    let mut imports = String::new();
    if !modules.is_empty() {
        imports.push_str("(for-each (lambda (iface) (module-use! m (resolve-interface iface))) '(");
        for (i, m) in modules.iter().enumerate() {
            if i > 0 {
                imports.push(' ');
            }
            imports.push_str(m);
        }
        imports.push_str("))");
    }

    // dynamic-wind must be INSIDE with-exception-handler so SIGINT lands
    // in scope. The after-thunk clears the flag on normal/unwind both.
    format!(
        "(let ((m {module_expr})) \
            {imports} \
            (with-exception-handler \
                (lambda (e) (list 'exception (object->string e))) \
                (lambda () \
                  (dynamic-wind \
                    (lambda () (read-disable 'r6rs-hex-escapes) (set! %guix-rs-in-eval? #t)) \
                    (lambda () (eval '{form} m)) \
                    (lambda () (set! %guix-rs-in-eval? #f) (read-enable 'r6rs-hex-escapes)))) \
                #:unwind? #t))",
        module_expr = module_expr,
        imports = imports,
        form = form,
    )
}

enum FrameKind {
    Banner,
    NonSelfQuoting,
    Empty,
    Value(lexpr::Value),
    Exception(String),
    Unknown,
}

fn classify(v: &lexpr::Value) -> FrameKind {
    let Some(mut it) = v.list_iter() else {
        return FrameKind::Unknown;
    };
    let Some(head) = it.next().and_then(lexpr::Value::as_symbol) else {
        return FrameKind::Unknown;
    };
    match head {
        "repl-version" => FrameKind::Banner,
        "values" => {
            let Some(inner) = it.next() else {
                return FrameKind::Empty;
            };
            let Some(mut ii) = inner.list_iter() else {
                return FrameKind::Unknown;
            };
            match ii.next().and_then(lexpr::Value::as_symbol) {
                Some("value") => {
                    let Some(payload) = ii.next() else {
                        return FrameKind::Empty;
                    };
                    if let Some(mut pi) = payload.list_iter() {
                        if pi.next().and_then(lexpr::Value::as_symbol) == Some("exception") {
                            let msg = pi
                                .next()
                                .and_then(lexpr::Value::as_str)
                                .unwrap_or("<no message>")
                                .to_owned();
                            return FrameKind::Exception(msg);
                        }
                    }
                    FrameKind::Value(payload.clone())
                }
                Some("non-self-quoting") => FrameKind::NonSelfQuoting,
                _ => FrameKind::Unknown,
            }
        }
        "exception" => {
            let msg = it
                .next()
                .and_then(lexpr::Value::as_str)
                .unwrap_or("<no message>")
                .to_owned();
            FrameKind::Exception(msg)
        }
        _ => FrameKind::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lexpr::from_str;

    #[test]
    fn classify_banner() {
        let v = from_str("(repl-version 0 1 1)").unwrap();
        assert!(matches!(classify(&v), FrameKind::Banner));
    }

    #[test]
    fn classify_non_self_quoting() {
        let v = from_str("(values (non-self-quoting 2052 \"#<unspecified>\"))").unwrap();
        assert!(matches!(classify(&v), FrameKind::NonSelfQuoting));
    }

    #[test]
    fn classify_value() {
        let v = from_str("(values (value ((\"hello\" \"2.12.3\" \"x\"))))").unwrap();
        match classify(&v) {
            FrameKind::Value(payload) => {
                assert!(payload.list_iter().is_some());
            }
            _ => panic!("expected Value"),
        }
    }

    #[test]
    fn classify_exception_wrapper() {
        let v = from_str("(values (value (exception \"oh no\")))").unwrap();
        match classify(&v) {
            FrameKind::Exception(m) => assert_eq!(m, "oh no"),
            _ => panic!("expected Exception"),
        }
    }

    #[test]
    fn classify_bare_exception() {
        let v = from_str("(exception \"boom\")").unwrap();
        match classify(&v) {
            FrameKind::Exception(m) => assert_eq!(m, "boom"),
            _ => panic!("expected Exception"),
        }
    }

    /// Zero-hit fold returns `(values (value ()))` — accept either
    /// `Value(Null)` or `Empty`.
    #[test]
    fn classify_zero_hits_empty_list() {
        let v = from_str("(values (value ()))").unwrap();
        match classify(&v) {
            FrameKind::Value(payload) => {
                assert!(payload.is_null() || payload.list_iter().is_some());
            }
            FrameKind::Empty => {}
            _ => panic!("expected Value(Null) or Empty"),
        }
    }

    #[test]
    fn wrap_expr_includes_fresh_module() {
        let w = wrap_expr(EvalMode::Fresh, &["(gnu packages)".into()], "(+ 1 2)");
        assert!(w.contains("make-module"));
        assert!(w.contains("beautify-user-module!"));
        assert!(w.contains("resolve-interface"));
        assert!(w.contains("(gnu packages)"));
        assert!(w.contains("eval"));
        assert!(w.contains("(+ 1 2)"));
    }

    /// Pins layer 3 of the SIGINT cancellation invariant: dynamic-wind
    /// must be INSIDE with-exception-handler.
    #[test]
    fn wrap_expr_toggles_in_eval_flag_via_dynamic_wind() {
        let w = wrap_expr(EvalMode::Fresh, &[], "(+ 1 2)");
        assert!(w.contains("dynamic-wind"), "missing dynamic-wind: {w}");
        assert!(
            w.contains("(set! %guix-rs-in-eval? #t)"),
            "missing in-eval set: {w}"
        );
        assert!(
            w.contains("(set! %guix-rs-in-eval? #f)"),
            "missing in-eval clear: {w}"
        );
        let weh = w.find("with-exception-handler").expect("weh");
        let dw = w.find("dynamic-wind").expect("dw");
        assert!(
            weh < dw,
            "dynamic-wind must be inside with-exception-handler: {w}"
        );
    }

    #[test]
    fn wrap_expr_disables_hex_escapes_while_the_form_runs() {
        let w = wrap_expr(EvalMode::Fresh, &[], "(+ 1 2)");
        let disable = w
            .find("(read-disable 'r6rs-hex-escapes)")
            .expect("disable in wrapper");
        let form = w.find("(eval '(+ 1 2) m)").expect("form in wrapper");
        let enable = w
            .find("(read-enable 'r6rs-hex-escapes)")
            .expect("enable in wrapper");
        assert!(disable < form && form < enable, "{w}");
    }

    /// Regression: `'(FORM)` makes eval apply a literal — must be `'FORM`.
    #[test]
    fn wrap_expr_quotes_form_without_extra_parens() {
        let w = wrap_expr(EvalMode::Fresh, &[], "(+ 1 2)");
        assert!(w.contains("'(+ 1 2)"));
        assert!(!w.contains("'((+ 1 2))"));
    }

    #[test]
    fn wrap_expr_omits_for_each_when_no_modules() {
        let w = wrap_expr(EvalMode::Fresh, &[], "(+ 1 2)");
        assert!(!w.contains("for-each"));
        assert!(w.contains("(+ 1 2)"));
    }

    /// Persistent mode must target the named `%libguix-rs-module`, not
    /// allocate a fresh one — definitions and imports survive across
    /// calls. This is the read side of the channels-ops contract.
    #[test]
    fn wrap_expr_persistent_targets_named_module() {
        let w = wrap_expr(EvalMode::Persistent, &[], "(+ 1 2)");
        assert!(
            w.contains("%libguix-rs-module"),
            "missing persistent namespace: {w}"
        );
        assert!(
            !w.contains("make-module"),
            "persistent mode must not allocate a fresh module: {w}"
        );
    }

    #[test]
    fn stderr_ring_caps_at_limit() {
        let mut r = StderrRing::default();
        for _ in 0..(STDERR_RING_BYTES / 16 + 1024) {
            r.push_line("0123456789ABCDEF");
        }
        let snap = r.snapshot();
        assert!(snap.len() <= STDERR_RING_BYTES);
        assert_ne!(snap, "");
    }
}
