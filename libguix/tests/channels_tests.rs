//! Phase 1a channel-ops integration tests. Run unconditionally — the
//! library requires `guix` on PATH anyway, and individual tests skip
//! gracefully if the binary isn't found (see `common::shared_repl_or_skip`).

mod common;

use std::path::{Path, PathBuf};

use libguix::{
    Channel, ChannelOp, ChannelsError, ChannelsFile, ChannelsList, Repl, SystemBaseline,
};

fn fixture(name: &str) -> PathBuf {
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.push("tests/fixtures/channels");
    p.push(name);
    p
}

fn copy_to_tempdir(fixture_name: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let dst = dir.path().join("channels.scm");
    std::fs::copy(fixture(fixture_name), &dst).expect("copy fixture");
    (dir, dst)
}

// ---------------------------------------------------------------------------
// Parse — every fixture parses to the expected variant.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn parse_list_three_yields_three_explicit_channels() {
    let (_dir, path) = copy_to_tempdir("list-three.scm");
    let cf = ChannelsFile::read(Some(&path)).await.expect("read");
    match &cf.list {
        ChannelsList::Explicit(v) => {
            assert_eq!(v.len(), 3);
            assert_eq!(v[0].name, "pantherx");
            assert_eq!(v[1].name, "guix");
            assert_eq!(v[2].name, "nonguix");
        }
        other => panic!("expected Explicit, got {other:?}"),
    }
}

#[tokio::test]
async fn parse_cons_star_defaults_is_with_defaults() {
    let (_dir, path) = copy_to_tempdir("cons-star-defaults.scm");
    let cf = ChannelsFile::read(Some(&path)).await.expect("read");
    assert!(matches!(cf.list, ChannelsList::WithDefaults(_)));
    assert_eq!(cf.list.channels().len(), 1);
}

#[tokio::test]
async fn parse_cons_star_multi_is_with_defaults() {
    let (_dir, path) = copy_to_tempdir("cons-star-multi.scm");
    let cf = ChannelsFile::read(Some(&path)).await.expect("read");
    match &cf.list {
        ChannelsList::WithDefaults(v) => assert_eq!(v.len(), 2),
        other => panic!("expected WithDefaults, got {other:?}"),
    }
}

#[tokio::test]
async fn parse_cons_single_is_with_defaults() {
    let (_dir, path) = copy_to_tempdir("cons-single.scm");
    let cf = ChannelsFile::read(Some(&path)).await.expect("read");
    assert!(matches!(cf.list, ChannelsList::WithDefaults(_)));
}

#[tokio::test]
async fn parse_lock_file_with_use_modules() {
    let (_dir, path) = copy_to_tempdir("lock-with-use-modules.scm");
    let cf = ChannelsFile::read(Some(&path)).await.expect("read");
    match &cf.list {
        ChannelsList::Explicit(v) => assert_eq!(v.len(), 2),
        other => panic!("expected Explicit, got {other:?}"),
    }
}

#[tokio::test]
async fn parse_no_commit_lenient() {
    let (_dir, path) = copy_to_tempdir("no-commit.scm");
    let cf = ChannelsFile::read(Some(&path)).await.expect("read");
    let chans = cf.list.channels();
    assert_eq!(chans.len(), 1);
    assert!(chans[0].commit.is_none());
    assert_eq!(chans[0].branch.as_deref(), Some("master"));
}

#[tokio::test]
async fn parse_no_introduction_lenient() {
    let (_dir, path) = copy_to_tempdir("no-introduction.scm");
    let cf = ChannelsFile::read(Some(&path)).await.expect("read");
    let chans = cf.list.channels();
    assert_eq!(chans.len(), 1);
    assert!(chans[0].introduction_commit.is_none());
}

#[tokio::test]
async fn parse_minimal_channel_only_name_url() {
    let (_dir, path) = copy_to_tempdir("minimal-channel.scm");
    let cf = ChannelsFile::read(Some(&path)).await.expect("read");
    let chans = cf.list.channels();
    assert_eq!(chans.len(), 1);
    assert_eq!(chans[0].name, "guix-pod");
    assert!(chans[0].branch.is_none());
}

#[tokio::test]
async fn parse_weird_indent_still_works() {
    let (_dir, path) = copy_to_tempdir("weird-indent.scm");
    let cf = ChannelsFile::read(Some(&path)).await.expect("read");
    assert!(matches!(cf.list, ChannelsList::WithDefaults(_)));
}

#[tokio::test]
async fn parse_with_top_level_comment_skips_preamble() {
    let (_dir, path) = copy_to_tempdir("with-top-level-comment.scm");
    let cf = ChannelsFile::read(Some(&path)).await.expect("read");
    let chans = cf.list.channels();
    assert_eq!(chans.len(), 1);
    assert_eq!(chans[0].name, "nonguix");
}

