//! Privacy-preserving on-device predictive reading engine (Master Blueprint §3.4 & Phase 6).
//!
//! Provides a swappable [`ReadingPredictor`] trait, a `device_platform`-tagged [`ReadingSession`]
//! telemetry model, an interpretable online logistic learner ([`OnlineReadingPredictor`]) with
//! live Cache Hit Rate & platform-divergence telemetry, and a strict 48-hour TTL
//! [`PredictiveBucket`] so predictive misses never evict the Active Reading Cache.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// Predictive cache TTL: 48 hours (blueprint §3.3).
pub const PREDICTIVE_TTL_SECS: u64 = 48 * 3600;

/// Platform where a reading session occurred (blueprint §3.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DevicePlatform {
    Mobile,
    Desktop,
}

/// Lightweight telemetry event appended after each reading session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadingSession {
    pub manga_key: String,
    pub chapter_url: String,
    /// Unix epoch seconds when the session started.
    pub started_at: u64,
    pub duration_sec: u32,
    pub pages_read: u32,
    pub device_platform: DevicePlatform,
    /// Optional unix epoch seconds when this chapter was released (for release-response latency).
    pub chapter_released_at: Option<u64>,
    #[serde(default)]
    pub genres: Vec<String>,
}

/// One ranked prediction candidate for background warming.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Prediction {
    pub manga_key: String,
    /// Probability-like score in `[0.0, 1.0]`.
    pub score: f64,
    /// Suggested number of chapters to warm (1–3 based on binge velocity).
    pub chapters_to_warm: usize,
}

/// Live telemetry snapshot for the Predictive Cache Insights Card (blueprint §7).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PredictorTelemetry {
    pub total_opens: u64,
    pub cache_hits: u64,
    pub hit_rate: f64,
    pub mobile_sessions: u64,
    pub desktop_sessions: u64,
    /// Jaccard distance `[0.0, 1.0]` between top mobile and desktop series (higher = more divergence).
    pub platform_divergence: f64,
}

/// Swappable predictor interface (blueprint §3.4).
pub trait ReadingPredictor {
    fn record_session(&mut self, session: ReadingSession);
    fn predict(&self, now_epoch: u64, platform: DevicePlatform, top_k: usize) -> Vec<Prediction>;
    fn telemetry(&self) -> PredictorTelemetry;
}

#[derive(Debug, Clone, Default)]
struct SeriesStats {
    last_opened: u64,
    sessions: u64,
    hour_hist: [u32; 24],
    dow_hist: [u32; 7],
    total_chapters_in_sittings: f64,
    sittings: f64,
    fast_release_opens: u32,
    release_opens: u32,
    mobile_count: u64,
    desktop_count: u64,
}

/// Interpretable online logistic learner updating feature weights after each completed session.
#[derive(Debug, Clone)]
pub struct OnlineReadingPredictor {
    series: BTreeMap<String, SeriesStats>,
    /// Feature weights: [recency, time_of_day, day_of_week, binge_velocity, release_latency, platform_match]
    weights: [f64; 6],
    learning_rate: f64,
    total_opens: u64,
    cache_hits: u64,
    mobile_sessions: u64,
    desktop_sessions: u64,
    /// Tracks the last predicted top-K set so the next `record_session` measures live hit rate.
    last_warm_set: BTreeSet<String>,
}

impl Default for OnlineReadingPredictor {
    fn default() -> Self {
        Self {
            series: BTreeMap::new(),
            weights: [0.8, 1.4, 1.1, 0.7, 0.9, 0.6],
            learning_rate: 0.08,
            total_opens: 0,
            cache_hits: 0,
            mobile_sessions: 0,
            desktop_sessions: 0,
            last_warm_set: BTreeSet::new(),
        }
    }
}

fn hour_of(epoch_secs: u64) -> usize {
    ((epoch_secs / 3600) % 24) as usize
}

fn dow_of(epoch_secs: u64) -> usize {
    // 1970-01-01 was Thursday (day 4).
    (((epoch_secs / 86_400) + 4) % 7) as usize
}

fn sigmoid(x: f64) -> f64 {
    1.0 / (1.0 + (-x).exp())
}

impl OnlineReadingPredictor {
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks the currently warmed series set so subsequent opens record live Cache Hit Rate.
    pub fn set_warm_set(&mut self, manga_keys: impl IntoIterator<Item = String>) {
        self.last_warm_set = manga_keys.into_iter().collect();
    }

