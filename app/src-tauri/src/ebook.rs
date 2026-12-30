//! Ebook opening, chapter retrieval, search, progress, bookmarks, annotations, and media-type
//! toggling (Milestone M4).

use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tauri::{AppHandle, State};
use tm_db::{media_type, Chapter, EbookBookmark, Manga, NewEbookAnnotation, NewEbookBookmark};
use tm_ebook::{EbookDocument, EbookError, EbookFormat, MAX_BOOK_BYTES};

use crate::commands::chapter_or_404;
use crate::dto::{
    CmdError, EbookAnnotationDto, EbookAnnotationUpsertDto, EbookBookmarkDto,
    EbookBookmarkUpsertDto, EbookChapterContentDto, EbookChapterMetaDto, EbookDocumentDto,
    EbookProgressDto, EbookSearchHitDto, EbookSearchMatchDto, EbookTocEntryDto, MangaDto,
};
use crate::state::AppState;

type R<T> = Result<T, CmdError>;

const MAX_CACHED_BOOKS: usize = 16;
const MAX_LOCATOR_BYTES: usize = 16 * 1024;
const MAX_LABEL_CHARS: usize = 500;
const MAX_TEXT_CHARS: usize = 8_000;
const MAX_QUERY_CHARS: usize = 500;

#[derive(Clone)]
pub struct CachedEbook {
    pub path: PathBuf,
    pub mime_type: String,
    pub doc: Arc<EbookDocument>,
    pub last_used: u64,
}

/// Bounded in-memory cache of parsed `EbookDocument`s keyed by `chapter_id`.
pub struct EbookState {
    entries: Mutex<HashMap<i64, CachedEbook>>,
    tick: AtomicU64,
}

impl Default for EbookState {
    fn default() -> Self {
        Self::new()
    }
}

impl EbookState {
    pub fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            tick: AtomicU64::new(1),
        }
    }

    pub fn get(&self, chapter_id: i64) -> Option<CachedEbook> {
        let mut g = self.entries.lock().ok()?;
        let next_tick = self.tick.fetch_add(1, Ordering::Relaxed);
        let entry = g.get_mut(&chapter_id)?;
        if !entry.path.is_file() {
            g.remove(&chapter_id);
            return None;
        }
        entry.last_used = next_tick;
        Some(entry.clone())
    }

    pub fn insert(
        &self,
        chapter_id: i64,
        path: PathBuf,
        mime_type: String,
        doc: Arc<EbookDocument>,
    ) {
        let Ok(mut g) = self.entries.lock() else {
            return;
        };
        let next_tick = self.tick.fetch_add(1, Ordering::Relaxed);
        if !g.contains_key(&chapter_id) && g.len() >= MAX_CACHED_BOOKS {
            if let Some(evict_id) = g.iter().min_by_key(|(_, v)| v.last_used).map(|(k, _)| *k) {
                g.remove(&evict_id);
            }
        }
        g.insert(
            chapter_id,
            CachedEbook {
                path,
                mime_type,
                doc,
                last_used: next_tick,
            },
        );
    }

    pub fn invalidate(&self, chapter_id: i64) {
        if let Ok(mut g) = self.entries.lock() {
            g.remove(&chapter_id);
        }
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

pub fn extract_ebook_locator(memo: &str) -> Option<String> {
    let v = serde_json::from_str::<serde_json::Value>(memo).ok()?;
    let loc = v.get("ebookLocator")?;
    if loc.is_null() {
        return None;
    }
    match loc {
        serde_json::Value::String(s) if !s.trim().is_empty() => Some(s.clone()),
        serde_json::Value::Object(_) => serde_json::to_string(loc).ok(),
        _ => None,
    }
}

pub fn merge_ebook_locator(memo: &str, locator: &serde_json::Value) -> String {
    let mut obj = serde_json::from_str::<serde_json::Value>(memo)
        .ok()
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    obj.insert("ebookLocator".to_owned(), locator.clone());
    serde_json::Value::Object(obj).to_string()
}

fn map_ebook_err(e: EbookError) -> CmdError {
    match e {
        EbookError::DrmProtected => CmdError::new("drm", "DRM-protected books are not supported"),
        other => CmdError::new("ebook", other.to_string()),
    }
}

fn mime_for_format(fmt: EbookFormat) -> &'static str {
    match fmt {
        EbookFormat::Epub => "application/epub+zip",
        EbookFormat::Pdf => "application/pdf",
        EbookFormat::Fb2 => "application/x-fictionbook+xml",
        EbookFormat::Mobi => "application/x-mobipocket-ebook",
        EbookFormat::Azw3 => "application/vnd.amazon.ebook",
        EbookFormat::Txt => "text/plain; charset=utf-8",
    }
}

