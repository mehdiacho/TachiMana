//! NAS storage in the app (PLAN §P6.3/P6.5): settings and test connection, reading chapters from the
//! NAS mirror, and uploading finished downloads. The heavy lifting is in `tm-remote`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use tm_core::{settings::keys, AppPaths, Settings};
use tm_db::{Chapter, Manga};
use tm_remote::mirror::ChapterRef;
use tm_remote::{
    names, Backend, DualBackend, LocalMount, Lookup, Mirror, RemoteIndex, Role, SingleBackend,
    UploadQueue, WebDav, WebDavConfig,
};
use ts_rs::TS;

use crate::dto::CmdError;
use crate::state::AppState;

type R<T> = Result<T, CmdError>;

/// NAS state that lives as long as the app.
pub struct Nas {
    pub index: RemoteIndex,
    pub uploads: UploadQueue,
    /// Source id → Mihon's folder label (`Name (LANG)`), remembered from the extension host so the
    /// NAS works without starting it.
    source_names: Mutex<HashMap<i64, String>>,
    names_file: PathBuf,
    /// Set while the upload worker runs.
    uploading: AtomicBool,
}

impl Nas {
    pub fn open(paths: &AppPaths) -> Self {
        let dir = paths.data_dir();
        let names_file = dir.join("source_names.json");
        let names = std::fs::read(&names_file)
            .ok()
            .and_then(|b| serde_json::from_slice::<HashMap<String, String>>(&b).ok())
            .map(|m| {
                m.into_iter()
                    .filter_map(|(k, v)| Some((k.parse().ok()?, v)))
                    .collect()
            })
            .unwrap_or_default();
        Self {
            index: RemoteIndex::open(dir.join("remote_index.json")),
            uploads: UploadQueue::open(dir.join("uploads.json"), paths.downloads_root())
                .with_local_root(paths.local_library_dir()),
            source_names: Mutex::new(names),
            names_file,
            uploading: AtomicBool::new(false),
        }
    }

    fn source_name(&self, id: i64) -> Option<String> {
        self.source_names.lock().ok()?.get(&id).cloned()
    }

    /// Known source names without the language suffix, for a backup's sources section.
    pub fn source_names(&self) -> HashMap<i64, String> {
        let Ok(m) = self.source_names.lock() else {
            return HashMap::new();
        };
        m.iter()
            .map(|(id, label)| {
                let name = label
                    .rsplit_once(" (")
                    .filter(|(_, rest)| rest.ends_with(')'))
                    .map_or(label.as_str(), |(n, _)| n);
                (*id, name.to_owned())
            })
            .collect()
    }

    /// Remembers source labels (`Name (LANG)`, as Mihon's `toString`) for NAS folder names.
    pub fn remember_sources(&self, sources: impl IntoIterator<Item = (i64, String)>) {
        let Ok(mut m) = self.source_names.lock() else {
            return;
        };
        let mut changed = false;
        for (id, label) in sources {
            if m.get(&id) != Some(&label) {
                m.insert(id, label);
                changed = true;
            }
        }
        if changed {
            let out: HashMap<String, &String> = m.iter().map(|(k, v)| (k.to_string(), v)).collect();
            if let Ok(body) = serde_json::to_vec(&out) {
                if let Err(e) = std::fs::write(&self.names_file, body) {
                    tracing::warn!("source names save failed: {e}");
                }
            }
        }
    }
}

/// Mihon's `HttpSource.toString()`.
pub fn source_label(name: &str, lang: &str) -> String {
    format!("{name} ({})", lang.to_uppercase())
}

fn config_of(s: &Settings) -> WebDavConfig {
    WebDavConfig {
        url: s.remote_collection_url(),
        username: s.string(keys::REMOTE_USERNAME),
        password: s.string(keys::REMOTE_PASSWORD),
    }
}

fn fallback_config_of(s: &Settings) -> Option<WebDavConfig> {
    let url = s.remote_fallback_collection_url();
    if url.is_empty() {
        return None;
    }
    Some(WebDavConfig {
        url,
        username: s.string(keys::REMOTE_USERNAME),
        password: s.string(keys::REMOTE_PASSWORD),
    })
}

/// Builds the active Phase 1 storage [`Backend`]: prefers `LocalMount` (mounted SMB drive)
/// on PC when configured, with automatic `DualBackend` failover to `WebDav` / Tailscale.
pub fn backend(state: &AppState) -> Option<Backend> {
    let s = state.settings.lock().ok()?;
    if !s.remote_enabled() {
        return None;
    }
    backend_from_settings(&s)
}

