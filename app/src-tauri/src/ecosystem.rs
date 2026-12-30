//! Live Tauri commands wiring Phases 1–6 engines into the desktop app:
//! - Ecosystem status (`EndpointMode`, `LocalMount`, active downloads, predictor telemetry)
//! - Idle TTL Decay (`Mirror::evict_idle_ttl`) and per-series offline pinning
//! - Encrypted NAS async relay (`tm-sync::relay`)
//! - Distributed download outbox (`tm-router::PendingOutbox`) and Wake-on-LAN (`tm-router::wol`)
//! - Predictive pre-caching (`tm-predict::OnlineReadingPredictor`)
//! - Chronological Library Updates feed

use serde::Serialize;
use tauri::State;
use tm_core::settings::keys;
use tm_predict::{DevicePlatform, ReadingPredictor, ReadingSession};
use tm_remote::{EndpointMode, EvictionReport};
use tm_router::PendingOutbox;
use tm_sync::relay::{pull_from_peer, push_pending, RelayPeer};

use crate::dto::CmdError;
use crate::profiles::ProfileState;
use crate::state::AppState;

type R<T> = Result<T, CmdError>;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PredictedSeriesDto {
    pub manga_key: String,
    pub score: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PredictorInsightsDto {
    pub total_opens: u64,
    pub cache_hits: u64,
    pub hit_rate: f64,
    pub mobile_sessions: u64,
    pub desktop_sessions: u64,
    pub platform_divergence: f64,
    pub top_series: Vec<PredictedSeriesDto>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EcosystemStatusDto {
    pub endpoint_mode: String,
    pub nas_enabled: bool,
    pub local_mount_active: bool,
    pub linked_devices: usize,
    pub active_downloads: usize,
    pub predictor_hit_rate: f64,
    pub predictor_total_opens: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RelaySyncSummaryDto {
    pub peers_synced: usize,
    pub segments_read: usize,
    pub entries_applied: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryUpdateItemDto {
    pub manga_id: i64,
    pub manga_title: String,
    pub source_id: i64,
    pub chapter_id: i64,
    pub chapter_name: String,
    pub chapter_number: f64,
    pub scanlator: Option<String>,
    pub read: bool,
    pub date_upload: i64,
    pub date_fetch: i64,
}

fn mode_str(mode: EndpointMode) -> &'static str {
    match mode {
        EndpointMode::Lan => "lan",
        EndpointMode::Remote => "remote",
        EndpointMode::Offline => "offline",
    }
}

/// Returns live status for the Titlebar Ecosystem Pill and dashboard cards.
#[tauri::command]
pub fn ecosystem_status(state: State<'_, AppState>) -> R<EcosystemStatusDto> {
    let nas_enabled = crate::nas::is_enabled(&state);
    let backend = crate::nas::backend(&state);
    let (endpoint_mode, local_mount_active) = match backend {
        Some(ref b) => (mode_str(b.mode()).to_owned(), b.is_local_mount()),
        None => ("offline".to_owned(), false),
    };
    let linked_devices = state.sync.links.list().len();
    let active_downloads = state.downloads.get().map(|dm| dm.jobs().len()).unwrap_or(0);
    let (predictor_hit_rate, predictor_total_opens) = state
        .predictor
        .lock()
        .map(|p| {
            let t = p.telemetry();
            (t.hit_rate, t.total_opens)
        })
        .unwrap_or((0.0, 0));

    Ok(EcosystemStatusDto {
        endpoint_mode,
        nas_enabled,
        local_mount_active,
        linked_devices,
        active_downloads,
        predictor_hit_rate,
        predictor_total_opens,
    })
}

/// Runs Idle TTL Decay against the local remote mirror cache, verifying every file exists on NAS
/// with a matching byte size before removing stale unpinned copies.
#[tauri::command]
pub async fn nas_evict_idle_now(state: State<'_, AppState>) -> R<EvictionReport> {
    let Some(backend) = crate::nas::backend(&state) else {
        return Err(CmdError::new(
            "nasDisabled",
            "NAS storage is not configured.",
        ));
    };
    let ttl_days = state
        .settings
        .lock()
        .map(|s| u64::try_from(s.i64(keys::REMOTE_IDLE_TTL_DAYS).max(1)).unwrap_or(3))
        .unwrap_or(3);
    let mirror = crate::nas::mirror(&state);
    let now = crate::state::now_secs();
    Ok(mirror.evict_idle_ttl(&backend, ttl_days, now).await)
}

/// Pins a series so its cached chapters are exempt from Idle TTL Decay and budget trims.
#[tauri::command]
pub fn nas_pin_series(
    state: State<'_, AppState>,
    source_dir: String,
    manga_dir: String,
) -> R<bool> {
    crate::nas::mirror(&state).pin_series(&source_dir, &manga_dir);
    Ok(true)
}

/// Unpins a previously pinned series.
#[tauri::command]
pub fn nas_unpin_series(
    state: State<'_, AppState>,
    source_dir: String,
    manga_dir: String,
) -> R<bool> {
    crate::nas::mirror(&state).unpin_series(&source_dir, &manga_dir);
    Ok(false)
}

/// Checks whether a series is pinned in the local mirror.
#[tauri::command]
pub fn nas_is_series_pinned(
    state: State<'_, AppState>,
    source_dir: String,
    manga_dir: String,
) -> R<bool> {
    Ok(crate::nas::mirror(&state).is_series_pinned(&source_dir, &manga_dir))
}

/// Records a desktop reading session into the Phase 6 online predictor.
#[tauri::command]
pub fn predict_record_open(
    state: State<'_, AppState>,
    manga_key: String,
    chapter_url: Option<String>,
    chapter_released_at: Option<u64>,
) -> R<()> {
    let now = crate::state::now_secs();
    if let Ok(mut pred) = state.predictor.lock() {
        pred.record_session(ReadingSession {
            manga_key,
            chapter_url: chapter_url.unwrap_or_default(),
            started_at: now,
            duration_sec: 0,
            pages_read: 1,
            chapter_released_at,
            device_platform: DevicePlatform::Desktop,
            genres: Vec::new(),
        });
    }
    Ok(())
}

/// Returns live Predictive Cache Insights (hit rate, platform divergence, top predicted series).
#[tauri::command]
pub fn predict_insights(
    state: State<'_, AppState>,
    limit: Option<usize>,
) -> R<PredictorInsightsDto> {
    let top_n = limit.unwrap_or(5).clamp(1, 20);
    let now = crate::state::now_secs();
    let pred = state
        .predictor
        .lock()
        .map_err(|_| CmdError::internal("predictor lock poisoned"))?;
    let t = pred.telemetry();
    let top_series = pred
        .predict(now, DevicePlatform::Desktop, top_n)
        .into_iter()
        .map(|p| PredictedSeriesDto {
            manga_key: p.manga_key,
            score: p.score,
        })
        .collect();
    Ok(PredictorInsightsDto {
        total_opens: t.total_opens,
        cache_hits: t.cache_hits,
        hit_rate: t.hit_rate,
        mobile_sessions: t.mobile_sessions,
        desktop_sessions: t.desktop_sessions,
        platform_divergence: t.platform_divergence,
        top_series,
    })
}

/// Pushes local encrypted journal segments to the NAS relay and pulls pending segments from all
/// linked devices (`relay-storage/1`), respecting each link's `roles/1` mode.
#[tauri::command]
pub async fn relay_sync_now(
    state: State<'_, AppState>,
    profiles: State<'_, ProfileState>,
) -> R<RelaySyncSummaryDto> {
    let Some(backend) = crate::nas::backend(&state) else {
        return Err(CmdError::new(
            "nasDisabled",
            "NAS storage is not configured.",
        ));
    };
    let Some(journal) = state.sync.changes.journal.clone() else {
        return Err(CmdError::internal("change journal unavailable"));
    };
    let links = state.sync.links.list();
    let my_device_id = state.sync.identity.id.clone();
    let profile_id = profiles
        .open_profile()
        .map(|(id, _)| id)
        .unwrap_or_else(|| "default".to_owned());
    let now_ms = i64::try_from(crate::state::now_secs())
        .unwrap_or(0)
        .saturating_mul(1000);

    let mut summary = RelaySyncSummaryDto {
        peers_synced: 0,
        segments_read: 0,
        entries_applied: 0,
    };

    for link in links {
        let cursor_key = format!("relay:{}", link.peer_device_id);
        let mut cur = journal
            .cursor(&cursor_key)
            .map_err(|e| CmdError::internal(format!("relay cursor read failed: {e}")))?;

        let me = RelayPeer {
            profile_id: &profile_id,
            device_id: &my_device_id,
            link_key: &link.key,
            role: link.mode,
        };
        let pushed = push_pending(&backend, &journal, me, cur.pushed, now_ms)
            .await
            .map_err(|e| CmdError::new("relayPushFailed", e.to_string()))?;
        cur.pushed = cur.pushed.max(pushed);

        let peer = RelayPeer {
            profile_id: &profile_id,
            device_id: &link.peer_device_id,
            link_key: &link.key,
            role: link.mode,
        };
        let rep = pull_from_peer(&backend, &journal, peer, cur.pulled)
            .await
            .map_err(|e| CmdError::new("relayPullFailed", e.to_string()))?;
        cur.pulled = cur.pulled.max(rep.new_cursor);
        let _ = journal.set_cursor(&cursor_key, cur);

        summary.peers_synced = summary.peers_synced.saturating_add(1);
        summary.segments_read = summary.segments_read.saturating_add(rep.segments_read);
        summary.entries_applied = summary.entries_applied.saturating_add(rep.applied);
    }
    Ok(summary)
}

/// Drains pending offloaded download jobs from `.tachimana/queue/pending.jsonl` on the NAS.
#[tauri::command]
pub async fn router_drain_outbox(state: State<'_, AppState>) -> R<Vec<tm_router::PendingJob>> {
    let Some(backend) = crate::nas::backend(&state) else {
        return Err(CmdError::new(
            "nasDisabled",
            "NAS storage is not configured.",
        ));
    };
    PendingOutbox::drain(&backend)
        .await
        .map_err(|e| CmdError::new("outboxError", e.to_string()))
}

/// Sends a Wake-on-LAN magic packet to wake a sleeping PC/NAS peer.
#[tauri::command]
pub async fn wol_wake_device(mac: String) -> R<()> {
    tm_router::wol::send_wol(&mac)
        .await
        .map_err(|e| CmdError::new("wolError", e.to_string()))
}

/// Chronological feed of recently fetched/uploaded chapters across all favorite library manga.
#[tauri::command]
pub fn library_updates(
    state: State<'_, AppState>,
    limit: Option<usize>,
) -> R<Vec<LibraryUpdateItemDto>> {
    let max_items = limit.unwrap_or(100).clamp(1, 500);
    let mangas = state.db.online_favorites()?;
    let mut items = Vec::new();
    for m in mangas {
        if let Ok(chapters) = state.db.chapters(m.id) {
            for ch in chapters {
                items.push(LibraryUpdateItemDto {
                    manga_id: m.id,
                    manga_title: m.title.clone(),
                    source_id: m.source,
                    chapter_id: ch.id,
                    chapter_name: ch.name,
                    chapter_number: ch.chapter_number,
                    scanlator: ch.scanlator,
                    read: ch.read,
                    date_upload: ch.date_upload,
                    date_fetch: ch.date_fetch,
                });
            }
        }
    }
    items.sort_by(|a, b| {
        let ts_a = if a.date_fetch > 0 {
            a.date_fetch
        } else {
            a.date_upload
        };
        let ts_b = if b.date_fetch > 0 {
            b.date_fetch
        } else {
            b.date_upload
        };
        ts_b.cmp(&ts_a)
            .then_with(|| b.date_upload.cmp(&a.date_upload))
            .then_with(|| b.chapter_id.cmp(&a.chapter_id))
    });
    items.truncate(max_items);
    Ok(items)
}
