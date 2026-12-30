//! Reading from the NAS, ported from `RemoteMirror.kt` and extended for Phase 1:
//! - Caches chapter archives into `cache/remote_mirror/<sha256(path)>.cbz`, verified against remote size.
//! - Tracks per-series last-opened timestamps and explicit pins (series or next-N chapters) in
//!   `mirror_meta.json`.
//! - Supports Idle TTL Decay (default 2–3 days): deletes stale cached copies only after verifying
//!   the canonical copy exists on the NAS, and never evicts pinned series/chapters.
//! - Respects pins during budget trimming (`trim()`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::backend::Backend;
use crate::index::{Lookup, RemoteIndex};
use crate::webdav::WebDav;
use crate::{names, Error, Result};

/// Largest chapter archive fetched.
const MAX_ARCHIVE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Default idle TTL decay window in days (blueprint §3.3: 2–3 days).
pub const DEFAULT_IDLE_TTL_DAYS: u64 = 3;
const META_FILE_NAME: &str = "mirror_meta.json";

#[derive(Debug, Clone)]
pub struct Mirror {
    cache_dir: PathBuf,
    budget_bytes: u64,
    meta_lock: Arc<Mutex<()>>,
}

/// What the mirror needs to know about a chapter.
#[derive(Debug, Clone)]
pub struct ChapterRef<'a> {
    /// The source's display name, when the extension is known.
    pub source_name: Option<&'a str>,
    pub source_id: i64,
    pub manga_title: &'a str,
    pub chapter_name: &'a str,
    pub scanlator: Option<&'a str>,
    pub chapter_url: &'a str,
}

