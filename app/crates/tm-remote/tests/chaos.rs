//! Layer 3 Fault-Injection & Chaos Tests for Phase 1 (Storage & Zero-Wait Reading).
//!
//! Exit gates verified:
//! - Chapter 1 opens and serves pages via HTTP `Range` without issuing any full-archive GET
//! - Transparent fallback when a WebDAV server rejects/ignores `Range`
//! - NAS disconnect mid-CBZ-stream / mid-fetch fails cleanly with no corrupted cache files
//! - LAN → Remote/Tailscale failover within 500–800 ms timeout and automatic mode switch
//! - `LocalMount` native filesystem backend + path-traversal rejection
//! - Idle TTL Decay (2–3 days) verifies canonical NAS copy and skips pinned series/chapters
//! - Sliding-window prefetcher warms upcoming chapters and preempts immediately on chapter jump

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use tm_remote::backend::{Backend, DualBackend, EndpointMode, LocalMount, SingleBackend};
use tm_remote::fake;
use tm_remote::mirror::Mirror;
use tm_remote::prefetch::Prefetcher;
use tm_remote::stream::{RemoteCbzStream, StreamOpen};
use tm_remote::{WebDav, WebDavConfig};

fn dav_for(base: &str) -> WebDav {
    WebDav::new(&WebDavConfig {
        url: base.to_owned(),
        username: String::new(),
        password: String::new(),
    })
    .unwrap()
}

fn make_cbz_bytes(pages: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chapter.cbz");
    let owned: Vec<(String, Vec<u8>)> = pages
        .iter()
        .map(|(n, b)| ((*n).to_owned(), b.clone()))
        .collect();
    tm_archive::pack_cbz(&owned, &path).unwrap();
    std::fs::read(&path).unwrap()
}

fn segs(source: &str, manga: &str, file: &str) -> Vec<String> {
    vec![source.to_owned(), manga.to_owned(), file.to_owned()]
}

#[tokio::test]
async fn range_stream_opens_chapter_1_without_full_download() {
    let srv = fake::start().await;
    // Build a realistic multi-page CBZ (> 128 KB so tail read does not cover page 1).
    let p1 = vec![0xAAu8; 40 * 1024];
    let p2 = vec![0xBBu8; 40 * 1024];
    let p3 = vec![0xCCu8; 40 * 1024];
    let p10 = vec![0xDDu8; 40 * 1024];
    let cbz = make_cbz_bytes(&[
        ("10.jpg", p10.clone()),
        ("1.jpg", p1.clone()),
        ("2.jpg", p2.clone()),
        ("3.jpg", p3.clone()),
    ]);
    srv.put_file("/webdav/MangaDex (EN)/Dandadan/Ch 1.cbz", &cbz);

    let backend = Backend::WebDav(dav_for(&srv.base));
    let segments = segs("MangaDex (EN)", "Dandadan", "Ch 1.cbz");

    let StreamOpen::Ready(stream) = RemoteCbzStream::open(&backend, segments).await.unwrap() else {
        panic!("expected Ready Range stream");
    };

    // Natural sort order: 1.jpg, 2.jpg, 3.jpg, 10.jpg
    assert_eq!(
        stream.page_names(),
        vec!["1.jpg", "2.jpg", "3.jpg", "10.jpg"]
    );

    // Stream pages 0, 1, 2 directly via Range requests.
    assert_eq!(stream.read_page(&backend, 0).await.unwrap(), p1);
    assert_eq!(stream.read_page(&backend, 1).await.unwrap(), p2);
    assert_eq!(stream.read_page(&backend, 2).await.unwrap(), p3);

    // Zero full-archive GETs were ever issued!
    assert_eq!(srv.dav.full_gets.load(Ordering::Relaxed), 0);
    assert!(srv.dav.range_gets.load(Ordering::Relaxed) >= 4);
}