fn infer_format(path: &Path, manga: &Manga, ch: &Chapter) -> Option<EbookFormat> {
    path.file_name()
        .and_then(|n| n.to_str())
        .and_then(EbookFormat::from_extension)
        .or_else(|| EbookFormat::from_extension(&ch.url))
        .or_else(|| {
            manga
                .ebook_format
                .as_deref()
                .and_then(EbookFormat::from_extension)
        })
}

/// Resolve an ebook file synchronously from local storage or a finished download.
pub fn resolve_ebook_file_sync(state: &AppState, manga: &Manga, ch: &Chapter) -> Option<PathBuf> {
    if manga.is_local() {
        let p = tm_local::chapter_path(&state.paths.local_library_dir(), &ch.url)?;
        if p.is_file() {
            return Some(p);
        }
        return None;
    }
    let dir = crate::downloads::downloaded_dir(state, manga, ch)?;
    let rd = std::fs::read_dir(&dir).ok()?;
    let mut fallback: Option<PathBuf> = None;
    for entry in rd.filter_map(Result::ok) {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        if tm_archive::is_ebook_path(&p) {
            return Some(p);
        }
        if fallback.is_none()
            && entry
                .file_name()
                .to_str()
                .is_some_and(|n| !n.starts_with('.') && n != "meta.json")
        {
            fallback = Some(p);
        }
    }
    fallback
}

/// Resolve an ebook file asynchronously: local file -> finished download -> NAS mirror/stream.
pub async fn resolve_ebook_file_async(state: &AppState, manga: &Manga, ch: &Chapter) -> R<PathBuf> {
    if let Some(local) = resolve_ebook_file_sync(state, manga, ch) {
        return Ok(local);
    }
    if let Some(nas_path) = crate::nas::fetch_chapter(state, manga, ch).await {
        if nas_path.is_file() {
            return Ok(nas_path);
        }
    }
    Err(CmdError::not_found("That ebook file"))
}

/// Resolve an ebook file + MIME type synchronously when possible, falling back to NAS fetch when
/// NAS is enabled (used by `tm://ebook/<chapterId>/file`).
pub fn resolve_ebook_file_and_mime_for_protocol(
    state: &AppState,
    cache: &EbookState,
    chapter_id: i64,
) -> R<(PathBuf, String)> {
    if let Some(cached) = cache.get(chapter_id) {
        return Ok((cached.path, cached.mime_type));
    }
    let ch = chapter_or_404(state, chapter_id)?;
    let manga = state
        .db
        .manga(ch.manga_id)?
        .ok_or_else(|| CmdError::not_found("That manga"))?;
    let path = if let Some(p) = resolve_ebook_file_sync(state, &manga, &ch) {
        p
    } else if crate::nas::is_enabled(state) {
        let fetched = tauri::async_runtime::block_on(crate::nas::fetch_chapter(state, &manga, &ch));
        fetched
            .filter(|p| p.is_file())
            .ok_or_else(|| CmdError::not_found("That ebook file"))?
    } else {
        return Err(CmdError::not_found("That ebook file"));
    };
    let mime = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| tm_archive::is_ebook(n))
        .map(tm_archive::ebook_mime_type)
        .or_else(|| infer_format(&path, &manga, &ch).map(mime_for_format))
        .unwrap_or("application/octet-stream")
        .to_owned();
    Ok((path, mime))
}