fn backend_from_settings(s: &Settings) -> Option<Backend> {
    let local_mount = s
        .remote_local_path()
        .and_then(|p| match LocalMount::new(p) {
            Ok(m) => Some(SingleBackend::LocalMount(m)),
            Err(e) => {
                tracing::warn!("NAS local mount path is not usable: {e}");
                None
            }
        });
    let primary_dav = if s.remote_collection_url().is_empty() {
        None
    } else {
        match WebDav::new(&config_of(s)) {
            Ok(d) => Some(SingleBackend::WebDav(d)),
            Err(e) => {
                tracing::warn!("NAS WebDAV settings are not usable: {e}");
                None
            }
        }
    };
    let fallback_dav = fallback_config_of(s).and_then(|cfg| match WebDav::new(&cfg) {
        Ok(d) => Some(SingleBackend::WebDav(d)),
        Err(e) => {
            tracing::warn!("NAS fallback WebDAV settings are not usable: {e}");
            None
        }
    });

    match (local_mount, primary_dav, fallback_dav) {
        (Some(lm), _, Some(fb)) => Some(Backend::Dual(DualBackend::new(lm, Some(fb)))),
        (Some(lm), Some(dav), None) => Some(Backend::Dual(DualBackend::new(lm, Some(dav)))),
        (Some(SingleBackend::LocalMount(lm)), None, None) => Some(Backend::LocalMount(lm)),
        (None, Some(dav), Some(fb)) => Some(Backend::Dual(DualBackend::new(dav, Some(fb)))),
        (None, Some(SingleBackend::WebDav(dav)), None) => Some(Backend::WebDav(dav)),
        _ => None,
    }
}

pub(crate) fn mirror(state: &AppState) -> Mirror {
    let mb = state
        .settings
        .lock()
        .map(|s| s.i64(keys::REMOTE_CACHE_MB))
        .unwrap_or(2048);
    Mirror::new(
        state.paths.remote_cache_dir(),
        u64::try_from(mb.max(64)).unwrap_or(2048),
    )
}

fn role(state: &AppState) -> Role {
    match state
        .settings
        .lock()
        .map(|s| s.string(keys::REMOTE_ROLE))
        .as_deref()
    {
        Ok("archive") => Role::Archive,
        _ => Role::Mirror,
    }
}

fn chapter_ref<'a>(name: Option<&'a str>, manga: &'a Manga, ch: &'a Chapter) -> ChapterRef<'a> {
    ChapterRef {
        source_name: name,
        source_id: manga.source,
        manga_title: &manga.title,
        chapter_name: &ch.name,
        scanlator: ch.scanlator.as_deref(),
        chapter_url: &ch.url,
    }
}

fn enabled(state: &AppState) -> bool {
    state.settings.lock().is_ok_and(|s| s.remote_enabled())
}

fn is_nas_eligible(manga: &Manga) -> bool {
    !manga.is_local() || manga.is_ebook()
}

fn effective_source_name(state: &AppState, manga: &Manga) -> Option<String> {
    if manga.is_local() {
        Some(names::LOCAL_SOURCE_NAME.to_owned())
    } else {
        state.nas.source_name(manga.source)
    }
}

fn effective_ebook_format(manga: &Manga, ch: &Chapter) -> Option<String> {
    if !manga.is_ebook() {
        return None;
    }
    manga
        .ebook_format
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| tm_archive::ebook_extension(&ch.url).map(str::to_owned))
        .or_else(|| Some("epub".to_owned()))
}

/// Whether the NAS holds this chapter, from the saved listing only (no network). Local manga
/// (unless ebooks) and NAS storage switched off are never "on the NAS".
pub fn holds(state: &AppState, manga: &Manga, ch: &Chapter) -> bool {
    if !is_nas_eligible(manga) || !enabled(state) {
        return false;
    }
    let name = effective_source_name(state, manga);
    let cref = chapter_ref(name.as_deref(), manga, ch);
    if let Some(fmt) = effective_ebook_format(manga, ch) {
        mirror(state).holds_ebook(&state.nas.index, &cref, &fmt)
    } else {
        mirror(state).holds(&state.nas.index, &cref)
    }
}

/// Lists the manga's NAS folder when it has not been listed yet, so the chapter list can mark what
/// the NAS holds (`RemoteMirror.holds` in the Kotlin app). Returns whether a listing was made.
#[tauri::command]
pub async fn nas_list_manga(state: State<'_, AppState>, id: i64) -> R<bool> {
    list_manga(&state, id).await
}

async fn list_manga(state: &AppState, id: i64) -> R<bool> {
    let Some(manga) = state.db.manga(id)? else {
        return Ok(false);
    };
    if !is_nas_eligible(&manga) {
        return Ok(false);
    }
    let (Some(be), Some(src)) = (backend(state), effective_source_name(state, &manga)) else {
        return Ok(false);
    };
    let (sd, md) = (
        names::source_dir_name(&src),
        names::manga_dir_name(&manga.title),
    );
    if state.nas.index.count_for(&sd, &md).is_some() {
        return Ok(false);
    }
    match state.nas.index.refresh_from(&be, &sd, &md).await {
        Ok(_) => Ok(true),
        Err(e) => {
            // Not there yet, or the NAS is unreachable: no marks, and reading falls back as usual.
            tracing::info!("NAS listing for {} failed: {e}", manga.title);
            Ok(false)
        }
    }
}

