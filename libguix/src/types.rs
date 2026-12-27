//! Public data types.

use std::path::PathBuf;

use crate::sandbox::{SandboxInfo, SandboxVariant};

/// Empty strings rather than `Option` — these are display fields.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct PackageSummary {
    pub name: String,
    pub version: String,
    pub synopsis: String,
    pub description: String,
    pub homepage: String,
    pub license: String,
    pub outputs: Vec<String>,
    pub sandbox: Option<SandboxVariant>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PackageDetail {
    pub name: String,
    pub version: String,
    pub synopsis: String,
    pub description: String,
    pub homepage: Option<String>,
    pub license: Option<String>,
    pub location: Option<String>,
    pub outputs: Vec<String>,
    pub systems: Vec<String>,
    pub dependencies: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct InstalledPackage {
    pub name: String,
    pub version: String,
    pub output: String,
    pub store_path: PathBuf,
    pub sandbox: Option<SandboxInfo>,
}

impl InstalledPackage {
    /// `name:output`.
    pub fn spec(&self) -> String {
        format!("{}:{}", self.name, self.output)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Generation {
    pub number: u32,
    pub date: String,
    pub current: bool,
    pub packages: Vec<InstalledPackage>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Channel {
    pub name: String,
    pub url: String,
    pub branch: Option<String>,
    pub commit: Option<String>,
    pub introduction_commit: Option<String>,
    pub introduction_fingerprint: Option<String>,
}

impl Channel {
    /// Returns a copy with the commit pin removed so the channel tracks
    /// its branch. Used when materializing commit-pinned provenance
    /// channels into a user-editable channels.scm.
    pub fn without_commit(mut self) -> Self {
        self.commit = None;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_commit_clears_only_the_commit() {
        let ch = Channel {
            name: "pantherx".into(),
            url: "https://codeberg.org/gofranz/panther.git".into(),
            branch: Some("master".into()),
            commit: Some("deadbeef".into()),
            introduction_commit: Some("54b4".into()),
            introduction_fingerprint: Some("A36A".into()),
        };
        let stripped = ch.clone().without_commit();
        assert_eq!(stripped.commit, None);
        assert_eq!(stripped.branch, ch.branch);
        assert_eq!(stripped.introduction_commit, ch.introduction_commit);
        assert_eq!(stripped.name, ch.name);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProgressStream {
    Stdout,
    Stderr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum KnownBug {
    /// <https://issues.guix.gnu.org/74396>.
    ChannelShadow74396,
}

impl KnownBug {
    pub fn url(self) -> &'static str {
        match self {
            KnownBug::ChannelShadow74396 => "https://issues.guix.gnu.org/74396",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum ProgressEvent {
    /// `redraw: true` ↔ `\r`-terminated upstream — replace, don't append.
    Line {
        stream: ProgressStream,
        text: String,
        redraw: bool,
    },

    SubstituteLookup {
        url: String,
        percent: f32,
    },

    SubstituteDownload {
        item: String,
        bytes_done: u64,
        bytes_total: Option<u64>,
    },

    /// Only emitted from the REPL fd-3 stream — the stderr path has no equivalent.
    SubstituteDownloadDone {
        item: String,
        bytes_total: Option<u64>,
    },

    BuildStart {
        drv: String,
    },

    BuildPhase {
        drv: Option<String>,
        phase: String,
    },

    BuildDone {
        drv: String,
    },

    BuildFailed {
        drv: String,
        log_path: Option<String>,
    },

    WouldDownload {
        bytes: u64,
        items: Vec<String>,
    },

    WouldBuild {
        bytes: u64,
        items: Vec<String>,
    },

    StorePathListed {
        path: String,
    },

    PullComputingDerivation {
        system: String,
    },

    DryRunHeader {
        text: String,
    },

    KnownBug(KnownBug),

    /// Synthesised at end-of-stream. Always the final event.
    ExitSummary {
        code: i32,
        duration_secs: f64,
    },
}
