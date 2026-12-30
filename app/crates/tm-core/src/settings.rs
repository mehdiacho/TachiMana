//! `settings.json`, shared with the Kotlin app (`AppSettingsData` in
//! `desktop/src/main/kotlin/tachimana/data/AppSettings.kt`).
//!
//! The file is kept as a JSON object map so keys this version does not know (written by the
//! Kotlin app or a newer Rust app) survive a write. Typed accessors apply the Kotlin defaults.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::{io_err, Result};

/// Defaults copied from `AppSettingsData`, plus Rust-only keys (marked).
pub mod keys {
    pub const CLOUDFLARE_BYPASS_ENABLED: &str = "cloudflareBypassEnabled";
    pub const READER_FIT: &str = "readerFit";
    pub const READER_ZOOM: &str = "readerZoom";
    pub const READER_COVER_SOLO: &str = "readerCoverSolo";
    pub const LIBRARY_GRID: &str = "libraryGrid";
    pub const LIBRARY_SORT: &str = "librarySort";
    pub const LIBRARY_SORT_DESCENDING: &str = "librarySortDescending";
    pub const LIBRARY_UNREAD_ONLY: &str = "libraryUnreadOnly";
    pub const LIBRARY_DOWNLOADED_ONLY: &str = "libraryDownloadedOnly";
    pub const REMOTE_ENABLED: &str = "remoteStorageEnabled";
    pub const REMOTE_HOST: &str = "remoteStorageHost";
    pub const REMOTE_PORT: &str = "remoteStoragePort";
    pub const REMOTE_USE_HTTPS: &str = "remoteStorageUseHttps";
    pub const REMOTE_FOLDER: &str = "remoteStorageFolder";
    pub const REMOTE_USERNAME: &str = "remoteStorageUsername";
    pub const REMOTE_PASSWORD: &str = "remoteStoragePassword";
    pub const REMOTE_CACHE_MB: &str = "remoteStorageCacheMb";
    pub const REMOTE_REDOWNLOAD: &str = "remoteStorageRedownloadFromRemote";
    /// Phase 1: direct mounted SMB/NAS folder path (LocalMount primary backend on PC).
    pub const REMOTE_LOCAL_PATH: &str = "remoteStorageLocalPath";
    /// Phase 1: fallback Remote/Tailscale WebDAV endpoint when LAN is unreachable.
    pub const REMOTE_FALLBACK_HOST: &str = "remoteStorageFallbackHost";
    pub const REMOTE_FALLBACK_PORT: &str = "remoteStorageFallbackPort";
    pub const REMOTE_FALLBACK_USE_HTTPS: &str = "remoteStorageFallbackUseHttps";
    pub const REMOTE_FALLBACK_FOLDER: &str = "remoteStorageFallbackFolder";
    /// Phase 1: Idle TTL Decay window in days before unpinned, NAS-verified cache copies expire.
    pub const REMOTE_IDLE_TTL_DAYS: &str = "remoteStorageIdleTtlDays";
    /// Rust-only: page disk cache cap in MB (default 10 GB).
    pub const DISK_CACHE_MB: &str = "diskCacheMb";
    /// Rust-only: UI theme name.
    pub const THEME: &str = "theme";
    /// Rust-only: where the extension host zip is downloaded from.
    pub const EXT_HOST_BASE_URL: &str = "extHostBaseUrl";
    /// Rust-only: NAS role, "mirror" (keep local copy) or "archive" (evict after verified upload).
    pub const REMOTE_ROLE: &str = "remoteStorageRole";
    /// Rust-only: whole-app 90° rotation for a rotated monitor (spec §2.18), remembered.
    pub const ROTATED: &str = "rotated";
    /// Rust-only: list sources marked NSFW in Browse (default on, as in Mihon).
    pub const SHOW_NSFW_SOURCES: &str = "showNsfwSources";
    /// Rust-only: the person's own NSFW mark per source id, `{"<id>": true|false}`; it wins over
    /// the extension's flag.
    pub const SOURCE_NSFW: &str = "sourceNsfw";
    /// Ebook reader typography & layout settings (shared contract across Mihon & TachiMana).
    pub const EBOOK_FONT_FAMILY: &str = "ebookFontFamily";
    pub const EBOOK_FONT_SIZE: &str = "ebookFontSize";
    pub const EBOOK_LINE_HEIGHT: &str = "ebookLineHeight";
    pub const EBOOK_MARGIN: &str = "ebookMargin";
    pub const EBOOK_TEXT_ALIGN: &str = "ebookTextAlign";
    pub const EBOOK_THEME: &str = "ebookTheme";
    pub const EBOOK_PAGINATED: &str = "ebookPaginated";
    /// Unified library media filter: "ALL" | "MANGA" | "BOOKS".
    pub const LIBRARY_MEDIA_FILTER: &str = "libraryMediaFilter";
}

