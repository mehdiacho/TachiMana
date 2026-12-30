use crate::model::{
    BookChapter, EbookDocument, EbookError, EbookFormat, EbookMetadata, Result, TocEntry,
    MAX_BOOK_BYTES,
};
use crate::sanitize::{collapse_ascii_whitespace, escape_html_text};
use std::collections::BTreeMap;

/// Maximum characters per auto-chunked fallback chapter when a TXT file has no headings.
const AUTO_CHUNK_CHARS: usize = 12_000;

pub fn parse_txt_bytes(bytes: &[u8], fallback_title: Option<&str>) -> Result<EbookDocument> {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    if len > MAX_BOOK_BYTES {
        return Err(EbookError::TooLarge {
            size: len,
            limit: MAX_BOOK_BYTES,
        });
    }

    let text = decode_text_with_bom(bytes);
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.lines().collect();

    // Detect optional title/author header before the first chapter heading.
    let mut header_title: Option<String> = None;
    let mut header_author: Option<String> = None;
    let first_heading_idx = lines
        .iter()
        .position(|line| is_chapter_heading(line.trim()));

    if let Some(first_idx) = first_heading_idx {
        if first_idx > 0 {
            let preamble: Vec<&str> = lines
                .get(..first_idx)
                .unwrap_or_default()
                .iter()
                .map(|l| l.trim())
                .filter(|l| !l.is_empty())
                .collect();
            if let Some(t) = preamble.first() {
                if t.len() <= 140 {
                    header_title = Some((*t).to_owned());
                }
            }
            if let Some(second) = preamble.get(1) {
                if let Some(rest) = second
                    .strip_prefix("by ")
                    .or_else(|| second.strip_prefix("By "))
                    .or_else(|| second.strip_prefix("BY "))
                {
                    let a = rest.trim();
                    if !a.is_empty() {
                        header_author = Some(a.to_owned());
                    }
                }
            }
        }
    }

    let mut chapters: Vec<BookChapter> = Vec::new();
    let mut toc: Vec<TocEntry> = Vec::new();

    if first_heading_idx.is_some() {
        let mut current_title: Option<String> = None;
        let mut current_lines: Vec<&str> = Vec::new();

        for line in &lines {
            let trimmed = line.trim();
            if is_chapter_heading(trimmed) {
                if let Some(prev_title) = current_title.take() {
                    push_txt_chapter(&mut chapters, &mut toc, prev_title, &current_lines);
                    current_lines.clear();
                } else if !current_lines.is_empty() {
                    let has_body = current_lines.iter().any(|l| {
                        let t = l.trim();
                        !t.is_empty()
                            && Some(t) != header_title.as_deref()
                            && !t.eq_ignore_ascii_case(&format!(
                                "by {}",
                                header_author.as_deref().unwrap_or("")
                            ))
                    });
                    if has_body {
                        push_txt_chapter(
                            &mut chapters,
                            &mut toc,
                            "Front Matter".to_owned(),
                            &current_lines,
                        );
                    }
                    current_lines.clear();
                }
                current_title = Some(trimmed.to_owned());
            } else {
                current_lines.push(line);
            }
        }
        if let Some(last_title) = current_title {
            push_txt_chapter(&mut chapters, &mut toc, last_title, &current_lines);
        }
    } else {
        // Segment by blank-line paragraphs into chapters of ~AUTO_CHUNK_CHARS.
        let paragraphs = split_paragraphs(&lines);
        if paragraphs.is_empty() {
            let title = header_title
                .clone()
                .or_else(|| fallback_title.map(str::to_owned))
                .unwrap_or_else(|| "Chapter 1".to_owned());
            chapters.push(BookChapter {
                index: 0,
                title: title.clone(),
                html: "<p></p>".to_owned(),
                plain_text: String::new(),
            });
            toc.push(TocEntry {
                title,
                spine_index: Some(0),
                anchor: None,
                children: Vec::new(),
            });
        } else {
            let mut chunk_paras: Vec<String> = Vec::new();
            let mut chunk_chars = 0usize;
            for para in paragraphs {
                if !chunk_paras.is_empty() && chunk_chars + para.len() > AUTO_CHUNK_CHARS {
                    let idx = chapters.len();
                    let title = if idx == 0 {
                        header_title
                            .clone()
                            .or_else(|| fallback_title.map(str::to_owned))
                            .unwrap_or_else(|| "Part 1".to_owned())
                    } else {
                        format!("Part {}", idx + 1)
                    };
                    push_paragraph_chapter(&mut chapters, &mut toc, title, &chunk_paras);
                    chunk_paras.clear();
                    chunk_chars = 0;
                }
                chunk_chars = chunk_chars.saturating_add(para.len());
                chunk_paras.push(para);
            }
            if !chunk_paras.is_empty() {
                let idx = chapters.len();
                let title = if idx == 0 {
                    header_title
                        .clone()
                        .or_else(|| fallback_title.map(str::to_owned))
                        .unwrap_or_else(|| "Chapter 1".to_owned())
                } else {
                    format!("Part {}", idx + 1)
                };
                push_paragraph_chapter(&mut chapters, &mut toc, title, &chunk_paras);
            }
        }
    }

    Ok(EbookDocument {
        metadata: EbookMetadata {
            title: header_title.or_else(|| fallback_title.map(str::to_owned)),
            author: header_author,
            description: None,
            subjects: Vec::new(),
            format: EbookFormat::Txt,
            page_count: None,
            cover_bytes: None,
            cover_mime: None,
        },
        toc,
        chapters,
        resources: BTreeMap::new(),
    })
}