fn parse_ebook_at(path: &Path, manga: &Manga, ch: &Chapter) -> R<(EbookDocument, String)> {
    let format = infer_format(path, manga, ch).ok_or_else(|| {
        CmdError::new(
            "invalid",
            format!("Unsupported ebook format for {}", path.display()),
        )
    })?;
    let meta = std::fs::metadata(path)
        .map_err(|e| CmdError::new("io", format!("Couldn't open ebook: {e}")))?;
    if meta.len() > MAX_BOOK_BYTES {
        return Err(CmdError::new(
            "ebook",
            "That ebook exceeds the maximum supported file size.",
        ));
    }
    let file =
        File::open(path).map_err(|e| CmdError::new("io", format!("Couldn't open ebook: {e}")))?;
    let mut bytes = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
    file.take(MAX_BOOK_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| CmdError::new("io", format!("Couldn't read ebook: {e}")))?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_BOOK_BYTES {
        return Err(CmdError::new(
            "ebook",
            "That ebook exceeds the maximum supported file size.",
        ));
    }
    let fallback_title = Some(manga.title.as_str()).filter(|s| !s.trim().is_empty());
    let doc = tm_ebook::parse_bytes(&bytes, format, fallback_title).map_err(map_ebook_err)?;
    let mime = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| tm_archive::is_ebook(n))
        .map(tm_archive::ebook_mime_type)
        .unwrap_or_else(|| mime_for_format(format))
        .to_owned();
    Ok((doc, mime))
}

pub async fn open_ebook_doc(
    state: &AppState,
    cache: &EbookState,
    chapter_id: i64,
) -> R<(Manga, Chapter, CachedEbook)> {
    let ch = chapter_or_404(state, chapter_id)?;
    let manga = state
        .db
        .manga(ch.manga_id)?
        .ok_or_else(|| CmdError::not_found("That manga"))?;
    if let Some(cached) = cache.get(chapter_id) {
        return Ok((manga, ch, cached));
    }
    let path = resolve_ebook_file_async(state, &manga, &ch).await?;
    let (m_clone, c_clone, p_clone) = (manga.clone(), ch.clone(), path.clone());
    let (doc, mime) =
        tauri::async_runtime::spawn_blocking(move || parse_ebook_at(&p_clone, &m_clone, &c_clone))
            .await
            .map_err(|e| CmdError::internal(format!("Ebook parser task failed: {e}")))??;
    let doc = Arc::new(doc);
    cache.insert(chapter_id, path.clone(), mime.clone(), Arc::clone(&doc));
    let cached = cache.get(chapter_id).unwrap_or(CachedEbook {
        path,
        mime_type: mime,
        doc,
        last_used: 0,
    });
    Ok((manga, ch, cached))
}

pub fn open_ebook_doc_blocking(
    state: &AppState,
    cache: &EbookState,
    chapter_id: i64,
) -> R<CachedEbook> {
    if let Some(cached) = cache.get(chapter_id) {
        return Ok(cached);
    }
    let (path, _) = resolve_ebook_file_and_mime_for_protocol(state, cache, chapter_id)?;
    let ch = chapter_or_404(state, chapter_id)?;
    let manga = state
        .db
        .manga(ch.manga_id)?
        .ok_or_else(|| CmdError::not_found("That manga"))?;
    let (doc, mime) = parse_ebook_at(&path, &manga, &ch)?;
    let doc = Arc::new(doc);
    cache.insert(chapter_id, path.clone(), mime.clone(), Arc::clone(&doc));
    Ok(cache.get(chapter_id).unwrap_or(CachedEbook {
        path,
        mime_type: mime,
        doc,
        last_used: 0,
    }))
}

