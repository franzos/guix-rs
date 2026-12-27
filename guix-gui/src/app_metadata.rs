//! Best-effort icon + screenshot fetcher for the search detail pane.
//!
//! Pulls AppStream-style metadata from third-party catalogs and maps Guix
//! package names → upstream component IDs via lightweight heuristics:
//!
//! * **Flathub** — `GET https://flathub.org/api/v2/appstream` once per
//!   session for the full ID list, then build a reverse index from the
//!   last segment of each reverse-DNS ID. Per-app details come from
//!   `GET /api/v2/appstream/{id}`.
//! * **screenshots.debian.net** — keyed by binary package name, which
//!   often matches the Guix name directly. No mapping table needed.
//!
//! On by default, switched off via `Settings::app_metadata`. All fetches are
//! best-effort; failures degrade silently to "no metadata" rather than
//! surfacing as errors in the UI.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures_util::stream::{self, Stream, StreamExt};
use iced::widget::image;
use serde::Deserialize;
use tokio::sync::OnceCell;

use crate::settings::AppMetadataSettings;

const FLATHUB_API: &str = "https://flathub.org/api/v2";
const DEBIAN_SCREENSHOTS_API: &str = "https://screenshots.debian.net/json/package";
const USER_AGENT: &str = concat!("guix-gui/", env!("CARGO_PKG_VERSION"));
const HTTP_TIMEOUT: Duration = Duration::from_secs(8);
const SCREENSHOT_PREFETCH: usize = 3;
const MAX_BYTES: usize = 4 * 1024 * 1024;

/// Disk cache TTL for icons and screenshot bytes. Long because icons
/// rarely change and re-downloading on every cold start defeats the
/// purpose. The Settings tab exposes a manual clear for the rare case
/// where an icon does change upstream.
const DISK_CACHE_TTL: Duration = Duration::from_secs(365 * 24 * 60 * 60);
const ICONS_BY_NAME_SUBDIR: &str = "icons-by-name";
const BYTES_SUBDIR: &str = "bytes";

#[derive(Clone)]
pub struct MetadataClient {
    http: reqwest::Client,
    flathub_index: Arc<OnceCell<FlathubIndex>>,
    /// Root for persistent icon + screenshot bytes. `None` disables the
    /// on-disk layer (falls back to per-session in-memory only).
    cache_root: Option<PathBuf>,
}

/// Reverse map: lowercased last-segment of a Flathub component ID →
/// full ID. Populated on first use, kept for the session.
#[derive(Default)]
struct FlathubIndex {
    by_lower_tail: std::collections::HashMap<String, Vec<String>>,
}

impl FlathubIndex {
    fn build(ids: Vec<String>) -> Self {
        let mut by_lower_tail: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::with_capacity(ids.len());
        for id in ids {
            let tail = id.rsplit('.').next().unwrap_or(&id).to_lowercase();
            by_lower_tail.entry(tail).or_default().push(id);
        }
        Self { by_lower_tail }
    }

    /// Heuristic match for a Guix package name. Returns the best
    /// candidate ID (preferring well-known org prefixes when the tail
    /// alone is ambiguous).
    fn lookup(&self, guix_name: &str) -> Option<String> {
        let key = guix_name.to_lowercase();
        let candidates = self.by_lower_tail.get(&key)?;
        if candidates.is_empty() {
            return None;
        }
        // Single match is the easy case.
        if candidates.len() == 1 {
            return Some(candidates[0].clone());
        }
        // Tie-break: prefer canonical desktop-project prefixes over
        // user-namespaced forks (com.github.*, io.github.*).
        const PREFERRED: &[&str] = &["org.gnome.", "org.kde.", "org.gnu.", "org.freedesktop."];
        for prefix in PREFERRED {
            if let Some(hit) = candidates.iter().find(|id| id.starts_with(prefix)) {
                return Some(hit.clone());
            }
        }
        // Fall back to the first match — caller can override if wrong.
        Some(candidates[0].clone())
    }
}

#[derive(Debug, Clone)]
pub struct AppMetadata {
    pub flathub: Option<FlathubMetadata>,
    pub debian_screenshots: Vec<image::Handle>,
}