/// The settings document plus where it lives.
#[derive(Debug, Clone)]
pub struct Settings {
    path: PathBuf,
    map: Map<String, Value>,
}

impl Settings {
    /// Load `path`. A missing or corrupt file yields defaults (like the Kotlin app); a corrupt
    /// file is kept aside as `settings.json.corrupt` so nothing is silently lost.
    pub fn load(path: &Path) -> Self {
        let map = match std::fs::read(path) {
            Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
                Ok(Value::Object(m)) => m,
                _ => {
                    let _ = std::fs::copy(path, path.with_extension("json.corrupt"));
                    Map::new()
                }
            },
            Err(_) => Map::new(),
        };
        Self {
            path: path.to_path_buf(),
            map,
        }
    }

    /// Write atomically (temp file, then rename).
    pub fn save(&self) -> Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(io_err(dir))?;
        }
        let tmp = self.path.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(&Value::Object(self.map.clone()))?;
        std::fs::write(&tmp, text).map_err(io_err(&tmp))?;
        std::fs::rename(&tmp, &self.path).map_err(io_err(&self.path))?;
        Ok(())
    }

    pub fn raw(&self) -> &Map<String, Value> {
        &self.map
    }

    pub fn bool(&self, key: &str) -> bool {
        self.map
            .get(key)
            .and_then(Value::as_bool)
            .unwrap_or_else(|| default_bool(key))
    }

    pub fn string(&self, key: &str) -> String {
        self.map
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| default_string(key).to_owned())
    }

    pub fn f64(&self, key: &str) -> f64 {
        self.map
            .get(key)
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
            .unwrap_or_else(|| default_f64(key))
    }

    pub fn i64(&self, key: &str) -> i64 {
        self.map
            .get(key)
            .and_then(Value::as_i64)
            .unwrap_or_else(|| default_i64(key))
    }

    /// The person's own NSFW mark for a source, if they set one.
    pub fn source_nsfw(&self, source_id: i64) -> Option<bool> {
        self.map
            .get(keys::SOURCE_NSFW)
            .and_then(Value::as_object)
            .and_then(|m| m.get(&source_id.to_string()))
            .and_then(Value::as_bool)
    }

    /// Sets or clears (`None`: back to what the extension says) a source's NSFW mark.
    pub fn set_source_nsfw(&mut self, source_id: i64, nsfw: Option<bool>) {
        let mut m = self
            .map
            .get(keys::SOURCE_NSFW)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        match nsfw {
            Some(v) => {
                m.insert(source_id.to_string(), Value::Bool(v));
            }
            None => {
                m.remove(&source_id.to_string());
            }
        }
        self.map
            .insert(keys::SOURCE_NSFW.to_owned(), Value::Object(m));
    }

    pub fn set(&mut self, key: &str, value: impl Into<Value>) {
        self.map.insert(key.to_owned(), value.into());
    }

    /// `remoteServerUrl()` from the Kotlin app.
    pub fn remote_server_url(&self) -> String {
        let host = self.string(keys::REMOTE_HOST);
        let host = host.trim().trim_end_matches('/');
        let host = host.split_once("://").map_or(host, |(_, h)| h);
        if host.is_empty() {
            return String::new();
        }
        let scheme = if self.bool(keys::REMOTE_USE_HTTPS) {
            "https"
        } else {
            "http"
        };
        let port = self
            .string(keys::REMOTE_PORT)
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|p| (1..=65535).contains(p));
        match port {
            Some(p) => format!("{scheme}://{host}:{p}"),
            None => format!("{scheme}://{host}"),
        }
    }

    /// `remoteCollectionUrl()` from the Kotlin app.
    pub fn remote_collection_url(&self) -> String {
        let server = self.remote_server_url();
        if server.is_empty() {
            return server;
        }
        let folder = self.string(keys::REMOTE_FOLDER);
        let folder = folder.trim().trim_matches('/');
        if folder.is_empty() {
            server
        } else {
            format!("{server}/{folder}")
        }
    }

    /// Fallback (Remote/Tailscale) collection URL, or empty when not configured.
    pub fn remote_fallback_collection_url(&self) -> String {
        let host = self.string(keys::REMOTE_FALLBACK_HOST);
        let host = host.trim().trim_end_matches('/');
        let host = host.split_once("://").map_or(host, |(_, h)| h);
        if host.is_empty() {
            return String::new();
        }
        let scheme = if self.bool(keys::REMOTE_FALLBACK_USE_HTTPS) {
            "https"
        } else {
            "http"
        };
        let port = self
            .string(keys::REMOTE_FALLBACK_PORT)
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|p| (1..=65535).contains(p));
        let server = match port {
            Some(p) => format!("{scheme}://{host}:{p}"),
            None => format!("{scheme}://{host}"),
        };
        let folder = self.string(keys::REMOTE_FALLBACK_FOLDER);
        let folder = folder.trim().trim_matches('/');
        if folder.is_empty() {
            server
        } else {
            format!("{server}/{folder}")
        }
    }

    /// Direct mounted SMB/NAS folder path when configured.
    pub fn remote_local_path(&self) -> Option<PathBuf> {
        let raw = self.string(keys::REMOTE_LOCAL_PATH);
        let trimmed = raw.trim();
        (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
    }

    /// `remoteStorageEnabled` getter: on and either a local mount path or a host is set.
    pub fn remote_enabled(&self) -> bool {
        self.bool(keys::REMOTE_ENABLED)
            && (!self.string(keys::REMOTE_HOST).trim().is_empty()
                || !self.string(keys::REMOTE_LOCAL_PATH).trim().is_empty())
    }
}