#[tauri::command]
pub async fn ebook_open(
    state: State<'_, AppState>,
    cache: State<'_, EbookState>,
    chapter_id: i64,
) -> R<EbookDocumentDto> {
    let (manga, ch, cached) = open_ebook_doc(&state, &cache, chapter_id).await?;
    let doc = &cached.doc;
    let chapters = doc
        .chapters
        .iter()
        .map(|c| EbookChapterMetaDto {
            index: u32::try_from(c.index).unwrap_or(u32::MAX),
            title: c.title.clone(),
        })
        .collect();
    Ok(EbookDocumentDto {
        manga_id: manga.id,
        chapter_id: ch.id,
        format: doc.metadata.format.as_str().to_owned(),
        title: doc.metadata.title.clone(),
        author: doc.metadata.author.clone(),
        description: doc.metadata.description.clone(),
        subjects: doc.metadata.subjects.clone(),
        page_count: doc.metadata.page_count,
        chapter_count: u32::try_from(doc.chapters.len()).unwrap_or(u32::MAX),
        toc: doc.toc.iter().map(EbookTocEntryDto::from).collect(),
        chapters,
        file_url: format!("ebook/{}/file", ch.id),
        last_page_read: ch.last_page_read,
        read: ch.read,
        locator_json: extract_ebook_locator(&ch.memo),
    })
}

#[tauri::command]
pub async fn ebook_chapter(
    state: State<'_, AppState>,
    cache: State<'_, EbookState>,
    chapter_id: i64,
    index: usize,
) -> R<EbookChapterContentDto> {
    let (_, _, cached) = open_ebook_doc(&state, &cache, chapter_id).await?;
    let section = cached
        .doc
        .chapters
        .get(index)
        .ok_or_else(|| CmdError::not_found("That chapter section"))?;
    Ok(EbookChapterContentDto {
        chapter_id,
        index: u32::try_from(section.index).unwrap_or(u32::MAX),
        title: section.title.clone(),
        html: section.html.clone(),
        plain_text: section.plain_text.clone(),
    })
}

#[tauri::command]
pub async fn ebook_search(
    state: State<'_, AppState>,
    cache: State<'_, EbookState>,
    chapter_id: i64,
    query: String,
    max_hits_per_chapter: Option<usize>,
) -> R<Vec<EbookSearchHitDto>> {
    if query.chars().count() > MAX_QUERY_CHARS {
        return Err(CmdError::new("invalid", "Search query is too long."));
    }
    let limit = max_hits_per_chapter.unwrap_or(20).clamp(1, 100);
    let (_, _, cached) = open_ebook_doc(&state, &cache, chapter_id).await?;
    let hits = tm_ebook::search_document(&cached.doc, &query, limit);
    Ok(hits
        .into_iter()
        .map(|h| EbookSearchHitDto {
            chapter_index: u32::try_from(h.chapter_index).unwrap_or(u32::MAX),
            chapter_title: h.chapter_title,
            matches: h
                .matches
                .into_iter()
                .map(|m| EbookSearchMatchDto {
                    char_offset: u32::try_from(m.char_offset).unwrap_or(u32::MAX),
                    snippet: m.snippet,
                    match_start: u32::try_from(m.match_start).unwrap_or(u32::MAX),
                    match_len: u32::try_from(m.match_len).unwrap_or(u32::MAX),
                })
                .collect(),
        })
        .collect())
}

pub fn save_ebook_progress_inner(state: &AppState, progress: &EbookProgressDto) -> R<Chapter> {
    if progress.last_page_read < 0 || progress.pages_left < 0 {
        return Err(CmdError::new(
            "invalid",
            "Progress values must be non-negative.",
        ));
    }
    let ch = chapter_or_404(state, progress.chapter_id)?;
    if let Some(ref loc_str) = progress.locator_json {
        if loc_str.len() > MAX_LOCATOR_BYTES {
            return Err(CmdError::new("invalid", "Locator payload is too large."));
        }
        let loc_val: serde_json::Value = serde_json::from_str(loc_str)
            .map_err(|e| CmdError::new("invalid", format!("Invalid ebook locator JSON: {e}")))?;
        let merged = merge_ebook_locator(&ch.memo, &loc_val);
        state.db.set_chapter_memo(ch.id, &merged)?;
    }
    let finished = progress.read || ch.read;
    state.db.mark_progress(
        ch.id,
        progress.last_page_read,
        progress.pages_left,
        finished,
    )?;
    state.db.record_history(ch.id)?;
    crate::changes::ebook_progress(state, ch.id);
    crate::changes::history(state, ch.id);
    Ok(ch)
}