#[tokio::test]
async fn range_rejected_falls_back_cleanly_to_full_bytes() {
    let srv = fake::start().await;
    srv.dav.reject_range.store(true, Ordering::Relaxed);

    let cbz = make_cbz_bytes(&[("1.jpg", b"page-one-bytes".to_vec())]);
    srv.put_file("/webdav/MangaDex (EN)/Sakamoto/Ch 1.cbz", &cbz);

    let backend = Backend::WebDav(dav_for(&srv.base));
    let open = RemoteCbzStream::open(&backend, segs("MangaDex (EN)", "Sakamoto", "Ch 1.cbz"))
        .await
        .unwrap();

    match open {
        StreamOpen::FallbackFull(bytes) => assert_eq!(bytes, cbz),
        other => panic!("expected FallbackFull, got {other:?}"),
    }
    assert_eq!(srv.dav.range_gets.load(Ordering::Relaxed), 0);
    assert_eq!(srv.dav.full_gets.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn nas_disconnect_mid_cbz_stream_leaves_no_corrupt_cache() {
    let srv = fake::start().await;
    let p1 = vec![0x42u8; 32 * 1024];
    let cbz = make_cbz_bytes(&[("1.jpg", p1)]);
    srv.put_file("/webdav/MangaDex (EN)/Kagurabachi/Ch 1.cbz", &cbz);

    let backend = Backend::WebDav(dav_for(&srv.base));
    let segments = segs("MangaDex (EN)", "Kagurabachi", "Ch 1.cbz");

    let StreamOpen::Ready(stream) = RemoteCbzStream::open(&backend, segments.clone())
        .await
        .unwrap()
    else {
        panic!("expected Ready stream");
    };

    // Simulate NAS dropping connection after 16 bytes mid-page-stream.
    srv.dav.drop_after_bytes.store(16, Ordering::Relaxed);
    assert!(stream.read_page(&backend, 0).await.is_err());

    // Also simulate NAS dropping mid full-mirror fetch: cache must stay clean (no corrupt .cbz or .part).
    let cache = tempfile::tempdir().unwrap();
    let mirror = Mirror::new(cache.path(), 512);
    assert!(mirror
        .fetch_from(&backend, &segments, |_, _| ())
        .await
        .is_err());
    assert!(mirror.cached(&segments).is_none());
    let leftover: Vec<_> = std::fs::read_dir(cache.path())
        .unwrap()
        .filter_map(Result::ok)
        .collect();
    assert!(leftover.is_empty(), "leftover corrupt files: {leftover:?}");
}

#[tokio::test]
async fn dual_endpoint_lan_to_tailscale_failover_within_timeout() {
    let lan = fake::start().await;
    let tailscale = fake::start().await;

    let cbz = make_cbz_bytes(&[("1.jpg", b"from-tailscale".to_vec())]);
    tailscale.put_file("/webdav/MangaDex (EN)/Frieren/Ch 1.cbz", &cbz);

    // LAN endpoint hangs for 2 seconds (well past the 500 ms probe timeout).
    lan.dav.delay_ms.store(2_000, Ordering::Relaxed);

    let dual = DualBackend::with_timeout(
        SingleBackend::WebDav(dav_for(&lan.base)),
        Some(SingleBackend::WebDav(dav_for(&tailscale.base))),
        Duration::from_millis(500),
    );
    let backend = Backend::Dual(dual.clone());
    let segments = segs("MangaDex (EN)", "Frieren", "Ch 1.cbz");

    let started = Instant::now();
    let StreamOpen::Ready(stream) = RemoteCbzStream::open(&backend, segments).await.unwrap() else {
        panic!("expected Ready stream over Tailscale fallback");
    };
    let elapsed = started.elapsed();

    assert_eq!(dual.active_mode(), EndpointMode::Remote);
    assert_eq!(dual.active_mode().prefetch_ahead(), 2);
    assert!(
        elapsed < Duration::from_millis(1_500),
        "failover took too long: {elapsed:?}"
    );
    assert_eq!(
        stream.read_page(&backend, 0).await.unwrap(),
        b"from-tailscale"
    );
}

#[tokio::test]
async fn local_mount_backend_supports_io_range_and_guards_traversal() {
    let nas_dir = tempfile::tempdir().unwrap();
    let mount = LocalMount::new(nas_dir.path()).unwrap();
    let backend = Backend::LocalMount(mount.clone());

    // Traversal must be rejected.
    assert!(mount
        .path_for(&["..".to_owned(), "secret.txt".to_owned()])
        .is_err());
    assert!(mount
        .path_for(&["a/b".to_owned(), "c.cbz".to_owned()])
        .is_err());

    // Put a CBZ via LocalMount, list it, and Range-stream a page directly from disk.
    let tmp = tempfile::tempdir().unwrap();
    let src_cbz = tmp.path().join("ch1.cbz");
    tm_archive::pack_cbz(
        &[
            ("01.jpg".to_owned(), b"local-mount-p1".to_vec()),
            ("02.jpg".to_owned(), b"local-mount-p2".to_vec()),
        ],
        &src_cbz,
    )
    .unwrap();

    let segments = segs("MangaDex (EN)", "Vagabond", "Ch 1.cbz");
    backend.put_file(&segments, &src_cbz).await.unwrap();

    let entries = backend
        .list(&["MangaDex (EN)".to_owned(), "Vagabond".to_owned()])
        .await
        .unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "Ch 1.cbz");

    let StreamOpen::Ready(stream) = RemoteCbzStream::open(&backend, segments).await.unwrap() else {
        panic!("expected Ready stream on LocalMount");
    };
    assert_eq!(
        stream.read_page(&backend, 1).await.unwrap(),
        b"local-mount-p2"
    );
}

#[tokio::test]
async fn idle_ttl_decay_respects_pins_and_verifies_nas_copy() {
    let srv = fake::start().await;
    let backend = Backend::WebDav(dav_for(&srv.base));
    let cache = tempfile::tempdir().unwrap();
    let mirror = Mirror::new(cache.path(), 512);

    let cbz = make_cbz_bytes(&[("1.jpg", vec![7u8; 4096])]);

    let s_stale = segs("MangaDex (EN)", "StaleSeries", "Ch 1.cbz");
    let s_pinned_series = segs("MangaDex (EN)", "PinnedSeries", "Ch 1.cbz");
    let s_pinned_ch = segs("MangaDex (EN)", "PinnedChapSeries", "Ch 1.cbz");
    let s_unverified = segs("MangaDex (EN)", "MissingOnNas", "Ch 1.cbz");
    let s_recent = segs("MangaDex (EN)", "RecentSeries", "Ch 1.cbz");

    for seg in [
        &s_stale,
        &s_pinned_series,
        &s_pinned_ch,
        &s_unverified,
        &s_recent,
    ] {
        srv.put_file(&format!("/webdav/{}", seg.join("/")), &cbz);
        mirror.fetch_from(&backend, seg, |_, _| ()).await.unwrap();
    }

    let now: u64 = 1_700_500_000;
    let four_days_ago = now - 4 * 86_400;
    let one_day_ago = now - 86_400;

    mirror.touch_series("MangaDex (EN)", "StaleSeries", four_days_ago);
    mirror.touch_series("MangaDex (EN)", "PinnedSeries", four_days_ago);
    mirror.touch_series("MangaDex (EN)", "PinnedChapSeries", four_days_ago);
    mirror.touch_series("MangaDex (EN)", "MissingOnNas", four_days_ago);
    mirror.touch_series("MangaDex (EN)", "RecentSeries", one_day_ago);

    mirror.pin_series("MangaDex (EN)", "PinnedSeries");
    mirror.pin_next_n(std::slice::from_ref(&s_pinned_ch), 1);

    // Delete s_unverified from the NAS: TTL decay MUST NOT delete the only local copy!
    backend.delete(&s_unverified).await.unwrap();

    let report = mirror.evict_idle_ttl(&backend, 3, now).await;
    assert_eq!(report.evicted_files, 1);
    assert_eq!(report.skipped_pinned, 2);
    assert_eq!(report.skipped_recent, 1);
    assert_eq!(report.skipped_unverified, 1);

    assert!(mirror.cached(&s_stale).is_none());
    assert!(mirror.cached(&s_pinned_series).is_some());
    assert!(mirror.cached(&s_pinned_ch).is_some());
    assert!(mirror.cached(&s_unverified).is_some());
    assert!(mirror.cached(&s_recent).is_some());
}

#[test]
fn local_mount_rejects_windows_drive_prefix_traversal() {
    let dir = tempfile::tempdir().unwrap();
    let lm = LocalMount::new(dir.path()).unwrap();
    assert!(lm.path_for(&["C:evil.cbz".to_owned()]).is_err());
    assert!(lm
        .path_for(&["..".to_owned(), "secret".to_owned()])
        .is_err());
    assert!(lm
        .path_for(&["MangaDex (EN)".to_owned(), "Solo.cbz".to_owned()])
        .is_ok());
}

#[tokio::test]
async fn prefetcher_warms_window_and_preempts_on_chapter_jump() {
    let srv = fake::start().await;
    let cbz = make_cbz_bytes(&[("1.jpg", vec![9u8; 2048])]);

    let mut chapters = Vec::new();
    for i in 1..=15 {
        let s = segs("MangaDex (EN)", "OnePiece", &format!("Ch {i}.cbz"));
        srv.put_file(&format!("/webdav/{}", s.join("/")), &cbz);
        chapters.push(s);
    }

    // Add slight delay so we can preempt mid-window.
    srv.dav.delay_ms.store(40, Ordering::Relaxed);

    let cache = tempfile::tempdir().unwrap();
    let mirror = Mirror::new(cache.path(), 512);
    let backend = Backend::WebDav(dav_for(&srv.base));
    let prefetcher = Prefetcher::spawn(mirror.clone(), backend);

    // Focus chapter 0 in LAN mode (would warm chapters 1..=10).
    prefetcher.focus(&chapters, 0, EndpointMode::Lan);
    tokio::time::sleep(Duration::from_millis(70)).await;

    // Jump straight to chapter 11 in Remote mode (warms only chapters 12, 13 = 2 chapters).
    prefetcher.focus(&chapters, 11, EndpointMode::Remote);

    // Wait up to 2s for chapters 12 and 13 to be warmed.
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if mirror.cached(&chapters[12]).is_some() && mirror.cached(&chapters[13]).is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }

    assert!(mirror.cached(&chapters[12]).is_some());
    assert!(mirror.cached(&chapters[13]).is_some());
    // Chapter 14 is outside the Remote 2-chapter window, so it must NOT have been prefetched.
    assert!(mirror.cached(&chapters[14]).is_none());
    assert!(prefetcher.stats().preempted >= 1);
}