impl AppMetadata {
    pub fn is_empty(&self) -> bool {
        self.flathub.is_none() && self.debian_screenshots.is_empty()
    }
}

#[derive(Debug, Clone)]
pub struct FlathubMetadata {
    pub component_id: String,
    pub icon: Option<image::Handle>,
    pub screenshots: Vec<image::Handle>,
}

// --- API response shapes -------------------------------------------------

#[derive(Deserialize)]
struct FlathubAppstream {
    #[serde(default)]
    icon: Option<String>,
    #[serde(default)]
    screenshots: Vec<FlathubScreenshot>,
}

#[derive(Deserialize)]
struct FlathubScreenshot {
    #[serde(default)]
    sizes: Vec<FlathubScreenshotSize>,
    #[serde(default)]
    src: Option<String>,
}

#[derive(Deserialize)]
struct FlathubScreenshotSize {
    #[serde(default)]
    src: Option<String>,
    #[serde(default)]
    width: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct DebianScreenshotsResp {
    #[serde(default)]
    screenshots: Vec<DebianScreenshot>,
}

#[derive(Deserialize)]
struct DebianScreenshot {
    #[serde(default)]
    screenshot_image_url: Option<String>,
}

impl DebianScreenshotsResp {
    fn urls(self) -> Vec<String> {
        self.screenshots
            .into_iter()
            .filter_map(|s| s.screenshot_image_url)
            .take(SCREENSHOT_PREFETCH)
            .collect()
    }
}

// --- Client --------------------------------------------------------------

impl MetadataClient {
    /// Returns `Err` so the caller decides how to surface a builder
    /// failure — silently falling back to `Client::new()` drops the
    /// user-agent and timeout, which matters most in a constrained sandbox.
    pub fn new() -> Result<Self, reqwest::Error> {
        let http = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(HTTP_TIMEOUT)
            .https_only(true)
            .build()?;
        let cache_root =
            directories::ProjectDirs::from("", "", "guix-gui").map(|d| d.cache_dir().to_path_buf());
        Ok(Self {
            http,
            flathub_index: Arc::new(OnceCell::new()),
            cache_root,
        })
    }

    /// Fallback when `Client::builder()` fails on startup — HTTPS-only
    /// reqwest client, no custom UA or timeout, so the GUI still launches.
    pub fn degraded() -> Self {
        let cache_root =
            directories::ProjectDirs::from("", "", "guix-gui").map(|d| d.cache_dir().to_path_buf());
        Self {
            // `Client::new()` panics on the same failure.
            http: reqwest::Client::builder()
                .https_only(true)
                .build()
                .expect("default HTTP client"),
            flathub_index: Arc::new(OnceCell::new()),
            cache_root,
        }
    }

    pub fn cache_root(&self) -> Option<&Path> {
        self.cache_root.as_deref()
    }

    /// Wipe both cache subdirectories. Doesn't touch the in-memory
    /// Flathub index — that's the caller's responsibility, since it
    /// can't be replenished from disk anyway.
    pub async fn clear_disk_cache(&self) -> Result<(), String> {
        let Some(root) = self.cache_root.as_ref() else {
            return Ok(());
        };
        for sub in [ICONS_BY_NAME_SUBDIR, BYTES_SUBDIR] {
            let p = root.join(sub);
            match tokio::fs::remove_dir_all(&p).await {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("{}: {e}", p.display())),
            }
        }
        Ok(())
    }

    /// Return cached bytes if the file exists and hasn't aged past the
    /// TTL. Anything older is treated as a miss so the next fetch
    /// overwrites it.
    async fn read_cache(&self, sub: &str, key: &str) -> Option<Vec<u8>> {
        let path = self.cache_root.as_ref()?.join(sub).join(key);
        let meta = tokio::fs::metadata(&path).await.ok()?;
        let modified = meta.modified().ok()?;
        let age = std::time::SystemTime::now().duration_since(modified).ok()?;
        if age > DISK_CACHE_TTL {
            return None;
        }
        tokio::fs::read(&path).await.ok()
    }

