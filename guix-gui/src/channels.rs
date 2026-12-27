//! Channels tab state and helpers.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use libguix::{
    Channel, ChannelOp, ChannelsError, ChannelsFile, InstalledPackage, KnownBug, Repl,
    SystemBaseline,
};

use guix_gui::discovery::{DiscoveredChannel, DiscoveredPackage, Discovery};

/// Bundles the parsed `ChannelsFile` with the `.bak` probe so the view
/// never has to `stat(2)` from inside `view()`.
#[derive(Debug, Clone)]
pub struct ChannelsFileLoad {
    pub file: ChannelsFile,
    pub backup_path: Option<PathBuf>,
    /// `None` when the system's file can't be read.
    pub baseline: Option<SystemBaseline>,
}

/// Carrying `Missing` separately from `Failed` lets the view render
/// the empty-state without substring-matching the error text.
#[derive(Debug, Clone)]
pub enum ChannelsFileLoadOutcome {
    Loaded(ChannelsFileLoad),
    Missing,
    Failed(String),
}

/// A channels apply either writes a new file, or (when removing the last
/// channel that /etc doesn't have as well) deletes the default user file so
/// guix pull self-heals to /etc.
#[derive(Debug, Clone)]
pub enum ApplyOutcome {
    Written(ChannelsFileLoad),
    RevertedToBaseline,
}

#[derive(Default)]
pub struct ChannelsState {
    pub file: Option<ChannelsFile>,
    /// System baseline, loaded alongside `file`; channels found here are read-only.
    pub baseline: Option<SystemBaseline>,
    pub loading: bool,
    pub saving: bool,
    pub error: Option<String>,
    pub add_form: AddChannelForm,
    pub last_message: Option<String>,
    pub validation_message: Option<String>,
    pub pending_remove: Option<String>,
    /// Probed during the same async load that produces `file`, so the
    /// view never has to `stat(2)`.
    pub backup_path: Option<PathBuf>,
    pub pending_restore: bool,
    /// Only rendered when `Settings::discovery_enabled` — strictly
    /// opt-in. Not persisted across restarts.
    pub sub_mode: ChannelsSubMode,
    /// `None` while the discovery toggle is off (no HTTP client, no
    /// allocations). Built on first transition into Discover.
    pub discovery: Option<Discovery>,
    pub discover_channels: Vec<DiscoveredChannel>,
    pub discover_channels_loading: bool,
    pub discover_query: String,
    pub discover_query_seq: u64,
    pub discover_packages: Vec<DiscoveredPackage>,
    pub discover_packages_loading: bool,
    pub discover_error: Option<String>,
    pub discover_pending_add: Option<Channel>,
    /// Paired with `discover_pending_add` — when set, the post-apply
    /// toast offers the combined "Pull, then install <pkg>" CTA.
    pub discover_pending_install: Option<String>,
    pub post_apply_install_prompt: Option<String>,
    /// Package to install after a channels-tab user pull succeeds.
    /// Cleared on pull completion regardless of outcome — failure
    /// surfaces the rollback offer and never auto-installs.
    pub pending_install: Option<String>,
    /// Marks the next `OpKind::Pull` completion as belonging to a
    /// channels-tab edit so a non-zero exit can surface the rollback.
    pub pending_pull_after_write: bool,
    pub rollback_offer: Option<RollbackOffer>,
    /// `Some(empty)` means the lookup failed — we keep the empty map so
    /// repaints don't re-fetch. Invalidated on Install/Remove/Upgrade.
    pub installed_by_channel: Option<HashMap<String, Vec<InstalledPackage>>>,
    /// Race guard — true between dispatch and reply so a second
    /// concurrent trigger doesn't queue.
    pub installed_by_channel_loading: bool,
}