#[tauri::command]
pub fn ebook_save_progress(
    app: AppHandle,
    state: State<'_, AppState>,
    progress: EbookProgressDto,
) -> R<()> {
    let ch = save_ebook_progress_inner(&state, &progress)?;
    if progress.read && !ch.read {
        crate::track::push_finished(&app, ch.manga_id, ch.chapter_number);
    }
    Ok(())
}

#[tauri::command]
pub fn ebook_bookmarks_list(state: State<'_, AppState>, manga_id: i64) -> R<Vec<EbookBookmarkDto>> {
    let rows = state.db.ebook_bookmarks(manga_id)?;
    Ok(rows.iter().map(EbookBookmarkDto::from).collect())
}

fn validate_locator_str(raw: &str, field: &str) -> R<()> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CmdError::new(
            "invalid",
            format!("{field} cannot be empty."),
        ));
    }
    if trimmed.len() > MAX_LOCATOR_BYTES {
        return Err(CmdError::new("invalid", format!("{field} is too large.")));
    }
    Ok(())
}

pub fn upsert_bookmark_inner(
    state: &AppState,
    input: &EbookBookmarkUpsertDto,
) -> R<EbookBookmarkDto> {
    validate_locator_str(&input.locator, "Locator")?;
    if input.label.chars().count() > MAX_LABEL_CHARS {
        return Err(CmdError::new("invalid", "Bookmark label is too long."));
    }
    if input.excerpt.chars().count() > MAX_TEXT_CHARS {
        return Err(CmdError::new("invalid", "Bookmark excerpt is too long."));
    }
    let ch = chapter_or_404(state, input.chapter_id)?;
    if ch.manga_id != input.manga_id {
        return Err(CmdError::new(
            "invalid",
            "Chapter does not belong to that book.",
        ));
    }
    let now = now_ms();
    let saved = state.db.upsert_ebook_bookmark(&NewEbookBookmark {
        manga_id: input.manga_id,
        chapter_id: input.chapter_id,
        locator: input.locator.trim(),
        label: input.label.trim(),
        excerpt: input.excerpt.trim(),
        created_at: now,
        modified_at: now,
        deleted_at: None,
    })?;
    crate::changes::ebook_bookmark(state, &saved);
    Ok(EbookBookmarkDto::from(&saved))
}

#[tauri::command]
pub fn ebook_bookmark_upsert(
    state: State<'_, AppState>,
    input: EbookBookmarkUpsertDto,
) -> R<EbookBookmarkDto> {
    upsert_bookmark_inner(&state, &input)
}

fn find_bookmark_by_id(state: &AppState, id: i64) -> R<Option<EbookBookmark>> {
    Ok(state.db.read(|c| {
        let mut st = c.prepare("SELECT * FROM ebook_bookmarks WHERE _id = ?1")?;
        let mut rows = st.query_map([id], EbookBookmark::from_row)?;
        match rows.next() {
            Some(row) => Ok(Some(row?)),
            None => Ok(None),
        }
    })?)
}

fn find_bookmark_by_locator(
    state: &AppState,
    chapter_id: i64,
    locator: &str,
) -> R<Option<EbookBookmark>> {
    Ok(state.db.read(|c| {
        let mut st =
            c.prepare("SELECT * FROM ebook_bookmarks WHERE chapter_id = ?1 AND locator = ?2")?;
        let mut rows = st.query_map((chapter_id, locator), EbookBookmark::from_row)?;
        match rows.next() {
            Some(row) => Ok(Some(row?)),
            None => Ok(None),
        }
    })?)
}

