use crate::model::{
    ChapterSearchHit, EbookDocument, EbookLocator, PdfLocator, Result, SearchMatch,
};

/// Perform cross-chapter case-insensitive text search across normalized chapter `plain_text`,
/// returning grouped chapter hits with context snippets and match highlight spans.
pub fn search_document(
    doc: &EbookDocument,
    query: &str,
    max_hits_per_chapter: usize,
) -> Vec<ChapterSearchHit> {
    let trimmed = query.trim();
    if trimmed.is_empty() || max_hits_per_chapter == 0 {
        return Vec::new();
    }
    let query_lower = trimmed.to_lowercase();
    let mut results = Vec::new();

    for ch in &doc.chapters {
        if ch.plain_text.is_empty() {
            continue;
        }
        let matches = search_plain_text(&ch.plain_text, &query_lower, max_hits_per_chapter);
        if !matches.is_empty() {
            results.push(ChapterSearchHit {
                chapter_index: ch.index,
                chapter_title: ch.title.clone(),
                matches,
            });
        }
    }
    results
}

fn search_plain_text(plain: &str, query_lower: &str, limit: usize) -> Vec<SearchMatch> {
    let mut hits = Vec::new();
    let (lower, lower_byte_to_orig_char) = build_lowercase_char_map(plain);
    let q_chars = query_lower.chars().count();
    if q_chars == 0 {
        return hits;
    }

    let mut byte_cursor = 0usize;
    while hits.len() < limit {
        let Some(rel_byte) = lower.get(byte_cursor..).and_then(|s| s.find(query_lower)) else {
            break;
        };
        let match_byte_start = byte_cursor + rel_byte;
        let match_byte_end = match_byte_start + query_lower.len();

        let char_offset = lower_byte_to_orig_char
            .get(match_byte_start)
            .copied()
            .unwrap_or(0);
        let char_end = lower_byte_to_orig_char
            .get(match_byte_end)
            .copied()
            .unwrap_or_else(|| plain.chars().count());

        let total_orig_chars = plain.chars().count();
        let snip_start_char = char_offset.saturating_sub(36);
        let snip_end_char = (char_end.saturating_add(48)).min(total_orig_chars);

        let prefix_ellipsis = if snip_start_char > 0 { "..." } else { "" };
        let suffix_ellipsis = if snip_end_char < total_orig_chars {
            "..."
        } else {
            ""
        };

        let body: String = plain
            .chars()
            .skip(snip_start_char)
            .take(snip_end_char.saturating_sub(snip_start_char))
            .collect();
        let snippet = format!("{prefix_ellipsis}{body}{suffix_ellipsis}");
        let match_start = prefix_ellipsis.chars().count() + (char_offset - snip_start_char);
        let match_len = char_end.saturating_sub(char_offset);

        hits.push(SearchMatch {
            char_offset,
            snippet,
            match_start,
            match_len,
        });

        byte_cursor = match_byte_end.max(byte_cursor + 1);
    }
    hits
}

/// Map byte indices in `lower` back to original character offsets in `plain`.
fn build_lowercase_char_map(plain: &str) -> (String, Vec<usize>) {
    let mut lower = String::with_capacity(plain.len());
    let mut map = Vec::with_capacity(plain.len() + 1);
    for (orig_char_idx, ch) in plain.chars().enumerate() {
        for lc in ch.to_lowercase() {
            let mut buf = [0u8; 4];
            let encoded = lc.encode_utf8(&mut buf);
            for _ in 0..encoded.len() {
                map.push(orig_char_idx);
            }
            lower.push(lc);
        }
    }
    map.push(plain.chars().count());
    (lower, map)
}

pub fn serialize_ebook_locator(locator: &EbookLocator) -> Result<String> {
    Ok(serde_json::to_string(locator)?)
}

pub fn deserialize_ebook_locator(json: &str) -> Result<EbookLocator> {
    Ok(serde_json::from_str(json)?)
}

pub fn serialize_pdf_locator(locator: &PdfLocator) -> Result<String> {
    Ok(serde_json::to_string(locator)?)
}

pub fn deserialize_pdf_locator(json: &str) -> Result<PdfLocator> {
    Ok(serde_json::from_str(json)?)
}