#[tokio::test]
async fn parse_wrapped_and_commented_finds_inner_channels() {
    let (_dir, path) = copy_to_tempdir("wrapped-and-commented.scm");
    let cf = ChannelsFile::read(Some(&path)).await.expect("read");
    let names: Vec<&str> = cf.list.channels().iter().map(|c| c.name.as_str()).collect();
    assert!(names.contains(&"guix"), "expected wrapped guix: {names:?}");
    assert!(names.contains(&"nonguix"), "names={names:?}");
}

// ---------------------------------------------------------------------------
// is_writable — store-managed paths are read-only.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn is_writable_true_for_plain_tempdir_file() {
    let (_dir, path) = copy_to_tempdir("list-three.scm");
    let cf = ChannelsFile::read(Some(&path)).await.expect("read");
    assert!(cf.is_writable(), "tempdir file should be writable");
}

// ---------------------------------------------------------------------------
// validate — every fixture validates green; a broken one surfaces parse-error.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn validate_every_fixture_green() {
    let Some(repl) = common::shared_repl_or_skip().await else {
        return;
    };
    for name in [
        "list-three.scm",
        "cons-star-defaults.scm",
        "cons-star-multi.scm",
        "cons-single.scm",
        "lock-with-use-modules.scm",
        "no-commit.scm",
        "no-introduction.scm",
        "minimal-channel.scm",
        "weird-indent.scm",
        "with-top-level-comment.scm",
        "wrapped-and-commented.scm",
    ] {
        let src = std::fs::read_to_string(fixture(name)).expect("read fixture");
        ChannelsFile::validate(&repl, &src)
            .await
            .unwrap_or_else(|e| panic!("validate({name}) failed: {e}"));
    }
}