pub fn delete_bookmark_inner(
    state: &AppState,
    id: Option<i64>,
    chapter_id: Option<i64>,
    locator: Option<&str>,
) -> R<()> {
    let now = now_ms();
    let updated = match (id, chapter_id, locator) {
        (Some(bid), _, _) => {
            if find_bookmark_by_id(state, bid)?.is_none() {
                return Ok(());
            }
            state.db.soft_delete_ebook_bookmark(bid, now)?;
            find_bookmark_by_id(state, bid)?
        }
        (None, Some(cid), Some(loc)) => {
            let loc = loc.trim();
            if find_bookmark_by_locator(state, cid, loc)?.is_none() {
                return Ok(());
            }
            state
                .db
                .soft_delete_ebook_bookmark_by_locator(cid, loc, now)?;
            find_bookmark_by_locator(state, cid, loc)?
        }
        _ => {
            return Err(CmdError::new(
                "invalid",
                "Provide either bookmark id or (chapterId, locator).",
            ));
        }
    };
    if let Some(bm) = updated {
        crate::changes::ebook_bookmark(state, &bm);
    }
    Ok(())
}

#[tauri::command]
pub fn ebook_bookmark_delete(
    state: State<'_, AppState>,
    id: Option<i64>,
    chapter_id: Option<i64>,
    locator: Option<String>,
) -> R<()> {
    delete_bookmark_inner(&state, id, chapter_id, locator.as_deref())
}

#[tauri::command]
pub fn ebook_annotations_list(
    state: State<'_, AppState>,
    manga_id: i64,
) -> R<Vec<EbookAnnotationDto>> {
    let rows = state.db.ebook_annotations(manga_id)?;
    Ok(rows.iter().map(EbookAnnotationDto::from).collect())
}

const VALID_COLORS: &[&str] = &["yellow", "green", "blue", "pink"];

pub fn upsert_annotation_inner(
    state: &AppState,
    input: &EbookAnnotationUpsertDto,
) -> R<EbookAnnotationDto> {
    validate_locator_str(&input.locator_start, "Start locator")?;
    validate_locator_str(&input.locator_end, "End locator")?;
    if input.selected_text.chars().count() > MAX_TEXT_CHARS {
        return Err(CmdError::new("invalid", "Selected text is too long."));
    }
    if input.note.chars().count() > MAX_TEXT_CHARS {
        return Err(CmdError::new("invalid", "Note is too long."));
    }
    let color = input.color.trim().to_ascii_lowercase();
    if !VALID_COLORS.contains(&color.as_str()) {
        return Err(CmdError::new(
            "invalid",
            "Highlight color must be yellow, green, blue, or pink.",
        ));
    }
    let ch = chapter_or_404(state, input.chapter_id)?;
    if ch.manga_id != input.manga_id {
        return Err(CmdError::new(
            "invalid",
            "Chapter does not belong to that book.",
        ));
    }
    let sync_uuid = input
        .sync_uuid
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(tm_sync::queue::new_event_id);
    if sync_uuid.len() > 128 {
        return Err(CmdError::new("invalid", "Annotation UUID is too long."));
    }
    let now = now_ms();
    let created_at = state
        .db
        .ebook_annotation_by_uuid(&sync_uuid)?
        .map_or(now, |existing| existing.created_at);
    let saved = state.db.upsert_ebook_annotation(&NewEbookAnnotation {
        sync_uuid: &sync_uuid,
        manga_id: input.manga_id,
        chapter_id: input.chapter_id,
        locator_start: input.locator_start.trim(),
        locator_end: input.locator_end.trim(),
        selected_text: input.selected_text.trim(),
        note: input.note.trim(),
        color: &color,
        created_at,
        modified_at: now,
        deleted_at: None,
    })?;
    crate::changes::ebook_annotation(state, &saved);
    Ok(EbookAnnotationDto::from(&saved))
}

