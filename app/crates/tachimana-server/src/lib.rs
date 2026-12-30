//! `tachimana-server` library: multi-library NAS companion server with instant JSON indexing,
//! direct single-page CBZ extraction, NSFW/private-library privacy masking behind a PIN gate,
//! live rescanning, and a rich zero-CDN archival web dashboard.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;

const COOKIE_NAME: &str = "tm_unlock";
const SESSION_TTL: Duration = Duration::from_secs(12 * 60 * 60);
const MAX_PIN_FAILURES: u32 = 5;
const PIN_LOCKOUT_DURATION: Duration = Duration::from_secs(60);
const RESCAN_COOLDOWN: Duration = Duration::from_secs(15);
const MAX_CONCURRENT_PAGE_READS: usize = 4;

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub manga_root: PathBuf,
    pub lan_ip: Option<String>,
    pub bind_addr: String,
    /// Preferred default library folder (e.g. `"stablemanga"`).
    pub default_library: Option<String>,
    /// Libraries hidden behind the PIN lock by default (e.g. `["Preview"]`).
    pub private_libraries: BTreeSet<String>,
    /// Optional PIN for unlocking private libraries & NSFW sources (configured via `TACHIMANA_PIN`).
    pub pin: Option<String>,
}

impl ServerConfig {
    fn has_pin(&self) -> bool {
        self.pin.as_deref().is_some_and(|p| !p.is_empty())
    }
}

