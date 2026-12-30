use crate::model::{
    BookChapter, EbookDocument, EbookError, EbookFormat, EbookMetadata, EbookResource, Result,
    TocEntry, MAX_BOOK_BYTES, MAX_ENTRY_BYTES, MAX_SPINE_ITEMS,
};
use crate::sanitize::{
    collapse_ascii_whitespace, decode_html_entity, escape_html_attr, escape_html_text,
    html_to_plain_text, normalize_archive_path, read_bounded, sanitize_html, sniff_image_mime,
};
use base64::Engine;
use quick_xml::events::Event;
use quick_xml::Reader;
use std::collections::BTreeMap;
use std::io::Cursor;
use zip::ZipArchive;

pub fn parse_fb2_bytes(bytes: &[u8]) -> Result<EbookDocument> {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    if len > MAX_BOOK_BYTES {
        return Err(EbookError::TooLarge {
            size: len,
            limit: MAX_BOOK_BYTES,
        });
    }

    // Detect `.fb2.zip` via ZIP magic bytes (`PK\x03\x04` or `PK\x05\x06`).
    let xml_bytes = if bytes.starts_with(b"PK\x03\x04") || bytes.starts_with(b"PK\x05\x06") {
        extract_fb2_from_zip(bytes)?
    } else {
        bytes.to_vec()
    };

    let xml_str = decode_xml_text(&xml_bytes);
    parse_fb2_xml(&xml_str)
}

fn extract_fb2_from_zip(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut zip = ZipArchive::new(Cursor::new(bytes))?;
    let mut target_name: Option<String> = None;
    for name in zip.file_names().flatten() {
        if name.ends_with('/') || name.ends_with('\\') {
            continue;
        }
        let norm = normalize_archive_path(&name)
            .ok_or_else(|| EbookError::UnsafePath(name.to_string()))?;
        if norm.to_ascii_lowercase().ends_with(".fb2") {
            target_name = Some(name.into_owned());
            break;
        }
        if target_name.is_none() {
            target_name = Some(name.into_owned());
        }
    }

    let entry_name = target_name.ok_or_else(|| EbookError::InvalidFormat {
        format: "fb2",
        message: "empty .fb2.zip archive".to_owned(),
    })?;
    let entry = zip.by_name(&entry_name)?;
    if entry.size() > MAX_ENTRY_BYTES {
        return Err(EbookError::EntryTooLarge {
            name: entry_name,
            size: entry.size(),
            limit: MAX_ENTRY_BYTES,
        });
    }
    match read_bounded(entry, MAX_ENTRY_BYTES) {
        Ok(Ok(data)) => Ok(data),
        Ok(Err(actual)) => Err(EbookError::EntryTooLarge {
            name: entry_name,
            size: actual,
            limit: MAX_ENTRY_BYTES,
        }),
        Err(e) => Err(EbookError::InvalidFormat {
            format: "fb2",
            message: format!("failed reading fb2 entry: {e}"),
        }),
    }
}

fn decode_xml_text(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    String::from_utf8_lossy(bytes).into_owned()
}

struct Fb2Section {
    title: String,
    html: String,
    children: Vec<Fb2Section>,
}