    /// Best-effort write — failures (no XDG cache dir, permission
    /// denied, disk full) degrade silently to "no disk cache" rather
    /// than surfacing as a fetch error.
    async fn write_cache(&self, sub: &str, key: &str, bytes: &[u8]) {
        let Some(root) = self.cache_root.as_ref() else {
            return;
        };
        let dir = root.join(sub);
        if tokio::fs::create_dir_all(&dir).await.is_err() {
            return;
        }
        // tmp + rename for atomicity — partial writes from a crash mid-
        // download shouldn't poison the cache with a truncated image.
        let tmp_path = dir.join(format!("{key}.tmp"));
        let final_path = dir.join(key);
        if tokio::fs::write(&tmp_path, bytes).await.is_ok() {
            let _ = tokio::fs::rename(&tmp_path, &final_path).await;
        }
    }

    /// Map anything outside `[A-Za-z0-9-]` to `_` so the on-disk key
    /// is filesystem-safe and can never be `.`, `..`, or a dotfile.
    /// Capped to 128 chars.
    fn safe_name(s: &str) -> String {
        let mut out: String = s
            .chars()
            .map(|c| match c {
                'a'..='z' | 'A'..='Z' | '0'..='9' | '-' => c,
                _ => '_',
            })
            .collect();
        if out.len() > 128 {
            out.truncate(128);
        }
        if out.is_empty() {
            out.push('_');
        }
        out
    }

    /// 64-bit non-crypto hash of the URL — collisions among the few
    /// hundred URLs we'll ever cache are vanishingly unlikely.
    fn url_key(url: &str) -> String {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        url.hash(&mut h);
        format!("{:016x}", h.finish())
    }

    /// Disk-cached image fetch — read-through with a write-back on miss.
    /// Used for icons in the full Search detail fetch and all screenshots.
    async fn fetch_image(&self, url: &str) -> Option<image::Handle> {
        let key = Self::url_key(url);
        if let Some(bytes) = self.read_cache(BYTES_SUBDIR, &key).await {
            if let Some(handle) = image_handle(&bytes) {
                return Some(handle);
            }
        }
        let bytes = self.fetch_bytes(url).await?;
        let handle = image_handle(&bytes)?;
        self.write_cache(BYTES_SUBDIR, &key, &bytes).await;
        Some(handle)
    }

    pub async fn fetch(&self, guix_name: &str, cfg: AppMetadataSettings) -> AppMetadata {
        let mut out = AppMetadata {
            flathub: None,
            debian_screenshots: Vec::new(),
        };
        if !cfg.enabled {
            return out;
        }

        let flathub_fut = async {
            if cfg.use_flathub {
                self.fetch_flathub(guix_name).await
            } else {
                None
            }
        };
        let debian_fut = async {
            if cfg.use_debian_screenshots {
                self.fetch_debian(guix_name).await
            } else {
                Vec::new()
            }
        };
        let (fh, dbn) = tokio::join!(flathub_fut, debian_fut);
        out.flathub = fh;
        out.debian_screenshots = dbn;
        out
    }

    /// Lightweight path for the Home tab: resolve the Flathub component
    /// for `guix_name` and fetch just its icon. Skips screenshot
    /// metadata so opening Home doesn't fan out into ~7 requests per
    /// tile. On a disk cache hit, the network is skipped entirely —
    /// including the appstream/{id} JSON lookup, which is the whole
    /// point of caching by Guix name rather than by URL.
    pub async fn fetch_icon(&self, guix_name: &str) -> Option<image::Handle> {
        let key = Self::safe_name(guix_name);
        if let Some(bytes) = self.read_cache(ICONS_BY_NAME_SUBDIR, &key).await {
            if let Some(handle) = image_handle(&bytes) {
                return Some(handle);
            }
        }
        let id = self.flathub_lookup(guix_name).await?;
        let url = format!("{FLATHUB_API}/appstream/{id}");
        let resp: FlathubAppstream = self.fetch_json(&url).await?;
        let icon_url = resp.icon?;
        let bytes = self.fetch_bytes(&icon_url).await?;
        let handle = image_handle(&bytes)?;
        self.write_cache(ICONS_BY_NAME_SUBDIR, &key, &bytes).await;
        Some(handle)
    }

