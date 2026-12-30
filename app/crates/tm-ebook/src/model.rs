use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Maximum input file size accepted by ebook parsers (512 MiB).
pub const MAX_BOOK_BYTES: u64 = 512 * 1024 * 1024;
/// Maximum uncompressed archive entry size (64 MiB).
pub const MAX_ENTRY_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum spine/section items in a single book.
pub const MAX_SPINE_ITEMS: usize = 5_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EbookFormat {
    Epub,
    Pdf,
    Fb2,
    Mobi,
    Azw3,
    Txt,
}

impl EbookFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Epub => "epub",
            Self::Pdf => "pdf",
            Self::Fb2 => "fb2",
            Self::Mobi => "mobi",
            Self::Azw3 => "azw3",
            Self::Txt => "txt",
        }
    }

    pub fn from_extension(ext_or_name: &str) -> Option<Self> {
        let lower = ext_or_name.trim().to_ascii_lowercase();
        if lower == "fb2.zip" || lower.ends_with(".fb2.zip") {
            return Some(Self::Fb2);
        }
        let ext = lower.rsplit('.').next().unwrap_or(lower.as_str());
        match ext {
            "epub" => Some(Self::Epub),
            "pdf" => Some(Self::Pdf),
            "fb2" => Some(Self::Fb2),
            "mobi" | "prc" => Some(Self::Mobi),
            "azw3" | "azw" | "kf8" => Some(Self::Azw3),
            "txt" => Some(Self::Txt),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EbookClassification {
    Ebook,
    Manga,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EbookMetadata {
    pub title: Option<String>,
    pub author: Option<String>,
    pub description: Option<String>,
    pub subjects: Vec<String>,
    pub format: EbookFormat,
    pub page_count: Option<u32>,
    pub cover_bytes: Option<Vec<u8>>,
    pub cover_mime: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TocEntry {
    pub title: String,
    pub spine_index: Option<usize>,
    pub anchor: Option<String>,
    pub children: Vec<TocEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookChapter {
    pub index: usize,
    pub title: String,
    pub html: String,
    pub plain_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EbookResource {
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EbookDocument {
    pub metadata: EbookMetadata,
    pub toc: Vec<TocEntry>,
    pub chapters: Vec<BookChapter>,
    pub resources: BTreeMap<String, EbookResource>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EbookLocator {
    pub spine_index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub element_id: Option<String>,
    pub char_offset: usize,
    pub fraction: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_pages: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PdfRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PdfLocator {
    pub page: u32,
    pub quote: String,
    #[serde(default)]
    pub prefix: String,
    #[serde(default)]
    pub suffix: String,
    #[serde(default)]
    pub occ: usize,
    #[serde(default)]
    pub rects: Vec<PdfRect>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchMatch {
    pub char_offset: usize,
    pub snippet: String,
    pub match_start: usize,
    pub match_len: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChapterSearchHit {
    pub chapter_index: usize,
    pub chapter_title: String,
    pub matches: Vec<SearchMatch>,
}

#[derive(Debug, thiserror::Error)]
pub enum EbookError {
    #[error("DRM-protected books are not supported")]
    DrmProtected,
    #[error("book file exceeds maximum allowed size ({size} > {limit} bytes)")]
    TooLarge { size: u64, limit: u64 },
    #[error("archive entry {name} exceeds maximum size ({size} > {limit} bytes)")]
    EntryTooLarge { name: String, size: u64, limit: u64 },
    #[error("invalid or unsafe archive path: {0}")]
    UnsafePath(String),
    #[error("invalid {format} book: {message}")]
    InvalidFormat {
        format: &'static str,
        message: String,
    },
    #[error("unsupported ebook format: {0}")]
    UnsupportedFormat(String),
    #[error("I/O error on {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("zip error: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("XML parse error: {0}")]
    Xml(String),
    #[error("PDF parse error: {0}")]
    Pdf(String),
    #[error("locator JSON error: {0}")]
    LocatorJson(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, EbookError>;
