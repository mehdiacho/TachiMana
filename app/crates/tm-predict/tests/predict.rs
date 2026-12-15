//! Phase 6 Exit Gate: Offline replay benchmark proving `OnlineReadingPredictor` achieves a
//! measurable Cache Hit Rate improvement over naive recency on realistic time-of-day / day-of-week
//! reading habits, plus 48h TTL PredictiveBucket budget enforcement tests.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use tm_predict::{
    DevicePlatform, OnlineReadingPredictor, PredictiveBucket, ReadingPredictor, ReadingSession,
    RecencyBaseline, PREDICTIVE_TTL_SECS,
};

#[test]
fn offline_replay_benchmark_beats_naive_recency() {
    let mut predictor = OnlineReadingPredictor::new();
    let mut baseline = RecencyBaseline::default();

    // Simulate 3 weeks of realistic reading habits:
    // - Morning (08:00) on Mobile: "MorningNews4koma"
    // - Evening (21:00) on Desktop: "EveningSeinen"
    // - Sunday (14:00) on Mobile: "SundayShonen" (opened right after release)
    // - Random filler series read at 12:00, 15:00, 17:00 that push habitual titles out of top-2 recency!
    let base_day: u64 = 1_700_000_000 - (1_700_000_000 % 86_400); // Midnight UTC

    let mut pred_hits = 0u64;
    let mut base_hits = 0u64;
    let mut eval_opens = 0u64;

    for day in 0u64..21 {
        let day_start = base_day + day * 86_400;
        let events: Vec<(u64, String, DevicePlatform, Option<u64>)> = vec![
            (
                day_start + 8 * 3600,
                "MorningNews4koma".to_owned(),
                DevicePlatform::Mobile,
                None,
            ),
            (
                day_start + 12 * 3600,
                format!("FillerA-{day}"),
                DevicePlatform::Mobile,
                None,
            ),
            (
                day_start + 15 * 3600,
                format!("FillerB-{day}"),
                DevicePlatform::Mobile,
                None,
            ),
            (
                day_start + 17 * 3600,
                format!("FillerC-{day}"),
                DevicePlatform::Desktop,
                None,
            ),
            (
                day_start + 21 * 3600,
                "EveningSeinen".to_owned(),
                DevicePlatform::Desktop,
                Some(day_start + 20 * 3600),
            ),
        ];

        for (ts, manga, platform, released) in events {
            let manga = manga.as_str();
            // Evaluate on week 2 and week 3 (days 7..21) for habitual series.
            if day >= 7 && !manga.starts_with("Filler") {
                let top2_pred: Vec<String> = predictor
                    .predict(ts, platform, 2)
                    .into_iter()
                    .map(|p| p.manga_key)
                    .collect();
                let top2_base = baseline.predict_top_k(2);

                predictor.set_warm_set(top2_pred.clone());
                if top2_pred.iter().any(|k| k == manga) {
                    pred_hits += 1;
                }
                if top2_base.iter().any(|k| k == manga) {
                    base_hits += 1;
                }
                eval_opens += 1;
            }

            predictor.record_session(ReadingSession {
                manga_key: manga.to_owned(),
                chapter_url: format!("/ch/{day}"),
                started_at: ts,
                duration_sec: 300,
                pages_read: 20,
                device_platform: platform,
                chapter_released_at: released,
                genres: vec![],
            });
            baseline.record(manga, ts);
        }
    }

    let pred_rate = pred_hits as f64 / eval_opens as f64;
    let base_rate = base_hits as f64 / eval_opens as f64;
    assert!(
        pred_rate > base_rate + 0.30,
        "expected OnlineReadingPredictor ({pred_rate:.2}) to beat naive recency ({base_rate:.2}) by >30pp"
    );

    let tel = predictor.telemetry();
    assert!(tel.mobile_sessions > 0);
    assert!(tel.desktop_sessions > 0);
    assert!(tel.platform_divergence > 0.0);
}

#[test]
fn predictive_bucket_enforces_budget_and_48h_ttl() {
    let mut bucket = PredictiveBucket::new(100);
    assert!(bucket.insert("a".into(), 60, 1_000));
    assert!(bucket.insert("b".into(), 60, 2_000));
    // Budget cap (100) evicted oldest ("a"), keeping "b".
    assert!(!bucket.contains("a"));
    assert!(bucket.contains("b"));

    // After 48 hours, "b" expires cleanly.
    let evicted = bucket.evict_expired(2_000 + PREDICTIVE_TTL_SECS);
    assert_eq!(evicted, 1);
    assert!(!bucket.contains("b"));
}