/// The chapter's archive or ebook from the NAS, fetched into the mirror cache when needed (or
/// opened directly with zero copy when backed by a mounted SMB folder via `LocalMount`). `None`
/// when NAS storage is off, the NAS does not have it, or it can't be reached (logged).
pub async fn fetch_chapter(state: &AppState, manga: &Manga, ch: &Chapter) -> Option<PathBuf> {
    if !is_nas_eligible(manga) {
        return None;
    }
    let be = backend(state)?;
    let name = effective_source_name(state, manga);
    let c = chapter_ref(name.as_deref(), manga, ch);
    let m = mirror(state);
    let ebook_fmt = effective_ebook_format(manga, ch);
    // List the manga's folder once so the index can answer.
    if let Some(src) = &name {
        let (sd, md) = (
            names::source_dir_name(src),
            names::manga_dir_name(&manga.title),
        );
        let cands = match &ebook_fmt {
            Some(fmt) => names::ebook_file_names(&ch.name, ch.scanlator.as_deref(), &ch.url, fmt),
            None => names::chapter_file_names(&ch.name, ch.scanlator.as_deref(), &ch.url),
        };
        if state.nas.index.resolve(&sd, &md, &cands) == Lookup::Unknown {
            if let Err(e) = state.nas.index.refresh_from(&be, &sd, &md).await {
                tracing::info!("NAS listing failed: {e}");
                return None;
            }
        }
    }
    let segments = match &ebook_fmt {
        Some(fmt) => m.segments_for_ebook(&state.nas.index, &c, fmt)?,
        None => m.segments_for(&state.nas.index, &c)?,
    };
    // Zero-copy fast path when reading directly from a mounted SMB folder (`LocalMount`).
    if let Some(direct) = be.local_path_for(&segments) {
        if direct.is_file() {
            return Some(direct);
        }
    }
    match m.fetch_from(&be, &segments, |_, _| ()).await {
        Ok(found) => found,
        Err(e) => {
            tracing::info!("NAS fetch failed: {e}");
            None
        }
    }
}

/// Where a downloaded chapter goes on the NAS, and whether the NAS has it already.
pub struct NasPlace {
    /// `<source dir>/<manga dir>/<chapter>.cbz` (or `<book>.<ext>` for ebooks).
    pub segments: Vec<String>,
    pub found: bool,
    pub label: String,
}

/// The NAS place of a chapter in the library. `None` when NAS storage is off, the source has no
/// known name yet, or the chapter isn't in the library.
pub fn place_of(
    state: &AppState,
    source: i64,
    manga_url: &str,
    chapter_url: &str,
) -> Option<NasPlace> {
    if !enabled(state) {
        return None;
    }
    let manga = state.db.manga_by_url(manga_url, source).ok()??;
    if !is_nas_eligible(&manga) {
        return None;
    }
    let Some(name) = effective_source_name(state, &manga) else {
        tracing::info!("no NAS place: source {source} has no known name yet");
        return None;
    };
    let chapters = state.db.chapters(manga.id).ok()?;
    let ch = chapters.iter().find(|c| c.url == chapter_url)?;
    let (sd, md) = (
        names::source_dir_name(&name),
        names::manga_dir_name(&manga.title),
    );
    let cands = match effective_ebook_format(&manga, ch) {
        Some(fmt) => names::ebook_file_names(&ch.name, ch.scanlator.as_deref(), &ch.url, &fmt),
        None => names::chapter_file_names(&ch.name, ch.scanlator.as_deref(), &ch.url),
    };
    let found = matches!(state.nas.index.resolve(&sd, &md, &cands), Lookup::Found(_));
    let file = cands.into_iter().next()?;
    Some(NasPlace {
        segments: vec![sd, md, file],
        found,
        label: format!("{} · {}", manga.title, ch.name),
    })
}

/// The `<source dir>/<manga dir>/<chapter>` names of a chapter, NAS or not: the phone keeps
/// its downloads in the same layout.
pub fn segments_of(
    state: &AppState,
    source: i64,
    manga_url: &str,
    chapter_url: &str,
) -> Option<Vec<String>> {
    let manga = state.db.manga_by_url(manga_url, source).ok()??;
    let name = effective_source_name(state, &manga)?;
    let chapters = state.db.chapters(manga.id).ok()?;
    let ch = chapters.iter().find(|c| c.url == chapter_url)?;
    let file = match effective_ebook_format(&manga, ch) {
        Some(fmt) => names::ebook_file_names(&ch.name, ch.scanlator.as_deref(), &ch.url, &fmt),
        None => names::chapter_file_names(&ch.name, ch.scanlator.as_deref(), &ch.url),
    }
    .into_iter()
    .next()?;
    Some(vec![
        names::source_dir_name(&name),
        names::manga_dir_name(&manga.title),
        file,
    ])
}

