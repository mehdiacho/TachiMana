use crate::model::{
    BookChapter, EbookDocument, EbookError, EbookFormat, EbookMetadata, EbookResource, Result,
    TocEntry, MAX_BOOK_BYTES, MAX_SPINE_ITEMS,
};
use crate::sanitize::{
    collapse_ascii_whitespace, escape_html_text, extract_heading_or_title, html_to_plain_text,
    sanitize_html, sniff_image_mime,
};
use std::collections::{BTreeMap, HashMap};

pub fn parse_mobi_bytes(
    bytes: &[u8],
    expected_format: Option<EbookFormat>,
) -> Result<EbookDocument> {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    if len > MAX_BOOK_BYTES {
        return Err(EbookError::TooLarge {
            size: len,
            limit: MAX_BOOK_BYTES,
        });
    }

    let records = parse_pdb_records(bytes)?;
    let rec0 = records.first().ok_or_else(|| EbookError::InvalidFormat {
        format: "mobi",
        message: "PDB contains no records".to_owned(),
    })?;

    let primary = parse_mobi_record_header(rec0)?;
    if primary.encryption_type != 0 {
        return Err(EbookError::DrmProtected);
    }

    // Check EXTH 121 for combo MOBI6 + KF8 boundary.
    let mut active_header_idx = 0usize;
    let mut active = primary.clone();
    let mut detected_format = expected_format.unwrap_or(if primary.mobi_version >= 8 {
        EbookFormat::Azw3
    } else {
        EbookFormat::Mobi
    });

    if let Some(kf8_boundary) = primary.exth.kf8_boundary {
        if kf8_boundary != 0xFFFF_FFFF {
            let kf8_idx = kf8_boundary as usize;
            if let Some(kf8_rec) = records.get(kf8_idx) {
                if let Ok(kf8_hdr) = parse_mobi_record_header(kf8_rec) {
                    if kf8_hdr.encryption_type != 0 {
                        return Err(EbookError::DrmProtected);
                    }
                    active_header_idx = kf8_idx;
                    active = kf8_hdr;
                    detected_format = EbookFormat::Azw3;
                }
            }
        }
    }

    let text_start = active_header_idx.saturating_add(1);
    let text_end = text_start
        .saturating_add(active.record_count as usize)
        .min(records.len());

    let huff_ctx = if active.compression == 17480 {
        Some(HuffCdicDecoder::from_records(
            &records,
            active_header_idx,
            active.huff_offset,
            active.huff_count,
        )?)
    } else {
        None
    };

    let mut raw_text = Vec::with_capacity((active.text_length as usize).min(64 * 1024 * 1024));
    for rec in records.get(text_start..text_end).unwrap_or_default() {
        let stripped = strip_trailing_extra_data(rec, active.extra_data_flags);
        let decompressed = match active.compression {
            1 => stripped.to_vec(),
            2 => palmdoc_decompress(stripped)?,
            17480 => match &huff_ctx {
                Some(h) => h.decompress(stripped)?,
                None => {
                    return Err(EbookError::InvalidFormat {
                        format: "mobi",
                        message: "missing HUFF/CDIC tables".to_owned(),
                    })
                }
            },
            other => {
                return Err(EbookError::InvalidFormat {
                    format: "mobi",
                    message: format!("unsupported compression type {other}"),
                })
            }
        };
        raw_text.extend_from_slice(&decompressed);
    }

    if raw_text.len() > active.text_length as usize && active.text_length > 0 {
        raw_text.truncate(active.text_length as usize);
    }

    // Extract FDST flows if KF8 FDST table is present.
    let mut extra_flows: Vec<Vec<u8>> = Vec::new();
    let main_markup_bytes =
        if let Some(fdst_rec_idx) = resolve_fdst_record_idx(&active, active_header_idx) {
            if let Some(fdst_rec) = records.get(fdst_rec_idx) {
                let flows = parse_fdst(fdst_rec, &raw_text)?;
                if let Some(first) = flows.first() {
                    for f in flows.iter().skip(1) {
                        extra_flows.push(f.clone());
                    }
                    first.clone()
                } else {
                    raw_text
                }
            } else {
                raw_text
            }
        } else {
            raw_text
        };

    let markup = decode_mobi_string(&main_markup_bytes, active.text_encoding);

    // Extract image resources starting from first_image_index (check active header, fallback to primary).
    let first_img = resolve_first_image_index(&active, &primary, &records);
    let mut resources: BTreeMap<String, EbookResource> = BTreeMap::new();
    let mut image_paths_by_recindex: HashMap<usize, String> = HashMap::new();

    if let Some(start_img) = first_img {
        let mut img_counter = 1usize;
        for rec in records.get(start_img..).unwrap_or_default() {
            if is_non_image_sentinel(rec) {
                break;
            }
            if let Some(mime) = sniff_image_mime(rec) {
                let ext = match mime {
                    "image/png" => "png",
                    "image/jpeg" => "jpg",
                    "image/gif" => "gif",
                    "image/webp" => "webp",
                    _ => "bin",
                };
                let rel_path = format!("images/{img_counter:04}.{ext}");
                image_paths_by_recindex.insert(img_counter, rel_path.clone());
                resources.insert(
                    rel_path,
                    EbookResource {
                        mime_type: mime.to_owned(),
                        bytes: rec.clone(),
                    },
                );
            }
            img_counter = img_counter.saturating_add(1);
        }
    }

    for (idx, flow) in extra_flows.iter().enumerate() {
        let flow_num = idx + 1;
        let flow_path = format!("flows/flow_{flow_num:04}.css");
        resources.insert(
            flow_path,
            EbookResource {
                mime_type: "text/css".to_owned(),
                bytes: flow.clone(),
            },
        );
    }

    // Cover resolution via EXTH 201 (0-based offset into image records -> 1-based recindex = offset + 1).
    let cover_idx = active.exth.cover_offset.or(primary.exth.cover_offset);
    let (cover_bytes, cover_mime) = cover_idx
        .and_then(|off| image_paths_by_recindex.get(&(off as usize + 1)))
        .and_then(|path| resources.get(path))
        .map(|res| (Some(res.bytes.clone()), Some(res.mime_type.clone())))
        .unwrap_or_else(|| {
            image_paths_by_recindex
                .get(&1)
                .and_then(|path| resources.get(path))
                .map(|res| (Some(res.bytes.clone()), Some(res.mime_type.clone())))
                .unwrap_or((None, None))
        });

    let rewrite_mobi_urls = |html: &str| -> String {
        let mut out = html.to_owned();
        for (idx, path) in &image_paths_by_recindex {
            let rec_pat_5 = format!("recindex=\"{idx:05}\"");
            let rec_pat_4 = format!("recindex=\"{idx:04}\"");
            let src_attr = format!("src=\"{path}\"");
            out = out.replace(&rec_pat_5, &src_attr);
            out = out.replace(&rec_pat_4, &src_attr);
            let embed_4 = format!("kindle:embed:{idx:04}");
            let embed_hex = format!("kindle:embed:{idx:04X}");
            out = out.replace(&embed_4, path);
            out = out.replace(&embed_hex, path);
        }
        out
    };

    let rewritten_markup = rewrite_mobi_urls(&markup);
    let raw_sections = split_mobi_html_chapters(&rewritten_markup);
    if raw_sections.len() > MAX_SPINE_ITEMS {
        return Err(EbookError::InvalidFormat {
            format: "mobi",
            message: "chapter count exceeds maximum".to_owned(),
        });
    }

    let mut chapters = Vec::with_capacity(raw_sections.len());
    let mut toc = Vec::with_capacity(raw_sections.len());

    let book_title = active
        .exth
        .updated_title
        .clone()
        .or_else(|| primary.exth.updated_title.clone())
        .or_else(|| (!active.full_name.is_empty()).then(|| active.full_name.clone()))
        .or_else(|| (!primary.full_name.is_empty()).then(|| primary.full_name.clone()));

    for (idx, sec_html) in raw_sections.into_iter().enumerate() {
        let sanitized = sanitize_html(&sec_html, None);
        let plain = html_to_plain_text(&sanitized);
        let ch_title = extract_heading_or_title(&sanitized).unwrap_or_else(|| {
            if idx == 0 {
                book_title.clone().unwrap_or_else(|| "Chapter 1".to_owned())
            } else {
                format!("Chapter {}", idx + 1)
            }
        });
        chapters.push(BookChapter {
            index: idx,
            title: ch_title.clone(),
            html: sanitized,
            plain_text: plain,
        });
        toc.push(TocEntry {
            title: ch_title,
            spine_index: Some(idx),
            anchor: None,
            children: Vec::new(),
        });
    }

    let author = active.exth.author.or(primary.exth.author);
    let description = active.exth.description.or(primary.exth.description);
    let subjects = if !active.exth.subjects.is_empty() {
        active.exth.subjects
    } else {
        primary.exth.subjects
    };

    Ok(EbookDocument {
        metadata: EbookMetadata {
            title: book_title,
            author,
            description,
            subjects,
            format: detected_format,
            page_count: None,
            cover_bytes,
            cover_mime,
        },
        toc,
        chapters,
        resources,
    })
}