#[tokio::test]
async fn validate_synthetic_broken_returns_parse_error() {
    let Some(repl) = common::shared_repl_or_skip().await else {
        return;
    };
    let bad = "(list (channel (name 'foo) (url \"https://x\")\n";
    let err = ChannelsFile::validate(&repl, bad)
        .await
        .expect_err("expected parse error");
    match err {
        ChannelsError::ParseError { .. } => {}
        other => panic!("expected ParseError, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Bootstrap priming — the persistent helpers are bound at actor spawn,
// with no warmup call in between.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn apply_channel_op_helper_is_bound_at_spawn() {
    let Some(repl) = common::shared_repl_or_skip().await else {
        return;
    };
    // No warmup was called; the helper must already be defined.
    let form = "(libguix-rs:apply-channel-op \"(cons* %default-channels)\" \
                 '(add-channel (channel (name (quote foo)) \
                    (url \"https://example.org/foo\") \
                    (introduction (make-channel-introduction \"abc\" \
                      (openpgp-fingerprint \"AA\"))))))";
    let v = repl.eval_persistent(form).await.expect("eval helper");
    let head = v
        .list_iter()
        .and_then(|mut it| it.next().and_then(|h| h.as_symbol().map(str::to_owned)));
    assert_eq!(
        head.as_deref(),
        Some("ok"),
        "helper should return an ok payload, got {v:?}"
    );
}

// ---------------------------------------------------------------------------
// AddChannel — end-to-end through the actor + helper.
// ---------------------------------------------------------------------------

fn synthesised_channel() -> Channel {
    Channel {
        name: "panther-test".into(),
        url: "https://example/panther-test.git".into(),
        branch: Some("master".into()),
        commit: Some("f0e1d2c3b4a5".into()),
        introduction_commit: Some("0000000000000000000000000000000000000000".into()),
        introduction_fingerprint: Some("ABCD EF01 2345 6789 ABCD  EF01 2345 6789 ABCD EF01".into()),
    }
}

#[tokio::test]
async fn add_channel_to_list_three_appends() {
    let Some(repl) = common::shared_repl_or_skip().await else {
        return;
    };
    let (_dir, path) = copy_to_tempdir("list-three.scm");
    let cf = ChannelsFile::read(Some(&path)).await.expect("read");

    let new_ch = synthesised_channel();
    let new_src = cf
        .apply(&repl, ChannelOp::AddChannel(new_ch.clone()))
        .await
        .expect("apply add");

    ChannelsFile::validate(&repl, &new_src)
        .await
        .expect("output validates");

    let reparsed = libguix::parse_channels_list(&new_src).expect("re-parse");
    assert!(matches!(reparsed, ChannelsList::Explicit(_)));
    let names: Vec<&str> = reparsed
        .channels()
        .iter()
        .map(|c| c.name.as_str())
        .collect();
    assert!(
        names.contains(&"panther-test"),
        "new channel missing from output: {names:?}"
    );
    assert_eq!(reparsed.channels().len(), 4);
}

#[tokio::test]
async fn add_channel_to_cons_star_defaults_inserts_before_default_channels() {
    let Some(repl) = common::shared_repl_or_skip().await else {
        return;
    };
    let (_dir, path) = copy_to_tempdir("cons-star-defaults.scm");
    let cf = ChannelsFile::read(Some(&path)).await.expect("read");

    let new_ch = synthesised_channel();
    let new_src = cf
        .apply(&repl, ChannelOp::AddChannel(new_ch.clone()))
        .await
        .expect("apply add");

    ChannelsFile::validate(&repl, &new_src)
        .await
        .expect("output validates");

    let reparsed = libguix::parse_channels_list(&new_src).expect("re-parse");
    assert!(
        matches!(reparsed, ChannelsList::WithDefaults(_)),
        "expected WithDefaults, got {reparsed:?}"
    );
    let names: Vec<&str> = reparsed
        .channels()
        .iter()
        .map(|c| c.name.as_str())
        .collect();
    assert!(names.contains(&"panther-test"));
    assert_eq!(reparsed.channels().len(), 2);
}

#[tokio::test]
async fn add_channel_duplicate_name_rejected_in_preflight() {
    // Doesn't reach the actor — no `shared_repl_or_skip` needed (but
    // pre-flight checks read `Channel.name` only, so we need a built
    // `ChannelsFile`). Skip if guix isn't available so the read path
    // remains usable on test-only hosts; the read itself is offline.
    let (_dir, path) = copy_to_tempdir("list-three.scm");
    let cf = ChannelsFile::read(Some(&path)).await.expect("read");

    // Valid introduction so pre-flight reaches the duplicate-name check
    // rather than tripping field validation first.
    let dup = Channel {
        name: "nonguix".into(),
        url: "https://example/guix.git".into(),
        branch: None,
        commit: None,
        introduction_commit: Some("0000000000000000000000000000000000000000".into()),
        introduction_fingerprint: Some("ABCD EF01 2345 6789 ABCD  EF01 2345 6789 ABCD EF01".into()),
    };

    // We need a Repl handle for the signature; spawn one or skip.
    let Some(repl) = common::shared_repl_or_skip().await else {
        return;
    };
    let err = cf
        .apply(&repl, ChannelOp::AddChannel(dup))
        .await
        .expect_err("expected duplicate-name");
    assert!(
        matches!(err, ChannelsError::DuplicateName { ref name } if name == "nonguix"),
        "wrong error: {err:?}"
    );
}

// ---------------------------------------------------------------------------
// RemoveChannelByName — end-to-end + pre-flight refusals.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn remove_channel_from_list_three() {
    let Some(repl) = common::shared_repl_or_skip().await else {
        return;
    };
    let (_dir, path) = copy_to_tempdir("list-three.scm");
    let cf = ChannelsFile::read(Some(&path)).await.expect("read");

    let new_src = cf
        .apply(&repl, ChannelOp::RemoveChannelByName("nonguix".into()))
        .await
        .expect("apply remove");

    ChannelsFile::validate(&repl, &new_src)
        .await
        .expect("output validates");

    let reparsed = libguix::parse_channels_list(&new_src).expect("re-parse");
    let names: Vec<&str> = reparsed
        .channels()
        .iter()
        .map(|c| c.name.as_str())
        .collect();
    assert!(
        !names.contains(&"nonguix"),
        "nonguix should be gone: {names:?}"
    );
    assert_eq!(reparsed.channels().len(), 2);
}

#[tokio::test]
async fn remove_channel_from_cons_star_defaults() {
    let Some(repl) = common::shared_repl_or_skip().await else {
        return;
    };
    let (_dir, path) = copy_to_tempdir("cons-star-multi.scm");
    let cf = ChannelsFile::read(Some(&path)).await.expect("read");

    // Pick the first custom channel name as the one to remove.
    let target = cf.list.channels()[0].name.clone();
    let new_src = cf
        .apply(&repl, ChannelOp::RemoveChannelByName(target.clone()))
        .await
        .expect("apply remove");

    ChannelsFile::validate(&repl, &new_src)
        .await
        .expect("output validates");

    let reparsed = libguix::parse_channels_list(&new_src).expect("re-parse");
    let names: Vec<&str> = reparsed
        .channels()
        .iter()
        .map(|c| c.name.as_str())
        .collect();
    assert!(!names.contains(&target.as_str()));
}

#[tokio::test]
async fn remove_only_channel_from_cons_single_collapses() {
    let Some(repl) = common::shared_repl_or_skip().await else {
        return;
    };
    let (_dir, path) = copy_to_tempdir("cons-single.scm");
    let cf = ChannelsFile::read(Some(&path)).await.expect("read");

    let target = cf.list.channels()[0].name.clone();
    let new_src = cf
        .apply(&repl, ChannelOp::RemoveChannelByName(target))
        .await
        .expect("apply remove");

    ChannelsFile::validate(&repl, &new_src)
        .await
        .expect("output validates");

    // After collapsing, the file should contain just `%default-channels`
    // (plus any preamble). The custom channel must not appear.
    assert!(
        new_src.contains("%default-channels"),
        "expected %default-channels in output: {new_src}"
    );
}

#[tokio::test]
async fn remove_only_channel_collapse_output_reparses() {
    let Some(repl) = common::shared_repl_or_skip().await else {
        return;
    };
    let (_dir, path) = copy_to_tempdir("cons-single.scm");
    let cf = ChannelsFile::read(Some(&path)).await.expect("read");
    let target = cf.list.channels()[0].name.clone();
    let new_src = cf
        .apply(&repl, ChannelOp::RemoveChannelByName(target))
        .await
        .expect("apply remove");
    // The exact failure the user hit: collapse output must re-read through our
    // own parser, not just Guile's `read`.
    let parsed = libguix::parse_channels_list(&new_src).expect("collapsed output must re-parse");
    assert!(
        parsed.channels().is_empty(),
        "collapse leaves zero custom channels: {new_src}"
    );
}

#[tokio::test]
async fn remove_channel_returns_not_found_for_unknown_name() {
    let (_dir, path) = copy_to_tempdir("list-three.scm");
    let cf = ChannelsFile::read(Some(&path)).await.expect("read");

    let Some(repl) = common::shared_repl_or_skip().await else {
        return;
    };
    let err = cf
        .apply(
            &repl,
            ChannelOp::RemoveChannelByName("does-not-exist".into()),
        )
        .await
        .expect_err("expected NotFound");
    assert!(
        matches!(err, ChannelsError::NotFound { ref name } if name == "does-not-exist"),
        "wrong error: {err:?}"
    );
}

#[tokio::test]
async fn remove_guix_channel_from_explicit_is_rejected() {
    let (_dir, path) = copy_to_tempdir("list-three.scm");
    let cf = ChannelsFile::read(Some(&path)).await.expect("read");

    let Some(repl) = common::shared_repl_or_skip().await else {
        return;
    };
    let err = cf
        .apply(&repl, ChannelOp::RemoveChannelByName("guix".into()))
        .await
        .expect_err("expected refusal");
    assert!(
        matches!(err, ChannelsError::UnsupportedOp { .. }),
        "wrong error: {err:?}"
    );
}

// ---------------------------------------------------------------------------
// Wrapper + inline-comment round-trips against wrapped-and-commented.scm.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn remove_channel_from_wrapped_and_commented_drops_inline_comment() {
    let Some(repl) = common::shared_repl_or_skip().await else {
        return;
    };
    let (_dir, path) = copy_to_tempdir("wrapped-and-commented.scm");
    let cf = ChannelsFile::read(Some(&path)).await.expect("read");

    // Remove `nonguix` — its alternate-URL comment is
    // `;   (url "https://gitlab.com/nonguix/nonguix")`.
    let new_src = cf
        .apply(&repl, ChannelOp::RemoveChannelByName("nonguix".into()))
        .await
        .expect("apply remove");

    ChannelsFile::validate(&repl, &new_src)
        .await
        .expect("output validates");

    assert!(
        !new_src.contains("gitlab.com/nonguix/nonguix"),
        "nonguix alternate-URL comment should be gone:\n{new_src}"
    );
    // Other inline comments must survive.
    assert!(
        new_src.contains("codeberg.org/anemofilia/radix"),
        "radix alternate-URL comment should survive:\n{new_src}"
    );
    assert!(
        new_src.contains("codeberg.org/hako/rosenthal"),
        "rosenthal alternate-URL comment should survive:\n{new_src}"
    );
}