fn generate_session_token() -> Option<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).ok()?;
    Some(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn extract_cookie_token(headers: &HeaderMap) -> Option<String> {
    let cookie_hdr = headers.get(header::COOKIE).and_then(|v| v.to_str().ok())?;
    let prefix = format!("{COOKIE_NAME}=");
    for pair in cookie_hdr.split(';') {
        let trimmed = pair.trim();
        if let Some(val) = trimmed.strip_prefix(&prefix) {
            if !val.is_empty() {
                return Some(val.to_owned());
            }
        }
    }
    None
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelloResponse {
    pub server: String,
    pub version: String,
    pub lan_ip: Option<String>,
    pub capabilities: Vec<String>,
    pub libraries: Vec<String>,
    pub default_library: Option<String>,
    pub chapter_count: usize,
}

fn default_media_type() -> String {
    "manga".to_owned()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexedChapter {
    pub hash: String,
    pub library: String,
    pub source: String,
    pub manga: String,
    pub file: String,
    pub size_bytes: u64,
    pub is_nsfw: bool,
    #[serde(default = "default_media_type")]
    pub media_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MangaSummary {
    pub manga: String,
    pub chapter_count: usize,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceStats {
    pub source: String,
    pub manga_count: usize,
    pub chapter_count: usize,
    pub total_bytes: u64,
    pub is_nsfw: bool,
    pub top_series: Vec<MangaSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryOverview {
    pub name: String,
    pub is_private: bool,
    pub manga_count: usize,
    pub chapter_count: usize,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryStats {
    pub library: String,
    pub unlocked: bool,
    pub pin_configured: bool,
    pub uptime_secs: u64,
    pub last_scan_epoch: u64,
    pub lan_ip: Option<String>,
    pub total_sources: usize,
    pub total_manga: usize,
    pub total_chapters: usize,
    pub total_bytes: u64,
    pub hidden_nsfw_sources: usize,
    pub hidden_nsfw_chapters: usize,
    pub hidden_nsfw_bytes: u64,
    pub hidden_private_libraries: usize,
    pub libraries: Vec<LibraryOverview>,
    pub sources: Vec<SourceStats>,
}

#[derive(Debug, Clone)]
struct IndexedEntry {
    path: PathBuf,
    file_name: String,
    media_type: String,
    is_restricted: bool,
}

#[derive(Debug, Default)]
struct IndexCache {
    chapters: Vec<IndexedChapter>,
    by_hash: BTreeMap<String, IndexedEntry>,
    libraries: Vec<String>,
    last_scan_epoch: u64,
}

#[derive(Debug, Default)]
struct PinRateLimiter {
    consecutive_failures: u32,
    locked_until: Option<Instant>,
}

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<ServerConfig>,
    index: Arc<RwLock<IndexCache>>,
    sessions: Arc<RwLock<HashMap<String, Instant>>>,
    pin_limiter: Arc<Mutex<PinRateLimiter>>,
    rescan_in_flight: Arc<AtomicBool>,
    last_rescan: Arc<Mutex<Option<Instant>>>,
    page_semaphore: Arc<Semaphore>,
    started_at: Instant,
}

fn now_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Heuristic matching Mihon's NSFW/18+ source naming so adult sources are masked by default
/// until unlocked with the dashboard PIN.
pub fn is_nsfw_source(source_name: &str) -> bool {
    let lower = source_name.to_ascii_lowercase();
    const KEYWORDS: &[&str] = &[
        "18 ",
        "18+",
        "r-18",
        "porn",
        "hentai",
        "nsfw",
        "erotica",
        "smut",
        "adult",
        "nhentai",
        "hitomi",
        "akuma",
        "pururin",
        "tsumino",
        "luscious",
        "fakku",
        "doujin",
        "hanime",
        "e-hentai",
        "exhentai",
        "multporn",
        "hiperdex",
        "toonily",
        "manytoon",
        "manhwa18",
        "hentaifox",
        "imhentai",
        "asmhentai",
        "3hentai",
        "hcomic",
        "xxx",
        "milftoon",
        "ero",
        "lewd",
        "sex",
    ];
    KEYWORDS.iter().any(|kw| lower.contains(kw))
}

impl AppState {
    pub fn new(config: ServerConfig) -> Self {
        let state = Self {
            config: Arc::new(config),
            index: Arc::new(RwLock::new(IndexCache::default())),
            sessions: Arc::new(RwLock::new(HashMap::new())),
            pin_limiter: Arc::new(Mutex::new(PinRateLimiter::default())),
            rescan_in_flight: Arc::new(AtomicBool::new(false)),
            last_rescan: Arc::new(Mutex::new(None)),
            page_semaphore: Arc::new(Semaphore::new(MAX_CONCURRENT_PAGE_READS)),
            started_at: Instant::now(),
        };
        state.rescan();
        state
    }

    pub fn rescan(&self) -> usize {
        let cache = scan_root(&self.config.manga_root, &self.config.private_libraries);
        let count = cache.chapters.len();
        if let Ok(mut guard) = self.index.write() {
            *guard = cache;
        }
        count
    }

    fn is_unlocked(&self, headers: &HeaderMap) -> bool {
        if !self.config.has_pin() {
            // Fail closed when private libraries are configured without a PIN.
            return self.config.private_libraries.is_empty();
        }
        let Some(token) = extract_cookie_token(headers) else {
            return false;
        };
        let now = Instant::now();
        let Ok(sessions) = self.sessions.read() else {
            return false;
        };
        sessions.get(&token).is_some_and(|exp| *exp > now)
    }

    fn is_private_library(&self, name: &str) -> bool {
        self.config
            .private_libraries
            .iter()
            .any(|p| p.eq_ignore_ascii_case(name))
    }

    fn resolve_default_library(&self, libs: &[String], unlocked: bool) -> String {
        if let Some(pref) = &self.config.default_library {
            if let Some(found) = libs.iter().find(|l| l.eq_ignore_ascii_case(pref)) {
                if unlocked || !self.is_private_library(found) {
                    return found.clone();
                }
            }
        }
        libs.iter()
            .find(|l| unlocked || !self.is_private_library(l))
            .cloned()
            .unwrap_or_else(|| "default".to_owned())
    }

    fn entry_for_hash(&self, hash: &str) -> Option<IndexedEntry> {
        self.index
            .read()
            .ok()
            .and_then(|g| g.by_hash.get(hash).cloned())
    }

    fn visible_chapter_count(&self, unlocked: bool) -> usize {
        self.index
            .read()
            .map(|g| {
                g.chapters
                    .iter()
                    .filter(|c| unlocked || (!self.is_private_library(&c.library) && !c.is_nsfw))
                    .count()
            })
            .unwrap_or(0)
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn chapter_hash(library: &str, source: &str, manga: &str, file: &str) -> String {
    let key = format!("{library}/{source}/{manga}/{file}");
    Sha256::digest(key.as_bytes())
        .iter()
        .take(16)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Scans `root`. Supports both:
/// - Multi-library layout: `<root>/<library>/<source>/<manga>/<chapter>.cbz` (e.g. `/volume3/Manga`)
/// - Single-library layout: `<root>/<source>/<manga>/<chapter>.cbz` (mapped to library `"default"`)
fn scan_root(root: &Path, private_libraries: &BTreeSet<String>) -> IndexCache {
    let mut cache = IndexCache {
        last_scan_epoch: now_epoch(),
        ..Default::default()
    };
    let Ok(top_dirs) = std::fs::read_dir(root) else {
        return cache;
    };
    let top_subdirs: Vec<(String, PathBuf)> = top_dirs
        .filter_map(Result::ok)
        .filter_map(|e| {
            let p = e.path();
            if !p.is_dir() {
                return None;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || name.starts_with('#') {
                return None;
            }
            Some((name, p))
        })
        .collect();

    // Detect layout: if any top subdir has CBZ files at depth 2 (`<top>/<manga>/<ch>.cbz`), treat
    // `root` itself as a single library; otherwise treat each top subdir as a separate library.
    let single_library_mode = top_subdirs.iter().any(|(_, p)| has_readable_at_depth_2(p));

    if single_library_mode {
        let lib_name = root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "default".to_owned());
        let is_priv = private_libraries
            .iter()
            .any(|p| p.eq_ignore_ascii_case(&lib_name));
        cache.libraries.push(lib_name.clone());
        scan_library(&lib_name, is_priv, root, &mut cache);
    } else {
        for (lib_name, lib_path) in top_subdirs {
            let is_priv = private_libraries
                .iter()
                .any(|p| p.eq_ignore_ascii_case(&lib_name));
            cache.libraries.push(lib_name.clone());
            scan_library(&lib_name, is_priv, &lib_path, &mut cache);
        }
        cache.libraries.sort_by_key(|s| s.to_ascii_lowercase());
    }

    cache.chapters.sort_by(|a, b| {
        (&a.library, &a.source, &a.manga, &a.file).cmp(&(&b.library, &b.source, &b.manga, &b.file))
    });
    cache
}

fn has_readable_at_depth_2(source_dir: &Path) -> bool {
    let Ok(mangas) = std::fs::read_dir(source_dir) else {
        return false;
    };
    for m in mangas.filter_map(Result::ok) {
        if !m.path().is_dir() {
            continue;
        }
        if let Ok(files) = std::fs::read_dir(m.path()) {
            for f in files.filter_map(Result::ok) {
                let fp = f.path();
                if fp.is_file() && (tm_archive::is_readable(&fp) || tm_archive::is_ebook_path(&fp))
                {
                    return true;
                }
            }
        }
    }
    false
}

fn scan_library(library: &str, is_private_lib: bool, lib_root: &Path, cache: &mut IndexCache) {
    let Ok(sources) = std::fs::read_dir(lib_root) else {
        return;
    };
    for src_entry in sources.filter_map(Result::ok) {
        let src_path = src_entry.path();
        if !src_path.is_dir() {
            continue;
        }
        let src_name = src_entry.file_name().to_string_lossy().into_owned();
        if src_name.starts_with('.') || src_name.starts_with('#') {
            continue;
        }
        let nsfw = is_nsfw_source(&src_name);
        let Ok(mangas) = std::fs::read_dir(&src_path) else {
            continue;
        };
        for manga_entry in mangas.filter_map(Result::ok) {
            let manga_path = manga_entry.path();
            if !manga_path.is_dir() {
                continue;
            }
            let manga_name = manga_entry.file_name().to_string_lossy().into_owned();
            let Ok(files) = std::fs::read_dir(&manga_path) else {
                continue;
            };
            for file_entry in files.filter_map(Result::ok) {
                let file_path = file_entry.path();
                if !file_path.is_file() {
                    continue;
                }
                let file_name = file_entry.file_name().to_string_lossy().into_owned();
                let (media_type, format) =
                    if let Some(fmt) = tm_archive::ebook_extension(&file_name) {
                        ("ebook".to_owned(), Some(fmt.to_owned()))
                    } else if tm_archive::is_readable(&file_path) {
                        ("manga".to_owned(), None)
                    } else {
                        continue;
                    };
                let size_bytes = file_entry.metadata().map(|m| m.len()).unwrap_or(0);
                let hash = chapter_hash(library, &src_name, &manga_name, &file_name);
                cache.by_hash.insert(
                    hash.clone(),
                    IndexedEntry {
                        path: file_path,
                        file_name: file_name.clone(),
                        media_type: media_type.clone(),
                        is_restricted: is_private_lib || nsfw,
                    },
                );
                cache.chapters.push(IndexedChapter {
                    hash,
                    library: library.to_owned(),
                    source: src_name.clone(),
                    manga: manga_name.clone(),
                    file: file_name,
                    size_bytes,
                    is_nsfw: nsfw,
                    media_type,
                    format,
                });
            }
        }
    }
}

fn content_type_for(name: &str) -> &'static str {
    match name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .as_deref()
    {
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("avif") => "image/avif",
        _ => "application/octet-stream",
    }
}

#[derive(Debug, Deserialize)]
struct LibraryQuery {
    library: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UnlockRequest {
    pin: String,
}

async fn healthz() -> &'static str {
    "ok"
}

async fn hello(State(state): State<AppState>, headers: HeaderMap) -> Json<HelloResponse> {
    let unlocked = state.is_unlocked(&headers);
    let (libraries, count) = state
        .index
        .read()
        .map(|g| {
            let visible_libs: Vec<String> = g
                .libraries
                .iter()
                .filter(|l| unlocked || !state.is_private_library(l))
                .cloned()
                .collect();
            let visible_count = g
                .chapters
                .iter()
                .filter(|c| unlocked || (!state.is_private_library(&c.library) && !c.is_nsfw))
                .count();
            (visible_libs, visible_count)
        })
        .unwrap_or_default();
    let default_library = Some(state.resolve_default_library(&libraries, unlocked));
    Json(HelloResponse {
        server: "tachimana-server".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        lan_ip: state.config.lan_ip.clone(),
        capabilities: vec![
            "instant-index/1".to_owned(),
            "page-stream/1".to_owned(),
            "ebook-stream/1".to_owned(),
            "relay-storage/1".to_owned(),
            "queue/2".to_owned(),
        ],
        libraries,
        default_library,
        chapter_count: count,
    })
}

async fn get_index(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<LibraryQuery>,
) -> Json<Vec<IndexedChapter>> {
    let unlocked = state.is_unlocked(&headers);
    let chapters = state
        .index
        .read()
        .map(|g| {
            let target_lib = q
                .library
                .unwrap_or_else(|| state.resolve_default_library(&g.libraries, unlocked));
            g.chapters
                .iter()
                .filter(|c| {
                    if !unlocked && (state.is_private_library(&c.library) || c.is_nsfw) {
                        return false;
                    }
                    target_lib.eq_ignore_ascii_case("all")
                        || c.library.eq_ignore_ascii_case(&target_lib)
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    Json(chapters)
}

async fn get_stats(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<LibraryQuery>,
) -> Json<LibraryStats> {
    let unlocked = state.is_unlocked(&headers);
    let stats = build_stats(&state, unlocked, q.library.as_deref());
    Json(stats)
}

fn build_stats(state: &AppState, unlocked: bool, requested_lib: Option<&str>) -> LibraryStats {
    let Ok(guard) = state.index.read() else {
        return LibraryStats {
            library: "default".to_owned(),
            unlocked,
            pin_configured: state.config.pin.is_some(),
            uptime_secs: state.started_at.elapsed().as_secs(),
            last_scan_epoch: 0,
            lan_ip: state.config.lan_ip.clone(),
            total_sources: 0,
            total_manga: 0,
            total_chapters: 0,
            total_bytes: 0,
            hidden_nsfw_sources: 0,
            hidden_nsfw_chapters: 0,
            hidden_nsfw_bytes: 0,
            hidden_private_libraries: 0,
            libraries: Vec::new(),
            sources: Vec::new(),
        };
    };

    let selected_lib = requested_lib
        .filter(|l| unlocked || !state.is_private_library(l))
        .map(str::to_owned)
        .unwrap_or_else(|| state.resolve_default_library(&guard.libraries, unlocked));

    let mut hidden_private_libraries = 0usize;
    let mut lib_overviews = Vec::new();
    for lib_name in &guard.libraries {
        let is_priv = state.is_private_library(lib_name);
        if is_priv && !unlocked {
            hidden_private_libraries = hidden_private_libraries.saturating_add(1);
            continue;
        }
        let mut mangas = BTreeSet::new();
        let mut ch_count = 0usize;
        let mut bytes = 0u64;
        for ch in guard
            .chapters
            .iter()
            .filter(|c| c.library.eq_ignore_ascii_case(lib_name))
        {
            if !unlocked && ch.is_nsfw {
                continue;
            }
            mangas.insert(format!("{}/{}", ch.source, ch.manga));
            ch_count = ch_count.saturating_add(1);
            bytes = bytes.saturating_add(ch.size_bytes);
        }
        lib_overviews.push(LibraryOverview {
            name: lib_name.clone(),
            is_private: is_priv,
            manga_count: mangas.len(),
            chapter_count: ch_count,
            total_bytes: bytes,
        });
    }

    type SourceAccum = (bool, BTreeMap<String, (usize, u64)>, usize, u64);
    let mut by_source: BTreeMap<String, SourceAccum> = BTreeMap::new();
    let mut hidden_nsfw_source_set = BTreeSet::new();
    let mut hidden_nsfw_chapters = 0usize;
    let mut hidden_nsfw_bytes = 0u64;

    for ch in &guard.chapters {
        if !selected_lib.eq_ignore_ascii_case("all")
            && !ch.library.eq_ignore_ascii_case(&selected_lib)
        {
            continue;
        }
        if !unlocked && state.is_private_library(&ch.library) {
            continue;
        }
        if !unlocked && ch.is_nsfw {
            hidden_nsfw_source_set.insert(ch.source.clone());
            hidden_nsfw_chapters = hidden_nsfw_chapters.saturating_add(1);
            hidden_nsfw_bytes = hidden_nsfw_bytes.saturating_add(ch.size_bytes);
            continue;
        }
        let entry = by_source
            .entry(ch.source.clone())
            .or_insert_with(|| (ch.is_nsfw, BTreeMap::new(), 0, 0));
        let m = entry.1.entry(ch.manga.clone()).or_insert((0, 0));
        m.0 = m.0.saturating_add(1);
        m.1 = m.1.saturating_add(ch.size_bytes);
        entry.2 = entry.2.saturating_add(1);
        entry.3 = entry.3.saturating_add(ch.size_bytes);
    }

    let mut total_manga = 0usize;
    let mut total_chapters = 0usize;
    let mut total_bytes = 0u64;

    let mut sources: Vec<SourceStats> = by_source
        .into_iter()
        .map(|(source, (is_nsfw, manga_map, chapter_count, bytes))| {
            let manga_count = manga_map.len();
            total_manga = total_manga.saturating_add(manga_count);
            total_chapters = total_chapters.saturating_add(chapter_count);
            total_bytes = total_bytes.saturating_add(bytes);
            let mut top_series: Vec<MangaSummary> = manga_map
                .into_iter()
                .map(|(manga, (cc, tb))| MangaSummary {
                    manga,
                    chapter_count: cc,
                    total_bytes: tb,
                })
                .collect();
            top_series.sort_by_key(|a| std::cmp::Reverse(a.total_bytes));
            top_series.truncate(25);
            SourceStats {
                source,
                manga_count,
                chapter_count,
                total_bytes: bytes,
                is_nsfw,
                top_series,
            }
        })
        .collect();
    sources.sort_by_key(|a| std::cmp::Reverse(a.total_bytes));

    LibraryStats {
        library: selected_lib,
        unlocked,
        pin_configured: state.config.pin.is_some(),
        uptime_secs: state.started_at.elapsed().as_secs(),
        last_scan_epoch: guard.last_scan_epoch,
        lan_ip: state.config.lan_ip.clone(),
        total_sources: sources.len(),
        total_manga,
        total_chapters,
        total_bytes,
        hidden_nsfw_sources: hidden_nsfw_source_set.len(),
        hidden_nsfw_chapters,
        hidden_nsfw_bytes,
        hidden_private_libraries,
        libraries: lib_overviews,
        sources,
    }
}

async fn post_rescan(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let unlocked = state.is_unlocked(&headers);
    if state.config.has_pin() && !unlocked {
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "ok": false, "error": "Unlock required to rescan" })),
        )
            .into_response();
    }
    if let Ok(last) = state.last_rescan.lock() {
        if let Some(ts) = *last {
            if ts.elapsed() < RESCAN_COOLDOWN {
                return (
                    StatusCode::TOO_MANY_REQUESTS,
                    Json(serde_json::json!({ "ok": false, "error": "Rescan cooldown active" })),
                )
                    .into_response();
            }
        }
    }
    if state
        .rescan_in_flight
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({ "ok": false, "error": "Rescan already in progress" })),
        )
            .into_response();
    }
    let state_bg = state.clone();
    let res = tokio::task::spawn_blocking(move || state_bg.rescan()).await;
    state.rescan_in_flight.store(false, Ordering::SeqCst);
    if let Ok(mut last) = state.last_rescan.lock() {
        *last = Some(Instant::now());
    }
    if res.is_err() {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let visible = state.visible_chapter_count(unlocked);
    (
        StatusCode::OK,
        Json(serde_json::json!({ "ok": true, "chapters": visible })),
    )
        .into_response()
}

async fn post_unlock(State(state): State<AppState>, Json(body): Json<UnlockRequest>) -> Response {
    let Some(expected_pin) = state.config.pin.as_deref().filter(|p| !p.is_empty()) else {
        if !state.config.private_libraries.is_empty() {
            return (
                StatusCode::FORBIDDEN,
                Json(serde_json::json!({ "unlocked": false, "error": "PIN not configured" })),
            )
                .into_response();
        }
        return (
            StatusCode::OK,
            Json(serde_json::json!({ "unlocked": true })),
        )
            .into_response();
    };
    if let Ok(mut limiter) = state.pin_limiter.lock() {
        if let Some(until) = limiter.locked_until {
            if Instant::now() < until {
                return (
                    StatusCode::TOO_MANY_REQUESTS,
                    Json(serde_json::json!({ "unlocked": false, "error": "Too many failed PIN attempts; try again shortly" })),
                )
                    .into_response();
            }
            limiter.locked_until = None;
            limiter.consecutive_failures = 0;
        }
    }
    if !constant_time_eq(body.pin.trim().as_bytes(), expected_pin.as_bytes()) {
        if let Ok(mut limiter) = state.pin_limiter.lock() {
            limiter.consecutive_failures = limiter.consecutive_failures.saturating_add(1);
            if limiter.consecutive_failures >= MAX_PIN_FAILURES {
                limiter.locked_until = Some(Instant::now() + PIN_LOCKOUT_DURATION);
            }
        }
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "unlocked": false, "error": "Invalid PIN" })),
        )
            .into_response();
    }
    if let Ok(mut limiter) = state.pin_limiter.lock() {
        limiter.consecutive_failures = 0;
        limiter.locked_until = None;
    }
    let Some(token) = generate_session_token() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if let Ok(mut sessions) = state.sessions.write() {
        let now = Instant::now();
        sessions.retain(|_, exp| *exp > now);
        sessions.insert(token.clone(), now + SESSION_TTL);
    }
    let cookie = format!("{COOKIE_NAME}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age=43200");
    (
        StatusCode::OK,
        [(header::SET_COOKIE, cookie)],
        Json(serde_json::json!({ "unlocked": true })),
    )
        .into_response()
}

async fn post_lock(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Some(token) = extract_cookie_token(&headers) {
        if let Ok(mut sessions) = state.sessions.write() {
            sessions.remove(&token);
        }
    }
    let cookie = format!("{COOKIE_NAME}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0");
    (
        StatusCode::OK,
        [(header::SET_COOKIE, cookie)],
        Json(serde_json::json!({ "unlocked": false })),
    )
        .into_response()
}

async fn get_pages(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(hash): AxumPath<String>,
) -> Response {
    let Some(entry) = state.entry_for_hash(&hash) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if entry.is_restricted && !state.is_unlocked(&headers) {
        return StatusCode::NOT_FOUND.into_response();
    }
    if entry.media_type != "manga" {
        return StatusCode::NOT_FOUND.into_response();
    }
    let _permit = match state.page_semaphore.clone().acquire_owned().await {
        Ok(p) => p,
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    let path = entry.path;
    match tokio::task::spawn_blocking(move || tm_archive::page_names(&path)).await {
        Ok(Ok(pages)) => Json(pages).into_response(),
        _ => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn get_page(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath((hash, index)): AxumPath<(String, usize)>,
) -> Response {
    let Some(entry) = state.entry_for_hash(&hash) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if entry.is_restricted && !state.is_unlocked(&headers) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let _permit = match state.page_semaphore.clone().acquire_owned().await {
        Ok(p) => p,
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    let is_restricted = entry.is_restricted;
    let path = entry.path;
    let res = tokio::task::spawn_blocking(move || -> Option<(String, Vec<u8>)> {
        let names = tm_archive::page_names(&path).ok()?;
        let name = names.get(index)?.clone();
        let bytes = tm_archive::read_page(&path, &name).ok()?;
        Some((name, bytes))
    })
    .await;

    let cache_control = if is_restricted {
        "private, no-store"
    } else {
        "public, max-age=31536000, immutable"
    };

    match res {
        Ok(Some((name, bytes))) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, content_type_for(&name)),
                (header::CACHE_CONTROL, cache_control),
            ],
            bytes,
        )
            .into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

enum ParsedRange {
    Full,
    Partial { start: u64, end: u64 },
    Unsatisfiable,
}

fn parse_range_header(headers: &HeaderMap, total_len: u64) -> ParsedRange {
    let Some(raw) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) else {
        return ParsedRange::Full;
    };
    let Some(spec) = raw.trim().strip_prefix("bytes=") else {
        return ParsedRange::Full;
    };
    if spec.contains(',') {
        return ParsedRange::Full;
    }
    let Some((start_s, end_s)) = spec.trim().split_once('-') else {
        return ParsedRange::Unsatisfiable;
    };
    if total_len == 0 {
        return ParsedRange::Unsatisfiable;
    }
    if start_s.is_empty() {
        let Ok(suffix) = end_s.parse::<u64>() else {
            return ParsedRange::Unsatisfiable;
        };
        if suffix == 0 {
            return ParsedRange::Unsatisfiable;
        }
        let start = total_len.saturating_sub(suffix);
        return ParsedRange::Partial {
            start,
            end: total_len - 1,
        };
    }
    let Ok(start) = start_s.parse::<u64>() else {
        return ParsedRange::Unsatisfiable;
    };
    if start >= total_len {
        return ParsedRange::Unsatisfiable;
    }
    if end_s.is_empty() {
        return ParsedRange::Partial {
            start,
            end: total_len - 1,
        };
    }
    let Ok(end) = end_s.parse::<u64>() else {
        return ParsedRange::Unsatisfiable;
    };
    if end < start {
        return ParsedRange::Unsatisfiable;
    }
    ParsedRange::Partial {
        start,
        end: end.min(total_len - 1),
    }
}

async fn get_ebook(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(hash): AxumPath<String>,
) -> Response {
    use tokio::io::{AsyncReadExt, AsyncSeekExt};

    let Some(entry) = state.entry_for_hash(&hash) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if entry.is_restricted && !state.is_unlocked(&headers) {
        return StatusCode::NOT_FOUND.into_response();
    }
    if entry.media_type != "ebook" {
        return StatusCode::NOT_FOUND.into_response();
    }
    let _permit = match state.page_semaphore.clone().acquire_owned().await {
        Ok(p) => p,
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    let mut file = match tokio::fs::File::open(&entry.path).await {
        Ok(f) => f,
        Err(_) => return StatusCode::NOT_FOUND.into_response(),
    };
    let Ok(meta) = file.metadata().await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let total_len = meta.len();
    let cache_control = if entry.is_restricted {
        "private, no-store"
    } else {
        "public, max-age=31536000, immutable"
    };
    let content_type = tm_archive::ebook_mime_type(&entry.file_name);

    match parse_range_header(&headers, total_len) {
        ParsedRange::Unsatisfiable => {
            let mut resp = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
            resp.headers_mut().insert(
                header::ACCEPT_RANGES,
                header::HeaderValue::from_static("bytes"),
            );
            resp.headers_mut().insert(
                header::CACHE_CONTROL,
                header::HeaderValue::from_static(cache_control),
            );
            if let Ok(cr) = header::HeaderValue::from_str(&format!("bytes */{total_len}")) {
                resp.headers_mut().insert(header::CONTENT_RANGE, cr);
            }
            resp
        }
        ParsedRange::Partial { start, end } => {
            if file.seek(std::io::SeekFrom::Start(start)).await.is_err() {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
            let range_len = end.saturating_sub(start).saturating_add(1);
            let body = Body::from_stream(tokio_util::io::ReaderStream::new(file.take(range_len)));
            let mut resp = (
                StatusCode::PARTIAL_CONTENT,
                [
                    (header::CONTENT_TYPE, content_type),
                    (header::CACHE_CONTROL, cache_control),
                ],
                body,
            )
                .into_response();
            resp.headers_mut().insert(
                header::ACCEPT_RANGES,
                header::HeaderValue::from_static("bytes"),
            );
            if let Ok(cr) =
                header::HeaderValue::from_str(&format!("bytes {start}-{end}/{total_len}"))
            {
                resp.headers_mut().insert(header::CONTENT_RANGE, cr);
            }
            if let Ok(cl) = header::HeaderValue::from_str(&range_len.to_string()) {
                resp.headers_mut().insert(header::CONTENT_LENGTH, cl);
            }
            resp
        }
        ParsedRange::Full => {
            let body = Body::from_stream(tokio_util::io::ReaderStream::new(file));
            let mut resp = (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, content_type),
                    (header::CACHE_CONTROL, cache_control),
                ],
                body,
            )
                .into_response();
            resp.headers_mut().insert(
                header::ACCEPT_RANGES,
                header::HeaderValue::from_static("bytes"),
            );
            if let Ok(cl) = header::HeaderValue::from_str(&total_len.to_string()) {
                resp.headers_mut().insert(header::CONTENT_LENGTH, cl);
            }
            resp
        }
    }
}

async fn dashboard() -> Html<&'static str> {
    Html(DASHBOARD_HTML)
}

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(dashboard))
        .route("/healthz", get(healthz))
        .route("/hello", get(hello))
        .route("/v1/index", get(get_index))
        .route("/v1/stats", get(get_stats))
        .route("/v1/rescan", post(post_rescan))
        .route("/v1/auth/unlock", post(post_unlock))
        .route("/v1/auth/lock", post(post_lock))
        .route("/v1/pages/{hash}", get(get_pages))
        .route("/v1/page/{hash}/{index}", get(get_page))
        .route("/v1/ebook/{hash}", get(get_ebook))
        .with_state(state)
}

const DASHBOARD_HTML: &str = r##"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1" />
<title>TachiMana NAS Companion</title>
<style>
  :root {
    --bg:#09090b; --surface:#111114; --raised:#18181c; --border:rgba(255,255,255,0.1);
    --divider:rgba(255,255,255,0.06); --fg:#f4f4f6; --muted:rgba(244,244,246,0.58);
    --accent:#60a5fa; --ok:#4ade80; --warn:#fbbf24; --danger:#f87171;
  }
  * { box-sizing:border-box; }
  body { background:var(--bg); color:var(--fg); font:14px/1.5 system-ui,-apple-system,Segoe UI,sans-serif; margin:0; padding:24px 16px 48px; }
  .wrap { max-width:1040px; margin:0 auto; }
  header { display:flex; flex-wrap:wrap; align-items:center; justify-content:space-between; gap:12px; padding-bottom:16px; border-bottom:1px solid var(--border); margin-bottom:20px; }
  .brand { display:flex; align-items:center; gap:10px; }
  .dot { width:9px; height:9px; border-radius:50%; background:var(--ok); box-shadow:0 0 8px rgba(74,222,128,0.5); }
  h1 { font-size:18px; font-weight:600; margin:0; letter-spacing:-0.01em; }
  .sub { font-size:12px; color:var(--muted); }
  .actions { display:flex; align-items:center; gap:8px; flex-wrap:wrap; }
  button, select, input { font:inherit; color:var(--fg); background:var(--surface); border:1px solid var(--border); border-radius:6px; padding:6px 11px; }
  button { cursor:pointer; }
  button:hover { background:var(--raised); }
  button.primary { border-color:rgba(96,165,250,0.45); color:var(--accent); }
  .tabs { display:flex; gap:6px; margin-bottom:16px; flex-wrap:wrap; align-items:center; }
  .tab { padding:6px 12px; border-radius:6px; border:1px solid var(--border); background:var(--surface); font-size:13px; color:var(--muted); }
  .tab.active { background:var(--raised); color:var(--fg); border-color:rgba(96,165,250,0.5); }
  .cards { display:grid; grid-template-columns:repeat(auto-fit,minmax(170px,1fr)); gap:10px; margin-bottom:18px; }
  .card { background:var(--surface); border:1px solid var(--border); border-radius:8px; padding:12px 14px; }
  .label { color:var(--muted); font-size:11.5px; text-transform:uppercase; letter-spacing:0.05em; }
  .val { font-size:22px; font-weight:600; font-variant-numeric:tabular-nums; margin-top:4px; }
  .bar-wrap { background:var(--surface); border:1px solid var(--border); border-radius:8px; padding:12px 14px; margin-bottom:18px; }
  .bar { display:flex; height:10px; border-radius:4px; overflow:hidden; background:var(--raised); margin:8px 0 10px; }
  .legend { display:flex; flex-wrap:wrap; gap:12px; font-size:12px; color:var(--muted); }
  .swatch { display:inline-block; width:8px; height:8px; border-radius:2px; margin-right:5px; }
  .toolbar { display:flex; gap:8px; margin-bottom:12px; flex-wrap:wrap; align-items:center; }
  .toolbar input { flex:1; min-width:200px; }
  table { width:100%; border-collapse:collapse; background:var(--surface); border:1px solid var(--border); border-radius:8px; overflow:hidden; }
  th, td { text-align:left; padding:9px 12px; border-bottom:1px solid var(--divider); }
  th { font-size:11.5px; text-transform:uppercase; letter-spacing:0.05em; color:var(--muted); background:var(--raised); }
  tr.src-row { cursor:pointer; }
  tr.src-row:hover { background:rgba(255,255,255,0.03); }
  .num { text-align:right; font-variant-numeric:tabular-nums; }
  .series-row td { background:#0d0d10; padding:10px 16px; }
  .series-grid { display:grid; grid-template-columns:repeat(auto-fill,minmax(260px,1fr)); gap:6px 16px; font-size:12.5px; }
  .series-item { display:flex; justify-content:space-between; gap:8px; padding:3px 0; border-bottom:1px solid var(--divider); }
  .pill { display:inline-block; font-size:11px; padding:1px 6px; border-radius:4px; border:1px solid var(--border); color:var(--muted); margin-left:6px; }
  .pill.nsfw { border-color:rgba(248,113,113,0.4); color:var(--danger); }
  .notice { background:var(--surface); border:1px solid var(--border); border-radius:8px; padding:10px 14px; margin-top:14px; font-size:12.5px; color:var(--muted); display:flex; justify-content:space-between; align-items:center; flex-wrap:wrap; gap:8px; }
  .footer { margin-top:20px; display:grid; grid-template-columns:repeat(auto-fit,minmax(260px,1fr)); gap:10px; }
  .mono { font-family:ui-monospace,Consolas,monospace; font-size:12px; }
  .modal-bg { position:fixed; inset:0; background:rgba(0,0,0,0.7); display:none; align-items:center; justify-content:center; z-index:50; }
  .modal-bg.open { display:flex; }
  .modal { background:var(--surface); border:1px solid var(--border); border-radius:10px; padding:18px 20px; width:320px; max-width:92vw; }
  .modal h2 { font-size:16px; margin:0 0 8px; }
  .modal p { font-size:12.5px; color:var(--muted); margin:0 0 12px; }
  .modal input { width:100%; font-size:18px; letter-spacing:0.25em; text-align:center; margin-bottom:10px; }
  .err { color:var(--danger); font-size:12px; min-height:16px; margin-bottom:8px; }
</style>
</head>
<body>
<div class="wrap">
  <header>
    <div>
      <div class="brand"><span class="dot"></span><h1>TachiMana NAS Companion</h1></div>
      <div class="sub" id="subline">Connecting…</div>
    </div>
    <div class="actions">
      <button id="rescanBtn">Rescan Library</button>
      <button id="lockBtn" class="primary">Unlock Private</button>
    </div>
  </header>

  <div class="tabs" id="libTabs"></div>

  <div class="cards" id="kpiCards"></div>

  <div class="bar-wrap" id="barWrap" style="display:none">
    <div class="label">Storage Share by Source</div>
    <div class="bar" id="storageBar"></div>
    <div class="legend" id="storageLegend"></div>
  </div>

  <div class="toolbar">
    <input id="searchInput" type="search" placeholder="Filter sources or series…" />
    <select id="sortSelect">
      <option value="size">Sort: Storage ↓</option>
      <option value="chapters">Sort: Chapters ↓</option>
      <option value="series">Sort: Series ↓</option>
      <option value="name">Sort: Name A–Z</option>
    </select>
  </div>

  <table>
    <thead>
      <tr>
        <th>Source</th>
        <th class="num">Series</th>
        <th class="num">Chapters</th>
        <th class="num">Storage</th>
      </tr>
    </thead>
    <tbody id="sourceRows"></tbody>
  </table>

  <div class="notice" id="privacyNotice" style="display:none"></div>

  <div class="footer">
    <div class="card">
      <div class="label">Endpoints</div>
      <div class="mono" style="margin-top:6px" id="endpointsInfo"></div>
    </div>
    <div class="card">
      <div class="label">Sibling NAS Services</div>
      <div class="mono" style="margin-top:6px" id="siblingInfo"></div>
    </div>
  </div>
</div>

<div class="modal-bg" id="pinModal">
  <div class="modal">
    <h2>Unlock Private Libraries</h2>
    <p>Enter your dashboard PIN to view hidden 18+ sources and private libraries.</p>
    <input id="pinInput" type="password" inputmode="numeric" placeholder="••••" autocomplete="off" />
    <div class="err" id="pinErr"></div>
    <div style="display:flex;justify-content:flex-end;gap:8px">
      <button id="pinCancel">Cancel</button>
      <button id="pinSubmit" class="primary">Unlock</button>
    </div>
  </div>
</div>

<script>
const COLORS = ['#60a5fa','#34d399','#a78bfa','#fbbf24','#f472b6','#38bdf8','#fb923c','#94a3b8'];
let currentLib = null;
let lastData = null;
let expanded = new Set();

function fmtBytes(b) {
  if (b >= 1073741824) return (b / 1073741824).toFixed(2) + ' GB';
  if (b >= 1048576) return (b / 1048576).toFixed(1) + ' MB';
  return Math.round(b / 1024) + ' KB';
}
function fmtUptime(s) {
  const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60);
  return h > 0 ? `${h}h ${m}m` : `${m}m ${s % 60}s`;
}
function esc(str) {
  return String(str).replace(/[&<>"']/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));
}

async function load(lib) {
  const qs = lib ? `?library=${encodeURIComponent(lib)}` : '';
  const res = await fetch('/v1/stats' + qs);
  lastData = await res.json();
  currentLib = lastData.library;
  render();
}

function render() {
  const d = lastData;
  if (!d) return;
  const host = d.lanIp || location.hostname;
  document.getElementById('subline').textContent =
    `LAN ${host}:25602 · Uptime ${fmtUptime(d.uptimeSecs)} · ${d.unlocked ? 'Private Unlocked' : 'Safe Mode (Private Hidden)'}`;

  const lockBtn = document.getElementById('lockBtn');
  if (!d.pinConfigured) {
    lockBtn.style.display = 'none';
  } else {
    lockBtn.style.display = '';
    lockBtn.textContent = d.unlocked ? 'Lock Private' : 'Unlock Private (PIN)';
  }

  // Library tabs
  const tabsEl = document.getElementById('libTabs');
  tabsEl.innerHTML = '';
  for (const lib of d.libraries) {
    const b = document.createElement('button');
    b.className = 'tab' + (lib.name.toLowerCase() === d.library.toLowerCase() ? ' active' : '');
    b.innerHTML = `${esc(lib.name)} <span style="opacity:.6">(${lib.chapterCount})</span>` + (lib.isPrivate ? '<span class="pill nsfw">Private</span>' : '');
    b.onclick = () => { expanded.clear(); load(lib.name); };
    tabsEl.appendChild(b);
  }
  if (d.libraries.length > 1) {
    const allBtn = document.createElement('button');
    allBtn.className = 'tab' + (d.library.toLowerCase() === 'all' ? ' active' : '');
    allBtn.textContent = 'All Visible';
    allBtn.onclick = () => { expanded.clear(); load('all'); };
    tabsEl.appendChild(allBtn);
  }

  // KPI cards
  document.getElementById('kpiCards').innerHTML = `
    <div class="card"><div class="label">Active Library</div><div class="val" style="font-size:18px">${esc(d.library)}</div></div>
    <div class="card"><div class="label">Sources</div><div class="val">${d.totalSources}</div></div>
    <div class="card"><div class="label">Series</div><div class="val">${d.totalManga.toLocaleString()}</div></div>
    <div class="card"><div class="label">Chapters</div><div class="val">${d.totalChapters.toLocaleString()}</div></div>
    <div class="card"><div class="label">Archive Size</div><div class="val">${fmtBytes(d.totalBytes)}</div></div>
  `;

  // Storage bar
  const barWrap = document.getElementById('barWrap');
  if (d.sources.length > 0 && d.totalBytes > 0) {
    barWrap.style.display = '';
    const top = d.sources.slice(0, 7);
    const otherBytes = d.sources.slice(7).reduce((acc, s) => acc + s.totalBytes, 0);
    const slices = top.map((s, i) => ({ name: s.source, bytes: s.totalBytes, color: COLORS[i % COLORS.length] }));
    if (otherBytes > 0) slices.push({ name: 'Other', bytes: otherBytes, color: COLORS[7] });
    document.getElementById('storageBar').innerHTML = slices.map(s =>
      `<div style="width:${(s.bytes / d.totalBytes * 100).toFixed(2)}%;background:${s.color}" title="${esc(s.name)}: ${fmtBytes(s.bytes)}"></div>`
    ).join('');
    document.getElementById('storageLegend').innerHTML = slices.map(s =>
      `<span><span class="swatch" style="background:${s.color}"></span>${esc(s.name)} (${fmtBytes(s.bytes)})</span>`
    ).join('');
  } else {
    barWrap.style.display = 'none';
  }

  // Filter & sort table
  const q = document.getElementById('searchInput').value.trim().toLowerCase();
  const sort = document.getElementById('sortSelect').value;
  let list = d.sources.filter(s => {
    if (!q) return true;
    if (s.source.toLowerCase().includes(q)) return true;
    return s.topSeries.some(m => m.manga.toLowerCase().includes(q));
  });
  list.sort((a, b) => {
    if (sort === 'chapters') return b.chapterCount - a.chapterCount;
    if (sort === 'series') return b.mangaCount - a.mangaCount;
    if (sort === 'name') return a.source.localeCompare(b.source);
    return b.totalBytes - a.totalBytes;
  });

  const tbody = document.getElementById('sourceRows');
  tbody.innerHTML = '';
  if (list.length === 0) {
    tbody.innerHTML = `<tr><td colspan="4" style="text-align:center;color:var(--muted);padding:20px">No matching sources in ${esc(d.library)}.</td></tr>`;
  } else {
    for (const s of list) {
      const isExp = expanded.has(s.source);
      const tr = document.createElement('tr');
      tr.className = 'src-row';
      tr.innerHTML = `
        <td>${isExp ? '▾' : '▸'} <strong>${esc(s.source)}</strong>${s.isNsfw ? '<span class="pill nsfw">18+</span>' : ''}</td>
        <td class="num">${s.mangaCount}</td>
        <td class="num">${s.chapterCount.toLocaleString()}</td>
        <td class="num">${fmtBytes(s.totalBytes)}</td>
      `;
      tr.onclick = () => {
        if (expanded.has(s.source)) expanded.delete(s.source); else expanded.add(s.source);
        render();
      };
      tbody.appendChild(tr);

      if (isExp) {
        const str = document.createElement('tr');
        str.className = 'series-row';
        const items = s.topSeries.map(m =>
          `<div class="series-item"><span>${esc(m.manga)}</span><span class="num" style="color:var(--muted);white-space:nowrap">${m.chapterCount} ch · ${fmtBytes(m.totalBytes)}</span></div>`
        ).join('');
        str.innerHTML = `<td colspan="4"><div class="series-grid">${items}</div></td>`;
        tbody.appendChild(str);
      }
    }
  }

  // Privacy notice
  const notice = document.getElementById('privacyNotice');
  if (!d.unlocked && (d.hiddenPrivateLibraries > 0 || d.hiddenNsfwSources > 0)) {
    notice.style.display = '';
    const parts = [];
    if (d.hiddenPrivateLibraries > 0) parts.push(`${d.hiddenPrivateLibraries} private library locked`);
    if (d.hiddenNsfwSources > 0) parts.push(`${d.hiddenNsfwSources} 18+ source(s) hidden (${d.hiddenNsfwChapters} ch · ${fmtBytes(d.hiddenNsfwBytes)})`);
    notice.innerHTML = `<span>Safe Mode active: ${parts.join(' · ')}.</span><button class="primary" onclick="openPin()">Unlock with PIN</button>`;
  } else {
    notice.style.display = 'none';
  }

  document.getElementById('endpointsInfo').innerHTML =
    `API: http://${esc(host)}:25602/hello<br/>Index: /v1/index?library=${esc(d.library)}<br/>Pages: /v1/page/{hash}/{index}`;
  document.getElementById('siblingInfo').innerHTML =
    `WebDAV: http://${esc(host)}:25601<br/>Komga: http://${esc(host)}:25600`;
}

function openPin() {
  document.getElementById('pinErr').textContent = '';
  document.getElementById('pinInput').value = '';
  document.getElementById('pinModal').classList.add('open');
  document.getElementById('pinInput').focus();
}
function closePin() {
  document.getElementById('pinModal').classList.remove('open');
}

document.getElementById('lockBtn').onclick = async () => {
  if (lastData && lastData.unlocked) {
    await fetch('/v1/auth/lock', { method: 'POST' });
    expanded.clear();
    load(null);
  } else {
    openPin();
  }
};
document.getElementById('pinCancel').onclick = closePin;
document.getElementById('pinSubmit').onclick = async () => {
  const pin = document.getElementById('pinInput').value;
  const res = await fetch('/v1/auth/unlock', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ pin }),
  });
  if (res.ok) {
    closePin();
    load(currentLib);
  } else {
    document.getElementById('pinErr').textContent = 'Incorrect PIN.';
  }
};
document.getElementById('pinInput').addEventListener('keydown', e => {
  if (e.key === 'Enter') document.getElementById('pinSubmit').click();
  if (e.key === 'Escape') closePin();
});
document.getElementById('rescanBtn').onclick = async () => {
  const btn = document.getElementById('rescanBtn');
  btn.textContent = 'Scanning…';
  await fetch('/v1/rescan', { method: 'POST' });
  await load(currentLib);
  btn.textContent = 'Rescan Library';
};
document.getElementById('searchInput').oninput = render;
document.getElementById('sortSelect').onchange = render;

load(null);
</script>
</body>
</html>
"##;