fn parse_pdb_records(bytes: &[u8]) -> Result<Vec<Vec<u8>>> {
    if bytes.len() < 78 {
        return Err(EbookError::InvalidFormat {
            format: "mobi",
            message: "file shorter than 78-byte PDB header".to_owned(),
        });
    }
    let num_records = read_u16_be(bytes, 76).ok_or_else(|| EbookError::InvalidFormat {
        format: "mobi",
        message: "missing record count".to_owned(),
    })? as usize;
    if num_records == 0 {
        return Err(EbookError::InvalidFormat {
            format: "mobi",
            message: "PDB has zero records".to_owned(),
        });
    }
    let table_end = 78usize.saturating_add(num_records.saturating_mul(8));
    if bytes.len() < table_end {
        return Err(EbookError::InvalidFormat {
            format: "mobi",
            message: "truncated PDB record table".to_owned(),
        });
    }

    let mut offsets = Vec::with_capacity(num_records);
    for i in 0..num_records {
        let entry_off = 78usize.saturating_add(i.saturating_mul(8));
        let off = read_u32_be(bytes, entry_off).ok_or_else(|| EbookError::InvalidFormat {
            format: "mobi",
            message: "bad record offset".to_owned(),
        })? as usize;
        if off > bytes.len() {
            return Err(EbookError::InvalidFormat {
                format: "mobi",
                message: "record offset past EOF".to_owned(),
            });
        }
        offsets.push(off);
    }

    let mut records = Vec::with_capacity(num_records);
    for i in 0..num_records {
        let start = offsets.get(i).copied().unwrap_or(bytes.len());
        let end = offsets
            .get(i + 1)
            .copied()
            .unwrap_or(bytes.len())
            .min(bytes.len());
        if end < start {
            return Err(EbookError::InvalidFormat {
                format: "mobi",
                message: "non-monotonic PDB record offsets".to_owned(),
            });
        }
        records.push(bytes.get(start..end).unwrap_or_default().to_vec());
    }
    Ok(records)
}