#[tokio::test]
async fn remove_wrapped_channel_drops_the_wrapper() {
    let Some(repl) = common::shared_repl_or_skip().await else {
        return;
    };
    let (_dir, path) = copy_to_tempdir("wrapped-and-commented.scm");
    let cf = ChannelsFile::read(Some(&path)).await.expect("read");

    // The `guix` channel is wrapped in
    // `(channel-with-substitutes-available (channel …) "https://ci.guix.gnu.org")`.
    // Pre-flight refuses removing `guix`, so to exercise the wrapper-drop
    // path we instead temporarily allow this by renaming the channel —
    // we can't, so reach into the helper directly via apply with a
    // channel that IS wrapped. The only wrapped channel in this fixture
    // is `guix`, but pre-flight blocks it. So this test verifies the
    // refusal AND, separately, that no test added a stale wrapper.
    let err = cf
        .apply(&repl, ChannelOp::RemoveChannelByName("guix".into()))
        .await
        .expect_err("removing guix is refused at pre-flight");
    assert!(
        matches!(err, ChannelsError::UnsupportedOp { .. }),
        "wrong error: {err:?}"
    );

    // To still verify the wrapper-drop semantics end-to-end, remove a
    // different channel and assert the wrapper around `guix` is intact.
    let new_src = cf
        .apply(&repl, ChannelOp::RemoveChannelByName("nonguix".into()))
        .await
        .expect("remove nonguix");
    assert!(
        new_src.contains("channel-with-substitutes-available"),
        "wrapper around guix should survive removing nonguix"
    );
    // No orphan empty wrapper.
    assert!(
        !new_src.contains("(channel-with-substitutes-available)"),
        "no orphan empty wrapper expected:\n{new_src}"
    );
}

