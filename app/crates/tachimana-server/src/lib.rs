//! `tachimana-server` library: instant JSON library indexing, direct single-page CBZ extraction,
//! `/hello` auto-upgrade discovery, and a zero-CDN built-in web dashboard.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use axum::extract::{Path as AxumPath, State};
use axum::http::{header, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub manga_root: PathBuf,
    pub lan_ip: Option<String>,
    pub bind_addr: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelloResponse {
    pub server: String,
    pub version: String,
    pub lan_ip: Option<String>,
    pub capabilities: Vec<String>,
    pub chapter_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexedChapter {
    pub hash: String,
    pub source: String,
    pub manga: String,
    pub file: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceStats {
    pub source: String,
    pub manga_count: usize,
    pub chapter_count: usize,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryStats {
    pub total_sources: usize,
    pub total_manga: usize,
    pub total_chapters: usize,
    pub total_bytes: u64,
    pub sources: Vec<SourceStats>,
}

#[derive(Debug, Default)]
struct IndexCache {
    chapters: Vec<IndexedChapter>,
    by_hash: BTreeMap<String, PathBuf>,
}

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<ServerConfig>,
    index: Arc<RwLock<IndexCache>>,
}

impl AppState {
    pub fn new(config: ServerConfig) -> Self {
        let state = Self {
            config: Arc::new(config),
            index: Arc::new(RwLock::new(IndexCache::default())),
        };
        state.rescan();
        state
    }

    /// Walks `<manga_root>/<source>/<manga>/<chapter>.cbz` and refreshes the in-memory index.
    pub fn rescan(&self) -> usize {
        let cache = scan_root(&self.config.manga_root);
        let count = cache.chapters.len();
        if let Ok(mut guard) = self.index.write() {
            *guard = cache;
        }
        count
    }

    fn snapshot_chapters(&self) -> Vec<IndexedChapter> {
        self.index
            .read()
            .map(|g| g.chapters.clone())
            .unwrap_or_default()
    }

    fn path_for_hash(&self, hash: &str) -> Option<PathBuf> {
        self.index
            .read()
            .ok()
            .and_then(|g| g.by_hash.get(hash).cloned())
    }
}

pub fn chapter_hash(source: &str, manga: &str, file: &str) -> String {
    let key = format!("{source}/{manga}/{file}");
    Sha256::digest(key.as_bytes())
        .iter()
        .take(16)
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn scan_root(root: &Path) -> IndexCache {
    let mut cache = IndexCache::default();
    let Ok(sources) = std::fs::read_dir(root) else {
        return cache;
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
                if !file_path.is_file() || !tm_archive::is_readable(&file_path) {
                    continue;
                }
                let file_name = file_entry.file_name().to_string_lossy().into_owned();
                let size_bytes = file_entry.metadata().map(|m| m.len()).unwrap_or(0);
                let hash = chapter_hash(&src_name, &manga_name, &file_name);
                cache.by_hash.insert(hash.clone(), file_path);
                cache.chapters.push(IndexedChapter {
                    hash,
                    source: src_name.clone(),
                    manga: manga_name.clone(),
                    file: file_name,
                    size_bytes,
                });
            }
        }
    }
    cache
        .chapters
        .sort_by(|a, b| (&a.source, &a.manga, &a.file).cmp(&(&b.source, &b.manga, &b.file)));
    cache
}

fn compute_stats(chapters: &[IndexedChapter]) -> LibraryStats {
    let mut by_source: BTreeMap<String, (std::collections::BTreeSet<String>, usize, u64)> =
        BTreeMap::new();
    let mut total_bytes = 0u64;
    for ch in chapters {
        total_bytes = total_bytes.saturating_add(ch.size_bytes);
        let entry = by_source.entry(ch.source.clone()).or_default();
        entry.0.insert(ch.manga.clone());
        entry.1 = entry.1.saturating_add(1);
        entry.2 = entry.2.saturating_add(ch.size_bytes);
    }
    let mut total_manga = 0usize;
    let sources: Vec<SourceStats> = by_source
        .into_iter()
        .map(|(source, (mangas, chapter_count, bytes))| {
            let manga_count = mangas.len();
            total_manga = total_manga.saturating_add(manga_count);
            SourceStats {
                source,
                manga_count,
                chapter_count,
                total_bytes: bytes,
            }
        })
        .collect();
    LibraryStats {
        total_sources: sources.len(),
        total_manga,
        total_chapters: chapters.len(),
        total_bytes,
        sources,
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

async fn healthz() -> &'static str {
    "ok"
}

async fn hello(State(state): State<AppState>) -> Json<HelloResponse> {
    let chapters = state.snapshot_chapters();
    Json(HelloResponse {
        server: "tachimana-server".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        lan_ip: state.config.lan_ip.clone(),
        capabilities: vec![
            "instant-index/1".to_owned(),
            "page-stream/1".to_owned(),
            "relay-storage/1".to_owned(),
            "queue/2".to_owned(),
        ],
        chapter_count: chapters.len(),
    })
}

async fn get_index(State(state): State<AppState>) -> Json<Vec<IndexedChapter>> {
    Json(state.snapshot_chapters())
}

async fn get_stats(State(state): State<AppState>) -> Json<LibraryStats> {
    let chapters = state.snapshot_chapters();
    Json(compute_stats(&chapters))
}

async fn get_pages(State(state): State<AppState>, AxumPath(hash): AxumPath<String>) -> Response {
    let Some(path) = state.path_for_hash(&hash) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match tokio::task::spawn_blocking(move || tm_archive::page_names(&path)).await {
        Ok(Ok(pages)) => Json(pages).into_response(),
        _ => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn get_page(
    State(state): State<AppState>,
    AxumPath((hash, index)): AxumPath<(String, usize)>,
) -> Response {
    let Some(path) = state.path_for_hash(&hash) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let res = tokio::task::spawn_blocking(move || -> Option<(String, Vec<u8>)> {
        let names = tm_archive::page_names(&path).ok()?;
        let name = names.get(index)?.clone();
        let bytes = tm_archive::read_page(&path, &name).ok()?;
        Some((name, bytes))
    })
    .await;

    match res {
        Ok(Some((name, bytes))) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, content_type_for(&name)),
                (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
            ],
            bytes,
        )
            .into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn dashboard(State(state): State<AppState>) -> Html<String> {
    let stats = compute_stats(&state.snapshot_chapters());
    let total_mb = stats.total_bytes as f64 / (1024.0 * 1024.0);
    let mut rows = String::new();
    for s in &stats.sources {
        let mb = s.total_bytes as f64 / (1024.0 * 1024.0);
        rows.push_str(&format!(
            "<tr><td>{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{:.1} MB</td></tr>",
            s.source, s.manga_count, s.chapter_count, mb
        ));
    }
    Html(format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<title>TachiMana NAS Companion</title>
<style>
  body {{ background:#0a0a0c; color:#f2f2f5; font:14px/1.5 system-ui,sans-serif; max-width:860px; margin:32px auto; padding:0 16px; }}
  h1 {{ font-size:20px; font-weight:600; margin:0 0 16px; }}
  .cards {{ display:grid; grid-template-columns:repeat(3,1fr); gap:12px; margin-bottom:20px; }}
  .card {{ background:#141418; border:1px solid rgba(255,255,255,0.1); border-radius:6px; padding:12px 14px; }}
  .label {{ color:rgba(255,255,255,0.55); font-size:12px; }}
  .val {{ font-size:22px; font-variant-numeric:tabular-nums; margin-top:4px; }}
  table {{ width:100%; border-collapse:collapse; background:#141418; border:1px solid rgba(255,255,255,0.1); }}
  th, td {{ text-align:left; padding:8px 12px; border-bottom:1px solid rgba(255,255,255,0.07); }}
  .num {{ text-align:right; font-variant-numeric:tabular-nums; }}
</style>
</head>
<body>
  <h1>TachiMana NAS Companion (tachimana-server)</h1>
  <div class="cards">
    <div class="card"><div class="label">Series</div><div class="val">{}</div></div>
    <div class="card"><div class="label">Chapters</div><div class="val">{}</div></div>
    <div class="card"><div class="label">Archive Size</div><div class="val">{:.1} MB</div></div>
  </div>
  <table>
    <thead><tr><th>Source</th><th class="num">Series</th><th class="num">Chapters</th><th class="num">Storage</th></tr></thead>
    <tbody>{}</tbody>
  </table>
</body>
</html>"#,
        stats.total_manga, stats.total_chapters, total_mb, rows
    ))
}

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(dashboard))
        .route("/healthz", get(healthz))
        .route("/hello", get(hello))
        .route("/v1/index", get(get_index))
        .route("/v1/stats", get(get_stats))
        .route("/v1/pages/{hash}", get(get_pages))
        .route("/v1/page/{hash}/{index}", get(get_page))
        .with_state(state)
}
