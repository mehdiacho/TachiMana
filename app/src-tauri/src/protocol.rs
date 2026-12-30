//! The `tm://` URI scheme (plan §2.1). Images and ebooks reach the webview as plain URLs, never through IPC:
//! - `tm://cover/<mangaId>`
//! - `tm://page/<chapterId>/<index>`
//! - `tm://ocover/<sourceId>/<percent-encoded image url>` (covers while browsing a source)
//! - `tm://ebook/<chapterId>/file` (raw ebook bytes with HTTP `Range` support)
//! - `tm://ebook/<chapterId>/res/<path...>` (in-book images, CSS, fonts)
//!
//! Windows' webview sees these as `http://tm.localhost/<kind>/...`; both forms are accepted.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use tauri::http::{header, Method, Request, Response, StatusCode};
use tauri::{Manager, Runtime, UriSchemeContext, UriSchemeResponder};

use crate::commands::resolve_chapter;
use crate::ebook::EbookState;
use crate::state::AppState;

/// Covers are small; refuse anything larger than this as a cover file.
const MAX_COVER_BYTES: u64 = 20 * 1024 * 1024;
const EBOOK_EXPOSE_HEADERS: &str = "Accept-Ranges, Content-Range, Content-Length";

pub fn handle<R: Runtime>(
    ctx: UriSchemeContext<'_, R>,
    request: Request<Vec<u8>>,
    responder: UriSchemeResponder,
) {
    let app = ctx.app_handle().clone();
    let uri = request.uri().clone();
    let is_head = request.method() == Method::HEAD;
    let range_header = request
        .headers()
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    // Archive reads are blocking file IO; keep them off the webview thread.
    std::thread::spawn(move || {
        let state = app.state::<AppState>();
        let ebook_state = app.state::<EbookState>();
        let segments = segments(uri.host(), uri.path());
        let seg: Vec<&str> = segments.iter().map(String::as_str).collect();
        let res = match seg.as_slice() {
            ["cover", id] => id.parse().ok().map(|id| cover(&state, id)),
            ["page", ch, idx] => match (ch.parse(), idx.parse()) {
                (Ok(ch), Ok(idx)) => Some(page(&state, ch, idx)),
                _ => None,
            },
            ["ocover", source, url] => source
                .parse()
                .ok()
                .map(|source| online_cover(&state, source, url)),
            ["ebook", ch, "file"] => ch
                .parse()
                .ok()
                .map(|id| ebook_file(&state, &ebook_state, id, range_header.as_deref(), is_head)),
            ["ebook", ch, "res", rest @ ..] => ch
                .parse()
                .ok()
                .map(|id| ebook_res(&state, &ebook_state, id, rest)),
            _ => None,
        };
        responder.respond(res.unwrap_or_else(|| status(StatusCode::NOT_FOUND)));
    });
}

/// Path segments of a `tm://kind/a/b` or `http://tm.localhost/kind/a/b` URL.
pub fn segments(host: Option<&str>, path: &str) -> Vec<String> {
    let mut out = Vec::new();
    match host {
        Some(h) if !h.is_empty() && h != "tm.localhost" && h != "localhost" => {
            out.push(h.to_owned())
        }
        _ => {}
    }
    out.extend(path.split('/').filter(|s| !s.is_empty()).map(|s| {
        percent_encoding::percent_decode_str(s)
            .decode_utf8_lossy()
            .into_owned()
    }));
    out
}

fn status(code: StatusCode) -> Response<Vec<u8>> {
    let mut r = Response::new(Vec::new());
    *r.status_mut() = code;
    r
}

/// Content type from the magic bytes (as `DownloadManager.kt` does), not the file name.
pub fn sniff(bytes: &[u8]) -> &'static str {
    match bytes {
        [0xFF, 0xD8, 0xFF, ..] => "image/jpeg",
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        [b'G', b'I', b'F', b'8', ..] => "image/gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
        [_, _, _, _, b'f', b't', b'y', b'p', b'a', b'v', b'i', b'f', ..] => "image/avif",
        [b'B', b'M', ..] => "image/bmp",
        _ => "application/octet-stream",
    }
}