fn default_bool(key: &str) -> bool {
    matches!(
        key,
        keys::READER_COVER_SOLO
            | keys::REMOTE_USE_HTTPS
            | keys::REMOTE_FALLBACK_USE_HTTPS
            | keys::REMOTE_REDOWNLOAD
            | keys::SHOW_NSFW_SOURCES
            | keys::EBOOK_PAGINATED
    )
}

fn default_string(key: &str) -> &'static str {
    match key {
        keys::READER_FIT => "FIT_SCREEN",
        keys::LIBRARY_SORT => "TITLE",
        keys::THEME => "ONE_UI_9",
        keys::REMOTE_ROLE => "mirror",
        keys::EBOOK_FONT_FAMILY => "sans",
        keys::EBOOK_TEXT_ALIGN => "start",
        keys::EBOOK_THEME => "light",
        keys::LIBRARY_MEDIA_FILTER => "ALL",
        _ => "",
    }
}

fn default_f64(key: &str) -> f64 {
    match key {
        keys::READER_ZOOM => 1.0,
        keys::EBOOK_FONT_SIZE => 18.0,
        keys::EBOOK_LINE_HEIGHT => 1.6,
        keys::EBOOK_MARGIN => 24.0,
        _ => 0.0,
    }
}

fn default_i64(key: &str) -> i64 {
    match key {
        keys::REMOTE_CACHE_MB => 2048,
        keys::DISK_CACHE_MB => 10240,
        keys::REMOTE_IDLE_TTL_DAYS => 3,
        keys::EBOOK_FONT_SIZE => 18,
        keys::EBOOK_MARGIN => 24,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_kotlin() {
        let dir = tempfile::tempdir().unwrap();
        let s = Settings::load(&dir.path().join("settings.json"));
        assert_eq!(s.string(keys::READER_FIT), "FIT_SCREEN");
        assert!((s.f64(keys::READER_ZOOM) - 1.0).abs() < f64::EPSILON);
        assert!(s.bool(keys::READER_COVER_SOLO));
        assert!(!s.bool(keys::CLOUDFLARE_BYPASS_ENABLED));
        assert!(s.bool(keys::REMOTE_USE_HTTPS));
        assert_eq!(s.i64(keys::REMOTE_CACHE_MB), 2048);
        assert_eq!(s.i64(keys::DISK_CACHE_MB), 10240);
    }

    #[test]
    fn a_source_nsfw_mark_is_kept_cleared_and_survives_a_damaged_value() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.json");
        let mut s = Settings::load(&p);
        assert!(s.bool(keys::SHOW_NSFW_SOURCES));
        assert_eq!(s.source_nsfw(-7), None);
        s.set_source_nsfw(-7, Some(false));
        s.set_source_nsfw(9, Some(true));
        s.save().unwrap();
        let mut s = Settings::load(&p);
        assert_eq!(s.source_nsfw(-7), Some(false));
        assert_eq!(s.source_nsfw(9), Some(true));
        s.set_source_nsfw(9, None);
        assert_eq!(s.source_nsfw(9), None);
        // Not an object, or not a bool inside it: no mark, and setting one repairs it.
        s.set(keys::SOURCE_NSFW, "nope");
        assert_eq!(s.source_nsfw(-7), None);
        s.set_source_nsfw(1, Some(true));
        assert_eq!(s.source_nsfw(1), Some(true));
        s.set(keys::SOURCE_NSFW, serde_json::json!({"1": "yes"}));
        assert_eq!(s.source_nsfw(1), None);
    }

    #[test]
    fn unknown_keys_survive_a_write() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.json");
        std::fs::write(&p, r#"{"futureKey": {"a": 1}, "readerZoom": 1.5}"#).unwrap();
        let mut s = Settings::load(&p);
        assert!((s.f64(keys::READER_ZOOM) - 1.5).abs() < f64::EPSILON);
        s.set(keys::LIBRARY_GRID, true);
        s.save().unwrap();
        let back: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        assert_eq!(back["futureKey"]["a"], 1);
        assert_eq!(back["libraryGrid"], true);
    }

    #[test]
    fn corrupt_file_is_kept_aside() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.json");
        std::fs::write(&p, "{not json").unwrap();
        let s = Settings::load(&p);
        assert_eq!(s.string(keys::LIBRARY_SORT), "TITLE");
        assert!(dir.path().join("settings.json.corrupt").exists());
    }

    #[test]
    fn remote_urls_match_kotlin() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Settings::load(&dir.path().join("s.json"));
        assert_eq!(s.remote_server_url(), "");
        s.set(keys::REMOTE_HOST, "http://nas.local/");
        s.set(keys::REMOTE_PORT, "5006");
        s.set(keys::REMOTE_FOLDER, "/manga/");
        assert_eq!(s.remote_collection_url(), "https://nas.local:5006/manga");
        s.set(keys::REMOTE_PORT, "99999");
        s.set(keys::REMOTE_USE_HTTPS, false);
        assert_eq!(s.remote_server_url(), "http://nas.local");
        assert!(!s.remote_enabled());
        s.set(keys::REMOTE_ENABLED, true);
        assert!(s.remote_enabled());
    }

    #[test]
    fn ebook_and_media_filter_defaults_and_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.json");
        std::fs::write(&p, r#"{"unknownNested":{"k":"v"}}"#).unwrap();
        let mut s = Settings::load(&p);
        assert_eq!(s.string(keys::EBOOK_FONT_FAMILY), "sans");
        assert_eq!(s.i64(keys::EBOOK_FONT_SIZE), 18);
        assert!((s.f64(keys::EBOOK_LINE_HEIGHT) - 1.6).abs() < f64::EPSILON);
        assert_eq!(s.i64(keys::EBOOK_MARGIN), 24);
        assert_eq!(s.string(keys::EBOOK_TEXT_ALIGN), "start");
        assert_eq!(s.string(keys::EBOOK_THEME), "light");
        assert!(s.bool(keys::EBOOK_PAGINATED));
        assert_eq!(s.string(keys::LIBRARY_MEDIA_FILTER), "ALL");

        s.set(keys::EBOOK_FONT_FAMILY, "literata");
        s.set(keys::EBOOK_FONT_SIZE, 22);
        s.set(keys::EBOOK_LINE_HEIGHT, 1.8);
        s.set(keys::EBOOK_MARGIN, 32);
        s.set(keys::EBOOK_TEXT_ALIGN, "justify");
        s.set(keys::EBOOK_THEME, "sepia");
        s.set(keys::EBOOK_PAGINATED, false);
        s.set(keys::LIBRARY_MEDIA_FILTER, "BOOKS");
        s.save().unwrap();

        let reloaded = Settings::load(&p);
        assert_eq!(reloaded.string(keys::EBOOK_FONT_FAMILY), "literata");
        assert_eq!(reloaded.i64(keys::EBOOK_FONT_SIZE), 22);
        assert!((reloaded.f64(keys::EBOOK_LINE_HEIGHT) - 1.8).abs() < f64::EPSILON);
        assert_eq!(reloaded.i64(keys::EBOOK_MARGIN), 32);
        assert_eq!(reloaded.string(keys::EBOOK_TEXT_ALIGN), "justify");
        assert_eq!(reloaded.string(keys::EBOOK_THEME), "sepia");
        assert!(!reloaded.bool(keys::EBOOK_PAGINATED));
        assert_eq!(reloaded.string(keys::LIBRARY_MEDIA_FILTER), "BOOKS");
        assert_eq!(reloaded.raw()["unknownNested"]["k"], "v");
    }
}