#[tauri::command]
pub fn ebook_annotation_upsert(
    state: State<'_, AppState>,
    input: EbookAnnotationUpsertDto,
) -> R<EbookAnnotationDto> {
    upsert_annotation_inner(&state, &input)
}

pub fn delete_annotation_inner(state: &AppState, sync_uuid: &str) -> R<()> {
    let uuid = sync_uuid.trim();
    if uuid.is_empty() {
        return Err(CmdError::new("invalid", "Missing annotation syncUuid."));
    }
    if state.db.ebook_annotation_by_uuid(uuid)?.is_none() {
        return Ok(());
    }
    let now = now_ms();
    state.db.soft_delete_ebook_annotation(uuid, now)?;
    if let Some(ann) = state.db.ebook_annotation_by_uuid(uuid)? {
        crate::changes::ebook_annotation(state, &ann);
    }
    Ok(())
}

#[tauri::command]
pub fn ebook_annotation_delete(state: State<'_, AppState>, sync_uuid: String) -> R<()> {
    delete_annotation_inner(&state, &sync_uuid)
}

pub fn set_media_type_inner(
    state: &AppState,
    manga_id: i64,
    mtype: i64,
    ebook_format: Option<&str>,
) -> R<MangaDto> {
    if mtype != media_type::MANGA && mtype != media_type::EBOOK {
        return Err(CmdError::new(
            "invalid",
            "Unknown mediaType (expected 0 or 1).",
        ));
    }
    let manga = state
        .db
        .manga(manga_id)?
        .ok_or_else(|| CmdError::not_found("That manga"))?;
    let resolved_format: Option<String> = if mtype == media_type::EBOOK {
        let explicit = ebook_format
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| {
                EbookFormat::from_extension(s)
                    .map(|f| f.as_str().to_owned())
                    .ok_or_else(|| {
                        CmdError::new("invalid", format!("Unsupported ebook format: {s}"))
                    })
            })
            .transpose()?;
        match explicit {
            Some(f) => Some(f),
            None => {
                let inferred = state.db.chapters(manga_id)?.into_iter().find_map(|c| {
                    EbookFormat::from_extension(&c.url).map(|f| f.as_str().to_owned())
                });
                inferred
                    .or_else(|| manga.ebook_format.clone())
                    .or_else(|| Some("epub".to_owned()))
            }
        }
    } else {
        None
    };

    state
        .db
        .set_media_type(manga_id, mtype, resolved_format.as_deref())?;
    let memo = tm_local::with_ebook_memo(&manga.memo, mtype, resolved_format.as_deref());
    state.db.set_manga_memo(manga_id, &memo)?;

    let updated = state
        .db
        .manga(manga_id)?
        .ok_or_else(|| CmdError::not_found("That manga"))?;
    Ok(MangaDto::from(&updated))
}

