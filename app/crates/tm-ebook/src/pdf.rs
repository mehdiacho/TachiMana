use crate::model::{
    BookChapter, EbookDocument, EbookError, EbookFormat, EbookMetadata, Result, TocEntry,
    MAX_BOOK_BYTES, MAX_SPINE_ITEMS,
};
use crate::sanitize::{collapse_ascii_whitespace, escape_html_text};
use lopdf::{Document, Object, ObjectId};
use std::collections::{BTreeMap, HashMap, HashSet};

pub fn parse_pdf_bytes(bytes: &[u8], fallback_title: Option<&str>) -> Result<EbookDocument> {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    if len > MAX_BOOK_BYTES {
        return Err(EbookError::TooLarge {
            size: len,
            limit: MAX_BOOK_BYTES,
        });
    }

    let doc = Document::load_mem(bytes).map_err(|e| {
        let msg = e.to_string();
        if msg.to_ascii_lowercase().contains("encrypt")
            || msg.to_ascii_lowercase().contains("password")
        {
            EbookError::DrmProtected
        } else {
            EbookError::Pdf(msg)
        }
    })?;

    if doc.is_encrypted() || doc.trailer.has(b"Encrypt") {
        return Err(EbookError::DrmProtected);
    }

    let pages = doc.get_pages();
    if pages.len() > MAX_SPINE_ITEMS {
        return Err(EbookError::InvalidFormat {
            format: "pdf",
            message: format!(
                "page count {} exceeds maximum {}",
                pages.len(),
                MAX_SPINE_ITEMS
            ),
        });
    }

    let page_count = u32::try_from(pages.len()).ok();
    let mut page_id_to_index: HashMap<ObjectId, usize> = HashMap::new();
    for (idx, (_, &obj_id)) in pages.iter().enumerate() {
        page_id_to_index.insert(obj_id, idx);
    }

    let (title, author, subject) = extract_pdf_info(&doc);
    let toc = extract_pdf_outlines(&doc, &page_id_to_index);

    let mut toc_title_by_page: HashMap<usize, String> = HashMap::new();
    collect_toc_titles(&toc, &mut toc_title_by_page);

    let mut chapters = Vec::with_capacity(pages.len());
    for (idx, (&page_num, _)) in pages.iter().enumerate() {
        let raw_text = doc.extract_text(&[page_num]).unwrap_or_default();
        let clean_lines: Vec<String> = raw_text
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .lines()
            .map(collapse_ascii_whitespace)
            .filter(|l| !l.is_empty())
            .collect();

        let mut html = String::new();
        for line in &clean_lines {
            html.push_str("<p>");
            html.push_str(&escape_html_text(line));
            html.push_str("</p>");
        }
        if html.is_empty() {
            html.push_str("<p></p>");
        }

        let plain_text = collapse_ascii_whitespace(&clean_lines.join(" "));
        let ch_title = toc_title_by_page
            .get(&idx)
            .cloned()
            .unwrap_or_else(|| format!("Page {}", idx + 1));

        chapters.push(BookChapter {
            index: idx,
            title: ch_title,
            html,
            plain_text,
        });
    }

    let subjects = subject.into_iter().collect();

    Ok(EbookDocument {
        metadata: EbookMetadata {
            title: title.or_else(|| fallback_title.map(str::to_owned)),
            author,
            description: None,
            subjects,
            format: EbookFormat::Pdf,
            page_count,
            cover_bytes: None,
            cover_mime: None,
        },
        toc,
        chapters,
        resources: BTreeMap::new(),
    })
}

fn extract_pdf_info(doc: &Document) -> (Option<String>, Option<String>, Option<String>) {
    let Ok(info_obj) = doc.trailer.get(b"Info") else {
        return (None, None, None);
    };
    let info_dict = match resolve_dict(doc, info_obj) {
        Some(d) => d,
        None => return (None, None, None),
    };
    let title = get_pdf_string(doc, info_dict, b"Title");
    let author = get_pdf_string(doc, info_dict, b"Author");
    let subject = get_pdf_string(doc, info_dict, b"Subject");
    (title, author, subject)
}

