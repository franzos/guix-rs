//! GUI-side i18n shim over [`libguix::progress`] — the state machine lives
//! in the lib; here we map [`Stage`] / [`Failure`] to translated strings.

pub use libguix::progress::{BuildStatus, Failure, Stage, Summary as ProgressSummary};

use crate::operation_subscription::OpKind;

pub trait StageLabel {
    fn label(self) -> String;
}

impl StageLabel for Stage {
    fn label(self) -> String {
        match self {
            Stage::Starting => crate::t!("stage-starting"),
            Stage::ChannelUpdate => crate::t!("stage-channel-update"),
            Stage::ComputingDeriv => crate::t!("stage-computing-deriv"),
            Stage::Downloading => crate::t!("stage-downloading"),
            Stage::Building => crate::t!("stage-building"),
            Stage::Profile => crate::t!("stage-profile"),
            Stage::Done => crate::t!("stage-done"),
            Stage::Failed => crate::t!("stage-failed"),
        }
    }
}

/// `pkexec` exits with 126 or 127 for a cancelled prompt and for refused access; agents differ on which.
pub fn auth_refused(kind: OpKind, code: Option<i32>) -> bool {
    matches!(kind, OpKind::Reconfigure | OpKind::SystemPull) && matches!(code, Some(126 | 127))
}

pub fn result_text(kind: OpKind, failure: Option<&Failure>, code: Option<i32>) -> String {
    if auth_refused(kind, code) {
        return crate::t!("app-auth-refused");
    }
    match (failure, code) {
        (Some(f), _) => failure_text(f),
        (None, Some(0)) => crate::t!("app-done"),
        (None, Some(code)) => crate::t!("app-failed-exit", code = code),
        (None, None) => crate::t!("app-ended-no-summary"),
    }
}

pub fn failure_text(f: &Failure) -> String {
    match f {
        Failure::Exit { code } => {
            let code: i32 = *code;
            crate::t!("app-failed-exit", code = code)
        }
        Failure::Build {
            name,
            log_path: Some(log),
        } => crate::t!(
            "stage-build-failed-log",
            name = name.clone(),
            log = log.clone()
        ),
        Failure::Build {
            name,
            log_path: None,
        } => crate::t!("stage-build-failed", name = name.clone()),
    }
}