fn parse_fb2_xml(xml: &str) -> Result<EbookDocument> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    reader.config_mut().check_end_names = false;

    let mut title: Option<String> = None;
    let mut authors: Vec<String> = Vec::new();
    let mut subjects: Vec<String> = Vec::new();
    let mut annotation_html = String::new();
    let mut cover_id: Option<String> = None;
    let mut resources: BTreeMap<String, EbookResource> = BTreeMap::new();
    let mut top_sections: Vec<Fb2Section> = Vec::new();

    // Context tracking
    let mut in_title_info = false;
    let mut in_author = false;
    let mut author_parts: [Option<String>; 4] = [None, None, None, None]; // first, middle, last, nick
    let mut in_annotation = false;
    let mut in_coverpage = false;
    let mut active_meta_field: Option<String> = None;
    let mut meta_buf = String::new();

    let mut in_binary = false;
    let mut binary_id: Option<String> = None;
    let mut binary_mime: String = "application/octet-stream".to_owned();
    let mut binary_b64 = String::new();

    let mut in_body = false;
    let mut body_is_notes = false;
    let mut section_stack: Vec<SectionBuilder> = Vec::new();
    let mut loose_body_html = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Eof) => break,
            Ok(Event::Start(ref e)) => {
                let name = e.name().into_inner().to_ascii_lowercase();
                let local = name.rsplit(':').next().unwrap_or(name.as_str());

                if !in_body && !in_binary {
                    match local {
                        "title-info" => in_title_info = true,
                        "author" if in_title_info => {
                            in_author = true;
                            author_parts = [None, None, None, None];
                        }
                        "annotation" if in_title_info => in_annotation = true,
                        "coverpage" if in_title_info => in_coverpage = true,
                        "book-title" | "genre" if in_title_info => {
                            active_meta_field = Some(local.to_owned());
                            meta_buf.clear();
                        }
                        "first-name" | "middle-name" | "last-name" | "nickname" if in_author => {
                            active_meta_field = Some(local.to_owned());
                            meta_buf.clear();
                        }
                        "p" if in_annotation => annotation_html.push_str("<p>"),
                        "image" if in_coverpage => {
                            if let Some(href) = extract_href_attr(e) {
                                cover_id = Some(href.trim_start_matches('#').to_owned());
                            }
                        }
                        "binary" => {
                            in_binary = true;
                            binary_b64.clear();
                            binary_id = None;
                            binary_mime = "application/octet-stream".to_owned();
                            for attr in e.attributes().flatten() {
                                let k = attr.key.into_inner().to_ascii_lowercase();
                                if let Ok(v) =
                                    attr.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                                {
                                    if k == "id" {
                                        binary_id = Some(v.trim().to_owned());
                                    } else if k == "content-type" {
                                        binary_mime = v.trim().to_owned();
                                    }
                                }
                            }
                        }
                        "body" => {
                            in_body = true;
                            body_is_notes = e.attributes().flatten().any(|a| {
                                a.key.into_inner().eq_ignore_ascii_case("name")
                                    && a.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                                        .is_ok_and(|v| v.eq_ignore_ascii_case("notes"))
                            });
                        }
                        _ => {}
                    }
                } else if in_body {
                    if local == "section" {
                        if section_stack.len() + top_sections.len() >= MAX_SPINE_ITEMS {
                            return Err(EbookError::InvalidFormat {
                                format: "fb2",
                                message: "section count exceeds limit".to_owned(),
                            });
                        }
                        section_stack.push(SectionBuilder::default());
                    } else if let Some(sec) = section_stack.last_mut() {
                        sec.start_tag(local, e);
                    } else if !body_is_notes {
                        append_body_start(&mut loose_body_html, local, e);
                    }
                }
            }
            Ok(Event::Empty(ref e)) => {
                let name = e.name().into_inner().to_ascii_lowercase();
                let local = name.rsplit(':').next().unwrap_or(name.as_str());
                if in_coverpage && local == "image" {
                    if let Some(href) = extract_href_attr(e) {
                        cover_id = Some(href.trim_start_matches('#').to_owned());
                    }
                } else if in_body {
                    if let Some(sec) = section_stack.last_mut() {
                        sec.empty_tag(local, e);
                    }
                }
            }
            Ok(Event::End(ref e)) => {
                let name = e.name().into_inner().to_ascii_lowercase();
                let local = name.rsplit(':').next().unwrap_or(name.as_str());

                if in_binary && local == "binary" {
                    in_binary = false;
                    if let Some(id) = binary_id.take() {
                        let cleaned_b64: String = binary_b64
                            .chars()
                            .filter(|c| !c.is_ascii_whitespace())
                            .collect();
                        if let Ok(decoded) =
                            base64::engine::general_purpose::STANDARD.decode(cleaned_b64)
                        {
                            let mime = sniff_image_mime(&decoded)
                                .map(str::to_owned)
                                .unwrap_or_else(|| binary_mime.clone());
                            resources.insert(
                                id,
                                EbookResource {
                                    mime_type: mime,
                                    bytes: decoded,
                                },
                            );
                        }
                    }
                    continue;
                }

                if in_body {
                    if local == "body" {
                        in_body = false;
                        body_is_notes = false;
                        continue;
                    }
                    if local == "section" {
                        if let Some(done) = section_stack.pop() {
                            let built = done.finish();
                            if let Some(parent) = section_stack.last_mut() {
                                parent.children.push(built);
                            } else if !body_is_notes {
                                top_sections.push(built);
                            }
                        }
                        continue;
                    }
                    if let Some(sec) = section_stack.last_mut() {
                        sec.end_tag(local);
                    } else if !body_is_notes {
                        append_body_end(&mut loose_body_html, local);
                    }
                    continue;
                }

                if active_meta_field.as_deref() == Some(local) {
                    let val = collapse_ascii_whitespace(&meta_buf);
                    if !val.is_empty() {
                        match local {
                            "book-title" => {
                                if title.is_none() {
                                    title = Some(val);
                                }
                            }
                            "genre" => subjects.push(val),
                            "first-name" => author_parts[0] = Some(val),
                            "middle-name" => author_parts[1] = Some(val),
                            "last-name" => author_parts[2] = Some(val),
                            "nickname" => author_parts[3] = Some(val),
                            _ => {}
                        }
                    }
                    active_meta_field = None;
                } else {
                    match local {
                        "title-info" => in_title_info = false,
                        "author" if in_author => {
                            in_author = false;
                            let name_parts: Vec<&str> = author_parts
                                .iter()
                                .take(3)
                                .filter_map(|p| p.as_deref())
                                .collect();
                            let full = if !name_parts.is_empty() {
                                name_parts.join(" ")
                            } else {
                                author_parts[3].clone().unwrap_or_default()
                            };
                            if !full.is_empty() {
                                authors.push(full);
                            }
                        }
                        "annotation" if in_annotation => in_annotation = false,
                        "coverpage" if in_coverpage => in_coverpage = false,
                        "p" if in_annotation => annotation_html.push_str("</p> "),
                        _ => {}
                    }
                }
            }
            Ok(Event::Text(e)) => {
                let text = e.xml10_content();
                if in_binary {
                    binary_b64.push_str(&text);
                } else if in_body {
                    if let Some(sec) = section_stack.last_mut() {
                        sec.push_text(&text);
                    } else if !body_is_notes {
                        loose_body_html.push_str(&escape_html_text(&text));
                    }
                } else if active_meta_field.is_some() {
                    meta_buf.push_str(&text);
                } else if in_annotation {
                    annotation_html.push_str(&escape_html_text(&text));
                }
            }
            Ok(Event::GeneralRef(e)) => {
                let entity: &str = &e;
                if let Some(decoded) = decode_html_entity(entity) {
                    if in_body {
                        if let Some(sec) = section_stack.last_mut() {
                            sec.push_text(&decoded);
                        } else if !body_is_notes {
                            loose_body_html.push_str(&escape_html_text(&decoded));
                        }
                    } else if active_meta_field.is_some() {
                        meta_buf.push_str(&decoded);
                    } else if in_annotation {
                        annotation_html.push_str(&escape_html_text(&decoded));
                    }
                }
            }
            Err(e) => return Err(EbookError::Xml(e.to_string())),
            _ => {}
        }
    }

    let mut chapters: Vec<BookChapter> = Vec::new();
    let mut toc: Vec<TocEntry> = Vec::new();

    for sec in top_sections {
        let entry = flatten_fb2_section(sec, &mut chapters);
        toc.push(entry);
    }

    if chapters.is_empty() && !loose_body_html.trim().is_empty() {
        let sanitized = sanitize_html(&loose_body_html, None);
        let plain = html_to_plain_text(&sanitized);
        let ch_title = title.clone().unwrap_or_else(|| "Chapter 1".to_owned());
        chapters.push(BookChapter {
            index: 0,
            title: ch_title.clone(),
            html: sanitized,
            plain_text: plain,
        });
        toc.push(TocEntry {
            title: ch_title,
            spine_index: Some(0),
            anchor: None,
            children: Vec::new(),
        });
    }

    let description = {
        let plain = html_to_plain_text(&annotation_html);
        if plain.is_empty() {
            None
        } else {
            Some(plain)
        }
    };

    let author = if authors.is_empty() {
        None
    } else {
        Some(authors.join(", "))
    };

    let (cover_bytes, cover_mime) = cover_id
        .as_ref()
        .and_then(|id| resources.get(id))
        .map(|res| (Some(res.bytes.clone()), Some(res.mime_type.clone())))
        .unwrap_or((None, None));

    Ok(EbookDocument {
        metadata: EbookMetadata {
            title,
            author,
            description,
            subjects,
            format: EbookFormat::Fb2,
            page_count: None,
            cover_bytes,
            cover_mime,
        },
        toc,
        chapters,
        resources,
    })
}