    fn features(&self, st: &SeriesStats, now_epoch: u64, platform: DevicePlatform) -> [f64; 6] {
        let age_hours = now_epoch.saturating_sub(st.last_opened) as f64 / 3600.0;
        // Exponential recency decay with ~36h half-life.
        let recency = (-age_hours / 36.0).exp();

        let h = hour_of(now_epoch);
        let h_prev = (h + 23) % 24;
        let h_next = (h + 1) % 24;
        let hour_hits = f64::from(st.hour_hist.get(h).copied().unwrap_or(0))
            + f64::from(st.hour_hist.get(h_prev).copied().unwrap_or(0)) * 0.5
            + f64::from(st.hour_hist.get(h_next).copied().unwrap_or(0)) * 0.5;
        let total = (st.sessions.max(1)) as f64;
        let tod = (hour_hits / total).clamp(0.0, 1.0);

        let d = dow_of(now_epoch);
        let dow = (f64::from(st.dow_hist.get(d).copied().unwrap_or(0)) / total).clamp(0.0, 1.0);

        let binge = if st.sittings > 0.0 {
            ((st.total_chapters_in_sittings / st.sittings) / 5.0).clamp(0.0, 1.0)
        } else {
            0.2
        };

        let release_resp = if st.release_opens > 0 {
            (f64::from(st.fast_release_opens) / f64::from(st.release_opens)).clamp(0.0, 1.0)
        } else {
            0.0
        };

        let plat_match = match platform {
            DevicePlatform::Mobile => (st.mobile_count as f64 / total).clamp(0.0, 1.0),
            DevicePlatform::Desktop => (st.desktop_count as f64 / total).clamp(0.0, 1.0),
        };

        [recency, tod, dow, binge, release_resp, plat_match]
    }

    fn score_features(&self, feats: &[f64; 6]) -> f64 {
        let dot: f64 = self
            .weights
            .iter()
            .zip(feats.iter())
            .map(|(w, x)| w * x)
            .sum();
        sigmoid(dot - 1.5)
    }

    fn update_online(&mut self, feats: &[f64; 6], label: f64) {
        let pred = self.score_features(feats);
        let err = label - pred;
        for (w, x) in self.weights.iter_mut().zip(feats.iter()) {
            *w = (*w + self.learning_rate * err * x).clamp(0.05, 5.0);
        }
    }

    fn platform_divergence(&self) -> f64 {
        let mobile_top: BTreeSet<&str> = self
            .series
            .iter()
            .filter(|(_, s)| s.mobile_count > 0)
            .map(|(k, _)| k.as_str())
            .collect();
        let desktop_top: BTreeSet<&str> = self
            .series
            .iter()
            .filter(|(_, s)| s.desktop_count > 0)
            .map(|(k, _)| k.as_str())
            .collect();
        let union = mobile_top.union(&desktop_top).count();
        if union == 0 {
            return 0.0;
        }
        let inter = mobile_top.intersection(&desktop_top).count();
        1.0 - (inter as f64 / union as f64)
    }
}

impl ReadingPredictor for OnlineReadingPredictor {
    fn record_session(&mut self, session: ReadingSession) {
        self.total_opens = self.total_opens.saturating_add(1);
        if self.last_warm_set.contains(&session.manga_key) {
            self.cache_hits = self.cache_hits.saturating_add(1);
        }
        match session.device_platform {
            DevicePlatform::Mobile => self.mobile_sessions = self.mobile_sessions.saturating_add(1),
            DevicePlatform::Desktop => {
                self.desktop_sessions = self.desktop_sessions.saturating_add(1)
            }
        }

        // Online SGD update against existing stats before mutating them.
        if let Some(existing) = self.series.get(&session.manga_key).cloned() {
            let pos_feats = self.features(&existing, session.started_at, session.device_platform);
            self.update_online(&pos_feats, 1.0);
        }
        // Negative update for the highest-scoring non-opened candidate (contrastive update).
        let neg = self
            .predict(session.started_at, session.device_platform, 3)
            .into_iter()
            .find(|p| p.manga_key != session.manga_key);
        if let Some(neg_pred) = neg {
            if let Some(st) = self.series.get(&neg_pred.manga_key).cloned() {
                let neg_feats = self.features(&st, session.started_at, session.device_platform);
                self.update_online(&neg_feats, 0.0);
            }
        }

        let st = self.series.entry(session.manga_key).or_default();
        let same_sitting = st.last_opened > 0
            && session.started_at >= st.last_opened
            && (session.started_at - st.last_opened) <= 3600;
        if same_sitting {
            st.total_chapters_in_sittings += 1.0;
        } else {
            st.sittings += 1.0;
            st.total_chapters_in_sittings += 1.0;
        }
        st.last_opened = st.last_opened.max(session.started_at);
        st.sessions = st.sessions.saturating_add(1);
        if let Some(slot) = st.hour_hist.get_mut(hour_of(session.started_at)) {
            *slot = slot.saturating_add(1);
        }
        if let Some(slot) = st.dow_hist.get_mut(dow_of(session.started_at)) {
            *slot = slot.saturating_add(1);
        }
        if let Some(rel) = session.chapter_released_at {
            st.release_opens = st.release_opens.saturating_add(1);
            // Opened within 6 hours of release counts as fast release response.
            if session.started_at >= rel && (session.started_at - rel) <= 6 * 3600 {
                st.fast_release_opens = st.fast_release_opens.saturating_add(1);
            }
        }
        match session.device_platform {
            DevicePlatform::Mobile => st.mobile_count = st.mobile_count.saturating_add(1),
            DevicePlatform::Desktop => st.desktop_count = st.desktop_count.saturating_add(1),
        }
    }