    async fn fetch_flathub(&self, guix_name: &str) -> Option<FlathubMetadata> {
        let id = self.flathub_lookup(guix_name).await?;
        let url = format!("{FLATHUB_API}/appstream/{id}");
        let resp: FlathubAppstream = self.fetch_json(&url).await?;

        let mut screenshot_urls: Vec<String> = Vec::new();
        for s in resp.screenshots.into_iter().take(SCREENSHOT_PREFETCH) {
            // Prefer the first sized variant with a numeric width, fall
            // back to top-level `src`. Flathub sizes range from thumb
            // to original; the first sized entry is usually a
            // reasonable mid-resolution image.
            let pick = s
                .sizes
                .iter()
                .find_map(|sz| sz.src.clone().filter(|_| sz.width.is_some()))
                .or_else(|| s.sizes.into_iter().find_map(|sz| sz.src))
                .or(s.src);
            if let Some(u) = pick {
                screenshot_urls.push(u);
            }
        }

        let icon = if let Some(url) = resp.icon.as_deref() {
            self.fetch_image(url).await
        } else {
            None
        };
        let screenshots = self.fetch_screenshots(screenshot_urls).await;

        Some(FlathubMetadata {
            component_id: id,
            icon,
            screenshots,
        })
    }

    async fn fetch_debian(&self, guix_name: &str) -> Vec<image::Handle> {
        let url = format!("{DEBIAN_SCREENSHOTS_API}/{guix_name}");
        let Some(body) = self.fetch_json::<DebianScreenshotsResp>(&url).await else {
            return Vec::new();
        };
        self.fetch_screenshots(body.urls()).await
    }

    /// Fetch screenshots concurrently so the detail pane can
    /// display them without a second message round-trip. Read-through
    /// the disk cache so opening the same package twice doesn't
    /// re-download the same screenshots.
    async fn fetch_screenshots(&self, urls: Vec<String>) -> Vec<image::Handle> {
        let futs = urls.iter().map(|url| self.fetch_image(url));
        futures_util::future::join_all(futs)
            .await
            .into_iter()
            .flatten()
            .collect()
    }

    async fn fetch_json<T: serde::de::DeserializeOwned>(&self, url: &str) -> Option<T> {
        serde_json::from_slice(&self.fetch_bytes(url).await?).ok()
    }

    /// Fetch a response body. Bounded so a runaway response can't balloon
    /// memory.
    async fn fetch_bytes(&self, url: &str) -> Option<Vec<u8>> {
        let resp = self
            .http
            .get(url)
            .send()
            .await
            .ok()?
            .error_for_status()
            .ok()?;
        let chunks = stream::try_unfold(resp, |mut resp| async {
            Ok::<_, reqwest::Error>(resp.chunk().await?.map(|chunk| (chunk, resp)))
        });
        read_limited(chunks, MAX_BYTES).await
    }

    async fn flathub_lookup(&self, guix_name: &str) -> Option<String> {
        // A failed download leaves the cell empty, so the next lookup retries.
        let idx = self
            .flathub_index
            .get_or_try_init(|| async {
                let ids = self.fetch_json(&format!("{FLATHUB_API}/appstream")).await;
                ids.map(FlathubIndex::build).ok_or(())
            })
            .await
            .ok()?;
        idx.lookup(guix_name)
    }
}

/// `None` as soon as the chunks add up to more than `limit` bytes.
async fn read_limited<C: AsRef<[u8]>, E>(
    chunks: impl Stream<Item = Result<C, E>>,
    limit: usize,
) -> Option<Vec<u8>> {
    let mut chunks = std::pin::pin!(chunks);
    let mut body = Vec::new();
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.ok()?;
        if chunk.as_ref().len() > limit - body.len() {
            return None;
        }
        body.extend_from_slice(chunk.as_ref());
    }
    Some(body)
}