#[derive(Debug, Clone, Default)]
struct ExthData {
    author: Option<String>,
    description: Option<String>,
    subjects: Vec<String>,
    kf8_boundary: Option<u32>,
    cover_offset: Option<u32>,
    updated_title: Option<String>,
}

#[derive(Debug, Clone)]
struct MobiHeaderInfo {
    compression: u16,
    text_length: u32,
    record_count: u16,
    encryption_type: u16,
    text_encoding: u32,
    mobi_version: u32,
    full_name: String,
    first_image_index: u32,
    huff_offset: u32,
    huff_count: u32,
    fdst_offset: Option<u32>,
    extra_data_flags: u16,
    exth: ExthData,
}

fn parse_mobi_record_header(rec0: &[u8]) -> Result<MobiHeaderInfo> {
    if rec0.len() < 16 {
        return Err(EbookError::InvalidFormat {
            format: "mobi",
            message: "record 0 shorter than PalmDOC header".to_owned(),
        });
    }
    let compression = read_u16_be(rec0, 0).unwrap_or(0);
    let text_length = read_u32_be(rec0, 4).unwrap_or(0);
    let record_count = read_u16_be(rec0, 8).unwrap_or(0);
    let encryption_type = read_u16_be(rec0, 12).unwrap_or(0);

    if encryption_type != 0 {
        return Err(EbookError::DrmProtected);
    }

    // Plain PalmDOC (no MOBI header) fallback
    if rec0.get(16..20) != Some(b"MOBI") {
        return Ok(MobiHeaderInfo {
            compression,
            text_length,
            record_count,
            encryption_type,
            text_encoding: 1252,
            mobi_version: 0,
            full_name: String::new(),
            first_image_index: u32::MAX,
            huff_offset: 0,
            huff_count: 0,
            fdst_offset: None,
            extra_data_flags: 0,
            exth: ExthData::default(),
        });
    }

    let header_len = read_u32_be(rec0, 20).unwrap_or(0) as usize;
    let text_encoding = read_u32_be(rec0, 28).unwrap_or(65001);
    let mobi_version = read_u32_be(rec0, 36).unwrap_or(0);
    let full_name_offset = read_u32_be(rec0, 84).unwrap_or(0) as usize;
    let full_name_len = read_u32_be(rec0, 88).unwrap_or(0) as usize;
    let first_image_index = read_u32_be(rec0, 108).unwrap_or(u32::MAX);
    let huff_offset = read_u32_be(rec0, 112).unwrap_or(0);
    let huff_count = read_u32_be(rec0, 116).unwrap_or(0);
    let exth_flags = read_u32_be(rec0, 128).unwrap_or(0);

    let fdst_offset = if header_len >= 184 {
        read_u32_be(rec0, 192).filter(|&v| v != 0 && v != u32::MAX)
    } else {
        None
    };

    let extra_data_flags = if header_len >= 228 {
        read_u16_be(rec0, 242).unwrap_or(0)
    } else {
        0
    };

    let full_name = rec0
        .get(full_name_offset..full_name_offset.saturating_add(full_name_len))
        .map(|s| decode_mobi_string(s, text_encoding).trim().to_owned())
        .unwrap_or_default();

    let exth = if (exth_flags & 0x40) != 0 {
        let exth_start = 16usize.saturating_add(header_len);
        parse_exth(rec0.get(exth_start..).unwrap_or_default(), text_encoding)
    } else {
        ExthData::default()
    };

    Ok(MobiHeaderInfo {
        compression,
        text_length,
        record_count,
        encryption_type,
        text_encoding,
        mobi_version,
        full_name,
        first_image_index,
        huff_offset,
        huff_count,
        fdst_offset,
        extra_data_flags,
        exth,
    })
}