fn flatten_fb2_section(sec: Fb2Section, chapters: &mut Vec<BookChapter>) -> TocEntry {
    let idx = chapters.len();
    let title = if sec.title.is_empty() {
        format!("Section {}", idx + 1)
    } else {
        sec.title
    };
    let sanitized = sanitize_html(&sec.html, None);
    let plain = html_to_plain_text(&sanitized);
    chapters.push(BookChapter {
        index: idx,
        title: title.clone(),
        html: sanitized,
        plain_text: plain,
    });
    let mut children = Vec::with_capacity(sec.children.len());
    for child in sec.children {
        children.push(flatten_fb2_section(child, chapters));
    }
    TocEntry {
        title,
        spine_index: Some(idx),
        anchor: None,
        children,
    }
}

#[derive(Default)]
struct SectionBuilder {
    html: String,
    title_buf: String,
    in_title: usize,
    in_poem: usize,
    in_epigraph: usize,
    children: Vec<Fb2Section>,
}

impl SectionBuilder {
    fn start_tag(&mut self, local: &str, e: &quick_xml::events::BytesStart<'_>) {
        match local {
            "title" => {
                self.in_title = self.in_title.saturating_add(1);
                if self.in_poem > 0 {
                    self.html.push_str("<h3 class=\"fb2-poem-title\">");
                } else {
                    self.html.push_str("<h1>");
                }
            }
            "subtitle" => self.html.push_str("<h2>"),
            "p" => {
                if self.in_title == 0 {
                    self.html.push_str("<p>");
                } else if !self.title_buf.is_empty() && !self.title_buf.ends_with(' ') {
                    self.title_buf.push(' ');
                }
            }
            "epigraph" => {
                self.in_epigraph = self.in_epigraph.saturating_add(1);
                self.html.push_str("<blockquote class=\"fb2-epigraph\">");
            }
            "cite" => self.html.push_str("<blockquote class=\"fb2-cite\">"),
            "poem" => {
                self.in_poem = self.in_poem.saturating_add(1);
                self.html.push_str("<div class=\"fb2-poem\">");
            }
            "stanza" => self.html.push_str("<div class=\"fb2-stanza\">"),
            "v" => self.html.push_str("<p class=\"fb2-verse\">"),
            "text-author" => self.html.push_str("<p class=\"fb2-author\"><em>"),
            "emphasis" => self.html.push_str("<em>"),
            "strong" => self.html.push_str("<strong>"),
            "strikethrough" => self.html.push_str("<del>"),
            "code" => self.html.push_str("<code>"),
            "sup" => self.html.push_str("<sup>"),
            "sub" => self.html.push_str("<sub>"),
            "a" => {
                if let Some(href) = extract_href_attr(e) {
                    self.html.push_str("<a href=\"");
                    self.html.push_str(&escape_html_attr(&href));
                    self.html.push_str("\">");
                } else {
                    self.html.push_str("<a>");
                }
            }
            "image" => self.emit_image(e),
            "empty-line" => self.html.push_str("<br />"),
            _ => {}
        }
    }