fn extract_pdf_outlines(doc: &Document, page_map: &HashMap<ObjectId, usize>) -> Vec<TocEntry> {
    let Ok(catalog_obj) = doc.trailer.get(b"Root") else {
        return Vec::new();
    };
    let Some(catalog) = resolve_dict(doc, catalog_obj) else {
        return Vec::new();
    };
    let Ok(outlines_ref) = catalog.get(b"Outlines") else {
        return Vec::new();
    };
    let Some(outlines_dict) = resolve_dict(doc, outlines_ref) else {
        return Vec::new();
    };
    let Ok(first_ref) = outlines_dict.get(b"First") else {
        return Vec::new();
    };
    let mut visited = HashSet::new();
    read_outline_siblings(doc, first_ref, page_map, &mut visited, 0)
}

fn read_outline_siblings(
    doc: &Document,
    first_obj: &Object,
    page_map: &HashMap<ObjectId, usize>,
    visited: &mut HashSet<ObjectId>,
    depth: usize,
) -> Vec<TocEntry> {
    if depth > 16 {
        return Vec::new();
    }
    let mut entries = Vec::new();
    let mut current = first_obj.clone();
    for _ in 0..2048 {
        let Ok(obj_id) = current.as_reference() else {
            break;
        };
        if !visited.insert(obj_id) {
            break;
        }
        let Ok(dict) = doc.get_dictionary(obj_id) else {
            break;
        };

        let title = get_pdf_string(doc, dict, b"Title").unwrap_or_default();
        let spine_index = resolve_outline_page_index(doc, dict, page_map);
        let children = match dict.get(b"First") {
            Ok(child_ref) => read_outline_siblings(doc, child_ref, page_map, visited, depth + 1),
            Err(_) => Vec::new(),
        };

        if !title.is_empty() || !children.is_empty() {
            entries.push(TocEntry {
                title,
                spine_index,
                anchor: None,
                children,
            });
        }

        match dict.get(b"Next") {
            Ok(next) => current = next.clone(),
            Err(_) => break,
        }
    }
    entries
}

fn resolve_outline_page_index(
    doc: &Document,
    outline_dict: &lopdf::Dictionary,
    page_map: &HashMap<ObjectId, usize>,
) -> Option<usize> {
    if let Ok(dest) = outline_dict.get(b"Dest") {
        if let Some(idx) = page_index_from_dest(doc, dest, page_map) {
            return Some(idx);
        }
    }
    if let Ok(action) = outline_dict.get(b"A") {
        if let Some(action_dict) = resolve_dict(doc, action) {
            if let Ok(dest) = action_dict.get(b"D") {
                if let Some(idx) = page_index_from_dest(doc, dest, page_map) {
                    return Some(idx);
                }
            }
        }
    }
    None
}

fn page_index_from_dest(
    doc: &Document,
    dest: &Object,
    page_map: &HashMap<ObjectId, usize>,
) -> Option<usize> {
    let resolved = match dest {
        Object::Reference(id) => doc.get_object(*id).ok()?,
        other => other,
    };
    if let Ok(arr) = resolved.as_array() {
        if let Some(Object::Reference(page_id)) = arr.first() {
            return page_map.get(page_id).copied();
        }
    }
    None
}

fn resolve_dict<'a>(doc: &'a Document, obj: &'a Object) -> Option<&'a lopdf::Dictionary> {
    match obj {
        Object::Reference(id) => doc.get_dictionary(*id).ok(),
        Object::Dictionary(d) => Some(d),
        _ => None,
    }
}

fn get_pdf_string(doc: &Document, dict: &lopdf::Dictionary, key: &[u8]) -> Option<String> {
    let raw_obj = dict.get(key).ok()?;
    let resolved = match raw_obj {
        Object::Reference(id) => doc.get_object(*id).ok()?,
        other => other,
    };
    let bytes = match resolved {
        Object::String(b, _) => b.as_slice(),
        _ => return None,
    };
    let decoded = decode_pdf_text_bytes(bytes);
    let trimmed = collapse_ascii_whitespace(&decoded);
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

fn decode_pdf_text_bytes(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let (chunks, _) = rest.as_chunks::<2>();
        let mut units = Vec::with_capacity(chunks.len());
        for pair in chunks {
            units.push(u16::from_be_bytes(*pair));
        }
        return String::from_utf16_lossy(&units);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(_) => bytes.iter().map(|&b| char::from(b)).collect(),
    }
}

fn collect_toc_titles(entries: &[TocEntry], out: &mut HashMap<usize, String>) {
    for entry in entries {
        if let Some(idx) = entry.spine_index {
            if !entry.title.is_empty() {
                out.entry(idx).or_insert_with(|| entry.title.clone());
            }
        }
        collect_toc_titles(&entry.children, out);
    }
}
