#![forbid(unsafe_code)]

pub mod epub;
pub mod fb2;
pub mod mobi;
pub mod model;
pub mod pdf;
pub mod sanitize;
pub mod search;
pub mod txt;

pub use model::{
    BookChapter, ChapterSearchHit, EbookClassification, EbookDocument, EbookError, EbookFormat,
    EbookLocator, EbookMetadata, EbookResource, PdfLocator, PdfRect, Result, SearchMatch, TocEntry,
    MAX_BOOK_BYTES, MAX_ENTRY_BYTES, MAX_SPINE_ITEMS,
};
pub use sanitize::{
    classify_spine_items, html_to_plain_text, normalize_archive_path, sanitize_html,
};
pub use search::{
    deserialize_ebook_locator, deserialize_pdf_locator, search_document, serialize_ebook_locator,
    serialize_pdf_locator,
};

use std::fs::File;
use std::io::Read;
use std::path::Path;

/// Parse an ebook file from disk, detecting format from extension (including `.fb2.zip`).
pub fn parse_file(path: &Path) -> Result<EbookDocument> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| EbookError::UnsupportedFormat(path.display().to_string()))?;
    let format = EbookFormat::from_extension(name)
        .ok_or_else(|| EbookError::UnsupportedFormat(name.to_owned()))?;

    let meta = std::fs::metadata(path).map_err(|source| EbookError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if meta.len() > MAX_BOOK_BYTES {
        return Err(EbookError::TooLarge {
            size: meta.len(),
            limit: MAX_BOOK_BYTES,
        });
    }

    let file = File::open(path).map_err(|source| EbookError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let mut bytes = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
    file.take(MAX_BOOK_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|source| EbookError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    let actual_len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    if actual_len > MAX_BOOK_BYTES {
        return Err(EbookError::TooLarge {
            size: actual_len,
            limit: MAX_BOOK_BYTES,
        });
    }

    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(|s| s.strip_suffix(".fb2").unwrap_or(s));

    parse_bytes(&bytes, format, stem)
}

/// Parse ebook bytes for an explicit `EbookFormat`.
pub fn parse_bytes(
    bytes: &[u8],
    format: EbookFormat,
    fallback_title: Option<&str>,
) -> Result<EbookDocument> {
    match format {
        EbookFormat::Epub => epub::parse_epub_bytes(bytes),
        EbookFormat::Pdf => pdf::parse_pdf_bytes(bytes, fallback_title),
        EbookFormat::Fb2 => fb2::parse_fb2_bytes(bytes),
        EbookFormat::Mobi => mobi::parse_mobi_bytes(bytes, Some(EbookFormat::Mobi)),
        EbookFormat::Azw3 => mobi::parse_mobi_bytes(bytes, Some(EbookFormat::Azw3)),
        EbookFormat::Txt => txt::parse_txt_bytes(bytes, fallback_title),
    }
}

/// Classify an EPUB file on disk as reflowable `Ebook` vs image-only comic `Manga`.
pub fn classify_epub_file(path: &Path) -> Result<EbookClassification> {
    let doc = parse_file(path)?;
    Ok(epub::classify_epub_document(&doc))
}

/// Classify EPUB bytes as reflowable `Ebook` vs image-only comic `Manga`.
pub fn classify_epub_bytes(bytes: &[u8]) -> Result<EbookClassification> {
    epub::classify_epub_bytes(bytes)
}