    fn empty_tag(&mut self, local: &str, e: &quick_xml::events::BytesStart<'_>) {
        match local {
            "empty-line" => self.html.push_str("<br />"),
            "image" => self.emit_image(e),
            _ => {}
        }
    }

    fn end_tag(&mut self, local: &str) {
        match local {
            "title" => {
                self.in_title = self.in_title.saturating_sub(1);
                if self.in_poem > 0 {
                    self.html.push_str("</h3>");
                } else {
                    self.html.push_str("</h1>");
                }
            }
            "subtitle" => self.html.push_str("</h2>"),
            "p" => {
                if self.in_title == 0 {
                    self.html.push_str("</p>");
                }
            }
            "epigraph" => {
                self.in_epigraph = self.in_epigraph.saturating_sub(1);
                self.html.push_str("</blockquote>");
            }
            "cite" => self.html.push_str("</blockquote>"),
            "poem" => {
                self.in_poem = self.in_poem.saturating_sub(1);
                self.html.push_str("</div>");
            }
            "stanza" => self.html.push_str("</div>"),
            "v" => self.html.push_str("</p>"),
            "text-author" => self.html.push_str("</em></p>"),
            "emphasis" => self.html.push_str("</em>"),
            "strong" => self.html.push_str("</strong>"),
            "strikethrough" => self.html.push_str("</del>"),
            "code" => self.html.push_str("</code>"),
            "sup" => self.html.push_str("</sup>"),
            "sub" => self.html.push_str("</sub>"),
            "a" => self.html.push_str("</a>"),
            _ => {}
        }
    }

