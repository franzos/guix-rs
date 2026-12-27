//! Profile reads against a real `guix`, on temporary profiles. Skipped without `guix`.

use std::path::PathBuf;

use libguix::{__test_support::guix_with_binary, Guix};

async fn guix() -> Option<Guix> {
    match Guix::discover().await {
        Ok(g) => Some(g),
        Err(e) => {
            eprintln!("skipping: `guix` not available: {e}");
            None
        }
    }
}

const MANIFEST: &str = r#"(manifest
  (version 4)
  (packages
    (("hello" "0.1-test" "doc" "/gnu/store/abc-hello-0.1-test-doc"))))
"#;

#[tokio::test(flavor = "multi_thread")]
async fn by_channel_reads_the_configured_profile() {
    let Some(g) = guix().await else { return };
    let profile = tempfile::tempdir().expect("tempdir");
    std::fs::write(profile.path().join("manifest"), MANIFEST).expect("write manifest");

    let buckets = g
        .with_profile(profile.path())
        .installed()
        .by_channel()
        .await
        .expect("by_channel");

    let packages: Vec<_> = buckets.into_values().flatten().collect();
    assert_eq!(packages.len(), 1, "{packages:?}");
    assert_eq!(packages[0].spec(), "hello:doc");
    assert_eq!(packages[0].version, "0.1-test");
    assert_eq!(
        packages[0].store_path,
        PathBuf::from("/gnu/store/abc-hello-0.1-test-doc")
    );
}

#[tokio::test]
async fn missing_profile_has_no_generations() {
    let Some(g) = guix().await else { return };
    let dir = tempfile::tempdir().expect("tempdir");
    let generations = g
        .with_profile(dir.path().join("profile"))
        .package()
        .list_generations()
        .await
        .expect("list_generations");
    assert!(generations.is_empty(), "{generations:?}");
}

#[tokio::test]
async fn other_generation_errors_are_reported() {
    guix_with_binary("false".into())
        .package()
        .list_generations()
        .await
        .expect_err("a failure without the message must stay an error");
}
