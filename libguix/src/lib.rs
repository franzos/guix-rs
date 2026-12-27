//! Unofficial Rust client library for GNU Guix.

#![deny(rust_2018_idioms)]
#![warn(clippy::pedantic)]
#![allow(
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::module_name_repetitions,
    clippy::must_use_candidate,
    clippy::needless_pass_by_value,
    clippy::too_many_lines,
    clippy::doc_markdown,
    clippy::cast_sign_loss,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_possible_wrap,
    clippy::if_not_else,
    clippy::single_match_else,
    clippy::uninlined_format_args,
    clippy::needless_continue,
    clippy::collapsible_if,
    clippy::struct_excessive_bools,
    clippy::similar_names,
    clippy::return_self_not_must_use,
    clippy::unused_async,
    clippy::map_unwrap_or,
    clippy::manual_let_else,
    // tokio::select!'s `_ = future =>` arms trip 1.93's `() = ...` preference.
    clippy::ignored_unit_patterns
)]

#[cfg(feature = "tracing")]
macro_rules! trace_debug {
    ($($t:tt)*) => { ::tracing::debug!($($t)*) };
}
#[cfg(not(feature = "tracing"))]
macro_rules! trace_debug {
    ($($t:tt)*) => {};
}
#[cfg(feature = "tracing")]
macro_rules! trace_warn {
    ($($t:tt)*) => { ::tracing::warn!($($t)*) };
}
#[cfg(not(feature = "tracing"))]
macro_rules! trace_warn {
    ($($t:tt)*) => {};
}

pub(crate) use trace_debug;
pub(crate) use trace_warn;

mod archive;
mod build;
mod channels;
mod cmd;
mod describe;
mod discover;
mod error;
#[cfg(fuzzing)]
pub mod fuzz_api;
mod gc;
mod installed;
mod operation;
mod options;
mod package;
mod parsers;
mod process;
// Public so external GUIs (e.g. the installer) can reuse the state machine.
pub mod progress;
mod pull;
mod repl;
mod retry;
mod sandbox;
mod shell;
mod system;
mod system_channels;
mod types;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

pub use archive::ArchiveOps;
pub use build::{BuildBuilder, BuildOps};
pub use channels::{validate_channel, ChannelOp, ChannelsError, ChannelsFile};
pub use describe::DescribeOps;
pub use discover::{Discovered, MIN_GUIX_VERSION_DATE};
pub use error::{GuixError, PolkitFailure};
pub use gc::{ByteSize, GcOps, GcOptions};
pub use installed::{InstalledOps, UNKNOWN_BUCKET};
pub use operation::{CancelHandle, EventStream, Operation};
pub use options::{BuildOptions, Privilege};
pub use package::{PackageOps, SearchFastResult, DEFAULT_SEARCH_LIMIT};
pub use parsers::sexp::{parse_channels_list, ChannelsList};
pub use pull::{PullOps, SystemPullOptions};
pub use repl::Repl;
pub use retry::{run_with_retry, RetryPolicy};
pub use sandbox::{SandboxInfo, SandboxPolicy, SandboxVariant};
pub use shell::{ShellBuilder, ShellOps};
pub use system::{
    auth_agent_present, InitOptions, ReconfigureOptions, SystemOps, CURRENT_SYSTEM_CONFIG,
};
pub use system_channels::{BaselineSource, SystemBaseline};
pub use types::{
    Channel, Generation, InstalledPackage, KnownBug, PackageDetail, PackageSummary, ProgressEvent,
    ProgressStream,
};

#[doc(hidden)]
pub mod __test_support {
    use std::path::PathBuf;
    use std::time::Duration;

    use tokio::process::Command;

    use crate::error::GuixError;
    use crate::new_repl_cell;
    use crate::operation::{spawn_operation_with, ExitClassifier, Operation, ShadowLine};
    use crate::pull::PullOps;
    use crate::system::SystemOps;
    #[cfg(test)]
    use crate::types::{ProgressEvent, ProgressStream};
    use crate::{Guix, Repl};

    pub fn operation_from_command(cmd: Command) -> Result<Operation, GuixError> {
        crate::operation::spawn_operation(cmd)
    }

    /// The lines `op` prints on stdout, joined with newlines.
    #[cfg(test)]
    pub(crate) async fn stdout_of(mut op: Operation) -> String {
        use futures_util::StreamExt;

        let mut lines = Vec::new();
        while let Some(batch) = op.events.next().await {
            for event in batch {
                if let ProgressEvent::Line {
                    stream: ProgressStream::Stdout,
                    text,
                    ..
                } = event
                {
                    lines.push(text);
                }
            }
        }
        lines.join("\n")
    }

    pub fn pkexec_operation_from_command(cmd: Command) -> Result<Operation, GuixError> {
        spawn_operation_with(cmd, ExitClassifier::Pkexec)
    }

    pub fn repl_operation(guix: &Guix, module: &str, call: &str) -> Result<Operation, GuixError> {
        let payload = crate::repl::op::status_payload(module, call);
        crate::repl::op::spawn_repl_op(guix.binary_path(), &payload, ShadowLine::Ignore)
    }

    pub fn system_ops() -> SystemOps {
        SystemOps::new_for_tests()
    }

    pub fn guix_with_binary(binary: PathBuf) -> Guix {
        Guix {
            binary,
            version: "0".into(),
            profile: None,
            repl: new_repl_cell(),
            repl_timeout: Duration::from_secs(30),
        }
    }