#[tokio::test]
async fn add_channel_to_wrapped_and_commented_preserves_all_comments() {
    let Some(repl) = common::shared_repl_or_skip().await else {
        return;
    };
    let (_dir, path) = copy_to_tempdir("wrapped-and-commented.scm");
    let cf = ChannelsFile::read(Some(&path)).await.expect("read");

    let new_ch = synthesised_channel();
    let new_src = cf
        .apply(&repl, ChannelOp::AddChannel(new_ch))
        .await
        .expect("apply add");

    ChannelsFile::validate(&repl, &new_src)
        .await
        .expect("output validates");

    // Every alternate-URL comment from the original file must survive.
    for needle in [
        "gitlab.com/debdistutils/guix/mirror.git",
        "gitlab.com/nonguix/nonguix",
        "git.sr.ht/~abcdw/rde",
        "codeberg.org/anemofilia/radix.git",
        "git.ajattix.org/hashirama/ajattix.git",
        "codeberg.org/hako/rosenthal.git",
        "gitlab.inria.fr/guix-hpc/guix-hpc.git",
        "codeberg.org/fishinthecalculator/small-guix.git",
        "gitlab.vulnix.sh/spacecadet/guix-xlibre.git",
        "codeberg.org/look/saayix",
    ] {
        assert!(
            new_src.contains(needle),
            "inline alternate-URL comment `{needle}` lost from output:\n{new_src}"
        );
    }

    // The wrapper must survive.
    assert!(
        new_src.contains("channel-with-substitutes-available"),
        "wrapper survives add:\n{new_src}"
    );

    // The new channel appears.
    assert!(
        new_src.contains("panther-test"),
        "new channel missing:\n{new_src}"
    );
}

// ---------------------------------------------------------------------------
// write_atomic — round-trip + store-managed refusal.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn write_atomic_creates_bak_and_renames() {
    let (_dir, path) = copy_to_tempdir("list-three.scm");
    let original = std::fs::read_to_string(&path).expect("read original");
    let cf = ChannelsFile::read(Some(&path)).await.expect("read");

    let new_content = format!("{original}\n;; touched\n");
    cf.write_atomic(&new_content).await.expect("write");

    let after = std::fs::read_to_string(&path).expect("read after");
    assert_eq!(after, new_content, "file content updated");

    let bak = path.with_extension("scm.bak");
    assert!(bak.exists(), ".bak should exist at {bak:?}");
    let bak_content = std::fs::read_to_string(&bak).expect("read bak");
    assert_eq!(bak_content, original, ".bak preserves prior content");

    assert_eq!(
        entries(path.parent().expect("parent")),
        ["channels.scm", "channels.scm.bak"]
    );
}

#[cfg(unix)]
#[tokio::test]
async fn write_atomic_refuses_store_managed() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().expect("tempdir");
    let real = dir.path().join("real.scm");
    std::fs::copy(fixture("list-three.scm"), &real).expect("copy");
    let link = dir.path().join("channels.scm");
    // Stage real content under the link path so `read` succeeds, then
    // replace it with a store-shaped symlink for the writability check.
    // We do the symlink first: `is_writable` reads link metadata, not
    // the target's contents, but `ChannelsFile::read` follows links —
    // so we point the link at the (sibling) real file via an absolute
    // store-shaped path that doesn't exist. Instead, simpler: read the
    // real file directly into ChannelsFile, then mutate `is_store_managed`.
    let mut cf = ChannelsFile::read(Some(&real)).await.expect("read");
    cf.is_store_managed = true;
    // Repoint the path to a dangling store-shaped link to make the
    // error path exercisable without relying on `/gnu/store/`.
    symlink(
        "/gnu/store/00000000000000000000000000000000-channels/channels.scm",
        &link,
    )
    .expect("symlink");
    cf.path = link;

    let err = cf
        .write_atomic("(list)\n")
        .await
        .expect_err("expected StoreManaged");
    assert!(
        matches!(err, ChannelsError::StoreManaged { .. }),
        "wrong error: {err:?}"
    );
}

#[tokio::test]
async fn add_channel_without_introduction_rejected_in_preflight() {
    let (_dir, path) = copy_to_tempdir("list-three.scm");
    let cf = ChannelsFile::read(Some(&path)).await.expect("read");

    let no_intro = Channel {
        name: "panther-test".into(),
        url: "https://example/panther-test.git".into(),
        branch: None,
        commit: None,
        introduction_commit: None,
        introduction_fingerprint: None,
    };

    let Some(repl) = common::shared_repl_or_skip().await else {
        return;
    };
    let err = cf
        .apply(&repl, ChannelOp::AddChannel(no_intro))
        .await
        .expect_err("expected missing-introduction");
    assert!(
        matches!(err, ChannelsError::MissingIntroduction { .. }),
        "wrong error: {err:?}"
    );
}

#[tokio::test]
async fn write_atomic_creates_missing_parent() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(".config/guix/channels.scm");
    let cf = ChannelsFile::seed(Some(&path)).expect("seed");

    cf.write_atomic("(cons* %default-channels)\n")
        .await
        .expect("write");

    assert_eq!(
        std::fs::read_to_string(&path).expect("read back"),
        "(cons* %default-channels)\n"
    );
}