#[tauri::command]
pub fn manga_set_media_type(
    state: State<'_, AppState>,
    cache: State<'_, EbookState>,
    manga_id: i64,
    media_type: i64,
    ebook_format: Option<String>,
) -> R<MangaDto> {
    if let Ok(chapters) = state.db.chapters(manga_id) {
        for ch in chapters {
            cache.invalidate(ch.id);
        }
    }
    set_media_type_inner(&state, manga_id, media_type, ebook_format.as_deref())
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]
    use super::*;
    use tm_core::AppPaths;

    fn fixture_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/ebooks")
    }

    #[test]
    fn opens_searches_saves_progress_and_study_tools() {
        tauri::async_runtime::block_on(async {
            let tmp = tempfile::tempdir().unwrap();
            let paths = AppPaths::at(tmp.path().join("data")).unwrap();
            std::fs::create_dir_all(paths.local_library_dir()).unwrap();
            std::fs::copy(
                fixture_dir().join("sample.epub"),
                paths.local_library_dir().join("Sample.epub"),
            )
            .unwrap();

            let state = AppState::open(paths.clone()).unwrap();
            let cache = EbookState::new();

            let imp = tm_local::scan(&state.db, &paths.local_library_dir()).unwrap();
            assert_eq!(imp.manga_added, 1);

            let lib = state.db.library().unwrap();
            let manga = &lib[0];
            assert_eq!(manga.media_type, media_type::EBOOK);
            let ch = state.db.chapters(manga.id).unwrap().remove(0);

            let (m, c, cached) = open_ebook_doc(&state, &cache, ch.id).await.unwrap();
            assert_eq!(m.id, manga.id);
            assert_eq!(c.id, ch.id);
            assert_eq!(cached.doc.metadata.format, EbookFormat::Epub);
            assert!(!cached.doc.chapters.is_empty());

            // Search inside opened document
            let hits = tm_ebook::search_document(&cached.doc, "chapter", 10);
            assert!(!hits.is_empty());

            // Save progress + ebookLocator
            let loc = r#"{"spineIndex":1,"charOffset":42,"fraction":0.35}"#;
            save_ebook_progress_inner(
                &state,
                &EbookProgressDto {
                    chapter_id: ch.id,
                    last_page_read: 3500,
                    pages_left: 6500,
                    read: false,
                    locator_json: Some(loc.to_owned()),
                },
            )
            .unwrap();
            let updated_ch = state.db.chapter(ch.id).unwrap().unwrap();
            assert_eq!(updated_ch.last_page_read, 3500);
            assert!(extract_ebook_locator(&updated_ch.memo).is_some());

            // Upsert and delete bookmark
            let bm = upsert_bookmark_inner(
                &state,
                &EbookBookmarkUpsertDto {
                    manga_id: manga.id,
                    chapter_id: ch.id,
                    locator: loc.to_owned(),
                    label: "Start of Ch 2".into(),
                    excerpt: "Sample excerpt".into(),
                },
            )
            .unwrap();
            assert_eq!(state.db.ebook_bookmarks(manga.id).unwrap().len(), 1);
            delete_bookmark_inner(&state, Some(bm.id), None, None).unwrap();
            assert!(state.db.ebook_bookmarks(manga.id).unwrap().is_empty());

            // Upsert and delete annotation
            let ann = upsert_annotation_inner(
                &state,
                &EbookAnnotationUpsertDto {
                    sync_uuid: None,
                    manga_id: manga.id,
                    chapter_id: ch.id,
                    locator_start: loc.to_owned(),
                    locator_end: r#"{"spineIndex":1,"charOffset":64,"fraction":0.36}"#.into(),
                    selected_text: "highlighted quote".into(),
                    note: "important".into(),
                    color: "green".into(),
                },
            )
            .unwrap();
            assert_eq!(ann.color, "green");
            assert_eq!(state.db.ebook_annotations(manga.id).unwrap().len(), 1);
            delete_annotation_inner(&state, &ann.sync_uuid).unwrap();
            assert!(state.db.ebook_annotations(manga.id).unwrap().is_empty());

            // Media type toggle
            let as_comic = set_media_type_inner(&state, manga.id, media_type::MANGA, None).unwrap();
            assert_eq!(as_comic.media_type, Some(0));
            assert_eq!(as_comic.ebook_format, None);
            let back_ebook =
                set_media_type_inner(&state, manga.id, media_type::EBOOK, None).unwrap();
            assert_eq!(back_ebook.media_type, Some(1));
            assert_eq!(back_ebook.ebook_format.as_deref(), Some("epub"));
        });
    }

    #[test]
    fn ebook_cache_evicts_oldest_when_full() {
        let cache = EbookState::new();
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("x.txt");
        std::fs::write(&f, b"hello").unwrap();
        let doc =
            Arc::new(tm_ebook::parse_bytes(b"hello world", EbookFormat::Txt, Some("X")).unwrap());
        for id in 1..=(MAX_CACHED_BOOKS as i64 + 4) {
            cache.insert(id, f.clone(), "text/plain".into(), Arc::clone(&doc));
        }
        assert!(cache.get(1).is_none());
        assert!(cache.get(MAX_CACHED_BOOKS as i64 + 4).is_some());
    }
}
