//! The local library: `local/<manga>/<chapter>.{cbz,zip}` or `local/<manga>/<chapter>/`,
//! plus folder ebooks `local/<Title>/<File>.<ext>` and single-file ebooks `local/<Book>.<ext>`.
//! Ported from `desktop/src/main/kotlin/tachimana/local/LocalImporter.kt`.

pub mod recognition;
#[cfg(test)]
mod recognition_cases;

use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use sha2::{Digest, Sha256};
use tm_archive::{is_ebook, is_ebook_path, is_image, is_supported_archive, natural_cmp};
use tm_db::{media_type, Db, LOCAL_SOURCE};
use tm_ebook::{EbookClassification, EbookError, EbookFormat};

#[derive(Debug, thiserror::Error)]
pub enum LocalError {
    #[error("I/O error on {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error(transparent)]
    Db(#[from] tm_db::DbError),
}

pub type Result<T> = std::result::Result<T, LocalError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
pub struct ImportResult {
    pub manga_added: usize,
    pub chapters_added: usize,
    pub manga_total: usize,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// A file's modification time in epoch milliseconds, 0 when unknown.
pub fn mtime_ms(p: &Path) -> i64 {
    std::fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn file_name(p: &Path) -> Option<String> {
    p.file_name().and_then(|n| n.to_str()).map(str::to_owned)
}

/// `nameWithoutExtension`: everything before the last dot (a leading-dot name keeps its dot),
/// also stripping `.fb2.zip` as a single compound extension.
fn stem(name: &str) -> &str {
    if let Some(prefix) = name
        .strip_suffix(".fb2.zip")
        .or_else(|| name.strip_suffix(".FB2.ZIP"))
        .or_else(|| name.strip_suffix(".fb2.ZIP"))
        .or_else(|| name.strip_suffix(".FB2.zip"))
    {
        if !prefix.is_empty() {
            return prefix;
        }
    }
    if name.len() > 8 && name[name.len() - 8..].eq_ignore_ascii_case(".fb2.zip") {
        return name.get(..name.len() - 8).unwrap_or(name);
    }
    match name.rfind('.') {
        Some(0) | None => name,
        Some(i) => name.get(..i).unwrap_or(name),
    }
}

fn is_safe_component(s: &str) -> bool {
    if s.is_empty() || s.starts_with('.') || s.contains(['/', '\\', ':', '\0']) {
        return false;
    }
    let mut comps = Path::new(s).components();
    matches!(
        (comps.next(), comps.next()),
        (Some(Component::Normal(_)), None)
    )
}

fn cover_ext_for_mime(mime: Option<&str>) -> &'static str {
    match mime.map(str::to_ascii_lowercase).as_deref() {
        Some("image/png") => "png",
        Some("image/webp") => "webp",
        Some("image/gif") => "gif",
        _ => "jpg",
    }
}

fn sha256_hex(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Merge or clear `mediaType` / `ebookFormat` inside a `mangas.memo` JSON string.
pub fn with_ebook_memo(existing_memo: &str, mtype: i64, format: Option<&str>) -> String {
    let mut obj = serde_json::from_str::<serde_json::Value>(existing_memo)
        .ok()
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    if mtype == media_type::EBOOK {
        obj.insert(
            "mediaType".to_owned(),
            serde_json::Value::String("ebook".to_owned()),
        );
        if let Some(fmt) = format.filter(|f| !f.trim().is_empty()) {
            obj.insert(
                "ebookFormat".to_owned(),
                serde_json::Value::String(fmt.to_owned()),
            );
        }
    } else {
        obj.remove("mediaType");
        obj.remove("ebookFormat");
    }
    serde_json::Value::Object(obj).to_string()
}

struct ExtractedEbookInfo {
    media_type: i64,
    ebook_format: Option<&'static str>,
    title: Option<String>,
    author: Option<String>,
    description: Option<String>,
    genre: Option<String>,
    cover_bytes: Option<Vec<u8>>,
    cover_mime: Option<String>,
}

fn inspect_ebook(path: &Path, filename: &str) -> ExtractedEbookInfo {
    let fmt = EbookFormat::from_extension(filename);
    let fallback_fmt = fmt.map(EbookFormat::as_str);
    match tm_ebook::parse_file(path) {
        Ok(doc) => {
            let (mtype, fmt_str) = if fmt == Some(EbookFormat::Epub) {
                match tm_ebook::epub::classify_epub_document(&doc) {
                    EbookClassification::Ebook => (media_type::EBOOK, Some("epub")),
                    EbookClassification::Manga => (media_type::MANGA, None),
                }
            } else {
                (media_type::EBOOK, Some(doc.metadata.format.as_str()))
            };
            let genre =
                (!doc.metadata.subjects.is_empty()).then(|| doc.metadata.subjects.join(", "));
            ExtractedEbookInfo {
                media_type: mtype,
                ebook_format: fmt_str,
                title: doc.metadata.title.filter(|t| !t.trim().is_empty()),
                author: doc.metadata.author.filter(|a| !a.trim().is_empty()),
                description: doc.metadata.description.filter(|d| !d.trim().is_empty()),
                genre,
                cover_bytes: doc.metadata.cover_bytes,
                cover_mime: doc.metadata.cover_mime,
            }
        }
        Err(EbookError::DrmProtected) => {
            tracing::warn!(path = %path.display(), "skipping metadata extraction: DRM-protected books are not supported");
            ExtractedEbookInfo {
                media_type: media_type::EBOOK,
                ebook_format: fallback_fmt,
                title: None,
                author: None,
                description: None,
                genre: None,
                cover_bytes: None,
                cover_mime: None,
            }
        }
        Err(e) => {
            tracing::warn!(path = %path.display(), "ebook metadata extraction failed: {e}");
            ExtractedEbookInfo {
                media_type: media_type::EBOOK,
                ebook_format: fallback_fmt,
                title: None,
                author: None,
                description: None,
                genre: None,
                cover_bytes: None,
                cover_mime: None,
            }
        }
    }
}

fn find_single_file_cover(local_root: &Path, manga_url: &str) -> Option<PathBuf> {
    let covers_dir = local_root.join(".covers");
    let key = sha256_hex(manga_url);
    for ext in ["jpg", "jpeg", "png", "webp", "gif"] {
        let candidate = covers_dir.join(format!("{key}.{ext}"));
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn write_single_file_cover(
    local_root: &Path,
    manga_url: &str,
    bytes: &[u8],
    mime: Option<&str>,
) -> Option<PathBuf> {
    let covers_dir = local_root.join(".covers");
    if std::fs::create_dir_all(&covers_dir).is_err() {
        return None;
    }
    let ext = cover_ext_for_mime(mime);
    let path = covers_dir.join(format!("{}.{ext}", sha256_hex(manga_url)));
    if std::fs::write(&path, bytes).is_ok() {
        Some(path)
    } else {
        None
    }
}

fn write_dir_cover_if_missing(
    manga_dir: &Path,
    bytes: &[u8],
    mime: Option<&str>,
) -> Option<PathBuf> {
    if let Some(existing) = find_cover(manga_dir) {
        return Some(existing);
    }
    let ext = cover_ext_for_mime(mime);
    let path = manga_dir.join(format!("cover.{ext}"));
    if std::fs::write(&path, bytes).is_ok() {
        Some(path)
    } else {
        None
    }
}

fn sorted_children(dir: &Path) -> Result<Vec<PathBuf>> {
    let rd = std::fs::read_dir(dir).map_err(|source| LocalError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    let mut v: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
    v.sort_by(|a, b| {
        natural_cmp(
            &file_name(a).unwrap_or_default(),
            &file_name(b).unwrap_or_default(),
        )
    });
    Ok(v)
}

/// The `cover.<image>` file of a manga folder (case-insensitive), first by natural order.
pub fn find_cover(manga_dir: &Path) -> Option<PathBuf> {
    sorted_children(manga_dir).ok()?.into_iter().find(|p| {
        p.is_file()
            && file_name(p).is_some_and(|n| stem(&n).eq_ignore_ascii_case("cover") && is_image(&n))
    })
}

/// Scan `root` and add new manga, folder ebooks, and single-file ebooks. Idempotent.
pub fn scan(db: &Db, root: &Path) -> Result<ImportResult> {
    let mut res = ImportResult::default();
    if !root.is_dir() {
        return Ok(res);
    }
    for entry in sorted_children(root)? {
        let Some(url) = file_name(&entry) else {
            continue;
        };
        if url.starts_with('.') {
            continue;
        }
        if entry.is_file() && is_ebook(&url) {
            scan_single_file(db, root, &entry, &url, &mut res)?;
            continue;
        }
        if !entry.is_dir() {
            continue;
        }
        scan_folder(db, &entry, &url, &mut res)?;
    }
    Ok(res)
}

fn scan_single_file(
    db: &Db,
    root: &Path,
    file: &Path,
    url: &str,
    res: &mut ImportResult,
) -> Result<()> {
    res.manga_total += 1;
    let now = now_ms();
    let info = inspect_ebook(file, url);
    let existing_cover = find_single_file_cover(root, url);
    let cover = existing_cover.or_else(|| {
        info.cover_bytes
            .as_deref()
            .and_then(|b| write_single_file_cover(root, url, b, info.cover_mime.as_deref()))
    });
    let cover_str = cover.as_ref().map(|c| c.to_string_lossy().into_owned());
    let cover_mtime = cover.as_deref().map_or(0, mtime_ms);
    let fallback_title = stem(url).to_owned();
    let title = info.title.as_deref().unwrap_or(&fallback_title);

    let (added_manga, added_chapters) = db.write(|c| {
        let mut added_manga = false;
        let id = match tm_db::manga_by_url_tx(c, url, LOCAL_SOURCE)? {
            Some(m) => {
                if m.media_type == media_type::MANGA
                    && info.media_type == media_type::EBOOK
                    && m.memo == "{}"
                {
                    tm_db::set_media_type_tx(c, m.id, info.media_type, info.ebook_format)?;
                    let memo = with_ebook_memo(&m.memo, info.media_type, info.ebook_format);
                    tm_db::set_manga_memo_tx(c, m.id, &memo)?;
                }
                if m.thumbnail_url.is_none() && cover_str.is_some() {
                    tm_db::update_manga_tx(
                        c,
                        m.id,
                        &tm_db::MangaUpdate {
                            thumbnail_url: cover_str.clone(),
                            ..Default::default()
                        },
                    )?;
                }
                m.id
            }
            None => {
                added_manga = true;
                let id = tm_db::insert_manga_tx(
                    c,
                    &tm_db::NewManga {
                        source: LOCAL_SOURCE,
                        url,
                        title,
                        artist: None,
                        author: info.author.as_deref(),
                        description: info.description.as_deref(),
                        genre: info.genre.as_deref(),
                        status: 0,
                        thumbnail_url: cover_str.as_deref(),
                        favorite: true,
                        initialized: true,
                        viewer: 0,
                    },
                    now,
                )?;
                if let Some(ref cpath) = cover_str {
                    if cover_mtime > 0 {
                        tm_db::set_cover_tx(c, id, cpath, cover_mtime)?;
                    }
                }
                tm_db::set_media_type_tx(c, id, info.media_type, info.ebook_format)?;
                if info.media_type == media_type::EBOOK {
                    let memo = with_ebook_memo("{}", info.media_type, info.ebook_format);
                    tm_db::set_manga_memo_tx(c, id, &memo)?;
                }
                id
            }
        };
        let existing: std::collections::BTreeSet<String> = tm_db::chapters_tx(c, id)?
            .into_iter()
            .map(|ch| ch.url)
            .collect();
        let mut added = 0usize;
        if !existing.contains(url) {
            tm_db::insert_chapter_tx(
                c,
                id,
                &tm_db::SourceChapter {
                    url: url.to_owned(),
                    name: fallback_title.clone(),
                    date_upload: mtime_ms(file),
                    chapter_number: 1.0,
                    scanlator: None,
                },
                0,
                now,
            )?;
            added = 1;
        }
        Ok((added_manga, added))
    })?;
    if added_manga {
        res.manga_added += 1;
    }
    res.chapters_added += added_chapters;
    Ok(())
}

fn scan_folder(db: &Db, manga_dir: &Path, url: &str, res: &mut ImportResult) -> Result<()> {
    res.manga_total += 1;
    let now = now_ms();
    let children = sorted_children(manga_dir)?;

    let has_manga_chapters = children.iter().any(|p| {
        file_name(p).is_some_and(|n| {
            !n.starts_with('.')
                && !stem(&n).eq_ignore_ascii_case("cover")
                && (p.is_dir() || is_supported_archive(p))
        })
    });

    let chapter_files: Vec<PathBuf> = children
        .into_iter()
        .filter(|p| {
            let Some(n) = file_name(p) else { return false };
            if n.starts_with('.') || stem(&n).eq_ignore_ascii_case("cover") {
                return false;
            }
            if p.is_dir() || is_supported_archive(p) {
                return true;
            }
            if p.is_file() && is_ebook(&n) {
                // Keep sidecar `.txt` files (like `notes.txt`) ignored inside manga folders.
                if has_manga_chapters && n.to_ascii_lowercase().ends_with(".txt") {
                    return false;
                }
                return true;
            }
            false
        })
        .collect();

    let first_ebook = chapter_files
        .iter()
        .find(|p| p.is_file() && is_ebook_path(p));
    let ebook_info = first_ebook.and_then(|p| file_name(p).map(|n| inspect_ebook(p, &n)));

    let mut cover = find_cover(manga_dir);
    if cover.is_none() {
        if let Some(info) = &ebook_info {
            if let Some(bytes) = info.cover_bytes.as_deref() {
                cover = write_dir_cover_if_missing(manga_dir, bytes, info.cover_mime.as_deref());
            }
        }
    }
    let cover_str = cover.as_ref().map(|c| c.to_string_lossy().into_owned());

    let (added_manga, added_chapters) = db.write(|c| {
        let mut added_manga = false;
        let id = match tm_db::manga_by_url_tx(c, url, LOCAL_SOURCE)? {
            Some(m) => {
                if let Some(info) = &ebook_info {
                    if !has_manga_chapters
                        && m.media_type == media_type::MANGA
                        && info.media_type == media_type::EBOOK
                        && m.memo == "{}"
                    {
                        tm_db::set_media_type_tx(c, m.id, info.media_type, info.ebook_format)?;
                        let memo = with_ebook_memo(&m.memo, info.media_type, info.ebook_format);
                        tm_db::set_manga_memo_tx(c, m.id, &memo)?;
                    }
                }
                if m.thumbnail_url.is_none() && cover_str.is_some() {
                    tm_db::update_manga_tx(
                        c,
                        m.id,
                        &tm_db::MangaUpdate {
                            thumbnail_url: cover_str.clone(),
                            ..Default::default()
                        },
                    )?;
                }
                m.id
            }
            None => {
                added_manga = true;
                if let Some(info) = &ebook_info {
                    if !has_manga_chapters {
                        let title = info.title.as_deref().unwrap_or(url);
                        let id = tm_db::insert_manga_tx(
                            c,
                            &tm_db::NewManga {
                                source: LOCAL_SOURCE,
                                url,
                                title,
                                artist: None,
                                author: info.author.as_deref(),
                                description: info.description.as_deref(),
                                genre: info.genre.as_deref(),
                                status: 0,
                                thumbnail_url: cover_str.as_deref(),
                                favorite: true,
                                initialized: true,
                                viewer: 0,
                            },
                            now,
                        )?;
                        if let Some(ref cpath) = cover_str {
                            let cmtime = cover.as_deref().map_or(0, mtime_ms);
                            if cmtime > 0 {
                                tm_db::set_cover_tx(c, id, cpath, cmtime)?;
                            }
                        }
                        tm_db::set_media_type_tx(c, id, info.media_type, info.ebook_format)?;
                        if info.media_type == media_type::EBOOK {
                            let memo = with_ebook_memo("{}", info.media_type, info.ebook_format);
                            tm_db::set_manga_memo_tx(c, id, &memo)?;
                        }
                        id
                    } else {
                        tm_db::insert_local_manga(
                            c,
                            url,
                            cover_str.as_deref(),
                            cover.as_deref().map_or(0, mtime_ms),
                            now,
                        )?
                    }
                } else {
                    tm_db::insert_local_manga(
                        c,
                        url,
                        cover_str.as_deref(),
                        cover.as_deref().map_or(0, mtime_ms),
                        now,
                    )?
                }
            }
        };
        let existing: std::collections::BTreeSet<String> = tm_db::chapters_tx(c, id)?
            .into_iter()
            .map(|ch| ch.url)
            .collect();
        let mut added = 0usize;
        for (index, file) in chapter_files.iter().enumerate() {
            let Some(fname) = file_name(file) else {
                continue;
            };
            let chapter_url = format!("{url}/{fname}");
            if existing.contains(&chapter_url) {
                continue;
            }
            // Kotlin uses `nameWithoutExtension` for folders too ("Vol.1" -> "Vol").
            let name = stem(&fname).to_owned();
            let number = recognition::parse_chapter_number(&name, url);
            tm_db::insert_chapter_tx(
                c,
                id,
                &tm_db::SourceChapter {
                    url: chapter_url,
                    name,
                    date_upload: mtime_ms(file),
                    chapter_number: f64::from(number),
                    scanlator: None,
                },
                i64::try_from(index).unwrap_or(i64::MAX),
                now,
            )?;
            added += 1;
        }
        Ok((added_manga, added))
    })?;
    if added_manga {
        res.manga_added += 1;
    }
    res.chapters_added += added_chapters;
    Ok(())
}

/// The directory or single-file path of a local item (`manga.url`), confined to `root`.
pub fn manga_dir(root: &Path, manga_url: &str) -> Option<PathBuf> {
    if !is_safe_component(manga_url) {
        return None;
    }
    Some(root.join(manga_url))
}

/// The file or folder of a local chapter (`chapter.url` = `<manga>/<file>` or single-file
/// `<book>.<ext>`), confined to `root`.
pub fn chapter_path(root: &Path, chapter_url: &str) -> Option<PathBuf> {
    if let Some((manga, file)) = chapter_url.split_once('/') {
        if !is_safe_component(manga) || !is_safe_component(file) {
            return None;
        }
        return Some(root.join(manga).join(file));
    }
    if is_safe_component(chapter_url) && is_ebook(chapter_url) {
        return Some(root.join(chapter_url));
    }
    None
}

/// Point local-source manga and ebooks at their cover file under `local_root` on this machine.
pub fn relink_local_covers(db: &Db, local_root: &Path) -> Result<usize> {
    let mangas = db.library()?;
    let mut changed = 0usize;
    for m in mangas.iter().filter(|m| m.source == LOCAL_SOURCE) {
        let Some(entry) = manga_dir(local_root, &m.url) else {
            continue;
        };
        let cover = if entry.is_dir() {
            find_cover(&entry).or_else(|| {
                let first_ebook = sorted_children(&entry)
                    .ok()?
                    .into_iter()
                    .find(|p| p.is_file() && is_ebook_path(p))?;
                let fname = file_name(&first_ebook)?;
                let info = inspect_ebook(&first_ebook, &fname);
                let bytes = info.cover_bytes.as_deref()?;
                write_dir_cover_if_missing(&entry, bytes, info.cover_mime.as_deref())
            })
        } else if entry.is_file() && is_ebook(&m.url) {
            find_single_file_cover(local_root, &m.url).or_else(|| {
                let info = inspect_ebook(&entry, &m.url);
                let bytes = info.cover_bytes.as_deref()?;
                write_single_file_cover(local_root, &m.url, bytes, info.cover_mime.as_deref())
            })
        } else {
            None
        };
        let Some(cover) = cover else {
            continue;
        };
        let path = cover.to_string_lossy().into_owned();
        if m.thumbnail_url.as_deref() == Some(path.as_str()) {
            continue;
        }
        let modified = mtime_ms(&cover);
        db.write(|c| tm_db::set_cover_tx(c, m.id, &path, modified))?;
        changed += 1;
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_folders_and_cbz_idempotently() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let a = root.join("Alpha");
        std::fs::create_dir_all(a.join("Chapter 2")).unwrap();
        std::fs::write(a.join("Chapter 2").join("1.png"), b"x").unwrap();
        tm_archive::pack_cbz(&[("1.jpg".into(), vec![1])], &a.join("Chapter 10.cbz")).unwrap();
        std::fs::write(a.join("cover.jpg"), b"c").unwrap();
        std::fs::write(a.join("notes.txt"), b"n").unwrap();
        std::fs::create_dir_all(root.join(".hidden")).unwrap();
        std::fs::create_dir_all(root.join("Beta")).unwrap();

        let db = Db::open_in_memory().unwrap();
        let r = scan(&db, root).unwrap();
        assert_eq!(
            r,
            ImportResult {
                manga_added: 2,
                chapters_added: 2,
                manga_total: 2
            }
        );
        let lib = db.library().unwrap();
        assert_eq!(
            lib.iter().map(|m| m.title.as_str()).collect::<Vec<_>>(),
            ["Alpha", "Beta"]
        );
        let alpha = &lib[0];
        assert_eq!(alpha.source, 0);
        assert_eq!(alpha.url, "Alpha");
        assert!(alpha
            .thumbnail_url
            .as_deref()
            .unwrap()
            .ends_with("cover.jpg"));
        let chs = db.chapters(alpha.id).unwrap();
        // Natural order: "Chapter 2" (index 0) before "Chapter 10.cbz" (index 1).
        let c2 = chs.iter().find(|c| c.url == "Alpha/Chapter 2").unwrap();
        let c10 = chs
            .iter()
            .find(|c| c.url == "Alpha/Chapter 10.cbz")
            .unwrap();
        assert_eq!((c2.source_order, c10.source_order), (0, 1));
        assert_eq!(c10.name, "Chapter 10");
        assert!((c10.chapter_number - 10.0).abs() < 1e-9);
        assert!((c2.chapter_number - 2.0).abs() < 1e-9);

        assert_eq!(
            scan(&db, root).unwrap(),
            ImportResult {
                manga_added: 0,
                chapters_added: 0,
                manga_total: 2
            }
        );
        tm_archive::pack_cbz(&[("1.jpg".into(), vec![1])], &a.join("Chapter 11.cbz")).unwrap();
        assert_eq!(scan(&db, root).unwrap().chapters_added, 1);
    }

    #[test]
    fn chapter_path_is_confined() {
        let root = Path::new("/lib");
        assert_eq!(
            chapter_path(root, "A/b.cbz"),
            Some(PathBuf::from("/lib/A/b.cbz"))
        );
        assert_eq!(
            chapter_path(root, "Dune.epub"),
            Some(PathBuf::from("/lib/Dune.epub"))
        );
        assert_eq!(
            chapter_path(root, "Story.fb2.zip"),
            Some(PathBuf::from("/lib/Story.fb2.zip"))
        );
        assert_eq!(chapter_path(root, "../x"), None);
        assert_eq!(chapter_path(root, "A/../../x"), None);
        assert_eq!(chapter_path(root, "A"), None);
        assert_eq!(chapter_path(root, "../Dune.epub"), None);
        assert_eq!(
            manga_dir(root, "Dune.epub"),
            Some(PathBuf::from("/lib/Dune.epub"))
        );
        assert_eq!(manga_dir(root, "A/b"), None);
    }

    #[test]
    fn scans_single_file_and_folder_ebooks_and_classifies_comic_epub() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/ebooks");
        std::fs::copy(fixtures.join("sample.epub"), root.join("Single.epub")).unwrap();
        std::fs::copy(fixtures.join("sample.pdf"), root.join("Paper.pdf")).unwrap();
        std::fs::copy(fixtures.join("sample.txt"), root.join("Plain.txt")).unwrap();

        let folder_book = root.join("Folder FB2");
        std::fs::create_dir_all(&folder_book).unwrap();
        std::fs::copy(fixtures.join("sample.fb2"), folder_book.join("Vol 1.fb2")).unwrap();

        // Build an image-only comic EPUB (<200 chars, >=85% image wrappers) -> must stay MANGA (0)
        let comic_path = root.join("Comic.epub");
        {
            use std::io::Write;
            let mut z = zip::ZipWriter::new(std::fs::File::create(&comic_path).unwrap());
            let opts = zip::write::SimpleFileOptions::default();
            z.start_file("META-INF/container.xml", opts).unwrap();
            z.write_all(br#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#).unwrap();
            z.start_file("content.opf", opts).unwrap();
            z.write_all(br#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Image Comic</dc:title></metadata><manifest><item id="p1" href="p1.xhtml" media-type="application/xhtml+xml"/><item id="img1" href="1.png" media-type="image/png"/></manifest><spine><itemref idref="p1"/></spine></package>"#).unwrap();
            z.start_file("p1.xhtml", opts).unwrap();
            z.write_all(br#"<html xmlns="http://www.w3.org/1999/xhtml"><body><img src="1.png"/></body></html>"#).unwrap();
            z.start_file("1.png", opts).unwrap();
            z.write_all(&[0x89, b'P', b'N', b'G']).unwrap();
            z.finish().unwrap();
        }

        let db = Db::open_in_memory().unwrap();
        let res = scan(&db, root).unwrap();
        assert_eq!(res.manga_added, 5);
        assert_eq!(res.chapters_added, 5);

        let single = db
            .manga_by_url("Single.epub", LOCAL_SOURCE)
            .unwrap()
            .unwrap();
        assert_eq!(single.media_type, media_type::EBOOK);
        assert_eq!(single.ebook_format.as_deref(), Some("epub"));
        assert!(single.memo.contains("\"mediaType\":\"ebook\""));
        assert_eq!(db.chapters(single.id).unwrap()[0].url, "Single.epub");

        let pdf = db.manga_by_url("Paper.pdf", LOCAL_SOURCE).unwrap().unwrap();
        assert_eq!(pdf.media_type, media_type::EBOOK);
        assert_eq!(pdf.ebook_format.as_deref(), Some("pdf"));

        let txt = db.manga_by_url("Plain.txt", LOCAL_SOURCE).unwrap().unwrap();
        assert_eq!(txt.media_type, media_type::EBOOK);
        assert_eq!(txt.ebook_format.as_deref(), Some("txt"));

        let fb2 = db
            .manga_by_url("Folder FB2", LOCAL_SOURCE)
            .unwrap()
            .unwrap();
        assert_eq!(fb2.media_type, media_type::EBOOK);
        assert_eq!(fb2.ebook_format.as_deref(), Some("fb2"));
        assert_eq!(db.chapters(fb2.id).unwrap()[0].url, "Folder FB2/Vol 1.fb2");

        let comic = db
            .manga_by_url("Comic.epub", LOCAL_SOURCE)
            .unwrap()
            .unwrap();
        assert_eq!(comic.media_type, media_type::MANGA);
        assert_eq!(comic.ebook_format, None);

        // Idempotent rescan
        let again = scan(&db, root).unwrap();
        assert_eq!(again.manga_added, 0);
        assert_eq!(again.chapters_added, 0);
    }
}