fn image(bytes: Vec<u8>, immutable: bool) -> Response<Vec<u8>> {
    let cache = if immutable {
        "max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, sniff(&bytes))
        .header(header::CACHE_CONTROL, cache)
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .body(bytes)
        .unwrap_or_else(|_| status(StatusCode::INTERNAL_SERVER_ERROR))
}

fn cover(state: &AppState, manga_id: i64) -> Response<Vec<u8>> {
    let Ok(Some(manga)) = state.db.manga(manga_id) else {
        return status(StatusCode::NOT_FOUND);
    };
    let Some(thumb) = manga.thumbnail_url.as_deref() else {
        return status(StatusCode::NOT_FOUND);
    };
    // Local covers are files under the local folder; online covers come through the ext-host.
    if !manga.is_local() {
        return online_cover(state, manga.source, thumb);
    }
    let root = state.paths.local_library_dir();
    let path = Path::new(thumb);
    let inside = match (path.canonicalize(), root.canonicalize()) {
        (Ok(p), Ok(r)) => p.starts_with(r),
        _ => false,
    };
    if !inside {
        return status(StatusCode::FORBIDDEN);
    }
    match std::fs::metadata(path) {
        Ok(m) if m.is_file() && m.len() <= MAX_COVER_BYTES => match std::fs::read(path) {
            Ok(bytes) => image(bytes, false),
            Err(_) => status(StatusCode::NOT_FOUND),
        },
        _ => status(StatusCode::NOT_FOUND),
    }
}

fn online_cover(state: &AppState, source: i64, url: &str) -> Response<Vec<u8>> {
    match crate::online::cover_bytes(state, source, url) {
        Ok(bytes) => image(bytes, false),
        Err(e) => {
            tracing::debug!("cover {url}: {}", e.message);
            status(StatusCode::NOT_FOUND)
        }
    }
}

/// Whether a chapter belongs to an online manga (its pages come through the ext-host).
fn is_online_chapter(state: &AppState, chapter_id: i64) -> bool {
    if state
        .online()
        .map(|t| t.contains_key(&chapter_id))
        .unwrap_or(false)
    {
        return true;
    }
    match state.db.chapter(chapter_id) {
        Ok(Some(ch)) => matches!(state.db.manga(ch.manga_id), Ok(Some(m)) if !m.is_local()),
        _ => false,
    }
}

/// Whether a chapter of an online manga is complete on disk.
fn is_downloaded_chapter(state: &AppState, chapter_id: i64) -> bool {
    let Ok(Some(ch)) = state.db.chapter(chapter_id) else {
        return false;
    };
    match state.db.manga(ch.manga_id) {
        Ok(Some(m)) => crate::downloads::is_downloaded(state, &m, &ch),
        _ => false,
    }
}

fn page(state: &AppState, chapter_id: i64, index: usize) -> Response<Vec<u8>> {
    // A finished download wins over the network.
    let on_disk = state
        .chapters()
        .map(|t| t.contains_key(&chapter_id))
        .unwrap_or(false)
        || is_downloaded_chapter(state, chapter_id);
    if !on_disk && is_online_chapter(state, chapter_id) {
        return match crate::online::page_bytes(state, chapter_id, index) {
            Ok(bytes) => image(bytes, true),
            Err(e) => {
                tracing::warn!("online page {chapter_id}/{index}: {}", e.message);
                status(StatusCode::BAD_GATEWAY)
            }
        };
    }
    let Ok(open) = resolve_chapter(state, chapter_id) else {
        return status(StatusCode::NOT_FOUND);
    };
    let Some(name) = open.names.get(index) else {
        return status(StatusCode::NOT_FOUND);
    };
    match tm_archive::read_page(&open.path, name) {
        Ok(bytes) => image(bytes, true),
        Err(e) => {
            tracing::warn!("page {chapter_id}/{index}: {e}");
            status(StatusCode::NOT_FOUND)
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ParsedRange {
    Full,
    Partial { start: u64, end: u64 },
    Unsatisfiable,
}

fn parse_range_header(raw: Option<&str>, total_len: u64) -> ParsedRange {
    let Some(raw) = raw else {
        return ParsedRange::Full;
    };
    let trimmed = raw.trim();
    let Some(prefix) = trimmed.get(..6) else {
        return ParsedRange::Full;
    };
    if !prefix.eq_ignore_ascii_case("bytes=") {
        return ParsedRange::Full;
    }
    let spec = trimmed.get(6..).unwrap_or("");
    if spec.contains(',') {
        return ParsedRange::Full;
    }
    let Some((start_s, end_s)) = spec.trim().split_once('-') else {
        return ParsedRange::Unsatisfiable;
    };
    if total_len == 0 {
        return ParsedRange::Unsatisfiable;
    }
    let start_s = start_s.trim();
    let end_s = end_s.trim();
    if start_s.is_empty() {
        let Ok(suffix) = end_s.parse::<u64>() else {
            return ParsedRange::Unsatisfiable;
        };
        if suffix == 0 {
            return ParsedRange::Unsatisfiable;
        }
        let start = total_len.saturating_sub(suffix);
        return ParsedRange::Partial {
            start,
            end: total_len.saturating_sub(1),
        };
    }
    let Ok(start) = start_s.parse::<u64>() else {
        return ParsedRange::Unsatisfiable;
    };
    if start >= total_len {
        return ParsedRange::Unsatisfiable;
    }
    if end_s.is_empty() {
        return ParsedRange::Partial {
            start,
            end: total_len.saturating_sub(1),
        };
    }
    let Ok(end) = end_s.parse::<u64>() else {
        return ParsedRange::Unsatisfiable;
    };
    if end < start {
        return ParsedRange::Unsatisfiable;
    }
    ParsedRange::Partial {
        start,
        end: end.min(total_len.saturating_sub(1)),
    }
}

pub fn serve_file_with_range(
    path: &Path,
    mime_type: &str,
    range_header: Option<&str>,
    head_only: bool,
) -> Response<Vec<u8>> {
    let mut file = match File::open(path) {
        Ok(f) => f,
        Err(_) => return status(StatusCode::NOT_FOUND),
    };
    let Ok(meta) = file.metadata() else {
        return status(StatusCode::NOT_FOUND);
    };
    if !meta.is_file() {
        return status(StatusCode::NOT_FOUND);
    }
    let total_len = meta.len();
    if total_len > tm_ebook::MAX_BOOK_BYTES {
        return status(StatusCode::PAYLOAD_TOO_LARGE);
    }

    match parse_range_header(range_header, total_len) {
        ParsedRange::Unsatisfiable => Response::builder()
            .status(StatusCode::RANGE_NOT_SATISFIABLE)
            .header(header::ACCEPT_RANGES, "bytes")
            .header(header::CONTENT_RANGE, format!("bytes */{total_len}"))
            .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
            .header(header::ACCESS_CONTROL_EXPOSE_HEADERS, EBOOK_EXPOSE_HEADERS)
            .body(Vec::new())
            .unwrap_or_else(|_| status(StatusCode::RANGE_NOT_SATISFIABLE)),
        ParsedRange::Partial { start, end } => {
            let range_len = end.saturating_sub(start).saturating_add(1);
            let body = if head_only {
                Vec::new()
            } else {
                if file.seek(SeekFrom::Start(start)).is_err() {
                    return status(StatusCode::INTERNAL_SERVER_ERROR);
                }
                let mut buf = Vec::with_capacity(usize::try_from(range_len).unwrap_or(0));
                if file.take(range_len).read_to_end(&mut buf).is_err() {
                    return status(StatusCode::INTERNAL_SERVER_ERROR);
                }
                buf
            };
            Response::builder()
                .status(StatusCode::PARTIAL_CONTENT)
                .header(header::CONTENT_TYPE, mime_type)
                .header(header::ACCEPT_RANGES, "bytes")
                .header(
                    header::CONTENT_RANGE,
                    format!("bytes {start}-{end}/{total_len}"),
                )
                .header(header::CONTENT_LENGTH, range_len.to_string())
                .header(header::CACHE_CONTROL, "max-age=31536000, immutable")
                .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
                .header(header::ACCESS_CONTROL_EXPOSE_HEADERS, EBOOK_EXPOSE_HEADERS)
                .body(body)
                .unwrap_or_else(|_| status(StatusCode::INTERNAL_SERVER_ERROR))
        }
        ParsedRange::Full => {
            let body = if head_only {
                Vec::new()
            } else {
                let mut buf = Vec::with_capacity(usize::try_from(total_len).unwrap_or(0));
                if file
                    .take(tm_ebook::MAX_BOOK_BYTES.saturating_add(1))
                    .read_to_end(&mut buf)
                    .is_err()
                {
                    return status(StatusCode::INTERNAL_SERVER_ERROR);
                }
                if u64::try_from(buf.len()).unwrap_or(u64::MAX) > tm_ebook::MAX_BOOK_BYTES {
                    return status(StatusCode::PAYLOAD_TOO_LARGE);
                }
                buf
            };
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, mime_type)
                .header(header::ACCEPT_RANGES, "bytes")
                .header(header::CONTENT_LENGTH, total_len.to_string())
                .header(header::CACHE_CONTROL, "max-age=31536000, immutable")
                .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
                .header(header::ACCESS_CONTROL_EXPOSE_HEADERS, EBOOK_EXPOSE_HEADERS)
                .body(body)
                .unwrap_or_else(|_| status(StatusCode::INTERNAL_SERVER_ERROR))
        }
    }
}

fn ebook_file(
    state: &AppState,
    cache: &EbookState,
    chapter_id: i64,
    range_header: Option<&str>,
    head_only: bool,
) -> Response<Vec<u8>> {
    let Ok((path, mime)) =
        crate::ebook::resolve_ebook_file_and_mime_for_protocol(state, cache, chapter_id)
    else {
        return status(StatusCode::NOT_FOUND);
    };
    serve_file_with_range(&path, &mime, range_header, head_only)
}

/// Validate and normalize in-book resource path segments, rejecting traversal (`..`, `.`),
/// encoded slashes/backslashes, NUL bytes, and Windows drive prefixes (`C:`).
pub fn sanitize_res_segments(rest: &[&str]) -> Option<String> {
    if rest.is_empty() {
        return None;
    }
    for seg in rest {
        if seg.is_empty() || *seg == "." || *seg == ".." {
            return None;
        }
        if seg.contains(['/', '\\', '\0']) {
            return None;
        }
        let bytes = seg.as_bytes();
        if bytes.len() >= 2
            && bytes.get(1) == Some(&b':')
            && bytes.first().is_some_and(u8::is_ascii_alphabetic)
        {
            return None;
        }
    }
    let joined = rest.join("/");
    tm_ebook::normalize_archive_path(&joined)
}

pub fn serve_ebook_resource(doc: &tm_ebook::EbookDocument, rest: &[&str]) -> Response<Vec<u8>> {
    let Some(norm_path) = sanitize_res_segments(rest) else {
        return status(StatusCode::FORBIDDEN);
    };
    let found = doc.resources.get(&norm_path).or_else(|| {
        doc.resources
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(&norm_path))
            .map(|(_, v)| v)
    });
    let Some(res) = found else {
        return status(StatusCode::NOT_FOUND);
    };
    let mime = if !res.mime_type.trim().is_empty() && res.mime_type != "application/octet-stream" {
        res.mime_type.as_str()
    } else {
        tm_ebook::sanitize::guess_mime_from_path(&norm_path)
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime)
        .header(header::CACHE_CONTROL, "max-age=31536000, immutable")
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .body(res.bytes.clone())
        .unwrap_or_else(|_| status(StatusCode::INTERNAL_SERVER_ERROR))
}

fn ebook_res(
    state: &AppState,
    cache: &EbookState,
    chapter_id: i64,
    rest: &[&str],
) -> Response<Vec<u8>> {
    if sanitize_res_segments(rest).is_none() {
        return status(StatusCode::FORBIDDEN);
    }
    let Ok(cached) = crate::ebook::open_ebook_doc_blocking(state, cache, chapter_id) else {
        return status(StatusCode::NOT_FOUND);
    };
    serve_ebook_resource(&cached.doc, rest)
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]
    use super::*;
    use std::collections::BTreeMap;
    use tm_ebook::{EbookDocument, EbookFormat, EbookMetadata, EbookResource};

    #[test]
    fn both_url_forms_parse_the_same() {
        assert_eq!(segments(Some("page"), "/12/3"), ["page", "12", "3"]);
        assert_eq!(
            segments(Some("tm.localhost"), "/page/12/3"),
            ["page", "12", "3"]
        );
        assert_eq!(segments(Some("cover"), "/7"), ["cover", "7"]);
        assert_eq!(segments(None, "/cover/7"), ["cover", "7"]);
        assert_eq!(
            segments(
                Some("ocover"),
                "/-42/https%3A%2F%2Fx.org%2Fa%20b.jpg%3Fv%3D1"
            ),
            ["ocover", "-42", "https://x.org/a b.jpg?v=1"]
        );
        assert_eq!(segments(Some("ebook"), "/9/file"), ["ebook", "9", "file"]);
        assert_eq!(
            segments(Some("tm.localhost"), "/ebook/9/file"),
            ["ebook", "9", "file"]
        );
        assert_eq!(
            segments(Some("ebook"), "/9/res/OEBPS/images/cover.png"),
            ["ebook", "9", "res", "OEBPS", "images", "cover.png"]
        );
        assert_eq!(
            segments(Some("tm.localhost"), "/ebook/9/res/OEBPS/images/cover.png"),
            ["ebook", "9", "res", "OEBPS", "images", "cover.png"]
        );
    }

    #[test]
    fn sniffs_magic_bytes() {
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0]), "image/jpeg");
        assert_eq!(sniff(b"\x89PNG\r\n"), "image/png");
        assert_eq!(sniff(b"RIFF\0\0\0\0WEBPVP8 "), "image/webp");
        assert_eq!(sniff(b""), "application/octet-stream");
    }

    #[test]
    fn ebook_file_supports_full_partial_open_suffix_and_invalid_ranges() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("book.pdf");
        std::fs::write(&file, b"0123456789").unwrap();

        // Full 200 OK
        let full = serve_file_with_range(&file, "application/pdf", None, false);
        assert_eq!(full.status(), StatusCode::OK);
        assert_eq!(full.headers()[header::ACCEPT_RANGES], "bytes");
        assert_eq!(full.headers()[header::CONTENT_TYPE], "application/pdf");
        assert_eq!(full.headers()[header::CONTENT_LENGTH], "10");
        assert_eq!(full.body(), b"0123456789");

        // HEAD request
        let head = serve_file_with_range(&file, "application/pdf", None, true);
        assert_eq!(head.status(), StatusCode::OK);
        assert_eq!(head.headers()[header::CONTENT_LENGTH], "10");
        assert!(head.body().is_empty());

        // Bounded Range: bytes=2-5 -> 206
        let part = serve_file_with_range(&file, "application/pdf", Some("bytes=2-5"), false);
        assert_eq!(part.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(part.headers()[header::ACCEPT_RANGES], "bytes");
        assert_eq!(part.headers()[header::CONTENT_RANGE], "bytes 2-5/10");
        assert_eq!(part.headers()[header::CONTENT_LENGTH], "4");
        assert_eq!(part.body(), b"2345");

        // Open-ended Range: bytes=7- -> 206
        let open = serve_file_with_range(&file, "application/pdf", Some("bytes=7-"), false);
        assert_eq!(open.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(open.headers()[header::CONTENT_RANGE], "bytes 7-9/10");
        assert_eq!(open.headers()[header::CONTENT_LENGTH], "3");
        assert_eq!(open.body(), b"789");

        // Suffix Range: bytes=-4 -> 206
        let suffix = serve_file_with_range(&file, "application/pdf", Some("bytes=-4"), false);
        assert_eq!(suffix.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(suffix.headers()[header::CONTENT_RANGE], "bytes 6-9/10");
        assert_eq!(suffix.headers()[header::CONTENT_LENGTH], "4");
        assert_eq!(suffix.body(), b"6789");

        // End clamped past EOF: bytes=8-999 -> 206
        let clamped = serve_file_with_range(&file, "application/pdf", Some("bytes=8-999"), false);
        assert_eq!(clamped.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(clamped.headers()[header::CONTENT_RANGE], "bytes 8-9/10");
        assert_eq!(clamped.body(), b"89");

        // Unsatisfiable ranges -> 416
        for bad in [
            "bytes=10-12",
            "bytes=5-2",
            "bytes=-0",
            "bytes=abc",
            "bytes=",
        ] {
            let r = serve_file_with_range(&file, "application/pdf", Some(bad), false);
            assert_eq!(r.status(), StatusCode::RANGE_NOT_SATISFIABLE, "{bad}");
            assert_eq!(r.headers()[header::CONTENT_RANGE], "bytes */10");
        }
    }

    #[test]
    fn ebook_res_serves_normalized_paths_and_rejects_traversal() {
        let mut resources = BTreeMap::new();
        resources.insert(
            "OEBPS/images/cover.png".to_owned(),
            EbookResource {
                mime_type: "image/png".to_owned(),
                bytes: vec![0x89, b'P', b'N', b'G'],
            },
        );
        resources.insert(
            "OEBPS/styles/main.css".to_owned(),
            EbookResource {
                mime_type: "text/css".to_owned(),
                bytes: b"body { color: #111; }".to_vec(),
            },
        );
        let doc = EbookDocument {
            metadata: EbookMetadata {
                title: Some("Test".into()),
                author: None,
                description: None,
                subjects: Vec::new(),
                format: EbookFormat::Epub,
                page_count: None,
                cover_bytes: None,
                cover_mime: None,
            },
            toc: Vec::new(),
            chapters: Vec::new(),
            resources,
        };

        let ok_img = serve_ebook_resource(&doc, &["OEBPS", "images", "cover.png"]);
        assert_eq!(ok_img.status(), StatusCode::OK);
        assert_eq!(ok_img.headers()[header::CONTENT_TYPE], "image/png");
        assert_eq!(ok_img.body(), &[0x89, b'P', b'N', b'G']);

        let ok_css = serve_ebook_resource(&doc, &["oebps", "styles", "main.css"]);
        assert_eq!(ok_css.status(), StatusCode::OK);
        assert_eq!(ok_css.headers()[header::CONTENT_TYPE], "text/css");

        // Traversal & absolute-path attempts -> 403 Forbidden
        assert_eq!(
            serve_ebook_resource(&doc, &[]).status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            serve_ebook_resource(&doc, &["..", "etc", "passwd"]).status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            serve_ebook_resource(&doc, &["OEBPS", "..", "images", "cover.png"]).status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            serve_ebook_resource(&doc, &["OEBPS/../../secret"]).status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            serve_ebook_resource(&doc, &["..\\secret"]).status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            serve_ebook_resource(&doc, &["C:", "Windows", "win.ini"]).status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            serve_ebook_resource(&doc, &["."]).status(),
            StatusCode::FORBIDDEN
        );

        // Missing valid path -> 404 Not Found
        assert_eq!(
            serve_ebook_resource(&doc, &["OEBPS", "missing.png"]).status(),
            StatusCode::NOT_FOUND
        );
    }
}
