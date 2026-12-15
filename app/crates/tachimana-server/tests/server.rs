//! Integration tests for `tachimana-server` (Phase 5 exit gate):
//! - `/hello` auto-upgrade handshake (LAN IP + capabilities)
//! - `/v1/index` instant JSON library index
//! - `/v1/pages/{hash}` & `/v1/page/{hash}/{index}` direct single-page CBZ extraction
//! - `/v1/stats` per-source storage breakdown
//! - `/` zero-CDN web dashboard

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use tachimana_server::{
    build_router, AppState, HelloResponse, IndexedChapter, LibraryStats, ServerConfig,
};

#[tokio::test]
async fn server_indexes_streams_pages_and_serves_dashboard() {
    let root = tempfile::tempdir().unwrap();
    let manga_dir = root.path().join("MangaDex (EN)").join("Dandadan");
    std::fs::create_dir_all(&manga_dir).unwrap();

    let cbz_path = manga_dir.join("Ch 1.cbz");
    tm_archive::pack_cbz(
        &[
            ("01.jpg".to_owned(), b"page-one-jpeg-bytes".to_vec()),
            ("02.png".to_owned(), b"page-two-png-bytes".to_vec()),
        ],
        &cbz_path,
    )
    .unwrap();

    let state = AppState::new(ServerConfig {
        manga_root: root.path().to_path_buf(),
        lan_ip: Some("192.168.0.2".to_owned()),
        bind_addr: "127.0.0.1:0".to_owned(),
    });
    let app = build_router(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let base = format!("http://{addr}");
    let client = reqwest::Client::new();

    // 1. /hello auto-upgrade handshake
    let hello: HelloResponse = client
        .get(format!("{base}/hello"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(hello.server, "tachimana-server");
    assert_eq!(hello.lan_ip.as_deref(), Some("192.168.0.2"));
    assert_eq!(hello.chapter_count, 1);
    assert!(hello.capabilities.contains(&"instant-index/1".to_owned()));
    assert!(hello.capabilities.contains(&"page-stream/1".to_owned()));

    // 2. /v1/index instant JSON library listing
    let index: Vec<IndexedChapter> = client
        .get(format!("{base}/v1/index"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(index.len(), 1);
    assert_eq!(index[0].manga, "Dandadan");
    let hash = &index[0].hash;

    // 3. /v1/pages/{hash} & /v1/page/{hash}/{index} direct single-page CBZ extraction
    let pages: Vec<String> = client
        .get(format!("{base}/v1/pages/{hash}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(pages, vec!["01.jpg", "02.png"]);

    let p0 = client
        .get(format!("{base}/v1/page/{hash}/0"))
        .send()
        .await
        .unwrap();
    assert_eq!(p0.headers().get("content-type").unwrap(), "image/jpeg");
    assert_eq!(p0.bytes().await.unwrap().as_ref(), b"page-one-jpeg-bytes");

    let p1 = client
        .get(format!("{base}/v1/page/{hash}/1"))
        .send()
        .await
        .unwrap();
    assert_eq!(p1.headers().get("content-type").unwrap(), "image/png");
    assert_eq!(p1.bytes().await.unwrap().as_ref(), b"page-two-png-bytes");

    // 4. /v1/stats storage breakdown
    let stats: LibraryStats = client
        .get(format!("{base}/v1/stats"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(stats.total_sources, 1);
    assert_eq!(stats.total_manga, 1);
    assert_eq!(stats.total_chapters, 1);

    // 5. / built-in web dashboard (HTTP 200, zero external CDNs)
    let html = client
        .get(format!("{base}/"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(html.contains("TachiMana NAS Companion"));
    assert!(html.contains("MangaDex (EN)"));
    assert!(!html.contains("https://cdn"));
}
