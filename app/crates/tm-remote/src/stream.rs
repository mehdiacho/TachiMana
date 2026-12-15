//! HTTP `Range` CBZ streaming (blueprint §3.2): fetches the last ~64 KB of a remote `.cbz` to
//! parse the ZIP End-of-Central-Directory (EOCD) and Central Directory (CD), then streams
//! individual pages on demand by byte range without downloading the full archive first.
//!
//! If the server rejects or ignores `Range` (e.g., answers `200 OK` with the full archive),
//! [`RemoteCbzStream::open`] returns [`StreamOpen::FallbackFull`] so the caller can fall back
//! cleanly without re-fetching.

use std::io::Read;

use flate2::read::DeflateDecoder;

use crate::backend::Backend;
use crate::webdav::RangeResponse;
use crate::{Error, Result};

/// Initial tail window fetched to locate the ZIP EOCD + Central Directory.
const INITIAL_TAIL_BYTES: u64 = 64 * 1024;
/// Maximum Central Directory size we will fetch in a single Range request (8 MB).
const MAX_CD_BYTES: u64 = 8 * 1024 * 1024;
/// Maximum full-archive fallback size when a server ignores `Range` (256 MB).
const MAX_FALLBACK_BYTES: u64 = 256 * 1024 * 1024;
/// Extra headroom fetched alongside a local file header (in case LFH extra field > CD extra field).
const LFH_EXTRA_SLACK: u64 = 1024;

const SIG_EOCD: u32 = 0x0605_4b50;
const SIG_CD: u32 = 0x0201_4b50;
const SIG_LFH: u32 = 0x0403_4b50;

const METHOD_STORED: u16 = 0;
const METHOD_DEFLATE: u16 = 8;

/// Metadata for one image page inside a remote `.cbz`, parsed from the ZIP Central Directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamPageEntry {
    pub name: String,
    pub compression_method: u16,
    pub compressed_size: u64,
    pub uncompressed_size: u64,
    pub local_header_offset: u64,
    pub extra_len_hint: u16,
}

/// Outcome of opening a remote `.cbz` for `Range` streaming.
#[derive(Debug)]
pub enum StreamOpen {
    /// Ready to stream individual pages via `Range` requests.
    Ready(RemoteCbzStream),
    /// Server ignored `Range` and returned the full archive bytes (`200 OK`).
    FallbackFull(Vec<u8>),
    /// The remote file does not exist (`404`).
    NotFound,
}

/// An open remote CBZ index backed by HTTP `Range` (or `LocalMount` seek+read).
#[derive(Debug, Clone)]
pub struct RemoteCbzStream {
    segments: Vec<String>,
    file_size: u64,
    pages: Vec<StreamPageEntry>,
}

