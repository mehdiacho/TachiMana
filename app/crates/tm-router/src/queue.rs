//! Shared logical download queue (`queue/2`) with dynamic reprioritization (jumping to Chapter 50
//! bumps it to the front immediately) and chapter-by-chapter streaming completion events.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum QueueStatus {
    Queued,
    Claimed,
    Downloading,
    Uploading,
    Done,
    Failed,
    Paused,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueItem {
    pub id: String,
    pub source_id: i64,
    pub manga_url: String,
    pub manga_title: String,
    pub chapter_url: String,
    pub chapter_name: String,
    pub requested_by: String,
    pub status: QueueStatus,
    pub claimed_by: Option<String>,
    /// Higher priority runs first (default 0; `bump_chapter` sets a monotonically increasing value).
    pub priority: u64,
}

/// Emitted immediately as soon as a single chapter lands on the NAS, even while chapters 2..1000
/// of the same batch are still queued.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChapterCompletion {
    pub job_id: String,
    pub source_id: i64,
    pub manga_url: String,
    pub chapter_url: String,
    pub nas_segments: Vec<String>,
    pub completed_at: i64,
}

/// In-memory priority queue implementing `queue/2` dynamic reprioritization & worker claiming.
#[derive(Debug, Default)]
pub struct SharedQueue {
    items: VecDeque<QueueItem>,
    next_priority: u64,
    completions: Vec<ChapterCompletion>,
}

impl SharedQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn enqueue(&mut self, mut item: QueueItem) -> bool {
        let duplicate = self.items.iter().any(|existing| {
            existing.source_id == item.source_id
                && existing.manga_url == item.manga_url
                && existing.chapter_url == item.chapter_url
                && !matches!(existing.status, QueueStatus::Done | QueueStatus::Failed)
        });
        if duplicate {
            return false;
        }
        item.status = QueueStatus::Queued;
        self.items.push_back(item);
        true
    }

    /// Dynamic reprioritization (blueprint §5.1): opening a queued chapter immediately bumps it
    /// to the front of the active worker's queue.
    pub fn bump_chapter(&mut self, source_id: i64, manga_url: &str, chapter_url: &str) -> bool {
        let Some(pos) = self.items.iter().position(|i| {
            i.source_id == source_id
                && i.manga_url == manga_url
                && i.chapter_url == chapter_url
                && i.status == QueueStatus::Queued
        }) else {
            return false;
        };
        if let Some(mut item) = self.items.remove(pos) {
            self.next_priority = self.next_priority.saturating_add(1);
            item.priority = self.next_priority;
            self.items.push_front(item);
            return true;
        }
        false
    }

    /// Claims the highest-priority queued chapter for `worker_id`.
    pub fn claim_next(&mut self, worker_id: &str) -> Option<QueueItem> {
        let best_idx = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.status == QueueStatus::Queued)
            .max_by(|(idx_a, a), (idx_b, b)| {
                a.priority.cmp(&b.priority).then_with(|| idx_b.cmp(idx_a))
            })
            .map(|(idx, _)| idx)?;

        let item = self.items.get_mut(best_idx)?;
        item.status = QueueStatus::Claimed;
        item.claimed_by = Some(worker_id.to_owned());
        Some(item.clone())
    }

    /// Marks a claimed chapter done and records a streaming [`ChapterCompletion`] immediately.
    pub fn mark_done(
        &mut self,
        job_id: &str,
        nas_segments: Vec<String>,
        completed_at: i64,
    ) -> Option<ChapterCompletion> {
        let item = self.items.iter_mut().find(|i| i.id == job_id)?;
        item.status = QueueStatus::Done;
        let event = ChapterCompletion {
            job_id: item.id.clone(),
            source_id: item.source_id,
            manga_url: item.manga_url.clone(),
            chapter_url: item.chapter_url.clone(),
            nas_segments,
            completed_at,
        };
        self.completions.push(event.clone());
        Some(event)
    }

    pub fn pause(&mut self, job_id: &str) -> bool {
        if let Some(item) = self.items.iter_mut().find(|i| i.id == job_id) {
            if item.status == QueueStatus::Queued {
                item.status = QueueStatus::Paused;
                return true;
            }
        }
        false
    }

    pub fn resume(&mut self, job_id: &str) -> bool {
        if let Some(item) = self.items.iter_mut().find(|i| i.id == job_id) {
            if item.status == QueueStatus::Paused {
                item.status = QueueStatus::Queued;
                return true;
            }
        }
        false
    }

    pub fn cancel(&mut self, job_id: &str) -> bool {
        let before = self.items.len();
        self.items.retain(|i| i.id != job_id);
        self.items.len() != before
    }

    pub fn items(&self) -> &VecDeque<QueueItem> {
        &self.items
    }

    pub fn completions(&self) -> &[ChapterCompletion] {
        &self.completions
    }
}