/// Queue the upload of a finished download or local ebook, unless NAS storage is off or the NAS
/// has it already. `archive` removes the PC copy once the upload is verified, whatever the role
/// setting says.
pub fn upload_finished(
    app: &AppHandle,
    source: i64,
    manga_url: &str,
    chapter_url: &str,
    dir: PathBuf,
    archive: bool,
) {
    let state = app.state::<AppState>();
    let Some(place) = place_of(&state, source, manga_url, chapter_url) else {
        return;
    };
    if place.found {
        return;
    }
    let role = if archive { Role::Archive } else { role(&state) };
    if state
        .nas
        .uploads
        .enqueue(dir, place.segments, role, place.label)
    {
        emit(app);
        kick(app);
    }
}

/// Queue a local ebook for upload to the NAS (under `Local source/<Title>/<Book>.<ext>`).
#[tauri::command]
pub fn nas_upload_ebook(
    app: AppHandle,
    state: State<'_, AppState>,
    manga_id: i64,
    chapter_id: i64,
    archive: Option<bool>,
) -> R<bool> {
    let manga = state
        .db
        .manga(manga_id)?
        .ok_or_else(|| CmdError::not_found("That manga"))?;
    if !manga.is_local() || !manga.is_ebook() {
        return Err(CmdError::new(
            "invalid",
            "Only local ebooks can be archived to the NAS with this command.",
        ));
    }
    let ch = crate::commands::chapter_or_404(&state, chapter_id)?;
    if ch.manga_id != manga_id {
        return Err(CmdError::new(
            "invalid",
            "Chapter does not belong to that book.",
        ));
    }
    Ok(crate::downloads::trigger_local_ebook_archival(
        &app,
        &state,
        &manga,
        &ch,
        archive.unwrap_or(false),
    ))
}

pub fn is_enabled(state: &AppState) -> bool {
    enabled(state)
}

/// Runs queued uploads one after another until none are left.
pub fn kick(app: &AppHandle) {
    let state = app.state::<AppState>();
    if !state.nas.uploads.has_queued() || state.nas.uploading.swap(true, Ordering::AcqRel) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        while let Some(be) = backend(&state) {
            let Some(job) = state.nas.uploads.run_next_on(&be, &state.nas.index).await else {
                break;
            };
            if job.status == tm_remote::UploadStatus::Done {
                crate::phone_queue::uploaded(&app, &job.segments);
            }
            emit(&app);
            // An archived chapter left the disk; let the UI drop its downloaded mark.
            let _ = app.emit("downloads-changed", ());
        }
        state.nas.uploading.store(false, Ordering::Release);
    });
}

fn emit(app: &AppHandle) {
    let jobs: Vec<UploadJobDto> = app
        .state::<AppState>()
        .nas
        .uploads
        .jobs()
        .iter()
        .map(UploadJobDto::from)
        .collect();
    let _ = app.emit("uploads", jobs);
}

// ---- DTOs and commands ----

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct NasSettingsDto {
    pub enabled: bool,
    pub host: String,
    pub port: String,
    pub use_https: bool,
    pub folder: String,
    pub fallback_host: String,
    pub fallback_port: String,
    pub fallback_use_https: bool,
    pub fallback_folder: String,
    pub username: String,
    /// The password is never sent to the UI; only whether one is saved.
    pub password_set: bool,
    /// `mirror` or `archive`.
    pub role: String,
    #[ts(type = "number")]
    pub cache_mb: i64,
    pub redownload_from_remote: bool,
    /// The folder address the settings make, for display.
    pub url: String,
}

#[derive(Debug, Clone, Default, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct NasSettingsPatch {
    #[ts(optional)]
    pub enabled: Option<bool>,
    #[ts(optional)]
    pub host: Option<String>,
    #[ts(optional)]
    pub port: Option<String>,
    #[ts(optional)]
    pub use_https: Option<bool>,
    #[ts(optional)]
    pub folder: Option<String>,
    #[ts(optional)]
    pub fallback_host: Option<String>,
    #[ts(optional)]
    pub fallback_port: Option<String>,
    #[ts(optional)]
    pub fallback_use_https: Option<bool>,
    #[ts(optional)]
    pub fallback_folder: Option<String>,
    #[ts(optional)]
    pub username: Option<String>,
    /// A new password; an empty string clears it.
    #[ts(optional)]
    pub password: Option<String>,
    #[ts(optional)]
    pub role: Option<String>,
    #[ts(optional, as = "Option<f64>")]
    pub cache_mb: Option<i64>,
    #[ts(optional)]
    pub redownload_from_remote: Option<bool>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct UploadJobDto {
    #[ts(type = "number")]
    pub id: u64,
    pub label: String,
    /// Path on the NAS.
    pub path: String,
    /// `QUEUED`, `UPLOADING`, `DONE` or `FAILED`.
    pub status: String,
    pub error: Option<String>,
    pub archive: bool,
}

