//! NAS pending download outbox (`.tachimana/queue/pending.jsonl`, blueprint §5.2).
//!
//! When a phone queues bulk downloads while the PC worker is offline, jobs are appended to
//! `.tachimana/queue/pending.jsonl` on the NAS so the PC claims them automatically on wake.

use serde::{Deserialize, Serialize};
use tm_remote::Backend;

use crate::Result;

const MAX_OUTBOX_BYTES: u64 = 16 * 1024 * 1024;

pub fn outbox_segments() -> Vec<String> {
    vec![
        ".tachimana".to_owned(),
        "queue".to_owned(),
        "pending.jsonl".to_owned(),
    ]
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingJob {
    pub id: String,
    pub source_id: i64,
    pub manga_url: String,
    pub manga_title: String,
    pub chapter_url: String,
    pub chapter_name: String,
    pub requested_by: String,
    pub queued_at: i64,
}

/// Reads and writes `.tachimana/queue/pending.jsonl` over any [`Backend`] (`LocalMount` or `WebDav`).
pub struct PendingOutbox;

impl PendingOutbox {
    pub async fn load(backend: &Backend) -> Result<Vec<PendingJob>> {
        let segs = outbox_segments();
        if backend.size_of(&segs).await?.is_none() {
            return Ok(Vec::new());
        }
        let tmp = tempfile::tempdir()?;
        let local = tmp.path().join("pending.jsonl");
        backend
            .get_to(&segs, &local, MAX_OUTBOX_BYTES, |_, _| ())
            .await?;
        let text = tokio::fs::read_to_string(&local).await?;
        let mut jobs = Vec::new();
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            if let Ok(job) = serde_json::from_str::<PendingJob>(line) {
                jobs.push(job);
            }
        }
        Ok(jobs)
    }

    pub async fn save(backend: &Backend, jobs: &[PendingJob]) -> Result<()> {
        let mut body = String::new();
        for job in jobs {
            let line = serde_json::to_string(job)?;
            body.push_str(&line);
            body.push('\n');
        }
        let tmp = tempfile::tempdir()?;
        let local = tmp.path().join("pending.jsonl");
        tokio::fs::write(&local, body.as_bytes()).await?;
        backend.put_file(&outbox_segments(), &local).await?;
        Ok(())
    }

    /// Appends new jobs (deduplicating by `id`) and persists back to the NAS.
    pub async fn append(backend: &Backend, new_jobs: Vec<PendingJob>) -> Result<usize> {
        let mut existing = Self::load(backend).await?;
        let mut added = 0usize;
        for job in new_jobs {
            if !existing.iter().any(|e| e.id == job.id) {
                existing.push(job);
                added = added.saturating_add(1);
            }
        }
        if added > 0 {
            Self::save(backend, &existing).await?;
        }
        Ok(added)
    }

    /// Claims and drains all pending jobs from the NAS outbox (clearing `pending.jsonl`).
    pub async fn drain(backend: &Backend) -> Result<Vec<PendingJob>> {
        let jobs = Self::load(backend).await?;
        if !jobs.is_empty() {
            Self::save(backend, &[]).await?;
        }
        Ok(jobs)
    }
}