/// Summary returned by [`Mirror::evict_idle_ttl`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvictionReport {
    pub evicted_files: u64,
    pub freed_bytes: u64,
    pub skipped_pinned: u64,
    pub skipped_recent: u64,
    pub skipped_unverified: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct MirrorMeta {
    /// `<source>/<manga>` → unix epoch seconds when last opened.
    #[serde(default)]
    series_last_opened: BTreeMap<String, u64>,
    /// Pinned series (`<source>/<manga>`), exempt from TTL decay and budget trim.
    #[serde(default)]
    pinned_series: BTreeSet<String>,
    /// Pinned individual chapters (`<source>/<manga>/<chapter>`), exempt from TTL decay & trim.
    #[serde(default)]
    pinned_chapters: BTreeSet<String>,
    /// `<sha256>.cbz` filename → original remote segments, so TTL decay can verify canonical NAS copy.
    #[serde(default)]
    cached_segments: BTreeMap<String, Vec<String>>,
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn series_key(source_dir: &str, manga_dir: &str) -> String {
    format!("{source_dir}/{manga_dir}")
}

fn chapter_key(segments: &[String]) -> String {
    segments.join("/")
}

fn series_key_of_segments(segments: &[String]) -> Option<String> {
    match segments {
        [source, manga, ..] => Some(series_key(source, manga)),
        _ => None,
    }
}

impl Mirror {
    pub fn new(cache_dir: impl Into<PathBuf>, budget_mb: u64) -> Self {
        Self {
            cache_dir: cache_dir.into(),
            budget_bytes: budget_mb.saturating_mul(1024 * 1024),
            meta_lock: Arc::new(Mutex::new(())),
        }
    }

    fn update_meta<F, R>(&self, f: F) -> R
    where
        F: FnOnce(&mut MirrorMeta) -> R,
    {
        let _guard = self
            .meta_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut meta = self.load_meta();
        let out = f(&mut meta);
        self.save_meta(&meta);
        out
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    fn meta_path(&self) -> PathBuf {
        self.cache_dir.join(META_FILE_NAME)
    }

    fn load_meta(&self) -> MirrorMeta {
        std::fs::read(self.meta_path())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    fn save_meta(&self, meta: &MirrorMeta) {
        let path = self.meta_path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let part = path.with_extension("json.part");
        if let Ok(body) = serde_json::to_vec_pretty(meta) {
            if std::fs::write(&part, body).is_ok() {
                let _ = std::fs::rename(&part, &path);
            }
        }
    }

    /// `<sha256 of the joined segments>.<ext>` in the cache folder (preserving ebook extensions,
    /// defaulting to `.cbz` for manga archives).
    pub fn cache_file_for(&self, segments: &[String]) -> PathBuf {
        self.cache_dir.join(Self::cache_filename_for(segments))
    }

    fn cache_filename_for(segments: &[String]) -> String {
        let hex: String = Sha256::digest(segments.join("/").as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let ext = segments
            .last()
            .and_then(|s| tm_archive::ebook_extension(s))
            .unwrap_or("cbz");
        format!("{hex}.{ext}")
    }

    /// Records that a series was opened at `now_epoch` (resets its Idle TTL decay clock).
    pub fn touch_series(&self, source_dir: &str, manga_dir: &str, now_epoch: u64) {
        self.update_meta(|meta| {
            meta.series_last_opened
                .insert(series_key(source_dir, manga_dir), now_epoch);
        });
    }

    /// Pins an entire series so its cached chapters are exempt from TTL decay and budget trims.
    pub fn pin_series(&self, source_dir: &str, manga_dir: &str) {
        self.update_meta(|meta| {
            meta.pinned_series.insert(series_key(source_dir, manga_dir));
        });
    }

    pub fn unpin_series(&self, source_dir: &str, manga_dir: &str) {
        self.update_meta(|meta| {
            meta.pinned_series
                .remove(&series_key(source_dir, manga_dir));
        });
    }

    pub fn is_series_pinned(&self, source_dir: &str, manga_dir: &str) -> bool {
        let _guard = self
            .meta_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.load_meta()
            .pinned_series
            .contains(&series_key(source_dir, manga_dir))
    }

    /// Pins a single chapter (by `<source>/<manga>/<chapter>` segments).
    pub fn pin_chapter(&self, segments: &[String]) {
        if segments.is_empty() {
            return;
        }
        self.update_meta(|meta| {
            meta.pinned_chapters.insert(chapter_key(segments));
        });
    }

    pub fn unpin_chapter(&self, segments: &[String]) {
        if segments.is_empty() {
            return;
        }
        self.update_meta(|meta| {
            meta.pinned_chapters.remove(&chapter_key(segments));
        });
    }

    /// Pins up to `n` upcoming chapters for offline travel.
    pub fn pin_next_n(&self, chapters: &[Vec<String>], n: usize) {
        self.update_meta(|meta| {
            for segs in chapters.iter().take(n) {
                if !segs.is_empty() {
                    meta.pinned_chapters.insert(chapter_key(segs));
                }
            }
        });
    }

    /// Whether a chapter is exempt from eviction (either chapter-pinned or its series is pinned).
    pub fn is_pinned(&self, segments: &[String]) -> bool {
        let _guard = self
            .meta_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let meta = self.load_meta();
        Self::is_pinned_in(&meta, segments)
    }

    fn is_pinned_in(meta: &MirrorMeta, segments: &[String]) -> bool {
        if meta.pinned_chapters.contains(&chapter_key(segments)) {
            return true;
        }
        series_key_of_segments(segments).is_some_and(|sk| meta.pinned_series.contains(&sk))
    }

    /// Where a chapter lives on the NAS, by the index. `None` when the index says it is absent;
    /// an unlisted folder gives the best-guess current name.
    pub fn segments_for(&self, index: &RemoteIndex, c: &ChapterRef<'_>) -> Option<Vec<String>> {
        let manga_dir = names::manga_dir_name(c.manga_title);
        let candidates = names::chapter_file_names(c.chapter_name, c.scanlator, c.chapter_url);
        if let Some(src) = c.source_name {
            let source_dir = names::source_dir_name(src);
            match index.resolve(&source_dir, &manga_dir, &candidates) {
                Lookup::Found(name) => return Some(vec![source_dir, manga_dir, name]),
                Lookup::Absent => {}
                Lookup::Unknown => {
                    return candidates
                        .into_iter()
                        .next()
                        .map(|n| vec![source_dir, manga_dir, n])
                }
            }
        }
        index
            .find_across_sources(&manga_dir, &candidates)
            .map(|(source_dir, name)| vec![source_dir, manga_dir, name])
    }

    /// Whether the index knows the NAS holds this chapter.
    pub fn holds(&self, index: &RemoteIndex, c: &ChapterRef<'_>) -> bool {
        let manga_dir = names::manga_dir_name(c.manga_title);
        let candidates = names::chapter_file_names(c.chapter_name, c.scanlator, c.chapter_url);
        if let Some(src) = c.source_name {
            if matches!(
                index.resolve(&names::source_dir_name(src), &manga_dir, &candidates),
                Lookup::Found(_)
            ) {
                return true;
            }
        }
        index.find_across_sources(&manga_dir, &candidates).is_some()
    }

    /// Where an ebook chapter lives on the NAS, preserving its native extension.
    pub fn segments_for_ebook(
        &self,
        index: &RemoteIndex,
        c: &ChapterRef<'_>,
        ebook_format: &str,
    ) -> Option<Vec<String>> {
        let manga_dir = names::manga_dir_name(c.manga_title);
        let candidates =
            names::ebook_file_names(c.chapter_name, c.scanlator, c.chapter_url, ebook_format);
        let effective_src = c
            .source_name
            .or((c.source_id == 0).then_some(names::LOCAL_SOURCE_NAME));
        if let Some(src) = effective_src {
            let source_dir = names::source_dir_name(src);
            match index.resolve(&source_dir, &manga_dir, &candidates) {
                Lookup::Found(name) => return Some(vec![source_dir, manga_dir, name]),
                Lookup::Absent => {}
                Lookup::Unknown => {
                    return candidates
                        .into_iter()
                        .next()
                        .map(|n| vec![source_dir, manga_dir, n])
                }
            }
        }
        index
            .find_across_sources(&manga_dir, &candidates)
            .map(|(source_dir, name)| vec![source_dir, manga_dir, name])
    }

    /// Whether the index knows the NAS holds this ebook.
    pub fn holds_ebook(&self, index: &RemoteIndex, c: &ChapterRef<'_>, ebook_format: &str) -> bool {
        let manga_dir = names::manga_dir_name(c.manga_title);
        let candidates =
            names::ebook_file_names(c.chapter_name, c.scanlator, c.chapter_url, ebook_format);
        let effective_src = c
            .source_name
            .or((c.source_id == 0).then_some(names::LOCAL_SOURCE_NAME));
        if let Some(src) = effective_src {
            if matches!(
                index.resolve(&names::source_dir_name(src), &manga_dir, &candidates),
                Lookup::Found(_)
            ) {
                return true;
            }
        }
        index.find_across_sources(&manga_dir, &candidates).is_some()
    }

    /// A cached copy, if present (and marks it recently used).
    pub fn cached(&self, segments: &[String]) -> Option<PathBuf> {
        let f = self.cache_file_for(segments);
        let len = std::fs::metadata(&f).ok()?.len();
        if len == 0 {
            return None;
        }
        if let Ok(h) = std::fs::File::options().write(true).open(&f) {
            let _ = h.set_modified(SystemTime::now());
        }
        if let Some(sk) = series_key_of_segments(segments) {
            self.update_meta(|meta| {
                meta.series_last_opened.insert(sk, now_epoch_secs());
            });
        }
        Some(f)
    }

    /// Fetch `segments` into the cache over WebDAV. `Ok(None)` when the NAS does not have the file.
    pub async fn fetch(
        &self,
        dav: &WebDav,
        segments: &[String],
        progress: impl FnMut(u64, Option<u64>),
    ) -> Result<Option<PathBuf>> {
        self.fetch_from(&Backend::WebDav(dav.clone()), segments, progress)
            .await
    }

    /// Fetch `segments` into the cache from any [`Backend`] (`LocalMount`, `WebDav`, or `Dual`).
    /// For a direct `LocalMount` where the file already exists on the mounted SMB folder, returns
    /// the cached copy or copies it into the local cache; callers that want zero-copy local reads
    /// can check `backend.local_path_for(segments)` first.
    pub async fn fetch_from(
        &self,
        backend: &Backend,
        segments: &[String],
        progress: impl FnMut(u64, Option<u64>),
    ) -> Result<Option<PathBuf>> {
        if segments.is_empty() {
            return Ok(None);
        }
        if let Some(f) = self.cached(segments) {
            return Ok(Some(f));
        }
        let Some(remote_size) = backend.size_of(segments).await? else {
            return Ok(None);
        };
        let target = self.cache_file_for(segments);
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let target_name = target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("cache");
        let part = target.with_file_name(format!("{target_name}.{nonce}.part"));
        struct PartGuard(PathBuf);
        impl Drop for PartGuard {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let _part_guard = PartGuard(part.clone());
        let got = backend
            .get_to(segments, &part, MAX_ARCHIVE_BYTES, progress)
            .await;
        let check = match got {
            Ok(n) if remote_size.is_some_and(|s| s != n) => Err(Error::Server(format!(
                "Size mismatch for {}: got {n} bytes, the server said {}",
                segments.join("/"),
                remote_size.unwrap_or_default()
            ))),
            Ok(_) => std::fs::rename(&part, &target)
                .map_err(|e| Error::Io(target.display().to_string(), e)),
            Err(e) => Err(e),
        };
        if let Err(e) = check {
            let _ = std::fs::remove_file(&part);
            return Err(e);
        }
        // Record mapping & series touch under lock so concurrent evictions/pins cannot race.
        self.update_meta(|meta| {
            meta.cached_segments
                .insert(Self::cache_filename_for(segments), segments.to_vec());
            if let Some(sk) = series_key_of_segments(segments) {
                meta.series_last_opened
                    .entry(sk)
                    .or_insert_with(now_epoch_secs);
            }
        });
        self.trim();
        Ok(Some(target))
    }

    /// Idle TTL Decay (blueprint §3.3): deletes cached `.cbz` files whose series has not been
    /// opened for at least `ttl_days` days, **only after verifying the canonical copy exists on
    /// `backend` with a matching byte size**. Pinned series and pinned chapters are never evicted.
    pub async fn evict_idle_ttl(
        &self,
        backend: &Backend,
        ttl_days: u64,
        now_epoch: u64,
    ) -> EvictionReport {
        let mut report = EvictionReport::default();
        let ttl_secs = ttl_days.saturating_mul(86_400);
        let Ok(rd) = std::fs::read_dir(&self.cache_dir) else {
            return report;
        };
        let snapshot = {
            let _guard = self
                .meta_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.load_meta()
        };
        let mut evicted_names = Vec::new();

        let entries: Vec<(String, u64, u64, PathBuf)> = rd
            .filter_map(std::result::Result::ok)
            .filter_map(|e| {
                let path = e.path();
                let name = e.file_name().to_string_lossy().into_owned();
                if !(name.ends_with(".cbz") || tm_archive::is_ebook(&name)) {
                    return None;
                }
                let m = e.metadata().ok()?;
                if !m.is_file() {
                    return None;
                }
                let mtime_secs = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                Some((name, m.len(), mtime_secs, path))
            })
            .collect();

        for (filename, local_len, mtime_secs, path) in entries {
            let Some(segments) = snapshot.cached_segments.get(&filename).cloned() else {
                // Without knowing the canonical NAS path, refuse to delete blindly.
                report.skipped_unverified = report.skipped_unverified.saturating_add(1);
                continue;
            };
            if Self::is_pinned_in(&snapshot, &segments) {
                report.skipped_pinned = report.skipped_pinned.saturating_add(1);
                continue;
            }
            let last_opened = series_key_of_segments(&segments)
                .and_then(|sk| snapshot.series_last_opened.get(&sk).copied())
                .unwrap_or(mtime_secs);
            if now_epoch.saturating_sub(last_opened) < ttl_secs {
                report.skipped_recent = report.skipped_recent.saturating_add(1);
                continue;
            }
            // Verify canonical copy exists on NAS with an exact matching byte size before deleting!
            let verified = matches!(
                backend.size_of(&segments).await,
                Ok(Some(Some(remote_len))) if remote_len == local_len
            );
            if !verified {
                report.skipped_unverified = report.skipped_unverified.saturating_add(1);
                continue;
            }
            // Re-check pin status under lock before deleting in case user pinned during network I/O.
            let still_unpinned = {
                let _guard = self
                    .meta_lock
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                !Self::is_pinned_in(&self.load_meta(), &segments)
            };
            if !still_unpinned {
                report.skipped_pinned = report.skipped_pinned.saturating_add(1);
                continue;
            }
            if std::fs::remove_file(&path).is_ok() {
                evicted_names.push(filename);
                report.evicted_files = report.evicted_files.saturating_add(1);
                report.freed_bytes = report.freed_bytes.saturating_add(local_len);
            }
        }

        if !evicted_names.is_empty() {
            self.update_meta(|meta| {
                for name in evicted_names {
                    meta.cached_segments.remove(&name);
                }
            });
        }
        report
    }

    /// Delete the oldest unpinned `.cbz` files until the folder fits the budget.
    pub fn trim(&self) {
        let Ok(rd) = std::fs::read_dir(&self.cache_dir) else {
            return;
        };
        let mut meta = self.load_meta();
        let mut files: Vec<(SystemTime, u64, String, PathBuf, bool)> = rd
            .filter_map(std::result::Result::ok)
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                if !(name.ends_with(".cbz") || tm_archive::is_ebook(&name)) {
                    return None;
                }
                let m = e.metadata().ok()?;
                let pinned = meta
                    .cached_segments
                    .get(&name)
                    .is_some_and(|segs| Self::is_pinned_in(&meta, segs));
                m.is_file().then(|| {
                    (
                        m.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                        m.len(),
                        name,
                        e.path(),
                        pinned,
                    )
                })
            })
            .collect();
        let mut total: u64 = files.iter().map(|f| f.1).fold(0, u64::saturating_add);
        if total <= self.budget_bytes {
            return;
        }
        files.sort_by_key(|f| f.0);
        let mut meta_changed = false;
        for (_, len, name, path, pinned) in files {
            if total <= self.budget_bytes {
                break;
            }
            if pinned {
                continue;
            }
            if std::fs::remove_file(&path).is_ok() {
                total = total.saturating_sub(len);
                if meta.cached_segments.remove(&name).is_some() {
                    meta_changed = true;
                }
            }
        }
        if meta_changed {
            self.save_meta(&meta);
        }
    }

    /// Delete every cached archive (leaving pin/metadata preferences intact). Returns bytes freed.
    pub fn clear(&self) -> u64 {
        let Ok(rd) = std::fs::read_dir(&self.cache_dir) else {
            return 0;
        };
        let mut freed = 0u64;
        for e in rd.filter_map(std::result::Result::ok) {
            let name = e.file_name().to_string_lossy().into_owned();
            if name == META_FILE_NAME {
                continue;
            }
            let len = e.metadata().map(|m| m.len()).unwrap_or(0);
            if e.path().is_file() && std::fs::remove_file(e.path()).is_ok() {
                freed = freed.saturating_add(len);
            }
        }
        let mut meta = self.load_meta();
        meta.cached_segments.clear();
        self.save_meta(&meta);
        freed
    }
}