impl From<&tm_remote::UploadJob> for UploadJobDto {
    fn from(j: &tm_remote::UploadJob) -> Self {
        let status = match j.status {
            tm_remote::UploadStatus::Queued => "QUEUED",
            tm_remote::UploadStatus::Uploading => "UPLOADING",
            tm_remote::UploadStatus::Done => "DONE",
            tm_remote::UploadStatus::Failed => "FAILED",
        };
        Self {
            id: j.id,
            label: j.label.clone(),
            path: j.segments.join("/"),
            status: status.into(),
            error: j.error.clone(),
            archive: j.role == Role::Archive,
        }
    }
}

fn settings_dto(s: &Settings) -> NasSettingsDto {
    NasSettingsDto {
        enabled: s.bool(keys::REMOTE_ENABLED),
        host: s.string(keys::REMOTE_HOST),
        port: s.string(keys::REMOTE_PORT),
        use_https: s.bool(keys::REMOTE_USE_HTTPS),
        folder: s.string(keys::REMOTE_FOLDER),
        fallback_host: s.string(keys::REMOTE_FALLBACK_HOST),
        fallback_port: s.string(keys::REMOTE_FALLBACK_PORT),
        fallback_use_https: s.bool(keys::REMOTE_FALLBACK_USE_HTTPS),
        fallback_folder: s.string(keys::REMOTE_FALLBACK_FOLDER),
        username: s.string(keys::REMOTE_USERNAME),
        password_set: !s.string(keys::REMOTE_PASSWORD).is_empty(),
        role: s.string(keys::REMOTE_ROLE),
        cache_mb: s.i64(keys::REMOTE_CACHE_MB),
        redownload_from_remote: s.bool(keys::REMOTE_REDOWNLOAD),
        url: s.remote_collection_url(),
    }
}

/// Longest text field accepted.
const MAX_FIELD: usize = 1024;

fn apply(s: &mut Settings, p: &NasSettingsPatch) -> R<()> {
    let texts = [
        (&p.host, keys::REMOTE_HOST),
        (&p.port, keys::REMOTE_PORT),
        (&p.folder, keys::REMOTE_FOLDER),
        (&p.fallback_host, keys::REMOTE_FALLBACK_HOST),
        (&p.fallback_port, keys::REMOTE_FALLBACK_PORT),
        (&p.fallback_folder, keys::REMOTE_FALLBACK_FOLDER),
        (&p.username, keys::REMOTE_USERNAME),
        (&p.password, keys::REMOTE_PASSWORD),
    ];
    for (v, key) in texts {
        if let Some(v) = v {
            if v.len() > MAX_FIELD {
                return Err(CmdError::new("invalid", "That value is too long."));
            }
            s.set(key, v.as_str());
        }
    }
    for port_val in [&p.port, &p.fallback_port] {
        if let Some(port) = port_val.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
            if !port.parse::<u32>().is_ok_and(|n| (1..=65535).contains(&n)) {
                return Err(CmdError::new(
                    "invalid",
                    "The port must be a number from 1 to 65535.",
                ));
            }
        }
    }
    if let Some(r) = &p.role {
        if !matches!(r.as_str(), "mirror" | "archive") {
            return Err(CmdError::new("invalid", "Unknown storage role."));
        }
        s.set(keys::REMOTE_ROLE, r.as_str());
    }
    for (v, key) in [
        (p.enabled, keys::REMOTE_ENABLED),
        (p.use_https, keys::REMOTE_USE_HTTPS),
        (p.fallback_use_https, keys::REMOTE_FALLBACK_USE_HTTPS),
        (p.redownload_from_remote, keys::REMOTE_REDOWNLOAD),
    ] {
        if let Some(v) = v {
            s.set(key, v);
        }
    }
    if let Some(mb) = p.cache_mb {
        s.set(keys::REMOTE_CACHE_MB, mb.clamp(256, 1024 * 1024));
    }
    Ok(())
}

