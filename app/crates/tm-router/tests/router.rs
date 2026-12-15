//! Layer 1 (Golden Routing Vectors) & Layer 2/3 (100-Chapter Streaming Offload + Reprioritization
//! + NAS Pending Outbox + WoL) tests for `tm-router`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

use serde_json::Value;
use tm_remote::{Backend, LocalMount};
use tm_router::{
    build_magic_packet, evaluate, parse_mac, NetworkState, OfflineFallback, PendingJob,
    PendingOutbox, QueueItem, QueueStatus, RouteAction, RoutingConfig, RoutingContext,
    RoutingPreset, RoutingRule, SharedQueue,
};

fn vector_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../docs/protocol/vectors/queue-2/routing-rules.json")
}

#[test]
fn golden_routing_vectors_pass() {
    let raw = std::fs::read_to_string(vector_path()).unwrap();
    let doc: Value = serde_json::from_str(&raw).unwrap();
    let cases = doc["cases"].as_array().unwrap();
    assert!(cases.len() >= 8);

    for case in cases {
        let id = case["id"].as_str().unwrap();
        let preset: RoutingPreset = serde_json::from_value(case["preset"].clone()).unwrap();
        let ctx: RoutingContext = serde_json::from_value(case["context"].clone()).unwrap();
        let expected = case["expectAction"].as_str().unwrap();

        let cfg = RoutingConfig {
            preset,
            custom_rules: Vec::new(),
            wol_mac: Some("AA:BB:CC:DD:EE:FF".to_owned()),
        };
        let got = evaluate(&cfg, &ctx);
        assert_eq!(got.kind_tag(), expected, "vector case {id} failed: {got:?}");
    }
}

#[test]
fn advanced_custom_rules_and_wattage_fallback() {
    let cfg = RoutingConfig {
        preset: RoutingPreset::AlwaysLocal,
        custom_rules: vec![RoutingRule {
            name: "Fast-charge heavy local".to_owned(),
            min_chapters: Some(10),
            min_series: None,
            network: Some(NetworkState::Lan),
            max_battery_pct: None,
            min_battery_temp_c: None,
            min_charging_watts: Some(15.0),
            prefer_worker: false,
            offline_fallback: OfflineFallback::PromptUser,
        }],
        wol_mac: None,
    };

    // Reporting 20W charging matches rule -> Local.
    let fast_charge = RoutingContext {
        chapters: 15,
        series_count: 1,
        network: NetworkState::Lan,
        battery_pct: Some(50),
        battery_temp_c: Some(33.0),
        charging_watts: Some(20.0),
        is_charging: true,
        worker_online: true,
    };
    assert_eq!(evaluate(&cfg, &fast_charge), RouteAction::Local);

    // Reporting 0W but is_charging=true falls back gracefully -> Local.
    let zero_watt_charging = RoutingContext {
        charging_watts: Some(0.0),
        ..fast_charge.clone()
    };
    assert_eq!(evaluate(&cfg, &zero_watt_charging), RouteAction::Local);
}

#[tokio::test]
async fn hundred_chapter_offload_streams_chapter_1_and_reprioritizes_chapter_50() {
    let nas_dir = tempfile::tempdir().unwrap();
    let backend = Backend::LocalMount(LocalMount::new(nas_dir.path()).unwrap());

    // 1. Phone parks 100 chapters in `.tachimana/queue/pending.jsonl` while PC is offline.
    let pending: Vec<PendingJob> = (1..=100)
        .map(|i| PendingJob {
            id: format!("job-{i}"),
            source_id: 42,
            manga_url: "/manga/kingdom".to_owned(),
            manga_title: "Kingdom".to_owned(),
            chapter_url: format!("/ch/{i}"),
            chapter_name: format!("Chapter {i}"),
            requested_by: "phone-pixel".to_owned(),
            queued_at: 1_700_000_000_000 + i,
        })
        .collect();
    let added = PendingOutbox::append(&backend, pending).await.unwrap();
    assert_eq!(added, 100);

    // 2. PC wakes, drains pending outbox into SharedQueue.
    let drained = PendingOutbox::drain(&backend).await.unwrap();
    assert_eq!(drained.len(), 100);
    assert!(PendingOutbox::load(&backend).await.unwrap().is_empty());

    let mut queue = SharedQueue::new();
    for job in drained {
        queue.enqueue(QueueItem {
            id: job.id,
            source_id: job.source_id,
            manga_url: job.manga_url,
            manga_title: job.manga_title,
            chapter_url: job.chapter_url,
            chapter_name: job.chapter_name,
            requested_by: job.requested_by,
            status: QueueStatus::Queued,
            claimed_by: None,
            priority: 0,
        });
    }

    // 3. Worker claims Chapter 1 and finishes it immediately while 99 remain queued.
    let ch1 = queue.claim_next("pc-worker").unwrap();
    assert_eq!(ch1.chapter_url, "/ch/1");
    let completion = queue
        .mark_done(
            &ch1.id,
            vec![
                "MangaDex (EN)".to_owned(),
                "Kingdom".to_owned(),
                "Chapter 1.cbz".to_owned(),
            ],
            1_700_000_010_000,
        )
        .unwrap();
    assert_eq!(completion.chapter_url, "/ch/1");
    assert_eq!(queue.completions().len(), 1);

    // 4. User opens Chapter 50 on phone -> dynamic reprioritization bumps it to the front!
    assert!(queue.bump_chapter(42, "/manga/kingdom", "/ch/50"));
    let next_claimed = queue.claim_next("pc-worker").unwrap();
    assert_eq!(next_claimed.chapter_url, "/ch/50");
}

#[test]
fn wol_magic_packet_format_is_valid() {
    let mac = parse_mac("AA:BB:CC:DD:EE:FF").unwrap();
    assert_eq!(mac, [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF]);
    assert!(parse_mac("not-a-mac").is_err());

    let pkt = build_magic_packet(mac);
    assert_eq!(pkt.len(), 102);
    assert_eq!(&pkt[0..6], &[0xFF; 6]);
    for i in 0..16 {
        let start = 6 + i * 6;
        assert_eq!(&pkt[start..start + 6], &mac);
    }
}