impl RemoteCbzStream {
    /// Opens a remote `.cbz` by fetching only its tail (~64 KB) to parse the ZIP Central Directory.
    pub async fn open(backend: &Backend, segments: Vec<String>) -> Result<StreamOpen> {
        let Some(size_opt) = backend.size_of(&segments).await? else {
            return Ok(StreamOpen::NotFound);
        };
        let Some(file_size) = size_opt else {
            return Err(Error::Server(
                "Remote server did not report file size; cannot Range-stream".into(),
            ));
        };
        if file_size < 22 {
            return Err(Error::Server(format!(
                "Remote CBZ is too small ({file_size} bytes)"
            )));
        }

        let tail_len = file_size.min(INITIAL_TAIL_BYTES);
        let tail_start = file_size.saturating_sub(tail_len);
        let tail_end = file_size.saturating_sub(1);

        let tail_bytes = match backend
            .get_range(&segments, tail_start, tail_end, MAX_FALLBACK_BYTES)
            .await?
        {
            RangeResponse::Partial(b) => b,
            RangeResponse::Full(full) => return Ok(StreamOpen::FallbackFull(full)),
        };

        let eocd = parse_eocd(&tail_bytes)?;
        // Reject ZIP64 sentinel values cleanly so callers fall back to full GET.
        if eocd.cd_size == u32::MAX || eocd.cd_offset == u32::MAX || eocd.entry_count == u16::MAX {
            return Err(Error::Server(
                "ZIP64 archives are not supported for Range streaming".into(),
            ));
        }

        let cd_offset = u64::from(eocd.cd_offset);
        let cd_size = u64::from(eocd.cd_size);
        let cd_end_excl = cd_offset.saturating_add(cd_size);
        if cd_size > MAX_CD_BYTES || cd_end_excl > file_size {
            return Err(Error::Server(format!(
                "Invalid ZIP Central Directory bounds (offset={cd_offset}, size={cd_size}, file={file_size})"
            )));
        }

        // Reuse the Central Directory slice if it was already inside our initial tail read!
        let expected_tail_len = usize::try_from(file_size.saturating_sub(tail_start))
            .map_err(|_| Error::Server("Tail length overflow".into()))?;
        let cd_bytes = if cd_size == 0 {
            Vec::new()
        } else if cd_offset >= tail_start
            && cd_end_excl <= file_size
            && tail_bytes.len() == expected_tail_len
        {
            let rel_start = usize::try_from(cd_offset.saturating_sub(tail_start))
                .map_err(|_| Error::Server("Central Directory offset overflow".into()))?;
            let rel_end = usize::try_from(cd_end_excl.saturating_sub(tail_start))
                .map_err(|_| Error::Server("Central Directory end overflow".into()))?;
            tail_bytes
                .get(rel_start..rel_end)
                .ok_or_else(|| Error::Server("Central Directory slice out of tail bounds".into()))?
                .to_vec()
        } else {
            let cd_end_incl = cd_end_excl.saturating_sub(1);
            match backend
                .get_range(&segments, cd_offset, cd_end_incl, MAX_CD_BYTES)
                .await?
            {
                RangeResponse::Partial(b) => b,
                RangeResponse::Full(full) => return Ok(StreamOpen::FallbackFull(full)),
            }
        };

        let mut pages = parse_central_directory(&cd_bytes, usize::from(eocd.entry_count))?;
        pages.sort_by(|a, b| tm_archive::natural_cmp(&a.name, &b.name));

        Ok(StreamOpen::Ready(Self {
            segments,
            file_size,
            pages,
        }))
    }

    pub fn segments(&self) -> &[String] {
        &self.segments
    }

    pub fn file_size(&self) -> u64 {
        self.file_size
    }

    pub fn pages(&self) -> &[StreamPageEntry] {
        &self.pages
    }

    pub fn page_names(&self) -> Vec<String> {
        self.pages.iter().map(|p| p.name.clone()).collect()
    }