    /// Evaluates `form` as a search, which [`Repl::interrupt`] can stop.
    pub async fn search_eval(
        repl: &Repl,
        modules: &[&str],
        form: &str,
    ) -> Result<lexpr::Value, GuixError> {
        repl.eval_search(modules, form).await
    }

    pub fn pull_ops_with_fake_binary() -> PullOps {
        PullOps::new(guix_with_binary(PathBuf::from("/nonexistent/fake-guix")))
    }
}

pub const DEFAULT_REPL_TIMEOUT: Duration = Duration::from_secs(30);

/// Construct via [`Guix::discover`].
#[derive(Clone)]
pub struct Guix {
    binary: PathBuf,
    version: String,
    profile: Option<PathBuf>,
    /// Boxed in a `Mutex` so [`Guix::refresh_repl`] can swap the whole
    /// cell atomically after a `guix pull`; the actor caches the pre-pull
    /// `(gnu packages …)` graph and can't hot-reload it.
    repl: Arc<std::sync::Mutex<Arc<tokio::sync::OnceCell<Repl>>>>,
    repl_timeout: Duration,
}

fn new_repl_cell() -> Arc<std::sync::Mutex<Arc<tokio::sync::OnceCell<Repl>>>> {
    Arc::new(std::sync::Mutex::new(
        Arc::new(tokio::sync::OnceCell::new()),
    ))
}

impl Guix {
    pub async fn discover() -> Result<Self, GuixError> {
        let d = discover::discover().await?;
        Ok(Self {
            binary: d.binary,
            version: d.version,
            profile: None,
            repl: new_repl_cell(),
            repl_timeout: DEFAULT_REPL_TIMEOUT,
        })
    }

    /// Re-resolves the binary: a first `guix pull` creates
    /// `~/.config/guix/current`, which then takes over from the system guix.
    pub fn rebind(&mut self) {
        if let Ok(binary) = discover::resolve_binary() {
            if binary != self.binary {
                self.binary = binary;
                self.repl = new_repl_cell();
            }
        }
    }

    pub fn with_profile(mut self, profile: impl Into<PathBuf>) -> Self {
        self.profile = Some(profile.into());
        self
    }

    /// Must be called before the first `repl()` — the cached actor
    /// keeps the existing timeout otherwise.
    pub fn with_repl_timeout(mut self, timeout: Duration) -> Self {
        self.repl_timeout = timeout;
        self
    }

    pub fn binary(&self) -> &Path {
        &self.binary
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn package(&self) -> PackageOps {
        PackageOps::new(self.clone())
    }

    pub fn describe(&self) -> DescribeOps {
        DescribeOps {
            binary: self.binary.clone(),
            profile: self.profile.clone(),
        }
    }

    /// The `pkexec` path targets `/run/current-system/profile/bin/guix`;
    /// `self.binary` is threaded for the already-root (installer) path.
    pub fn system(&self) -> SystemOps {
        SystemOps::new(self.binary.clone())
    }

    /// The `pkexec` path targets `/run/current-system/profile/bin/guix`;
    /// `self.binary` is threaded for the already-root (installer) path.
    pub fn archive(&self) -> ArchiveOps {
        ArchiveOps::new(self.binary.clone())
    }

    pub fn pull(&self) -> PullOps {
        PullOps::new(self.clone())
    }

    pub fn installed(&self) -> InstalledOps {
        InstalledOps::new(self.clone())
    }

    pub fn gc(&self) -> GcOps {
        GcOps::new(self.clone())
    }

    pub fn shell(&self) -> ShellOps {
        ShellOps::new(self.clone())
    }

    pub fn build(&self) -> BuildOps {
        BuildOps::new(self.clone())
    }

    /// The cached REPL, or a new one if there is none or it has ended.
    pub async fn repl(&self) -> Result<Repl, GuixError> {
        let binary = self.binary.clone();
        let timeout = self.repl_timeout;
        let cell = {
            let mut guard = self
                .repl
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.get().is_some_and(Repl::is_closed) {
                *guard = Arc::new(tokio::sync::OnceCell::new());
            }
            guard.clone()
        };
        let r = cell
            .get_or_try_init(|| async move { Repl::spawn(binary, timeout) })
            .await?;
        Ok(r.clone())
    }

    /// Returns `None` if [`Guix::repl`] hasn't completed yet — lets sync
    /// contexts fire-and-forget `interrupt()` without spawning.
    pub fn repl_if_ready(&self) -> Option<Repl> {
        self.repl
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get()
            .cloned()
    }

    /// Discard the cached search REPL so the next [`Guix::repl`] spawns a
    /// fresh actor against the current profile. Call after a user `guix
    /// pull`: the live actor loaded `(gnu packages …)` for the pre-pull
    /// channel set and Guile won't hot-reload it, so newly added/removed
    /// channels stay invisible to search until the actor is replaced.
    /// In-flight `Repl` clones keep the old process alive until they
    /// finish, then it is reaped (`kill_on_drop`).
    pub fn refresh_repl(&self) {
        let mut guard = self
            .repl
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = Arc::new(tokio::sync::OnceCell::new());
    }

    pub fn system_profile_path() -> PathBuf {
        PathBuf::from(format!("{}/system", system::GUIX_PROFILES_ROOT))
    }

    pub(crate) fn binary_path(&self) -> &Path {
        &self.binary
    }

    pub(crate) fn profile_path(&self) -> Option<&Path> {
        self.profile.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_profile_path_layout() {
        assert_eq!(
            Guix::system_profile_path(),
            PathBuf::from("/var/guix/profiles/system")
        );
    }
}