fn parse_exth(slice: &[u8], text_encoding: u32) -> ExthData {
    let mut out = ExthData::default();
    if slice.len() < 12 || slice.get(0..4) != Some(b"EXTH") {
        return out;
    }
    let count = read_u32_be(slice, 8).unwrap_or(0) as usize;
    let mut pos = 12usize;
    let mut authors: Vec<String> = Vec::new();

    for _ in 0..count.min(1024) {
        let Some(rec_type) = read_u32_be(slice, pos) else {
            break;
        };
        let Some(rec_len) = read_u32_be(slice, pos + 4) else {
            break;
        };
        let rec_len_usize = rec_len as usize;
        if rec_len_usize < 8 || pos.saturating_add(rec_len_usize) > slice.len() {
            break;
        }
        let payload = slice.get(pos + 8..pos + rec_len_usize).unwrap_or_default();

        match rec_type {
            100 => {
                let s = decode_mobi_string(payload, text_encoding).trim().to_owned();
                if !s.is_empty() {
                    authors.push(s);
                }
            }
            103 => {
                let s = decode_mobi_string(payload, text_encoding).trim().to_owned();
                if !s.is_empty() && out.description.is_none() {
                    out.description = Some(s);
                }
            }
            105 => {
                let s = decode_mobi_string(payload, text_encoding).trim().to_owned();
                if !s.is_empty() {
                    out.subjects.push(s);
                }
            }
            121 => {
                if let Some(v) = read_u32_be(payload, 0) {
                    out.kf8_boundary = Some(v);
                }
            }
            201 => {
                if let Some(v) = read_u32_be(payload, 0) {
                    out.cover_offset = Some(v);
                }
            }
            503 => {
                let s = decode_mobi_string(payload, text_encoding).trim().to_owned();
                if !s.is_empty() {
                    out.updated_title = Some(s);
                }
            }
            _ => {}
        }
        pos = pos.saturating_add(rec_len_usize);
    }

    if !authors.is_empty() {
        out.author = Some(authors.join(", "));
    }
    out
}