    /// Streams a single page by index using a single HTTP `Range` request.
    pub async fn read_page(&self, backend: &Backend, page_index: usize) -> Result<Vec<u8>> {
        let entry = self
            .pages
            .get(page_index)
            .ok_or_else(|| Error::Server(format!("Page index {page_index} out of range")))?;
        if entry.uncompressed_size > tm_archive::MAX_PAGE_BYTES
            || entry.compressed_size > tm_archive::MAX_PAGE_BYTES
        {
            return Err(Error::Server(format!(
                "Page {} is too large (uncompressed={}, compressed={})",
                entry.name, entry.uncompressed_size, entry.compressed_size
            )));
        }
        if entry.compressed_size == 0 {
            return match entry.compression_method {
                METHOD_STORED => Ok(Vec::new()),
                _ => Err(Error::Server(format!(
                    "Empty compressed stream for {}",
                    entry.name
                ))),
            };
        }

        let start = entry.local_header_offset;
        let name_len = entry.name.len() as u64;
        let est_len = 30u64
            .saturating_add(name_len)
            .saturating_add(u64::from(entry.extra_len_hint))
            .saturating_add(entry.compressed_size)
            .saturating_add(LFH_EXTRA_SLACK);
        let end_incl = start
            .saturating_add(est_len)
            .saturating_sub(1)
            .min(self.file_size.saturating_sub(1));

        let max_fetch = tm_archive::MAX_PAGE_BYTES.saturating_add(64 * 1024);
        let raw = match backend
            .get_range(&self.segments, start, end_incl, max_fetch)
            .await?
        {
            RangeResponse::Partial(b) => b,
            RangeResponse::Full(full) => {
                // Server unexpectedly ignored Range on the page fetch; slice from full buffer.
                let s = usize::try_from(start)
                    .map_err(|_| Error::Server("Page offset overflow".into()))?;
                let e = usize::try_from(end_incl.saturating_add(1))
                    .map_err(|_| Error::Server("Page end overflow".into()))?
                    .min(full.len());
                full.get(s..e)
                    .ok_or_else(|| Error::Server("Full fallback slice out of bounds".into()))?
                    .to_vec()
            }
        };

        // Parse Local File Header (30 bytes fixed) to find exact compressed payload start.
        let sig = read_u32_le(&raw, 0)?;
        if sig != SIG_LFH {
            return Err(Error::Server(format!(
                "Invalid ZIP local file header for {} (sig=0x{sig:08x})",
                entry.name
            )));
        }
        let lfh_name_len = usize::from(read_u16_le(&raw, 26)?);
        let lfh_extra_len = usize::from(read_u16_le(&raw, 28)?);
        let data_offset = 30usize
            .saturating_add(lfh_name_len)
            .saturating_add(lfh_extra_len);
        let comp_len = usize::try_from(entry.compressed_size)
            .map_err(|_| Error::Server("Compressed size overflow".into()))?;

        // If LFH extra field was unexpectedly larger than LFH_EXTRA_SLACK, fetch exact payload range.
        let compressed: Vec<u8> = if data_offset.saturating_add(comp_len) <= raw.len() {
            raw.get(data_offset..data_offset.saturating_add(comp_len))
                .ok_or_else(|| Error::Server("Truncated local file payload".into()))?
                .to_vec()
        } else {
            let exact_start = start.saturating_add(data_offset as u64);
            let exact_end = exact_start
                .saturating_add(entry.compressed_size)
                .saturating_sub(1);
            match backend
                .get_range(&self.segments, exact_start, exact_end, max_fetch)
                .await?
            {
                RangeResponse::Partial(b) => b,
                RangeResponse::Full(_) => {
                    return Err(Error::Server("Unexpected full response on retry".into()));
                }
            }
        };

        if compressed.len() != comp_len {
            return Err(Error::Server(format!(
                "Truncated page {} (got {} of {comp_len} compressed bytes)",
                entry.name,
                compressed.len()
            )));
        }

        match entry.compression_method {
            METHOD_STORED => Ok(compressed),
            METHOD_DEFLATE => {
                let mut decoder = DeflateDecoder::new(compressed.as_slice())
                    .take(tm_archive::MAX_PAGE_BYTES.saturating_add(1));
                let mut out = Vec::new();
                decoder.read_to_end(&mut out).map_err(|e| {
                    Error::Server(format!("Deflate failed for {}: {e}", entry.name))
                })?;
                if (out.len() as u64) > tm_archive::MAX_PAGE_BYTES {
                    return Err(Error::Server(format!(
                        "Inflated page {} exceeded size cap",
                        entry.name
                    )));
                }
                Ok(out)
            }
            other => Err(Error::Server(format!(
                "Unsupported ZIP compression method {other} for {}",
                entry.name
            ))),
        }
    }
}

struct Eocd {
    entry_count: u16,
    cd_size: u32,
    cd_offset: u32,
}