/// Takes on the NAS settings a backup or a linked phone carried (everything but the password).
/// They fill a NAS that isn't set up here, or update the same server; a different server set up
/// here is kept as it is. Returns whether anything changed.
pub fn adopt_backup_nas(state: &AppState, nas: &tm_backup::prefs::NasPrefs) -> R<bool> {
    let mut s = state.settings()?;
    let here = s.string(keys::REMOTE_HOST);
    if !here.trim().is_empty() && !here.trim().eq_ignore_ascii_case(nas.host.trim()) {
        tracing::info!("kept this profile's NAS; the backup names another server");
        return Ok(false);
    }
    let before = s.clone();
    let url_before = s.remote_collection_url();
    s.set(keys::REMOTE_HOST, nas.host.as_str());
    for (v, key) in [
        (&nas.port, keys::REMOTE_PORT),
        (&nas.folder, keys::REMOTE_FOLDER),
        (&nas.username, keys::REMOTE_USERNAME),
    ] {
        if let Some(v) = v {
            s.set(key, v.as_str());
        }
    }
    for (v, key) in [
        (nas.enabled, keys::REMOTE_ENABLED),
        (nas.use_https, keys::REMOTE_USE_HTTPS),
    ] {
        if let Some(v) = v {
            s.set(key, v);
        }
    }
    if let Some(mb) = nas.cache_mb {
        s.set(keys::REMOTE_CACHE_MB, mb.clamp(256, 1024 * 1024));
    }
    if settings_dto(&s) == settings_dto(&before) {
        return Ok(false);
    }
    s.save()?;
    if url_before != s.remote_collection_url() {
        state.nas.index.invalidate();
    }
    tracing::info!("took on the NAS settings from the backup");
    Ok(true)
}

/// This profile's NAS settings in the form a backup carries them (no password), when set up.
pub fn backup_nas(s: &Settings) -> Option<tm_backup::prefs::NasPrefs> {
    let host = s.string(keys::REMOTE_HOST).trim().to_owned();
    if host.is_empty() {
        return None;
    }
    let text = |key| Some(s.string(key)).filter(|v| !v.trim().is_empty());
    Some(tm_backup::prefs::NasPrefs {
        enabled: Some(s.bool(keys::REMOTE_ENABLED)),
        host,
        port: text(keys::REMOTE_PORT),
        use_https: Some(s.bool(keys::REMOTE_USE_HTTPS)),
        folder: text(keys::REMOTE_FOLDER),
        username: text(keys::REMOTE_USERNAME),
        cache_mb: Some(s.i64(keys::REMOTE_CACHE_MB)),
    })
}

#[tauri::command]
pub fn nas_settings_get(state: State<'_, AppState>) -> R<NasSettingsDto> {
    Ok(settings_dto(&*state.settings()?))
}

#[tauri::command]
pub fn nas_settings_set(
    app: AppHandle,
    state: State<'_, AppState>,
    patch: NasSettingsPatch,
) -> R<NasSettingsDto> {
    let (dto, moved) = {
        let mut s = state.settings()?;
        let before = s.remote_collection_url();
        apply(&mut s, &patch)?;
        s.save()?;
        (settings_dto(&s), before != s.remote_collection_url())
    };
    if moved {
        // A different server or folder: what we knew about the old one no longer holds.
        state.nas.index.invalidate();
    }
    kick(&app);
    Ok(dto)
}

/// Tries the settings in `patch` (over the saved ones) without saving them.
#[tauri::command]
pub async fn nas_test(state: State<'_, AppState>, patch: NasSettingsPatch) -> R<String> {
    let cfg = {
        let mut s = state.settings()?.clone();
        apply(&mut s, &patch)?;
        if s.remote_collection_url().is_empty() {
            return Err(CmdError::new("invalid", "Enter the NAS address first."));
        }
        config_of(&s)
    };
    let dav = WebDav::new(&cfg).map_err(|e| CmdError::new("invalid", e.to_string()))?;
    dav.test_connection()
        .await
        .map_err(|e| CmdError::new("remote", e.to_string()))?;
    Ok(format!("Connected to {}", dav.base()))
}

#[tauri::command]
pub fn nas_uploads(state: State<'_, AppState>) -> R<Vec<UploadJobDto>> {
    Ok(state
        .nas
        .uploads
        .jobs()
        .iter()
        .map(UploadJobDto::from)
        .collect())
}

#[tauri::command]
pub fn nas_uploads_retry(app: AppHandle, state: State<'_, AppState>) -> R<()> {
    state.nas.uploads.retry_failed();
    emit(&app);
    kick(&app);
    Ok(())
}

#[tauri::command]
pub fn nas_upload_dismiss(app: AppHandle, state: State<'_, AppState>, id: u64) -> R<()> {
    state.nas.uploads.dismiss(id);
    emit(&app);
    Ok(())
}

#[tauri::command]
pub fn nas_uploads_clear_finished(app: AppHandle, state: State<'_, AppState>) -> R<()> {
    state.nas.uploads.clear_finished();
    emit(&app);
    Ok(())
}

/// Bytes in the NAS read cache.
#[tauri::command]
pub fn nas_cache_usage(state: State<'_, AppState>) -> R<f64> {
    Ok(dir_bytes(&state.paths.remote_cache_dir()) as f64)
}

#[tauri::command]
pub fn nas_cache_clear(state: State<'_, AppState>) -> R<f64> {
    mirror(&state).clear();
    Ok(dir_bytes(&state.paths.remote_cache_dir()) as f64)
}