/// Strip trailing record metadata specified by `extra_data_flags` (bits 1..15 varint entries, then bit 0 multibyte overlap).
pub fn strip_trailing_extra_data(mut rec: &[u8], extra_data_flags: u16) -> &[u8] {
    if extra_data_flags == 0 {
        return rec;
    }
    for bit in 1..16u16 {
        if (extra_data_flags & (1u16 << bit)) != 0 {
            let trail_size = read_trailing_data_size(rec);
            if trail_size == 0 || trail_size > rec.len() {
                return &[];
            }
            rec = rec.get(..rec.len() - trail_size).unwrap_or_default();
        }
    }
    if (extra_data_flags & 1) != 0 {
        if let Some(&last) = rec.last() {
            let mb_size = usize::from((last & 0x03) + 1);
            if mb_size <= rec.len() {
                rec = rec.get(..rec.len() - mb_size).unwrap_or_default();
            }
        }
    }
    rec
}

fn read_trailing_data_size(data: &[u8]) -> usize {
    let start = data.len().saturating_sub(4);
    let mut num = 0usize;
    for &b in data.get(start..).unwrap_or_default() {
        if (b & 0x80) != 0 {
            num = 0;
        }
        num = (num << 7) | usize::from(b & 0x7F);
    }
    num
}

pub fn palmdoc_decompress(data: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len().saturating_mul(2));
    let mut i = 0usize;
    while let Some(&b) = data.get(i) {
        i += 1;
        match b {
            0x00 => out.push(0x00),
            0x01..=0x08 => {
                let count = usize::from(b);
                let chunk = data.get(i..i.saturating_add(count)).ok_or_else(|| {
                    EbookError::InvalidFormat {
                        format: "mobi",
                        message: "truncated PalmDOC literal run".to_owned(),
                    }
                })?;
                out.extend_from_slice(chunk);
                i = i.saturating_add(count);
            }
            0x09..=0x7F => out.push(b),
            0x80..=0xBF => {
                let next = data
                    .get(i)
                    .copied()
                    .ok_or_else(|| EbookError::InvalidFormat {
                        format: "mobi",
                        message: "truncated PalmDOC LZ77 back-reference".to_owned(),
                    })?;
                i += 1;
                let pair = (u16::from(b) << 8) | u16::from(next);
                let dist = usize::from((pair >> 3) & 0x07FF);
                let len = usize::from((pair & 0x07) + 3);
                if dist == 0 || dist > out.len() {
                    return Err(EbookError::InvalidFormat {
                        format: "mobi",
                        message: "invalid PalmDOC LZ77 distance".to_owned(),
                    });
                }
                for _ in 0..len {
                    let src_idx = out.len().saturating_sub(dist);
                    if let Some(&copied) = out.get(src_idx) {
                        out.push(copied);
                    }
                }
            }
            0xC0..=0xFF => {
                out.push(b' ');
                out.push(b ^ 0x80);
            }
        }
    }
    Ok(out)
}

/// HUFF/CDIC decompressor (compression = 17480).
struct HuffCdicDecoder {
    dict1: [(u8, bool, u32); 256], // (codelen, term, maxcode_shifted)
    mincode: [u32; 33],
    maxcode: [u32; 33],
    entries: Vec<(Vec<u8>, bool)>, // (bytes, decoded_flag)
}