fn parse_eocd(tail: &[u8]) -> Result<Eocd> {
    if tail.len() < 22 {
        return Err(Error::Server("Tail buffer too small for ZIP EOCD".into()));
    }
    // Scan backwards for EOCD signature (0x06054b50) matching the remaining comment length.
    let max_pos = tail.len().saturating_sub(22);
    for pos in (0..=max_pos).rev() {
        if read_u32_le(tail, pos).ok() == Some(SIG_EOCD) {
            let comment_len = usize::from(read_u16_le(tail, pos.saturating_add(20))?);
            if pos.saturating_add(22).saturating_add(comment_len) == tail.len() {
                let entry_count = read_u16_le(tail, pos.saturating_add(10))?;
                let cd_size = read_u32_le(tail, pos.saturating_add(12))?;
                let cd_offset = read_u32_le(tail, pos.saturating_add(16))?;
                return Ok(Eocd {
                    entry_count,
                    cd_size,
                    cd_offset,
                });
            }
        }
    }
    Err(Error::Server(
        "ZIP End-of-Central-Directory not found".into(),
    ))
}

fn parse_central_directory(cd: &[u8], expected: usize) -> Result<Vec<StreamPageEntry>> {
    let mut entries = Vec::new();
    let mut pos = 0usize;
    let mut count = 0usize;
    while pos < cd.len() && count < expected {
        let sig = read_u32_le(cd, pos)?;
        if sig != SIG_CD {
            return Err(Error::Server(format!(
                "Bad ZIP Central Directory signature at offset {pos}: 0x{sig:08x}"
            )));
        }
        let compression_method = read_u16_le(cd, pos.saturating_add(10))?;
        let comp32 = read_u32_le(cd, pos.saturating_add(20))?;
        let uncomp32 = read_u32_le(cd, pos.saturating_add(24))?;
        let name_len = usize::from(read_u16_le(cd, pos.saturating_add(28))?);
        let extra_len = read_u16_le(cd, pos.saturating_add(30))?;
        let comment_len = usize::from(read_u16_le(cd, pos.saturating_add(32))?);
        let offset32 = read_u32_le(cd, pos.saturating_add(42))?;
        if comp32 == u32::MAX || uncomp32 == u32::MAX || offset32 == u32::MAX {
            return Err(Error::Server(
                "ZIP64 per-entry sentinel is not supported for Range streaming".into(),
            ));
        }
        let compressed_size = u64::from(comp32);
        let uncompressed_size = u64::from(uncomp32);
        let local_header_offset = u64::from(offset32);

        let name_start = pos.saturating_add(46);
        let name_end = name_start.saturating_add(name_len);
        let name_bytes = cd
            .get(name_start..name_end)
            .ok_or_else(|| Error::Server("Truncated ZIP entry filename".into()))?;
        let name = String::from_utf8_lossy(name_bytes).into_owned();

        if !name.ends_with('/') && tm_archive::is_image(&name) {
            entries.push(StreamPageEntry {
                name,
                compression_method,
                compressed_size,
                uncompressed_size,
                local_header_offset,
                extra_len_hint: extra_len,
            });
        }

        pos = name_end
            .saturating_add(usize::from(extra_len))
            .saturating_add(comment_len);
        count = count.saturating_add(1);
    }
    Ok(entries)
}

fn read_u16_le(buf: &[u8], offset: usize) -> Result<u16> {
    let slice = buf
        .get(offset..offset.saturating_add(2))
        .ok_or_else(|| Error::Server("Unexpected EOF reading u16".into()))?;
    let arr: [u8; 2] = slice
        .try_into()
        .map_err(|_| Error::Server("Unexpected EOF reading u16".into()))?;
    Ok(u16::from_le_bytes(arr))
}

fn read_u32_le(buf: &[u8], offset: usize) -> Result<u32> {
    let slice = buf
        .get(offset..offset.saturating_add(4))
        .ok_or_else(|| Error::Server("Unexpected EOF reading u32".into()))?;
    let arr: [u8; 4] = slice
        .try_into()
        .map_err(|_| Error::Server("Unexpected EOF reading u32".into()))?;
    Ok(u32::from_le_bytes(arr))
}