#[allow(clippy::cast_precision_loss)]
fn dir_bytes(dir: &Path) -> u64 {
    std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(Result::ok)
                .filter_map(|e| e.metadata().ok())
                .filter(|m| m.is_file())
                .map(|m| m.len())
                .fold(0, u64::saturating_add)
        })
        .unwrap_or(0)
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
    use tm_db::{SourceChapter, SourceManga};

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n0000";

    #[test]
    fn an_online_chapter_on_the_nas_is_read_from_it() {
        tauri::async_runtime::block_on(async {
            let srv = tm_remote::fake::start().await;
            let tmp = tempfile::tempdir().unwrap();
            let state = AppState::open(AppPaths::at(tmp.path().join("data")).unwrap()).unwrap();
            let port = srv
                .base
                .trim_start_matches("http://127.0.0.1:")
                .trim_end_matches("/webdav");
            {
                let mut s = state.settings.lock().unwrap();
                apply(
                    &mut s,
                    &NasSettingsPatch {
                        enabled: Some(true),
                        host: Some("127.0.0.1".into()),
                        port: Some(port.into()),
                        use_https: Some(false),
                        folder: Some("webdav".into()),
                        ..Default::default()
                    },
                )
                .unwrap();
            }
            let source = 2_499_283_573_021_220_255_i64;
            state
                .nas
                .remember_sources([(source, source_label("MangaDex", "en"))]);
            let (manga_id, _) = state
                .db
                .upsert_online(
                    source,
                    &SourceManga {
                        url: "/m/1".into(),
                        title: "Chainsaw Man".into(),
                        ..Default::default()
                    },
                    &[SourceChapter {
                        url: "/c/1".into(),
                        name: "Chapter 1".into(),
                        ..Default::default()
                    }],
                )
                .unwrap();
            let manga = state.db.manga(manga_id).unwrap().unwrap();
            let ch = state.db.chapters(manga_id).unwrap().remove(0);

            assert!(
                fetch_chapter(&state, &manga, &ch).await.is_none(),
                "not on the NAS yet"
            );

            let cbz = tmp.path().join("x.cbz");
            tm_archive::pack_cbz(
                &[
                    ("001.png".into(), PNG.to_vec()),
                    ("002.png".into(), PNG.to_vec()),
                ],
                &cbz,
            )
            .unwrap();
            let file = names::chapter_file_names("Chapter 1", None, "/c/1").remove(0);
            srv.put_file(
                &format!("/webdav/MangaDex (EN)/Chainsaw Man/{file}"),
                &std::fs::read(&cbz).unwrap(),
            );
            // The folder was listed (empty) a moment ago; a new listing finds the file.
            state.nas.index.invalidate();
            let on_nas =
                |s: &AppState| crate::commands::detail_of(s, manga_id).unwrap().chapters[0].on_nas;
            assert!(!on_nas(&state), "not marked before the folder is listed");
            assert!(list_manga(&state, manga_id).await.unwrap(), "listed");
            assert!(on_nas(&state), "marked once listed");
            assert!(
                !list_manga(&state, manga_id).await.unwrap(),
                "an already listed folder is not listed again"
            );

            let got = fetch_chapter(&state, &manga, &ch)
                .await
                .expect("fetched from the NAS");
            assert!(got.starts_with(state.paths.remote_cache_dir()));
            crate::commands::remember_archive(&state, ch.id, got).unwrap();
            let open = crate::commands::resolve_chapter(&state, ch.id).unwrap();
            assert_eq!(open.names, ["001.png", "002.png"]);

            // Off means off.
            state
                .settings
                .lock()
                .unwrap()
                .set(keys::REMOTE_ENABLED, false);
            assert!(fetch_chapter(&state, &manga, &ch).await.is_none());
            assert!(!on_nas(&state), "no marks while NAS storage is off");
        });
    }

    #[test]
    fn settings_are_checked_and_the_password_is_never_returned() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = Settings::load(&tmp.path().join("settings.json"));
        assert!(apply(
            &mut s,
            &NasSettingsPatch {
                port: Some("70000".into()),
                ..Default::default()
            }
        )
        .is_err());
        assert!(apply(
            &mut s,
            &NasSettingsPatch {
                role: Some("both".into()),
                ..Default::default()
            }
        )
        .is_err());
        apply(
            &mut s,
            &NasSettingsPatch {
                password: Some("secret".into()),
                host: Some("nas.local".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let dto = settings_dto(&s);
        assert!(dto.password_set);
        assert!(!serde_json::to_string(&dto).unwrap().contains("secret"));
        assert_eq!(dto.url, "https://nas.local");
        assert_eq!(source_label("MangaDex", "en"), "MangaDex (EN)");
    }

    #[test]
    fn a_backups_nas_fills_an_empty_one_and_never_replaces_another_server() {
        let tmp = tempfile::tempdir().unwrap();
        let state = AppState::open(AppPaths::at(tmp.path().join("data")).unwrap()).unwrap();
        let nas = tm_backup::prefs::NasPrefs {
            enabled: Some(true),
            host: "nas.local".into(),
            port: Some("25601".into()),
            use_https: Some(false),
            folder: Some("Mihon".into()),
            username: Some("reader".into()),
            cache_mb: Some(4352),
        };
        assert!(adopt_backup_nas(&state, &nas).unwrap());
        {
            let s = state.settings().unwrap();
            assert!(s.remote_enabled());
            assert_eq!(s.remote_collection_url(), "http://nas.local:25601/Mihon");
            assert_eq!(s.string(keys::REMOTE_USERNAME), "reader");
            assert_eq!(s.i64(keys::REMOTE_CACHE_MB), 4352);
            // It is saved, and it goes back out in a backup the same way.
            assert_eq!(
                backup_nas(&Settings::load(&state.paths.settings_file())),
                Some(nas.clone())
            );
        }
        // The same again changes nothing.
        assert!(!adopt_backup_nas(&state, &nas).unwrap());
        // A password set here survives, and another server is left alone.
        state.settings().unwrap().set(keys::REMOTE_PASSWORD, "kept");
        let other = tm_backup::prefs::NasPrefs {
            host: "elsewhere".into(),
            ..nas
        };
        assert!(!adopt_backup_nas(&state, &other).unwrap());
        let s = state.settings().unwrap();
        assert_eq!(s.string(keys::REMOTE_HOST), "nas.local");
        assert_eq!(s.string(keys::REMOTE_PASSWORD), "kept");
    }

    #[test]
    fn local_ebook_is_held_listed_fetched_with_ext_and_uploaded_without_cbz() {
        tauri::async_runtime::block_on(async {
            let srv = tm_remote::fake::start().await;
            let tmp = tempfile::tempdir().unwrap();
            let paths = AppPaths::at(tmp.path().join("data")).unwrap();
            std::fs::create_dir_all(paths.local_library_dir()).unwrap();
            let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/fixtures/ebooks/sample.epub");
            let local_book = paths.local_library_dir().join("Dune.epub");
            std::fs::copy(&fixture, &local_book).unwrap();

            let state = AppState::open(paths.clone()).unwrap();
            let port = srv
                .base
                .trim_start_matches("http://127.0.0.1:")
                .trim_end_matches("/webdav");
            {
                let mut s = state.settings.lock().unwrap();
                apply(
                    &mut s,
                    &NasSettingsPatch {
                        enabled: Some(true),
                        host: Some("127.0.0.1".into()),
                        port: Some(port.into()),
                        use_https: Some(false),
                        folder: Some("webdav".into()),
                        ..Default::default()
                    },
                )
                .unwrap();
            }

            tm_local::scan(&state.db, &paths.local_library_dir()).unwrap();
            let manga = state
                .db
                .manga_by_url("Dune.epub", tm_db::LOCAL_SOURCE)
                .unwrap()
                .unwrap();
            assert_eq!(manga.media_type, tm_db::media_type::EBOOK);
            let ch = state.db.chapters(manga.id).unwrap().remove(0);

            // Upload local ebook via UploadQueue (with local_root wired in Nas::open)
            let place = place_of(&state, manga.source, &manga.url, &ch.url).unwrap();
            assert_eq!(place.segments[0], "Local source");
            assert!(place.segments[2].ends_with(".epub"));
            assert!(state.nas.uploads.enqueue(
                local_book.clone(),
                place.segments.clone(),
                Role::Mirror,
                place.label
            ));
            let be = backend(&state).unwrap();
            let job = state
                .nas
                .uploads
                .run_next_on(&be, &state.nas.index)
                .await
                .unwrap();
            assert_eq!(job.status, tm_remote::UploadStatus::Done);
            // Folder wasn't listed yet; listing discovers it and `holds` returns true.
            assert!(!holds(&state, &manga, &ch));
            assert!(list_manga(&state, manga.id).await.unwrap());
            assert!(holds(&state, &manga, &ch));

            // Invalidate index and re-list via list_manga
            state.nas.index.invalidate();
            assert!(!holds(&state, &manga, &ch));
            assert!(list_manga(&state, manga.id).await.unwrap());
            assert!(holds(&state, &manga, &ch));

            // Fetch into remote_mirror cache preserving .epub extension & exact bytes
            let fetched = fetch_chapter(&state, &manga, &ch)
                .await
                .expect("fetched local ebook from NAS");
            assert_eq!(fetched.extension().and_then(|e| e.to_str()), Some("epub"));
            assert_eq!(
                std::fs::read(&fetched).unwrap(),
                std::fs::read(&local_book).unwrap()
            );

            // Regular local manga (media_type == 0) remains ineligible for NAS
            state
                .db
                .set_media_type(manga.id, tm_db::media_type::MANGA, None)
                .unwrap();
            let comic = state.db.manga(manga.id).unwrap().unwrap();
            assert!(!holds(&state, &comic, &ch));
            assert!(fetch_chapter(&state, &comic, &ch).await.is_none());
        });
    }
}