    fn predict(&self, now_epoch: u64, platform: DevicePlatform, top_k: usize) -> Vec<Prediction> {
        let mut ranked: Vec<Prediction> = self
            .series
            .iter()
            .map(|(key, st)| {
                let feats = self.features(st, now_epoch, platform);
                let score = self.score_features(&feats);
                let binge_avg = if st.sittings > 0.0 {
                    st.total_chapters_in_sittings / st.sittings
                } else {
                    1.0
                };
                let chapters_to_warm = (binge_avg.round() as usize).clamp(1, 3);
                Prediction {
                    manga_key: key.clone(),
                    score,
                    chapters_to_warm,
                }
            })
            .collect();
        ranked.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.manga_key.cmp(&b.manga_key))
        });
        ranked.truncate(top_k);
        ranked
    }

    fn telemetry(&self) -> PredictorTelemetry {
        let hit_rate = if self.total_opens > 0 {
            self.cache_hits as f64 / self.total_opens as f64
        } else {
            0.0
        };
        PredictorTelemetry {
            total_opens: self.total_opens,
            cache_hits: self.cache_hits,
            hit_rate,
            mobile_sessions: self.mobile_sessions,
            desktop_sessions: self.desktop_sessions,
            platform_divergence: self.platform_divergence(),
        }
    }
}

/// Naive recency-only baseline used in offline replay benchmarks.
#[derive(Debug, Default)]
pub struct RecencyBaseline {
    last_opened: BTreeMap<String, u64>,
}

impl RecencyBaseline {
    pub fn record(&mut self, manga_key: &str, started_at: u64) {
        self.last_opened.insert(manga_key.to_owned(), started_at);
    }

    pub fn predict_top_k(&self, top_k: usize) -> Vec<String> {
        let mut items: Vec<(&String, &u64)> = self.last_opened.iter().collect();
        items.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
        items
            .into_iter()
            .take(top_k)
            .map(|(k, _)| k.clone())
            .collect()
    }
}

/// Strict-budget, 48-hour TTL Predictive Cache Bucket (blueprint §3.3).
/// Separate from Active Reading Cache so predictive misses never evict active chapters.
#[derive(Debug, Clone)]
pub struct PredictiveEntry {
    pub key: String,
    pub bytes: u64,
    pub warmed_at: u64,
}

#[derive(Debug, Default)]
pub struct PredictiveBucket {
    budget_bytes: u64,
    entries: BTreeMap<String, PredictiveEntry>,
}

impl PredictiveBucket {
    pub fn new(budget_bytes: u64) -> Self {
        Self {
            budget_bytes,
            entries: BTreeMap::new(),
        }
    }

    pub fn total_bytes(&self) -> u64 {
        self.entries
            .values()
            .map(|e| e.bytes)
            .fold(0, u64::saturating_add)
    }

    /// Inserts a warmed predictive chapter, evicting oldest predictive entries if over budget.
    pub fn insert(&mut self, key: String, bytes: u64, warmed_at: u64) -> bool {
        if bytes > self.budget_bytes {
            return false;
        }
        self.entries.insert(
            key.clone(),
            PredictiveEntry {
                key,
                bytes,
                warmed_at,
            },
        );
        self.trim_to_budget();
        true
    }

    /// Evicts predictive entries unopened for `>= 48h` (`PREDICTIVE_TTL_SECS`).
    pub fn evict_expired(&mut self, now_epoch: u64) -> usize {
        let before = self.entries.len();
        self.entries
            .retain(|_, e| now_epoch.saturating_sub(e.warmed_at) < PREDICTIVE_TTL_SECS);
        before.saturating_sub(self.entries.len())
    }

    pub fn contains(&self, key: &str) -> bool {
        self.entries.contains_key(key)
    }

    fn trim_to_budget(&mut self) {
        while self.total_bytes() > self.budget_bytes {
            let oldest = self
                .entries
                .values()
                .min_by_key(|e| e.warmed_at)
                .map(|e| e.key.clone());
            match oldest {
                Some(k) => {
                    self.entries.remove(&k);
                }
                None => break,
            }
        }
    }
}