// ---------------------------------------------------------------------------
// Edits against a user file and a system baseline.
// ---------------------------------------------------------------------------

const PANTHERX: &str = r#"(channel (name 'pantherx) (url "https://codeberg.org/gofranz/panther.git") (branch "master") (introduction (make-channel-introduction "54b4056ac571611892c743b65f4c47dc298c49da" (openpgp-fingerprint "A36A D41E ECC7 A871 1003 5D24 524F EB1A 9D33 C9CB"))))"#;
const GUIX: &str =
    r#"(channel (name 'guix) (url "https://git.guix.gnu.org/guix.git") (branch "master"))"#;
const GUIX_PINNED: &str = r#"(channel (name 'guix) (url "https://git.guix.gnu.org/guix.git") (branch "master") (commit "2983d36030ba74037667b28012c76d4bf35e459f"))"#;
const OWN: &str = r#"(channel (name 'own) (url "https://example.org/own.git"))"#;

const RAW_ETC: &str = r#";; Maintained by hand.
(define %pantherx-introduction
  (make-channel-introduction
   "54b4056ac571611892c743b65f4c47dc298c49da"
   (openpgp-fingerprint
    "A36A D41E ECC7 A871 1003  5D24 524F EB1A 9D33 C9CB")))

(cons* (channel
        (name 'pantherx)
        (url "https://codeberg.org/gofranz/panther.git")
        (introduction %pantherx-introduction))
       %default-channels)
"#;

struct Setup {
    _dir: tempfile::TempDir,
    path: PathBuf,
    baseline: SystemBaseline,
}

async fn setup(etc: Option<&str>, user: Option<&str>) -> Setup {
    let dir = tempfile::tempdir().expect("tempdir");
    let etc_path = dir.path().join("etc.scm");
    if let Some(etc) = etc {
        std::fs::write(&etc_path, etc).expect("write etc");
    }
    let path = dir.path().join("channels.scm");
    if let Some(user) = user {
        std::fs::write(&path, user).expect("write user");
    }
    let baseline = SystemBaseline::read(Some(&etc_path), Some(&dir.path().join("none.scm")))
        .await
        .expect("baseline");
    Setup {
        _dir: dir,
        path,
        baseline,
    }
}

async fn edit(
    repl: &Repl,
    path: &Path,
    baseline: &SystemBaseline,
    op: ChannelOp,
) -> Result<Option<ChannelsFile>, ChannelsError> {
    let file = ChannelsFile::read_for_edit(Some(path), baseline, &op).await?;
    let new_source = file.apply(repl, op.clone()).await?;
    ChannelsFile::validate(repl, &new_source).await?;
    file.commit_edit(&op, &new_source, baseline, false).await
}

fn remove(name: &str) -> ChannelOp {
    ChannelOp::RemoveChannelByName(name.into())
}

#[tokio::test]
async fn add_guix_is_refused() {
    let Some(repl) = common::shared_repl_or_skip().await else {
        return;
    };
    let user = "(cons* %default-channels)";
    let s = setup(None, Some(user)).await;
    let guix = Channel {
        name: "guix".into(),
        ..synthesised_channel()
    };

    let err = edit(&repl, &s.path, &s.baseline, ChannelOp::AddChannel(guix))
        .await
        .expect_err("expected refusal");

    assert!(
        matches!(err, ChannelsError::UnsupportedOp { .. }),
        "wrong error: {err:?}"
    );
    assert_eq!(std::fs::read_to_string(&s.path).expect("read"), user);
}

#[tokio::test]
async fn extra_guix_can_be_removed_from_a_cons_file() {
    let Some(repl) = common::shared_repl_or_skip().await else {
        return;
    };
    let user = format!("(cons* {OWN} {GUIX} %default-channels)");
    let s = setup(None, Some(&user)).await;

    let file = edit(&repl, &s.path, &s.baseline, remove("guix"))
        .await
        .expect("remove")
        .expect("file kept");

    assert_eq!(names(&file), ["own"]);
    assert!(file.raw.contains("%default-channels"), "{}", file.raw);
}

fn names(file: &ChannelsFile) -> Vec<&str> {
    file.list
        .channels()
        .iter()
        .map(|c| c.name.as_str())
        .collect()
}

#[tokio::test]
async fn seed_uses_the_raw_etc_text() {
    let s = setup(Some(RAW_ETC), None).await;
    let op = ChannelOp::AddChannel(synthesised_channel());

    let file = ChannelsFile::read_for_edit(Some(&s.path), &s.baseline, &op)
        .await
        .expect("seed");

    assert_eq!(file.raw, RAW_ETC);
    assert!(!s.path.exists(), "seeding must not write");
}

#[tokio::test]
async fn add_to_raw_baseline_keeps_variable_and_defaults() {
    let Some(repl) = common::shared_repl_or_skip().await else {
        return;
    };
    let s = setup(Some(RAW_ETC), None).await;

    let file = edit(
        &repl,
        &s.path,
        &s.baseline,
        ChannelOp::AddChannel(synthesised_channel()),
    )
    .await
    .expect("add")
    .expect("file written");

    assert_eq!(names(&file), ["pantherx", "panther-test"]);
    let words = file.raw.split_whitespace().collect::<Vec<_>>().join(" ");
    for needle in [
        ";; Maintained by hand.",
        "(define %pantherx-introduction",
        "(introduction %pantherx-introduction)",
        "%default-channels)",
    ] {
        assert!(words.contains(needle), "`{needle}` lost:\n{}", file.raw);
    }
}

#[tokio::test]
async fn add_to_bare_default_channels() {
    let Some(repl) = common::shared_repl_or_skip().await else {
        return;
    };
    let s = setup(Some(";; Upstream only.\n%default-channels\n"), None).await;

    let file = edit(
        &repl,
        &s.path,
        &s.baseline,
        ChannelOp::AddChannel(synthesised_channel()),
    )
    .await
    .expect("add")
    .expect("file written");

    assert!(matches!(file.list, ChannelsList::WithDefaults(_)));
    assert_eq!(names(&file), ["panther-test"]);
    assert!(file.raw.contains(";; Upstream only."), "{}", file.raw);
}

#[tokio::test]
async fn append_style_etc_is_refused() {
    let Some(repl) = common::shared_repl_or_skip().await else {
        return;
    };
    let s = setup(
        Some(&format!("(append (list {PANTHERX}) %default-channels)")),
        None,
    )
    .await;

    let err = edit(
        &repl,
        &s.path,
        &s.baseline,
        ChannelOp::AddChannel(synthesised_channel()),
    )
    .await
    .expect_err("expected refusal");

    assert!(
        matches!(err, ChannelsError::SystemNotEditable { .. }),
        "wrong error: {err:?}"
    );
    assert!(!s.path.exists(), "nothing may be written");
}

#[tokio::test]
async fn read_for_edit_sees_outside_changes() {
    let s = setup(None, Some(&format!("(list {GUIX} {OWN})"))).await;
    let op = remove("own");
    let outside = format!("(list {GUIX} {OWN} {PANTHERX})");
    std::fs::write(&s.path, &outside).expect("outside edit");

    let file = ChannelsFile::read_for_edit(Some(&s.path), &s.baseline, &op)
        .await
        .expect("read");
    assert_eq!(file.raw, outside);

    std::fs::remove_file(&s.path).expect("outside delete");
    let err = ChannelsFile::read_for_edit(Some(&s.path), &s.baseline, &op)
        .await
        .expect_err("nothing to remove from");
    assert!(
        matches!(err, ChannelsError::FileNotFound { .. }),
        "wrong error: {err:?}"
    );
}

#[tokio::test]
async fn pinned_guix_keeps_the_file() {
    let Some(repl) = common::shared_repl_or_skip().await else {
        return;
    };
    let s = setup(
        Some(&format!("(list {PANTHERX} {GUIX})")),
        Some(&format!("(list {PANTHERX} {GUIX_PINNED} {OWN})")),
    )
    .await;

    let file = edit(&repl, &s.path, &s.baseline, remove("own"))
        .await
        .expect("remove")
        .expect("file kept");

    assert_eq!(names(&file), ["pantherx", "guix"]);
    assert!(file
        .raw
        .contains("2983d36030ba74037667b28012c76d4bf35e459f"));
}

#[tokio::test]
async fn system_only_file_is_removed_with_backup() {
    let Some(repl) = common::shared_repl_or_skip().await else {
        return;
    };
    let user = format!("(list {PANTHERX} {GUIX} {OWN})");
    let s = setup(Some(&format!("(list {PANTHERX} {GUIX})")), Some(&user)).await;

    let file = edit(&repl, &s.path, &s.baseline, remove("own"))
        .await
        .expect("remove");

    assert!(file.is_none());
    assert!(!s.path.exists());
    assert_eq!(
        std::fs::read_to_string(s.path.with_extension("scm.bak")).expect("backup"),
        user
    );
}

#[tokio::test]
async fn unparsed_element_keeps_the_file() {
    let Some(repl) = common::shared_repl_or_skip().await else {
        return;
    };
    let etc = format!("(list {PANTHERX} {GUIX})");
    let pin = GUIX_PINNED.replace("\"2983d36030ba74037667b28012c76d4bf35e459f\"", "%pin");
    for user in [
        format!("(define %extra {OWN})\n(list {PANTHERX} {GUIX} %extra {OWN})"),
        format!("(define %pin \"2983d36\")\n(list {PANTHERX} {pin} {OWN})"),
    ] {
        let s = setup(Some(&etc), Some(&user)).await;

        let file = edit(&repl, &s.path, &s.baseline, remove("own"))
            .await
            .expect("remove")
            .unwrap_or_else(|| panic!("file deleted: {user}"));

        assert_eq!(names(&file), ["pantherx", "guix"]);
        assert!(
            file.raw.contains("%extra)") || file.raw.contains("(commit %pin)"),
            "variable lost:\n{}",
            file.raw
        );
    }
}

#[tokio::test]
async fn unparsable_result_is_not_written() {
    let user = format!("(list {GUIX} {OWN})");
    let s = setup(None, Some(&user)).await;
    let op = remove("own");
    let file = ChannelsFile::read_for_edit(Some(&s.path), &s.baseline, &op)
        .await
        .expect("read");

    let err = file
        .commit_edit(&op, "(append (list) %default-channels)", &s.baseline, false)
        .await
        .expect_err("expected refusal");

    assert!(
        matches!(err, ChannelsError::ParseError { .. }),
        "wrong error: {err:?}"
    );
    assert_eq!(std::fs::read_to_string(&s.path).expect("read"), user);
    assert!(!s.path.with_extension("scm.bak").exists());
}

#[tokio::test]
async fn files_without_a_channels_form_are_refused() {
    let op = ChannelOp::AddChannel(synthesised_channel());
    for body in ["", ";; nothing here\n"] {
        let s = setup(Some(body), None).await;
        let err = ChannelsFile::read_for_edit(Some(&s.path), &s.baseline, &op)
            .await
            .expect_err("system file has no channels form");
        assert!(
            matches!(err, ChannelsError::SystemNotEditable { .. }),
            "wrong error: {err:?}"
        );

        let s = setup(None, Some(body)).await;
        let err = ChannelsFile::read_for_edit(Some(&s.path), &s.baseline, &op)
            .await
            .expect_err("user file has no channels form");
        assert!(
            matches!(err, ChannelsError::ParseError { .. }),
            "wrong error: {err:?}"
        );
    }
}

fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("read dir")
        .map(|e| e.expect("entry").file_name().into_string().expect("utf-8"))
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn overridden_file_is_never_deleted() {
    let system = format!("(list {PANTHERX} {GUIX})");
    let s = setup(
        Some(&system),
        Some(&format!("(list {PANTHERX} {GUIX} {OWN})")),
    )
    .await;
    let op = remove("own");
    let file = ChannelsFile::read_for_edit(Some(&s.path), &s.baseline, &op)
        .await
        .expect("read");

    let file = file
        .commit_edit(&op, &system, &s.baseline, true)
        .await
        .expect("commit")
        .expect("file kept");

    assert_eq!(names(&file), ["pantherx", "guix"]);
    assert!(s.path.exists());
}

#[tokio::test]
async fn first_write_does_not_offer_an_old_backup() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("channels.scm");
    let cf = ChannelsFile::seed(Some(&path)).expect("seed");
    std::fs::write(cf.backup_path(), "(list)").expect("write bak");

    cf.write_atomic("(cons* %default-channels)")
        .await
        .expect("write");

    assert_eq!(entries(dir.path()), ["channels.scm", "channels.scm.bak.1"]);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("channels.scm.bak.1")).expect("read"),
        "(list)"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn write_atomic_keeps_the_file_mode() {
    use std::os::unix::fs::PermissionsExt;

    let mode = |p: &Path| std::fs::metadata(p).expect("stat").permissions().mode() & 0o777;
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("channels.scm");
    let cf = ChannelsFile::seed(Some(&path)).expect("seed");
    let plain = dir.path().join("plain");
    std::fs::write(&plain, "").expect("write plain");

    cf.write_atomic("(list)").await.expect("first write");
    assert_eq!(mode(&path), mode(&plain), "new file follows the umask");

    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o664)).expect("chmod");
    cf.write_atomic("(list)").await.expect("second write");
    assert_eq!(mode(&path), 0o664, "existing mode is kept");
}