/// Offered after a failed pull. A successful edit or restore replaces the
/// `.bak`, so either one clears the offer.
#[derive(Debug, Clone)]
pub struct RollbackOffer {
    pub backup_path: Option<PathBuf>,
    pub bug: Option<KnownBug>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChannelsSubMode {
    #[default]
    Installed,
    Discover,
}

#[derive(Default)]
pub struct AddChannelForm {
    pub name: String,
    pub url: String,
    pub branch: String,
    pub commit: String,
    pub intro_commit: String,
    pub intro_fpr: String,
}

impl AddChannelForm {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn to_channel(&self) -> Result<Channel, String> {
        let name = self.name.trim();
        let url = self.url.trim();
        let intro_commit = self.intro_commit.trim();
        let intro_fpr = self.intro_fpr.trim();
        if name.is_empty() {
            return Err(crate::t!("channels-form-name-required"));
        }
        if url.is_empty() {
            return Err(crate::t!("channels-form-url-required"));
        }
        if intro_commit.is_empty() || intro_fpr.is_empty() {
            return Err(crate::t!("channels-form-intro-required"));
        }
        let opt = |s: &String| {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_owned())
            }
        };
        Ok(Channel {
            name: name.to_owned(),
            url: url.to_owned(),
            branch: opt(&self.branch),
            commit: opt(&self.commit),
            introduction_commit: Some(intro_commit.to_owned()),
            introduction_fingerprint: Some(intro_fpr.to_owned()),
        })
    }
}

pub fn describe_channels_error(e: &ChannelsError) -> String {
    match e {
        ChannelsError::FileNotFound { .. } => crate::t!("channels-no-file-loaded"),
        ChannelsError::StoreManaged { path } => crate::t!(
            "channels-store-managed-error",
            path = path.display().to_string()
        ),
        e => e.to_string(),
    }
}

/// `Missing` after a write is itself an error — the file we just wrote
/// shouldn't be absent.
pub fn outcome_to_result(o: ChannelsFileLoadOutcome) -> Result<ChannelsFileLoad, String> {
    match o {
        ChannelsFileLoadOutcome::Loaded(load) => Ok(load),
        ChannelsFileLoadOutcome::Missing => Err(crate::t!("channels-vanished-after-write")),
        ChannelsFileLoadOutcome::Failed(e) => Err(e),
    }
}

/// Reads the file and probes the `.bak` sibling in the same async task
/// so the view never `stat`s from `view()`.
pub async fn load_channels_file(path_override: Option<PathBuf>) -> ChannelsFileLoadOutcome {
    let file = match ChannelsFile::read(path_override.as_deref()).await {
        Ok(f) => f,
        Err(ChannelsError::FileNotFound { .. }) => return ChannelsFileLoadOutcome::Missing,
        Err(e) => return ChannelsFileLoadOutcome::Failed(describe_channels_error(&e)),
    };
    let baseline = SystemBaseline::read(None, None)
        .await
        .inspect_err(|e| tracing::warn!("system channels unreadable: {e}"))
        .ok();
    ChannelsFileLoadOutcome::Loaded(ChannelsFileLoad {
        backup_path: existing_backup(&file).await,
        file,
        baseline,
    })
}

async fn existing_backup(file: &ChannelsFile) -> Option<PathBuf> {
    let bak = file.backup_path();
    tokio::fs::metadata(&bak).await.is_ok().then_some(bak)
}

/// Applies `op` to the file on disk; nothing is written unless the result
/// parses.
pub async fn apply_edit(
    repl: &Repl,
    path_override: Option<&Path>,
    op: ChannelOp,
) -> Result<ApplyOutcome, ChannelsError> {
    let baseline = SystemBaseline::read(None, None).await?;
    let file = ChannelsFile::read_for_edit(path_override, &baseline, &op).await?;
    let new_source = file.apply(repl, op.clone()).await?;
    ChannelsFile::validate(repl, &new_source).await?;
    let overridden = path_override.is_some();
    Ok(
        match file
            .commit_edit(&op, &new_source, &baseline, overridden)
            .await?
        {
            Some(file) => ApplyOutcome::Written(ChannelsFileLoad {
                backup_path: existing_backup(&file).await,
                file,
                baseline: Some(baseline),
            }),
            None => ApplyOutcome::RevertedToBaseline,
        },
    )
}