fn push_txt_chapter(
    chapters: &mut Vec<BookChapter>,
    toc: &mut Vec<TocEntry>,
    title: String,
    lines: &[&str],
) {
    let paragraphs = split_paragraphs(lines);
    let mut html = format!("<h1>{}</h1>", escape_html_text(&title));
    let mut plain_parts = vec![title.clone()];
    for p in &paragraphs {
        html.push_str("<p>");
        html.push_str(&escape_html_text(p));
        html.push_str("</p>");
        plain_parts.push(p.clone());
    }
    let idx = chapters.len();
    let plain_text = collapse_ascii_whitespace(&plain_parts.join(" "));
    chapters.push(BookChapter {
        index: idx,
        title: title.clone(),
        html,
        plain_text,
    });
    toc.push(TocEntry {
        title,
        spine_index: Some(idx),
        anchor: None,
        children: Vec::new(),
    });
}

fn push_paragraph_chapter(
    chapters: &mut Vec<BookChapter>,
    toc: &mut Vec<TocEntry>,
    title: String,
    paragraphs: &[String],
) {
    let mut html = String::new();
    for p in paragraphs {
        html.push_str("<p>");
        html.push_str(&escape_html_text(p));
        html.push_str("</p>");
    }
    let idx = chapters.len();
    let plain_text = collapse_ascii_whitespace(&paragraphs.join(" "));
    chapters.push(BookChapter {
        index: idx,
        title: title.clone(),
        html,
        plain_text,
    });
    toc.push(TocEntry {
        title,
        spine_index: Some(idx),
        anchor: None,
        children: Vec::new(),
    });
}

fn split_paragraphs(lines: &[&str]) -> Vec<String> {
    let mut paragraphs = Vec::new();
    let mut current = String::new();
    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if !current.is_empty() {
                paragraphs.push(collapse_ascii_whitespace(&current));
                current.clear();
            }
        } else {
            if !current.is_empty() {
                current.push(' ');
            }
            current.push_str(trimmed);
        }
    }
    if !current.is_empty() {
        paragraphs.push(collapse_ascii_whitespace(&current));
    }
    paragraphs
}

fn is_chapter_heading(trimmed: &str) -> bool {
    if trimmed.is_empty() || trimmed.len() > 100 {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("chapter ")
        || lower.starts_with("part ")
        || lower.starts_with("book ")
        || lower == "prologue"
        || lower.starts_with("prologue:")
        || lower == "epilogue"
        || lower.starts_with("epilogue:")
    {
        return true;
    }
    false
}

pub fn decode_text_with_bom(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return decode_utf8_or_latin1(rest);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return decode_utf16(rest, true);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return decode_utf16(rest, false);
    }
    decode_utf8_or_latin1(bytes)
}

fn decode_utf8_or_latin1(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(_) => bytes.iter().map(|&b| char::from(b)).collect(),
    }
}

fn decode_utf16(bytes: &[u8], little_endian: bool) -> String {
    let (chunks, _) = bytes.as_chunks::<2>();
    let mut units = Vec::with_capacity(chunks.len());
    for pair in chunks {
        let u = if little_endian {
            u16::from_le_bytes(*pair)
        } else {
            u16::from_be_bytes(*pair)
        };
        units.push(u);
    }
    String::from_utf16_lossy(&units)
}
