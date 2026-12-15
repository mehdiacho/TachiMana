//! Sliding-window background prefetcher (blueprint §3.3): warms the next 10 chapters on LAN
//! (or 2 on Remote/Tailscale) and immediately preempts any in-flight queue when the reader jumps
//! to a different chapter or series.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use tokio::sync::watch;

use crate::backend::{Backend, EndpointMode};
use crate::mirror::Mirror;

/// Snapshot of prefetcher activity for diagnostics and tests.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PrefetchStats {
    pub warmed: u64,
    pub preempted: u64,
    pub failed: u64,
    pub generation: u64,
}

#[derive(Debug, Clone, Default)]
struct FocusTarget {
    generation: u64,
    chapters: Vec<Vec<String>>,
}

/// Manages a single-worker background prefetch queue with immediate preemption on chapter jump.
#[derive(Clone)]
pub struct Prefetcher {
    tx: watch::Sender<FocusTarget>,
    generation: Arc<AtomicU64>,
    warmed: Arc<AtomicU64>,
    preempted: Arc<AtomicU64>,
    failed: Arc<AtomicU64>,
}

impl std::fmt::Debug for Prefetcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Prefetcher")
            .field("stats", &self.stats())
            .finish()
    }
}

impl Prefetcher {
    /// Spawns a background prefetch worker tied to `mirror` and `backend`.
    /// The worker stops cleanly when all `Prefetcher` clones are dropped.
    pub fn spawn(mirror: Mirror, backend: Backend) -> Self {
        let (tx, mut rx) = watch::channel(FocusTarget::default());
        let generation = Arc::new(AtomicU64::new(0));
        let warmed = Arc::new(AtomicU64::new(0));
        let preempted = Arc::new(AtomicU64::new(0));
        let failed = Arc::new(AtomicU64::new(0));

        let gen_ref = generation.clone();
        let warmed_ref = warmed.clone();
        let preempted_ref = preempted.clone();
        let failed_ref = failed.clone();

        tokio::spawn(async move {
            let mut last_processed_gen = 0u64;
            loop {
                let target = {
                    let cur = rx.borrow_and_update().clone();
                    if cur.generation != last_processed_gen {
                        cur
                    } else {
                        if rx.changed().await.is_err() {
                            break;
                        }
                        rx.borrow_and_update().clone()
                    }
                };
                last_processed_gen = target.generation;
                if target.chapters.is_empty() {
                    continue;
                }
                for segments in target.chapters {
                    if gen_ref.load(Ordering::SeqCst) != target.generation {
                        preempted_ref.fetch_add(1, Ordering::Relaxed);
                        break;
                    }
                    if mirror.cached(&segments).is_some() {
                        continue;
                    }
                    // Race the fetch against a new focus generation so chapter jumps preempt immediately.
                    let fetch_fut = mirror.fetch_from(&backend, &segments, |_, _| ());
                    tokio::pin!(fetch_fut);
                    tokio::select! {
                        biased;
                        res = rx.changed() => {
                            if res.is_err() {
                                return;
                            }
                            preempted_ref.fetch_add(1, Ordering::Relaxed);
                            break;
                        }
                        res = &mut fetch_fut => {
                            match res {
                                Ok(Some(_)) => {
                                    warmed_ref.fetch_add(1, Ordering::Relaxed);
                                }
                                Ok(None) => {}
                                Err(e) => {
                                    tracing::debug!("prefetch failed for {}: {e}", segments.join("/"));
                                    failed_ref.fetch_add(1, Ordering::Relaxed);
                                }
                            }
                        }
                    }
                }
            }
        });

        Self {
            tx,
            generation,
            warmed,
            preempted,
            failed,
        }
    }

    /// Computes the sliding window of upcoming chapters for `mode` (10 ahead on LAN, 2 on Remote)
    /// and immediately preempts any previous prefetch queue.
    pub fn focus(
        &self,
        ordered_chapters: &[Vec<String>],
        current_index: usize,
        mode: EndpointMode,
    ) -> u64 {
        let ahead = mode.prefetch_ahead();
        let window: Vec<Vec<String>> = if ahead == 0 {
            Vec::new()
        } else {
            let start = current_index.saturating_add(1);
            let end = start.saturating_add(ahead).min(ordered_chapters.len());
            ordered_chapters
                .get(start..end)
                .unwrap_or_default()
                .to_vec()
        };
        let next_gen = self
            .generation
            .fetch_add(1, Ordering::SeqCst)
            .saturating_add(1);
        let _ = self.tx.send(FocusTarget {
            generation: next_gen,
            chapters: window,
        });
        next_gen
    }

    /// Cancels any active prefetch queue (e.g., when closing the reader or going offline).
    pub fn cancel(&self) {
        let next_gen = self
            .generation
            .fetch_add(1, Ordering::SeqCst)
            .saturating_add(1);
        let _ = self.tx.send(FocusTarget {
            generation: next_gen,
            chapters: Vec::new(),
        });
    }

    pub fn stats(&self) -> PrefetchStats {
        PrefetchStats {
            warmed: self.warmed.load(Ordering::Relaxed),
            preempted: self.preempted.load(Ordering::Relaxed),
            failed: self.failed.load(Ordering::Relaxed),
            generation: self.generation.load(Ordering::SeqCst),
        }
    }
}
