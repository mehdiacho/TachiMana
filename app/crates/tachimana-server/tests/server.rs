//! Integration tests for `tachimana-server` (multi-library, NSFW privacy masking, PIN unlock,
//! instant JSON index, single-page CBZ extraction, and zero-CDN dashboard).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;

use tachimana_server::{
    build_router, is_nsfw_source, AppState, HelloResponse, IndexedChapter, LibraryStats,
    ServerConfig,
};

#[tokio::test]
async fn multi_library_privacy_pin_gate_and_page_streaming() {
    let root = tempfile::tempdir().unwrap();

    // Main library: stablemanga (safe source + one NSFW source)
    let safe_dir = root
        .path()
        .join("stablemanga")
        .join("Asura Scans (EN)")
        .join("Solo Leveling");
    std::fs::create_dir_all(&safe_dir).unwrap();
    tm_archive::pack_cbz(
        &[
            ("01.jpg".to_owned(), b"page-one-jpeg-bytes".to_vec()),
            ("02.png".to_owned(), b"page-two-png-bytes".to_vec()),
        ],
        &safe_dir.join("Ch 1.cbz"),
    )
    .unwrap();

    let nsfw_dir = root
        .path()
        .join("stablemanga")
        .join("3Hentai (EN)")
        .join("PrivateTitle");
    std::fs::create_dir_all(&nsfw_dir).unwrap();
    tm_archive::pack_cbz(
        &[("01.jpg".to_owned(), b"private-bytes".to_vec())],
        &nsfw_dir.join("Ch 1.cbz"),
    )
    .unwrap();

    // Private library: Preview
    let preview_dir = root
        .path()
        .join("Preview")
        .join("18 Porn Comic (EN)")
        .join("PreviewSeries");
    std::fs::create_dir_all(&preview_dir).unwrap();
    tm_archive::pack_cbz(
        &[("01.jpg".to_owned(), b"preview-bytes".to_vec())],
        &preview_dir.join("Ch 1.cbz"),
    )
    .unwrap();

    assert!(is_nsfw_source("3Hentai (EN)"));
    assert!(is_nsfw_source("18 Porn Comic (EN)"));
    assert!(!is_nsfw_source("Asura Scans (EN)"));

    let state = AppState::new(ServerConfig {
        manga_root: root.path().to_path_buf(),
        lan_ip: Some("192.168.0.2".to_owned()),
        bind_addr: "127.0.0.1:0".to_owned(),
        default_library: Some("stablemanga".to_owned()),
        private_libraries: BTreeSet::from(["Preview".to_owned()]),
        pin: Some("8888".to_owned()),
    });
    let app = build_router(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let base = format!("http://{addr}");
    let client = reqwest::Client::new();

    // 1. Locked by default: only stablemanga + non-NSFW sources visible!
    let hello: HelloResponse = client
        .get(format!("{base}/hello"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(hello.default_library.as_deref(), Some("stablemanga"));
    assert_eq!(hello.libraries, vec!["stablemanga"]);

    let locked_stats: LibraryStats = client
        .get(format!("{base}/v1/stats"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!locked_stats.unlocked);
    assert_eq!(locked_stats.library, "stablemanga");
    assert_eq!(locked_stats.total_sources, 1);
    assert_eq!(locked_stats.sources[0].source, "Asura Scans (EN)");
    assert_eq!(locked_stats.hidden_nsfw_sources, 1);
    assert_eq!(locked_stats.hidden_private_libraries, 1);

    // 2. Wrong PIN rejected with 401
    let bad = client
        .post(format!("{base}/v1/auth/unlock"))
        .json(&serde_json::json!({ "pin": "0000" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 401);

    // 3. Correct PIN sets cookie and unlocks Preview + NSFW sources
    let ok = client
        .post(format!("{base}/v1/auth/unlock"))
        .json(&serde_json::json!({ "pin": "8888" }))
        .send()
        .await
        .unwrap();
    assert_eq!(ok.status(), 200);
    let cookie = ok
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();

    let unlocked_stats: LibraryStats = client
        .get(format!("{base}/v1/stats?library=Preview"))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(unlocked_stats.unlocked);
    assert_eq!(unlocked_stats.library, "Preview");
    assert_eq!(unlocked_stats.total_sources, 1);

    // 4. Single-page CBZ streaming works cleanly
    let idx: Vec<IndexedChapter> = client
        .get(format!("{base}/v1/index?library=stablemanga"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(idx.len(), 1);
    let hash = &idx[0].hash;
    let p0 = client
        .get(format!("{base}/v1/page/{hash}/0"))
        .send()
        .await
        .unwrap();
    assert_eq!(p0.headers().get("content-type").unwrap(), "image/jpeg");
    assert_eq!(p0.bytes().await.unwrap().as_ref(), b"page-one-jpeg-bytes");
}