impl HuffCdicDecoder {
    fn from_records(
        records: &[Vec<u8>],
        base_idx: usize,
        huff_offset: u32,
        huff_count: u32,
    ) -> Result<Self> {
        if huff_count < 2 {
            return Err(EbookError::InvalidFormat {
                format: "mobi",
                message: "HUFF/CDIC requires at least 2 records".to_owned(),
            });
        }
        let huff_rec_idx = base_idx.saturating_add(huff_offset as usize);
        let huff = records
            .get(huff_rec_idx)
            .ok_or_else(|| EbookError::InvalidFormat {
                format: "mobi",
                message: "HUFF record out of bounds".to_owned(),
            })?;
        if huff.len() < 24 || huff.get(0..4) != Some(b"HUFF") {
            return Err(EbookError::InvalidFormat {
                format: "mobi",
                message: "invalid HUFF signature".to_owned(),
            });
        }
        let off1 = read_u32_be(huff, 16).unwrap_or(0) as usize;
        let off2 = read_u32_be(huff, 20).unwrap_or(0) as usize;
        if off1.saturating_add(256 * 4) > huff.len() || off2.saturating_add(64 * 4) > huff.len() {
            return Err(EbookError::InvalidFormat {
                format: "mobi",
                message: "truncated HUFF tables".to_owned(),
            });
        }

        let mut dict1 = [(0u8, false, 0u32); 256];
        for (i, slot) in dict1.iter_mut().enumerate() {
            let v = read_u32_le(huff, off1 + i * 4).unwrap_or(0);
            let codelen = u8::try_from(v & 0x1F).unwrap_or(0);
            let term = (v & 0x80) != 0;
            let maxcode_val = v >> 8;
            let shifted = if codelen > 0 && codelen <= 32 {
                ((maxcode_val + 1) << (32 - codelen)).saturating_sub(1)
            } else {
                0
            };
            *slot = (codelen, term, shifted);
        }

        let mut mincode = [0u32; 33];
        let mut maxcode = [0u32; 33];
        for codelen in 1usize..=32 {
            let idx = (codelen - 1) * 2;
            let min_v = read_u32_le(huff, off2 + idx * 4).unwrap_or(0);
            let max_v = read_u32_le(huff, off2 + (idx + 1) * 4).unwrap_or(0);
            if let Some(m) = mincode.get_mut(codelen) {
                *m = min_v << (32 - codelen);
            }
            if let Some(m) = maxcode.get_mut(codelen) {
                *m = ((max_v + 1) << (32 - codelen)).saturating_sub(1);
            }
        }

        let mut entries: Vec<(Vec<u8>, bool)> = Vec::new();
        for c in 1..huff_count as usize {
            let cdic = records.get(huff_rec_idx.saturating_add(c)).ok_or_else(|| {
                EbookError::InvalidFormat {
                    format: "mobi",
                    message: "CDIC record out of bounds".to_owned(),
                }
            })?;
            if cdic.len() < 16 || cdic.get(0..4) != Some(b"CDIC") {
                return Err(EbookError::InvalidFormat {
                    format: "mobi",
                    message: "invalid CDIC signature".to_owned(),
                });
            }
            let num_phrases = read_u32_be(cdic, 8).unwrap_or(0) as usize;
            let bits = read_u32_be(cdic, 12).unwrap_or(0) as usize;
            let take = num_phrases.min(1usize << bits.min(16));
            for i in 0..take {
                let Some(entry_off) = read_u16_be(cdic, 16 + i * 2) else {
                    break;
                };
                let abs_off = 16usize.saturating_add(entry_off as usize);
                let Some(len_flag) = read_u16_be(cdic, abs_off) else {
                    break;
                };
                let slen = usize::from(len_flag & 0x7FFF);
                let flag = (len_flag & 0x8000) != 0;
                let slice = cdic
                    .get(abs_off + 2..abs_off + 2 + slen)
                    .unwrap_or_default()
                    .to_vec();
                entries.push((slice, flag));
            }
        }

        Ok(Self {
            dict1,
            mincode,
            maxcode,
            entries,
        })
    }