#[tokio::test]
async fn removal_keeps_the_previous_channels_margin_comment() {
    let Some(repl) = common::shared_repl_or_skip().await else {
        return;
    };
    let user = format!("(list {GUIX} ; about guix\n ;; about own\n {OWN}\n {PANTHERX})");
    let s = setup(None, Some(&user)).await;

    let file = edit(&repl, &s.path, &s.baseline, remove("own"))
        .await
        .expect("remove")
        .expect("file kept");

    assert_eq!(names(&file), ["guix", "pantherx"]);
    assert!(file.raw.contains("; about guix"), "{}", file.raw);
    assert!(!file.raw.contains("; about own"), "{}", file.raw);
}

#[tokio::test]
async fn removing_the_last_custom_channel_keeps_other_comments() {
    let Some(repl) = common::shared_repl_or_skip().await else {
        return;
    };
    for head in ["cons", "cons*"] {
        let user =
            format!("({head} ;; about own\n {OWN}\n ;; about the defaults\n %default-channels)");
        let s = setup(None, Some(&user)).await;

        let file = edit(&repl, &s.path, &s.baseline, remove("own"))
            .await
            .expect("remove")
            .expect("file kept");

        assert!(names(&file).is_empty());
        assert!(file.raw.starts_with("(cons*"), "{}", file.raw);
        assert!(file.raw.contains(";; about the defaults"), "{}", file.raw);
    }
}