/// iced decodes once per handle id and every call makes a new id: don't call from `view()`.
fn image_handle(bytes: &[u8]) -> Option<image::Handle> {
    is_supported_image(bytes).then(|| image::Handle::from_bytes(bytes.to_vec()))
}

/// Magic-byte sniff for formats `iced::widget::image` accepts: PNG,
/// JPEG, WebP. Rejects everything else so iced never decodes untrusted
/// bytes from a hostile or buggy upstream.
fn is_supported_image(bytes: &[u8]) -> bool {
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
    const JPEG: &[u8] = &[0xff, 0xd8, 0xff];
    if bytes.starts_with(PNG) {
        return true;
    }
    if bytes.starts_with(JPEG) {
        return true;
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debian_reply_yields_screenshot_urls() {
        let reply: DebianScreenshotsResp = serde_json::from_str(
            r#"{"package":"gimp","screenshots":[
              {"thumb_image_url":"https://screenshots.debian.net/thumbnail/gimp/27743",
               "small_image_url":"https://screenshots.debian.net/small/gimp/27743",
               "screenshot_image_url":"https://screenshots.debian.net/screenshot/gimp/27743",
               "version":"3.0.4"},
              {"thumb_image_url":"https://screenshots.debian.net/thumbnail/gimp/27742",
               "small_image_url":"https://screenshots.debian.net/small/gimp/27742",
               "screenshot_image_url":"https://screenshots.debian.net/screenshot/gimp/27742",
               "version":"3.0.4"}]}"#,
        )
        .expect("reply parses");
        assert_eq!(
            reply.urls(),
            [
                "https://screenshots.debian.net/screenshot/gimp/27743",
                "https://screenshots.debian.net/screenshot/gimp/27742",
            ]
        );
    }

    #[tokio::test]
    async fn plain_http_is_refused() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let url = format!("http://{}/icon.png", listener.local_addr().expect("addr"));
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let mut conn = conn.expect("accept");
                let _ = conn.read(&mut [0; 1024]);
                let _ = conn.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nicon",
                );
            }
        });
        for client in [
            MetadataClient::new().expect("client"),
            MetadataClient::degraded(),
        ] {
            assert_eq!(client.fetch_bytes(&url).await, None);
        }
    }

    #[tokio::test]
    async fn body_is_read_only_up_to_the_limit() {
        async fn read(chunks: &[&'static str]) -> (Option<Vec<u8>>, usize) {
            let mut polled = 0;
            let body = stream::iter(chunks).map(|c| {
                polled += 1;
                Ok::<_, ()>(c)
            });
            let out = read_limited(body, 4).await;
            (out, polled)
        }
        assert_eq!(read(&["ab", "cd"]).await, (Some(b"abcd".to_vec()), 2));
        assert_eq!(read(&["ab", "cde", "f", "g"]).await, (None, 2));
    }

    #[test]
    fn is_supported_image_accepts_known_magic_and_rejects_others() {
        let png: &[u8] = b"\x89PNG\r\n\x1a\nrest";
        assert!(is_supported_image(png));

        assert!(!is_supported_image(b"plain text"));

        let mut truncated_webp = Vec::from(*b"RIFF\x00\x00\x00\x00WE");
        truncated_webp.truncate(10);
        assert!(!is_supported_image(&truncated_webp));
    }

    #[test]
    fn index_finds_single_match() {
        let idx = FlathubIndex::build(vec!["org.inkscape.Inkscape".into()]);
        assert_eq!(
            idx.lookup("inkscape"),
            Some("org.inkscape.Inkscape".to_string())
        );
    }

    #[test]
    fn index_prefers_gnome_over_github() {
        let idx = FlathubIndex::build(vec![
            "com.github.someone.calculator".into(),
            "org.gnome.Calculator".into(),
        ]);
        assert_eq!(
            idx.lookup("calculator"),
            Some("org.gnome.Calculator".to_string())
        );
    }

    #[test]
    fn index_misses_unknown() {
        let idx = FlathubIndex::build(vec!["org.gnome.Inkscape".into()]);
        assert!(idx.lookup("definitely-not-here").is_none());
    }

    #[test]
    fn metadata_is_empty_when_both_sources_empty() {
        let m = AppMetadata {
            flathub: None,
            debian_screenshots: Vec::new(),
        };
        assert!(m.is_empty());
    }

    #[test]
    fn safe_name_strips_unsafe_chars() {
        // Guix names with `@`, `+`, `_`, `/`, `.` etc. shouldn't be
        // allowed to escape the icons-by-name dir, produce traversal
        // sequences, or break on weird filesystems.
        assert_eq!(MetadataClient::safe_name("gimp"), "gimp");
        assert_eq!(MetadataClient::safe_name("0ad"), "0ad");
        assert_eq!(MetadataClient::safe_name("python@3.9"), "python_3_9");
        assert_eq!(MetadataClient::safe_name("clang++"), "clang__");
        assert_eq!(MetadataClient::safe_name("../etc/passwd"), "___etc_passwd");
    }

    #[test]
    fn safe_name_rejects_traversal_and_hidden() {
        assert_eq!(MetadataClient::safe_name(".."), "__");
        assert_eq!(MetadataClient::safe_name("."), "_");
        assert_eq!(MetadataClient::safe_name(".hidden"), "_hidden");
        // Empty input must still yield a valid (non-empty) filename.
        assert_eq!(MetadataClient::safe_name(""), "_");
    }

    #[test]
    fn safe_name_caps_length() {
        let huge = "a".repeat(500);
        assert_eq!(MetadataClient::safe_name(&huge).len(), 128);
    }

    #[test]
    fn url_key_is_deterministic_and_collision_free_for_distinct_urls() {
        let a = MetadataClient::url_key("https://example.org/a.png");
        let a2 = MetadataClient::url_key("https://example.org/a.png");
        let b = MetadataClient::url_key("https://example.org/b.png");
        assert_eq!(a, a2, "same URL must hash to the same key");
        assert_ne!(a, b);
        assert_eq!(a.len(), 16, "16 hex chars = 64 bits");
    }

    /// Round-trip read → miss → write → read → hit, plus expiry by
    /// backdating the file mtime past the TTL. Uses an isolated cache
    /// root so no XDG paths are touched.
    #[tokio::test]
    async fn cache_roundtrip_and_expiry() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut client = MetadataClient::new().expect("client");
        client.cache_root = Some(tmp.path().to_path_buf());

        assert!(client.read_cache("icons-by-name", "gimp").await.is_none());

        client
            .write_cache("icons-by-name", "gimp", b"PNG-bytes")
            .await;
        assert_eq!(
            client.read_cache("icons-by-name", "gimp").await.as_deref(),
            Some(&b"PNG-bytes"[..])
        );

        // Backdate past the TTL via std's File::set_times (stable since
        // 1.75) — avoids pulling in a separate filetime crate just for
        // this one assertion.
        let path = tmp.path().join("icons-by-name").join("gimp");
        let stale = std::time::SystemTime::now() - DISK_CACHE_TTL - Duration::from_secs(60);
        let f = std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("open cached file for mtime backdate");
        let times = std::fs::FileTimes::new().set_modified(stale);
        f.set_times(times).expect("set_times");
        assert!(client.read_cache("icons-by-name", "gimp").await.is_none());
    }

    /// Clearing a non-existent cache dir must succeed silently so users
    /// who've never enabled metadata don't see a phantom error.
    #[tokio::test]
    async fn clear_disk_cache_on_empty_root_is_ok() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut client = MetadataClient::new().expect("client");
        client.cache_root = Some(tmp.path().to_path_buf());
        client.clear_disk_cache().await.expect("ok on empty root");
    }

    /// After clearing, a previously-cached entry should miss.
    #[tokio::test]
    async fn clear_disk_cache_drops_entries() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut client = MetadataClient::new().expect("client");
        client.cache_root = Some(tmp.path().to_path_buf());
        client.write_cache("bytes", "abc", b"x").await;
        assert!(client.read_cache("bytes", "abc").await.is_some());
        client.clear_disk_cache().await.unwrap();
        assert!(client.read_cache("bytes", "abc").await.is_none());
    }
}