    fn decompress(&self, data: &[u8]) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(data.len().saturating_mul(2));
        self.unpack(data, &mut out, 0)?;
        Ok(out)
    }

    fn unpack(&self, data: &[u8], out: &mut Vec<u8>, depth: usize) -> Result<()> {
        if depth > 32 {
            return Err(EbookError::InvalidFormat {
                format: "mobi",
                message: "HUFF/CDIC recursion limit exceeded".to_owned(),
            });
        }
        let total_bits = data.len().saturating_mul(8);
        let mut bitpos = 0usize;
        while bitpos < total_bits {
            let x = read_u64_be_at_bit(data, bitpos);
            let code = (x >> 32) as u32;
            let idx = usize::from((code >> 24) as u8);
            let (mut codelen, term, mut maxcode_v) =
                self.dict1.get(idx).copied().unwrap_or((0, false, 0));
            if !term {
                while codelen < 32
                    && code < self.mincode.get(usize::from(codelen)).copied().unwrap_or(0)
                {
                    codelen += 1;
                }
                maxcode_v = self.maxcode.get(usize::from(codelen)).copied().unwrap_or(0);
            }
            if codelen == 0 {
                return Err(EbookError::InvalidFormat {
                    format: "mobi",
                    message: "invalid HUFF codelen 0".to_owned(),
                });
            }
            bitpos = bitpos.saturating_add(usize::from(codelen));
            if bitpos > total_bits {
                break;
            }
            let r =
                usize::try_from((maxcode_v.saturating_sub(code)) >> (32 - codelen)).unwrap_or(0);
            let Some((slice, flag)) = self.entries.get(r) else {
                return Err(EbookError::InvalidFormat {
                    format: "mobi",
                    message: "CDIC entry index out of range".to_owned(),
                });
            };
            if *flag {
                out.extend_from_slice(slice);
            } else {
                self.unpack(slice, out, depth + 1)?;
            }
        }
        Ok(())
    }
}

fn read_u64_be_at_bit(data: &[u8], bitpos: usize) -> u64 {
    let byte_pos = bitpos / 8;
    let bit_off = bitpos % 8;
    let mut buf = [0u8; 9];
    for (k, slot) in buf.iter_mut().enumerate() {
        *slot = data.get(byte_pos + k).copied().unwrap_or(0);
    }
    let hi = u64::from_be_bytes([
        buf[0], buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7],
    ]);
    if bit_off == 0 {
        hi
    } else {
        (hi << bit_off) | (u64::from(buf[8]) >> (8 - bit_off))
    }
}

fn resolve_fdst_record_idx(active: &MobiHeaderInfo, active_header_idx: usize) -> Option<usize> {
    if active.mobi_version < 8 {
        return None;
    }
    active
        .fdst_offset
        .map(|off| active_header_idx.saturating_add(off as usize))
}

fn parse_fdst(fdst_rec: &[u8], raw_text: &[u8]) -> Result<Vec<Vec<u8>>> {
    if fdst_rec.len() < 12 || fdst_rec.get(0..4) != Some(b"FDST") {
        return Ok(Vec::new());
    }
    let start_off = read_u32_be(fdst_rec, 4).unwrap_or(12) as usize;
    let num_flows = read_u32_be(fdst_rec, 8).unwrap_or(0) as usize;
    let mut flows = Vec::with_capacity(num_flows.min(1024));
    for i in 0..num_flows.min(1024) {
        let entry_pos = start_off.saturating_add(i.saturating_mul(8));
        let Some(s) = read_u32_be(fdst_rec, entry_pos) else {
            break;
        };
        let Some(e) = read_u32_be(fdst_rec, entry_pos + 4) else {
            break;
        };
        let start = (s as usize).min(raw_text.len());
        let end = (e as usize).min(raw_text.len());
        if end >= start {
            flows.push(raw_text.get(start..end).unwrap_or_default().to_vec());
        }
    }
    Ok(flows)
}

fn resolve_first_image_index(
    active: &MobiHeaderInfo,
    primary: &MobiHeaderInfo,
    records: &[Vec<u8>],
) -> Option<usize> {
    for hdr in [active, primary] {
        let idx = hdr.first_image_index;
        if idx != u32::MAX && (idx as usize) < records.len() {
            return Some(idx as usize);
        }
    }
    None
}