/// Writes the content of `bak` over `file`; the replaced content becomes the
/// new `.bak`.
pub async fn restore_backup(file: &ChannelsFile, bak: &Path) -> Result<(), String> {
    let content = tokio::fs::read_to_string(bak)
        .await
        .map_err(|e| e.to_string())?;
    file.write_atomic(&content)
        .await
        .map_err(|e| describe_channels_error(&e))
}

/// A file channel is "system" (read-only) when the baseline has the same name and URL; unknown baseline (None) means treat everything as user's.
pub fn is_system_channel(baseline: Option<&SystemBaseline>, channel: &Channel) -> bool {
    baseline.is_some_and(|b| {
        b.channels
            .iter()
            .any(|c| c.name == channel.name && bare_url(&c.url) == bare_url(&channel.url))
    })
}

fn bare_url(url: &str) -> &str {
    let url = url.strip_suffix('/').unwrap_or(url);
    url.strip_suffix(".git").unwrap_or(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn system_row_needs_matching_url() {
        let dir = tempfile::tempdir().expect("tempdir");
        let etc = dir.path().join("etc.scm");
        std::fs::write(
            &etc,
            r#"(list (channel (name 'guix) (url "https://git.guix.gnu.org/guix.git")))"#,
        )
        .expect("write etc");
        let baseline = SystemBaseline::read(Some(&etc), None)
            .await
            .expect("baseline");
        let channel = |name: &str, url: &str| Channel {
            name: name.into(),
            url: url.into(),
            branch: None,
            commit: None,
            introduction_commit: None,
            introduction_fingerprint: None,
        };
        let is_system =
            |name: &str, url: &str| is_system_channel(Some(&baseline), &channel(name, url));

        for url in [
            "https://git.guix.gnu.org/guix.git",
            "https://git.guix.gnu.org/guix",
            "https://git.guix.gnu.org/guix/",
            "https://git.guix.gnu.org/guix.git/",
        ] {
            assert!(is_system("guix", url), "{url}");
        }
        assert!(!is_system("guix", "https://example.org/guix.git"));
        assert!(!is_system("other", "https://git.guix.gnu.org/guix.git"));
        assert!(!is_system_channel(
            None,
            &channel("guix", "https://git.guix.gnu.org/guix.git")
        ));
    }

    #[tokio::test]
    async fn restore_refuses_a_symlink() {
        let dir = tempfile::tempdir().expect("tempdir");
        let real = dir.path().join("dotfiles.scm");
        std::fs::write(&real, "(cons* %default-channels)").expect("write");
        let link = dir.path().join("channels.scm");
        std::os::unix::fs::symlink(&real, &link).expect("symlink");
        let file = ChannelsFile::read(Some(&link)).await.expect("read");
        let bak = file.backup_path();
        std::fs::write(&bak, "(list)").expect("write bak");

        restore_backup(&file, &bak)
            .await
            .expect_err("expected refusal");

        assert_eq!(std::fs::read_link(&link).expect("still a link"), real);
        assert_eq!(std::fs::read_to_string(&bak).expect("bak"), "(list)");
    }

    #[tokio::test]
    async fn restore_swaps_file_and_backup() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("channels.scm");
        std::fs::write(&path, "(cons* %default-channels)").expect("write");
        let file = ChannelsFile::read(Some(&path)).await.expect("read");
        let bak = file.backup_path();
        std::fs::write(&bak, "(list)").expect("write bak");

        restore_backup(&file, &bak).await.expect("restore");

        assert_eq!(std::fs::read_to_string(&path).expect("file"), "(list)");
        assert_eq!(
            std::fs::read_to_string(&bak).expect("bak"),
            "(cons* %default-channels)"
        );
    }
}