    fn push_text(&mut self, text: &str) {
        if self.in_title > 0 && self.in_poem == 0 {
            self.title_buf.push_str(text);
        }
        self.html.push_str(&escape_html_text(text));
    }

    fn emit_image(&mut self, e: &quick_xml::events::BytesStart<'_>) {
        if let Some(href) = extract_href_attr(e) {
            let id = href.trim_start_matches('#');
            self.html.push_str("<img src=\"");
            self.html.push_str(&escape_html_attr(id));
            self.html.push_str("\" alt=\"\" />");
        }
    }

    fn finish(self) -> Fb2Section {
        Fb2Section {
            title: collapse_ascii_whitespace(&self.title_buf),
            html: self.html,
            children: self.children,
        }
    }
}

fn append_body_start(out: &mut String, local: &str, e: &quick_xml::events::BytesStart<'_>) {
    match local {
        "p" => out.push_str("<p>"),
        "title" => out.push_str("<h1>"),
        "subtitle" => out.push_str("<h2>"),
        "image" => {
            if let Some(href) = extract_href_attr(e) {
                let id = href.trim_start_matches('#');
                out.push_str("<img src=\"");
                out.push_str(&escape_html_attr(id));
                out.push_str("\" alt=\"\" />");
            }
        }
        _ => {}
    }
}

fn append_body_end(out: &mut String, local: &str) {
    match local {
        "p" => out.push_str("</p>"),
        "title" => out.push_str("</h1>"),
        "subtitle" => out.push_str("</h2>"),
        _ => {}
    }
}

fn extract_href_attr(e: &quick_xml::events::BytesStart<'_>) -> Option<String> {
    for attr in e.attributes().flatten() {
        let k = attr.key.into_inner().to_ascii_lowercase();
        let local = k.rsplit(':').next().unwrap_or(k.as_str());
        if local == "href" {
            if let Ok(v) = attr.normalized_value(quick_xml::XmlVersion::Implicit1_0) {
                let trimmed = v.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_owned());
                }
            }
        }
    }
    None
}