fn is_non_image_sentinel(rec: &[u8]) -> bool {
    matches!(
        rec.get(0..4),
        Some(b"FLIS" | b"FCIS" | b"FDST" | b"INDX" | b"ENDP")
    ) || rec == b"BOUNDARY"
        || rec == b"\xe9\x8e\r\n"
}

fn decode_mobi_string(bytes: &[u8], text_encoding: u32) -> String {
    if text_encoding == 65001 {
        String::from_utf8_lossy(bytes).into_owned()
    } else {
        // Windows-1252 subset + UTF-8 check if valid UTF-8
        if let Ok(s) = std::str::from_utf8(bytes) {
            s.to_owned()
        } else {
            bytes.iter().map(|&b| char::from(b)).collect()
        }
    }
}

fn split_mobi_html_chapters(html: &str) -> Vec<String> {
    // Split on `<mbp:pagebreak` first; if only 1 chunk, split on `<h1` or `<h2` headings.
    let lower = html.to_ascii_lowercase();
    let mut chunks = split_on_tag_starts(html, &lower, "<mbp:pagebreak");
    if chunks.len() <= 1 {
        let h1_chunks = split_on_tag_starts(html, &lower, "<h1");
        if h1_chunks.len() > 1 {
            chunks = h1_chunks;
        } else {
            let h2_chunks = split_on_tag_starts(html, &lower, "<h2");
            if h2_chunks.len() > 1 {
                chunks = h2_chunks;
            }
        }
    }

    let mut out: Vec<String> = Vec::new();
    for chunk in chunks {
        let plain = html_to_plain_text(&chunk);
        if !plain.is_empty() || chunk.contains("<img") {
            out.push(chunk);
        }
    }

    if out.is_empty() {
        let fallback_plain = collapse_ascii_whitespace(html);
        out.push(format!("<p>{}</p>", escape_html_text(&fallback_plain)));
    }
    out
}

fn split_on_tag_starts(html: &str, lower: &str, needle: &str) -> Vec<String> {
    let mut positions: Vec<usize> = Vec::new();
    let mut search_from = 0usize;
    while let Some(rel) = lower.get(search_from..).and_then(|s| s.find(needle)) {
        let pos = search_from + rel;
        positions.push(pos);
        search_from = pos + needle.len();
    }
    if positions.is_empty() {
        return vec![html.to_owned()];
    }

    let mut res = Vec::new();
    if let Some(&first_pos) = positions.first() {
        if first_pos > 0 {
            let prefix = html.get(..first_pos).unwrap_or_default();
            if !html_to_plain_text(prefix).is_empty() {
                res.push(prefix.to_owned());
            }
        }
    }
    for i in 0..positions.len() {
        let start = positions.get(i).copied().unwrap_or(0);
        let end = positions.get(i + 1).copied().unwrap_or(html.len());
        if let Some(seg) = html.get(start..end) {
            // Strip any leading `<mbp:pagebreak.../>` tag itself
            let cleaned = if needle == "<mbp:pagebreak" {
                if let Some(gt) = seg.find('>') {
                    seg.get(gt + 1..).unwrap_or(seg)
                } else {
                    seg
                }
            } else {
                seg
            };
            if !cleaned.trim().is_empty() {
                res.push(cleaned.to_owned());
            }
        }
    }
    res
}

fn read_u16_be(bytes: &[u8], off: usize) -> Option<u16> {
    let b0 = *bytes.get(off)?;
    let b1 = *bytes.get(off + 1)?;
    Some(u16::from_be_bytes([b0, b1]))
}

fn read_u32_be(bytes: &[u8], off: usize) -> Option<u32> {
    let b0 = *bytes.get(off)?;
    let b1 = *bytes.get(off + 1)?;
    let b2 = *bytes.get(off + 2)?;
    let b3 = *bytes.get(off + 3)?;
    Some(u32::from_be_bytes([b0, b1, b2, b3]))
}

fn read_u32_le(bytes: &[u8], off: usize) -> Option<u32> {
    let b0 = *bytes.get(off)?;
    let b1 = *bytes.get(off + 1)?;
    let b2 = *bytes.get(off + 2)?;
    let b3 = *bytes.get(off + 3)?;
    Some(u32::from_le_bytes([b0, b1, b2, b3]))
}
