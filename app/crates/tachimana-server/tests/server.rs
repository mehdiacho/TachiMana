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
    let _ = rustls::crypto::ring::default_provider().install_default();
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
    assert_eq!(
        hello.chapter_count, 1,
        "locked /hello must exclude NSFW & private chapters"
    );

    // Direct IDOR attempts against private library & NSFW chapter hashes MUST fail while locked!
    let preview_hash = tachimana_server::chapter_hash(
        "Preview",
        "18 Porn Comic (EN)",
        "PreviewSeries",
        "Ch 1.cbz",
    );
    let nsfw_hash =
        tachimana_server::chapter_hash("stablemanga", "3Hentai (EN)", "PrivateTitle", "Ch 1.cbz");
    assert_eq!(
        client
            .get(format!("{base}/v1/pages/{preview_hash}"))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    assert_eq!(
        client
            .get(format!("{base}/v1/page/{preview_hash}/0"))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    assert_eq!(
        client
            .get(format!("{base}/v1/page/{nsfw_hash}/0"))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    // Unauthenticated rescan rejected when PIN is set
    assert_eq!(
        client
            .post(format!("{base}/v1/rescan"))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );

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

    // 3. Correct PIN sets random revocable cookie and unlocks Preview + NSFW sources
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

    // Restricted chapter streams with private, no-store when unlocked
    let priv_page = client
        .get(format!("{base}/v1/page/{preview_hash}/0"))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(priv_page.status(), 200);
    assert_eq!(
        priv_page.headers().get("cache-control").unwrap(),
        "private, no-store"
    );
    assert_eq!(priv_page.bytes().await.unwrap().as_ref(), b"preview-bytes");

    // 4. Locking revokes the session token server-side so replaying the old cookie fails!
    let lock_res = client
        .post(format!("{base}/v1/auth/lock"))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(lock_res.status(), 200);
    assert_eq!(
        client
            .get(format!("{base}/v1/page/{preview_hash}/0"))
            .header("cookie", &cookie)
            .send()
            .await
            .unwrap()
            .status(),
        404,
        "replaying revoked cookie must be rejected"
    );

    // 5. Single-page CBZ streaming for unrestricted chapter still works cleanly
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

    // 6. Rate limiting: 5 consecutive wrong PINs lock out further attempts with 429
    for _ in 0..5 {
        let r = client
            .post(format!("{base}/v1/auth/unlock"))
            .json(&serde_json::json!({ "pin": "1111" }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 401);
    }
    let throttled = client
        .post(format!("{base}/v1/auth/unlock"))
        .json(&serde_json::json!({ "pin": "8888" }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        throttled.status(),
        429,
        "brute-force lockout must return 429"
    );
}

#[tokio::test]
async fn fails_closed_when_private_library_configured_without_pin() {
    let root = tempfile::tempdir().unwrap();
    let preview_dir = root.path().join("Preview").join("18 Porn Comic").join("S1");
    std::fs::create_dir_all(&preview_dir).unwrap();
    tm_archive::pack_cbz(
        &[("01.jpg".to_owned(), b"x".to_vec())],
        &preview_dir.join("Ch 1.cbz"),
    )
    .unwrap();

    let state = AppState::new(ServerConfig {
        manga_root: root.path().to_path_buf(),
        lan_ip: None,
        bind_addr: "127.0.0.1:0".to_owned(),
        default_library: Some("stablemanga".to_owned()),
        private_libraries: BTreeSet::from(["Preview".to_owned()]),
        pin: None,
    });
    let app = build_router(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::new();
    let stats: LibraryStats = client
        .get(format!("http://{addr}/v1/stats"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!stats.unlocked);
    assert_eq!(
        stats.library, "default",
        "must not leak private library name"
    );
    assert_eq!(stats.total_chapters, 0);
    assert_eq!(stats.hidden_private_libraries, 1);
}

#[tokio::test]
async fn indexes_ebooks_and_streams_pin_gated_with_http_range() {
    let root = tempfile::tempdir().unwrap();
    let local_books = root
        .path()
        .join("stablemanga")
        .join("Local source")
        .join("Dune");
    std::fs::create_dir_all(&local_books).unwrap();
    let epub_bytes = b"PK\x03\x04dummy-epub-payload-0123456789";
    std::fs::write(local_books.join("Dune.epub"), epub_bytes).unwrap();
    std::fs::write(local_books.join("Notes.txt"), b"hello text").unwrap();
    std::fs::write(local_books.join("Story.fb2.zip"), b"PKfb2zip").unwrap();
    std::fs::write(local_books.join("Book.pdf"), b"%PDF-1.4").unwrap();
    std::fs::write(local_books.join("Tale.fb2"), b"<FictionBook/>").unwrap();
    std::fs::write(local_books.join("Kindle.mobi"), b"BOOKMOBI").unwrap();
    std::fs::write(local_books.join("Kindle2.azw3"), b"TPZ3").unwrap();

    // Private ebook in Preview library
    let priv_book = root
        .path()
        .join("Preview")
        .join("Local source")
        .join("Secret Book");
    std::fs::create_dir_all(&priv_book).unwrap();
    std::fs::write(priv_book.join("Secret.pdf"), b"%PDF-secret-content").unwrap();

    let state = AppState::new(ServerConfig {
        manga_root: root.path().to_path_buf(),
        lan_ip: Some("192.168.0.2".to_owned()),
        bind_addr: "127.0.0.1:0".to_owned(),
        default_library: Some("stablemanga".to_owned()),
        private_libraries: BTreeSet::from(["Preview".to_owned()]),
        pin: Some("4242".to_owned()),
    });
    let app = build_router(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let base = format!("http://{addr}");
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::new();

    let idx: Vec<IndexedChapter> = client
        .get(format!("{base}/v1/index?library=stablemanga"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(idx.len(), 7);
    assert!(idx.iter().all(|c| c.media_type == "ebook"));
    let epub_item = idx.iter().find(|c| c.file == "Dune.epub").unwrap();
    assert_eq!(epub_item.format.as_deref(), Some("epub"));
    let fb2zip_item = idx.iter().find(|c| c.file == "Story.fb2.zip").unwrap();
    assert_eq!(fb2zip_item.format.as_deref(), Some("fb2.zip"));

    // Locked private ebook must return 404
    let priv_hash =
        tachimana_server::chapter_hash("Preview", "Local source", "Secret Book", "Secret.pdf");
    assert_eq!(
        client
            .get(format!("{base}/v1/ebook/{priv_hash}"))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );

    // Public ebook full GET + Content-Type + Accept-Ranges
    let full = client
        .get(format!("{base}/v1/ebook/{}", epub_item.hash))
        .send()
        .await
        .unwrap();
    assert_eq!(full.status(), 200);
    assert_eq!(
        full.headers().get("content-type").unwrap(),
        "application/epub+zip"
    );
    assert_eq!(full.headers().get("accept-ranges").unwrap(), "bytes");
    assert_eq!(full.bytes().await.unwrap().as_ref(), epub_bytes);

    // HTTP Range 206 Partial Content
    let part = client
        .get(format!("{base}/v1/ebook/{}", epub_item.hash))
        .header("Range", "bytes=4-13")
        .send()
        .await
        .unwrap();
    assert_eq!(part.status(), 206);
    assert_eq!(
        part.headers()
            .get("content-range")
            .unwrap()
            .to_str()
            .unwrap(),
        format!("bytes 4-13/{}", epub_bytes.len())
    );
    assert_eq!(part.bytes().await.unwrap().as_ref(), &epub_bytes[4..=13]);

    // 416 Range Not Satisfiable
    let oob = client
        .get(format!("{base}/v1/ebook/{}", epub_item.hash))
        .header("Range", "bytes=9999-10000")
        .send()
        .await
        .unwrap();
    assert_eq!(oob.status(), 416);

    // Unlock and fetch private PDF
    let unlock = client
        .post(format!("{base}/v1/auth/unlock"))
        .json(&serde_json::json!({ "pin": "4242" }))
        .send()
        .await
        .unwrap();
    let cookie = unlock
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let priv_pdf = client
        .get(format!("{base}/v1/ebook/{priv_hash}"))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(priv_pdf.status(), 200);
    assert_eq!(
        priv_pdf.headers().get("content-type").unwrap(),
        "application/pdf"
    );
    assert_eq!(
        priv_pdf.headers().get("cache-control").unwrap(),
        "private, no-store"
    );
    assert_eq!(
        priv_pdf.bytes().await.unwrap().as_ref(),
        b"%PDF-secret-content"
    );
}
