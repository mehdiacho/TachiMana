use crate::model::{
    BookChapter, EbookClassification, EbookDocument, EbookError, EbookFormat, EbookMetadata,
    EbookResource, Result, TocEntry, MAX_BOOK_BYTES, MAX_ENTRY_BYTES, MAX_SPINE_ITEMS,
};
use crate::sanitize::{
    classify_spine_items, collapse_ascii_whitespace, decode_html_entity, extract_heading_or_title,
    guess_mime_from_path, html_to_plain_text, normalize_archive_path, read_bounded,
    resolve_relative_path, sanitize_html, sniff_image_mime, split_href,
};
use quick_xml::events::Event;
use quick_xml::Reader;
use std::collections::{BTreeMap, HashMap};
use std::io::{Cursor, Read, Seek};
use zip::ZipArchive;

#[derive(Debug, Clone)]
struct ManifestItem {
    id: String,
    href: String,
    media_type: String,
    properties: Vec<String>,
}

pub fn parse_epub_bytes(bytes: &[u8]) -> Result<EbookDocument> {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    if len > MAX_BOOK_BYTES {
        return Err(EbookError::TooLarge {
            size: len,
            limit: MAX_BOOK_BYTES,
        });
    }
    parse_epub_reader(Cursor::new(bytes))
}

pub fn classify_epub_bytes(bytes: &[u8]) -> Result<EbookClassification> {
    let doc = parse_epub_bytes(bytes)?;
    Ok(classify_epub_document(&doc))
}

pub fn classify_epub_document(doc: &EbookDocument) -> EbookClassification {
    classify_spine_items(
        doc.chapters
            .iter()
            .map(|c| (c.html.as_str(), c.plain_text.as_str())),
    )
}

pub fn parse_epub_reader<R: Read + Seek>(reader: R) -> Result<EbookDocument> {
    let mut zip = ZipArchive::new(reader)?;

    // Build normalized entry-name -> original-name lookup and validate all entry names against zip-slip.
    let mut raw_names: Vec<String> = Vec::new();
    for name in zip.file_names().flatten() {
        raw_names.push(name.into_owned());
    }

    let mut path_map: HashMap<String, String> = HashMap::new();
    for raw in &raw_names {
        if raw.ends_with('/') || raw.ends_with('\\') {
            continue;
        }
        let norm =
            normalize_archive_path(raw).ok_or_else(|| EbookError::UnsafePath(raw.clone()))?;
        if norm.eq_ignore_ascii_case("META-INF/encryption.xml") {
            return Err(EbookError::DrmProtected);
        }
        path_map
            .entry(norm.to_ascii_lowercase())
            .or_insert_with(|| raw.clone());
    }

    let opf_path = resolve_opf_path(&mut zip, &path_map)?;
    let opf_bytes = read_entry_by_norm(&mut zip, &path_map, &opf_path)?;
    let opf_xml = String::from_utf8_lossy(&opf_bytes).into_owned();

    let parsed_opf = parse_opf(&opf_xml, &opf_path)?;

    if parsed_opf.spine_idrefs.len() > MAX_SPINE_ITEMS {
        return Err(EbookError::InvalidFormat {
            format: "epub",
            message: format!(
                "spine item count {} exceeds maximum {}",
                parsed_opf.spine_idrefs.len(),
                MAX_SPINE_ITEMS
            ),
        });
    }

    let mut manifest_by_id: HashMap<String, ManifestItem> = HashMap::new();
    for item in &parsed_opf.manifest {
        manifest_by_id.insert(item.id.clone(), item.clone());
    }

    let mut spine_paths: Vec<String> = Vec::new();
    let mut spine_index_by_path: HashMap<String, usize> = HashMap::new();
    for idref in &parsed_opf.spine_idrefs {
        if let Some(item) = manifest_by_id.get(idref) {
            let idx = spine_paths.len();
            spine_index_by_path
                .entry(item.href.to_ascii_lowercase())
                .or_insert(idx);
            spine_paths.push(item.href.clone());
        }
    }

    // Parse ToC: prefer EPUB3 nav.xhtml, fall back to EPUB2 NCX.
    let mut toc: Vec<TocEntry> = Vec::new();
    if let Some(nav_item) = parsed_opf
        .manifest
        .iter()
        .find(|i| i.properties.iter().any(|p| p == "nav"))
    {
        if let Ok(nav_bytes) = read_entry_by_norm(&mut zip, &path_map, &nav_item.href) {
            let nav_html = String::from_utf8_lossy(&nav_bytes);
            toc = parse_nav_xhtml(&nav_html, &nav_item.href, &spine_index_by_path);
        }
    }
    if toc.is_empty() {
        let ncx_item = parsed_opf
            .spine_toc_id
            .as_ref()
            .and_then(|id| manifest_by_id.get(id))
            .or_else(|| {
                parsed_opf.manifest.iter().find(|i| {
                    i.media_type
                        .eq_ignore_ascii_case("application/x-dtbncx+xml")
                })
            });
        if let Some(ncx) = ncx_item {
            if let Ok(ncx_bytes) = read_entry_by_norm(&mut zip, &path_map, &ncx.href) {
                let ncx_xml = String::from_utf8_lossy(&ncx_bytes);
                toc = parse_ncx(&ncx_xml, &ncx.href, &spine_index_by_path);
            }
        }
    }

    let mut toc_title_by_spine: HashMap<usize, String> = HashMap::new();
    collect_toc_titles(&toc, &mut toc_title_by_spine);

    // Parse spine chapters.
    let mut chapters: Vec<BookChapter> = Vec::with_capacity(spine_paths.len());
    for (idx, spine_path) in spine_paths.iter().enumerate() {
        let raw = match read_entry_by_norm(&mut zip, &path_map, spine_path) {
            Ok(b) => b,
            Err(EbookError::InvalidFormat { .. }) => continue,
            Err(e) => return Err(e),
        };
        let raw_html = String::from_utf8_lossy(&raw).into_owned();
        let rewrite = |tag: &str, url: &str| -> String {
            let trimmed = url.trim();
            if trimmed.is_empty()
                || trimmed.starts_with('#')
                || trimmed.starts_with("http://")
                || trimmed.starts_with("https://")
                || trimmed.starts_with("data:")
                || trimmed.starts_with("mailto:")
            {
                return trimmed.to_owned();
            }
            if tag == "a" {
                let (path_part, frag) = split_href(trimmed);
                if let Some(resolved) = resolve_relative_path(spine_path, path_part) {
                    if let Some(target_idx) =
                        spine_index_by_path.get(&resolved.to_ascii_lowercase())
                    {
                        return match frag {
                            Some(f) => format!("#spine-{target_idx}:{f}"),
                            None => format!("#spine-{target_idx}"),
                        };
                    }
                    return resolved;
                }
            }
            resolve_relative_path(spine_path, trimmed).unwrap_or_else(|| trimmed.to_owned())
        };
        let sanitized = sanitize_html(&raw_html, Some(&rewrite));
        let plain = html_to_plain_text(&sanitized);
        let title = toc_title_by_spine
            .get(&idx)
            .cloned()
            .or_else(|| extract_heading_or_title(&sanitized))
            .unwrap_or_else(|| format!("Chapter {}", idx + 1));

        chapters.push(BookChapter {
            index: idx,
            title,
            html: sanitized,
            plain_text: plain,
        });
    }

    if toc.is_empty() {
        toc = chapters
            .iter()
            .map(|c| TocEntry {
                title: c.title.clone(),
                spine_index: Some(c.index),
                anchor: None,
                children: Vec::new(),
            })
            .collect();
    }

    // Collect non-spine resources.
    let mut resources: BTreeMap<String, EbookResource> = BTreeMap::new();
    for item in &parsed_opf.manifest {
        if spine_index_by_path.contains_key(&item.href.to_ascii_lowercase()) {
            continue;
        }
        if let Ok(bytes) = read_entry_by_norm(&mut zip, &path_map, &item.href) {
            let mime = if item.media_type.trim().is_empty() {
                guess_mime_from_path(&item.href).to_owned()
            } else {
                item.media_type.clone()
            };
            resources.insert(
                item.href.clone(),
                EbookResource {
                    mime_type: mime,
                    bytes,
                },
            );
        }
    }

    // Resolve cover bytes + mime.
    let (cover_bytes, cover_mime) = resolve_cover(
        &parsed_opf,
        &manifest_by_id,
        &resources,
        &mut zip,
        &path_map,
    );

    Ok(EbookDocument {
        metadata: EbookMetadata {
            title: parsed_opf.title,
            author: parsed_opf.author,
            description: parsed_opf.description,
            subjects: parsed_opf.subjects,
            format: EbookFormat::Epub,
            page_count: None,
            cover_bytes,
            cover_mime,
        },
        toc,
        chapters,
        resources,
    })
}

fn resolve_cover<R: Read + Seek>(
    opf: &ParsedOpf,
    manifest_by_id: &HashMap<String, ManifestItem>,
    resources: &BTreeMap<String, EbookResource>,
    zip: &mut ZipArchive<R>,
    path_map: &HashMap<String, String>,
) -> (Option<Vec<u8>>, Option<String>) {
    let cover_item = opf
        .manifest
        .iter()
        .find(|i| i.properties.iter().any(|p| p == "cover-image"))
        .or_else(|| {
            opf.cover_meta_id
                .as_ref()
                .and_then(|id| manifest_by_id.get(id))
        })
        .or_else(|| {
            opf.manifest.iter().find(|i| {
                i.media_type.starts_with("image/")
                    && (i.id.eq_ignore_ascii_case("cover")
                        || i.id.eq_ignore_ascii_case("cover-image"))
            })
        });

    if let Some(item) = cover_item {
        if let Some(res) = resources.get(&item.href) {
            return (Some(res.bytes.clone()), Some(res.mime_type.clone()));
        }
        if let Ok(bytes) = read_entry_by_norm(zip, path_map, &item.href) {
            let mime = sniff_image_mime(&bytes)
                .map(str::to_owned)
                .unwrap_or_else(|| item.media_type.clone());
            return (Some(bytes), Some(mime));
        }
    }
    (None, None)
}

fn read_entry_by_norm<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    path_map: &HashMap<String, String>,
    norm_path: &str,
) -> Result<Vec<u8>> {
    let raw_name = path_map
        .get(&norm_path.to_ascii_lowercase())
        .ok_or_else(|| EbookError::InvalidFormat {
            format: "epub",
            message: format!("missing archive entry: {norm_path}"),
        })?;
    let entry = zip.by_name(raw_name)?;
    let declared = entry.size();
    if declared > MAX_ENTRY_BYTES {
        return Err(EbookError::EntryTooLarge {
            name: norm_path.to_owned(),
            size: declared,
            limit: MAX_ENTRY_BYTES,
        });
    }
    match read_bounded(entry, MAX_ENTRY_BYTES) {
        Ok(Ok(bytes)) => Ok(bytes),
        Ok(Err(actual)) => Err(EbookError::EntryTooLarge {
            name: norm_path.to_owned(),
            size: actual,
            limit: MAX_ENTRY_BYTES,
        }),
        Err(e) => Err(EbookError::InvalidFormat {
            format: "epub",
            message: format!("failed reading entry {norm_path}: {e}"),
        }),
    }
}

fn resolve_opf_path<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    path_map: &HashMap<String, String>,
) -> Result<String> {
    if let Ok(container_bytes) = read_entry_by_norm(zip, path_map, "META-INF/container.xml") {
        let container_xml = String::from_utf8_lossy(&container_bytes);
        let mut reader = Reader::from_str(&container_xml);
        reader.config_mut().trim_text(true);
        loop {
            match reader.read_event() {
                Ok(Event::Eof) => break,
                Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => {
                    let name = e.name().into_inner().to_ascii_lowercase();
                    let local = name.rsplit(':').next().unwrap_or(name.as_str());
                    if local == "rootfile" {
                        for attr in e.attributes().flatten() {
                            let k = attr.key.into_inner().to_ascii_lowercase();
                            if k == "full-path" {
                                if let Ok(v) =
                                    attr.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                                {
                                    if let Some(norm) = normalize_archive_path(&v) {
                                        return Ok(norm);
                                    }
                                    return Err(EbookError::UnsafePath(v.into_owned()));
                                }
                            }
                        }
                    }
                }
                Err(e) => return Err(EbookError::Xml(e.to_string())),
                _ => {}
            }
        }
    }

    if path_map.contains_key("oebps/content.opf") {
        return Ok("OEBPS/content.opf".to_owned());
    }
    if let Some((norm, _)) = path_map.iter().find(|(k, _)| k.ends_with(".opf")) {
        return Ok(norm.clone());
    }
    Err(EbookError::InvalidFormat {
        format: "epub",
        message: "no OPF package document found".to_owned(),
    })
}

struct ParsedOpf {
    title: Option<String>,
    author: Option<String>,
    description: Option<String>,
    subjects: Vec<String>,
    cover_meta_id: Option<String>,
    manifest: Vec<ManifestItem>,
    spine_idrefs: Vec<String>,
    spine_toc_id: Option<String>,
}

fn parse_opf(xml: &str, opf_path: &str) -> Result<ParsedOpf> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);

    let mut title: Option<String> = None;
    let mut authors: Vec<String> = Vec::new();
    let mut description: Option<String> = None;
    let mut subjects: Vec<String> = Vec::new();
    let mut cover_meta_id: Option<String> = None;
    let mut manifest: Vec<ManifestItem> = Vec::new();
    let mut spine_idrefs: Vec<String> = Vec::new();
    let mut spine_toc_id: Option<String> = None;

    let mut active_meta_tag: Option<String> = None;
    let mut text_buf = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Eof) => break,
            Ok(Event::Start(ref e)) => {
                let name = e.name().into_inner().to_ascii_lowercase();
                let local = name.rsplit(':').next().unwrap_or(name.as_str());
                match local {
                    "title" | "creator" | "description" | "subject" => {
                        active_meta_tag = Some(local.to_owned());
                        text_buf.clear();
                    }
                    "spine" => {
                        for attr in e.attributes().flatten() {
                            let k = attr.key.into_inner().to_ascii_lowercase();
                            if k == "toc" {
                                if let Ok(v) =
                                    attr.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                                {
                                    let t = v.trim();
                                    if !t.is_empty() {
                                        spine_toc_id = Some(t.to_owned());
                                    }
                                }
                            }
                        }
                    }
                    "meta" => handle_opf_meta(e, &mut cover_meta_id),
                    "item" => handle_opf_item(e, opf_path, &mut manifest)?,
                    "itemref" => handle_opf_itemref(e, &mut spine_idrefs),
                    _ => {}
                }
            }
            Ok(Event::Empty(ref e)) => {
                let name = e.name().into_inner().to_ascii_lowercase();
                let local = name.rsplit(':').next().unwrap_or(name.as_str());
                match local {
                    "meta" => handle_opf_meta(e, &mut cover_meta_id),
                    "item" => handle_opf_item(e, opf_path, &mut manifest)?,
                    "itemref" => handle_opf_itemref(e, &mut spine_idrefs),
                    _ => {}
                }
            }
            Ok(Event::End(ref e)) => {
                let name = e.name().into_inner().to_ascii_lowercase();
                let local = name.rsplit(':').next().unwrap_or(name.as_str());
                if active_meta_tag.as_deref() == Some(local) {
                    let val = collapse_ascii_whitespace(&text_buf);
                    if !val.is_empty() {
                        match local {
                            "title" => {
                                if title.is_none() {
                                    title = Some(val);
                                }
                            }
                            "creator" => authors.push(val),
                            "description" => {
                                if description.is_none() {
                                    description = Some(val);
                                }
                            }
                            "subject" => subjects.push(val),
                            _ => {}
                        }
                    }
                    active_meta_tag = None;
                }
            }
            Ok(Event::Text(e)) if active_meta_tag.is_some() => {
                text_buf.push_str(&e.xml10_content());
            }
            Ok(Event::GeneralRef(e)) if active_meta_tag.is_some() => {
                let entity: &str = &e;
                if let Some(decoded) = decode_html_entity(entity) {
                    text_buf.push_str(&decoded);
                }
            }
            Ok(Event::CData(e)) if active_meta_tag.is_some() => {
                let s: &str = &e;
                text_buf.push_str(s);
            }
            Err(e) => return Err(EbookError::Xml(e.to_string())),
            _ => {}
        }
    }

    let author = if authors.is_empty() {
        None
    } else {
        Some(authors.join(", "))
    };

    Ok(ParsedOpf {
        title,
        author,
        description,
        subjects,
        cover_meta_id,
        manifest,
        spine_idrefs,
        spine_toc_id,
    })
}

fn handle_opf_meta(e: &quick_xml::events::BytesStart<'_>, cover_meta_id: &mut Option<String>) {
    let mut name_val: Option<String> = None;
    let mut content_val: Option<String> = None;
    for attr in e.attributes().flatten() {
        let k = attr.key.into_inner().to_ascii_lowercase();
        if let Ok(v) = attr.normalized_value(quick_xml::XmlVersion::Implicit1_0) {
            if k == "name" {
                name_val = Some(v.trim().to_ascii_lowercase());
            } else if k == "content" {
                content_val = Some(v.trim().to_owned());
            }
        }
    }
    if name_val.as_deref() == Some("cover") {
        if let Some(c) = content_val {
            if !c.is_empty() {
                *cover_meta_id = Some(c);
            }
        }
    }
}

fn handle_opf_item(
    e: &quick_xml::events::BytesStart<'_>,
    opf_path: &str,
    manifest: &mut Vec<ManifestItem>,
) -> Result<()> {
    let mut id: Option<String> = None;
    let mut href: Option<String> = None;
    let mut media_type = String::new();
    let mut properties: Vec<String> = Vec::new();
    for attr in e.attributes().flatten() {
        let k = attr.key.into_inner().to_ascii_lowercase();
        if let Ok(v) = attr.normalized_value(quick_xml::XmlVersion::Implicit1_0) {
            match k.as_str() {
                "id" => id = Some(v.trim().to_owned()),
                "href" => href = Some(v.trim().to_owned()),
                "media-type" => media_type = v.trim().to_owned(),
                "properties" => {
                    properties = v
                        .split_whitespace()
                        .map(|s| s.to_ascii_lowercase())
                        .collect();
                }
                _ => {}
            }
        }
    }
    if let (Some(id), Some(raw_href)) = (id, href) {
        let resolved = resolve_relative_path(opf_path, &raw_href)
            .ok_or_else(|| EbookError::UnsafePath(raw_href.clone()))?;
        manifest.push(ManifestItem {
            id,
            href: resolved,
            media_type,
            properties,
        });
    }
    Ok(())
}

fn handle_opf_itemref(e: &quick_xml::events::BytesStart<'_>, spine_idrefs: &mut Vec<String>) {
    for attr in e.attributes().flatten() {
        let k = attr.key.into_inner().to_ascii_lowercase();
        if k == "idref" {
            if let Ok(v) = attr.normalized_value(quick_xml::XmlVersion::Implicit1_0) {
                let t = v.trim();
                if !t.is_empty() {
                    spine_idrefs.push(t.to_owned());
                }
            }
        }
    }
}

fn parse_nav_xhtml(
    html: &str,
    nav_path: &str,
    spine_index_by_path: &HashMap<String, usize>,
) -> Vec<TocEntry> {
    let mut reader = Reader::from_str(html);
    reader.config_mut().check_end_names = false;

    let mut in_toc_nav = false;
    let mut nav_depth: usize = 0;
    let mut li_stack: Vec<TocEntry> = Vec::new();
    let mut root: Vec<TocEntry> = Vec::new();
    let mut in_anchor = false;
    let mut current_href: Option<String> = None;
    let mut anchor_text = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Eof) | Err(_) => break,
            Ok(Event::Start(ref e)) => {
                let name = e.name().into_inner().to_ascii_lowercase();
                let local = name.rsplit(':').next().unwrap_or(name.as_str());
                if !in_toc_nav && local == "nav" {
                    let mut is_toc = false;
                    let mut has_type = false;
                    for attr in e.attributes().flatten() {
                        let k = attr.key.into_inner().to_ascii_lowercase();
                        if k.ends_with("type") || k == "id" || k == "role" {
                            has_type = true;
                            if let Ok(v) = attr.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                            {
                                if v.to_ascii_lowercase().contains("toc") {
                                    is_toc = true;
                                }
                            }
                        }
                    }
                    if is_toc || !has_type {
                        in_toc_nav = true;
                        nav_depth = 1;
                    }
                    continue;
                }
                if !in_toc_nav {
                    continue;
                }
                nav_depth = nav_depth.saturating_add(1);
                if local == "li" {
                    li_stack.push(TocEntry {
                        title: String::new(),
                        spine_index: None,
                        anchor: None,
                        children: Vec::new(),
                    });
                } else if local == "a" && !li_stack.is_empty() {
                    in_anchor = true;
                    anchor_text.clear();
                    current_href = e
                        .attributes()
                        .flatten()
                        .find(|a| a.key.into_inner().eq_ignore_ascii_case("href"))
                        .and_then(|a| a.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok())
                        .map(|v| v.trim().to_owned());
                }
            }
            Ok(Event::End(ref e)) => {
                if !in_toc_nav {
                    continue;
                }
                let name = e.name().into_inner().to_ascii_lowercase();
                let local = name.rsplit(':').next().unwrap_or(name.as_str());
                if local == "a" && in_anchor {
                    in_anchor = false;
                    if let Some(top) = li_stack.last_mut() {
                        if top.title.is_empty() {
                            top.title = collapse_ascii_whitespace(&anchor_text);
                            if let Some(href) = current_href.take() {
                                let (path_part, frag) = split_href(&href);
                                let resolved = resolve_relative_path(nav_path, path_part);
                                top.spine_index = resolved.and_then(|p| {
                                    spine_index_by_path.get(&p.to_ascii_lowercase()).copied()
                                });
                                top.anchor = frag;
                            }
                        }
                    }
                } else if local == "li" {
                    if let Some(done) = li_stack.pop() {
                        if !done.title.is_empty() || !done.children.is_empty() {
                            if let Some(parent) = li_stack.last_mut() {
                                parent.children.push(done);
                            } else {
                                root.push(done);
                            }
                        }
                    }
                }
                nav_depth = nav_depth.saturating_sub(1);
                if nav_depth == 0 {
                    break;
                }
            }
            Ok(Event::Text(e)) if in_toc_nav && in_anchor => {
                anchor_text.push_str(&e.xml10_content());
            }
            Ok(Event::GeneralRef(e)) if in_toc_nav && in_anchor => {
                let entity: &str = &e;
                if let Some(decoded) = decode_html_entity(entity) {
                    anchor_text.push_str(&decoded);
                }
            }
            _ => {}
        }
    }
    root
}

fn parse_ncx(
    xml: &str,
    ncx_path: &str,
    spine_index_by_path: &HashMap<String, usize>,
) -> Vec<TocEntry> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().check_end_names = false;

    let mut stack: Vec<TocEntry> = Vec::new();
    let mut root: Vec<TocEntry> = Vec::new();
    let mut in_text = false;
    let mut text_buf = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Eof) | Err(_) => break,
            Ok(Event::Start(ref e)) => {
                let name = e.name().into_inner().to_ascii_lowercase();
                let local = name.rsplit(':').next().unwrap_or(name.as_str());
                if local == "navpoint" {
                    stack.push(TocEntry {
                        title: String::new(),
                        spine_index: None,
                        anchor: None,
                        children: Vec::new(),
                    });
                } else if local == "text" && !stack.is_empty() {
                    in_text = true;
                    text_buf.clear();
                } else if local == "content" {
                    apply_ncx_content(e, ncx_path, spine_index_by_path, &mut stack);
                }
            }
            Ok(Event::Empty(ref e)) => {
                let name = e.name().into_inner().to_ascii_lowercase();
                let local = name.rsplit(':').next().unwrap_or(name.as_str());
                if local == "content" {
                    apply_ncx_content(e, ncx_path, spine_index_by_path, &mut stack);
                }
            }
            Ok(Event::End(ref e)) => {
                let name = e.name().into_inner().to_ascii_lowercase();
                let local = name.rsplit(':').next().unwrap_or(name.as_str());
                if local == "text" && in_text {
                    in_text = false;
                    if let Some(top) = stack.last_mut() {
                        if top.title.is_empty() {
                            top.title = collapse_ascii_whitespace(&text_buf);
                        }
                    }
                } else if local == "navpoint" {
                    if let Some(done) = stack.pop() {
                        if !done.title.is_empty() || !done.children.is_empty() {
                            if let Some(parent) = stack.last_mut() {
                                parent.children.push(done);
                            } else {
                                root.push(done);
                            }
                        }
                    }
                }
            }
            Ok(Event::Text(e)) if in_text => {
                text_buf.push_str(&e.xml10_content());
            }
            Ok(Event::GeneralRef(e)) if in_text => {
                let entity: &str = &e;
                if let Some(decoded) = decode_html_entity(entity) {
                    text_buf.push_str(&decoded);
                }
            }
            _ => {}
        }
    }
    root
}

fn apply_ncx_content(
    e: &quick_xml::events::BytesStart<'_>,
    ncx_path: &str,
    spine_index_by_path: &HashMap<String, usize>,
    stack: &mut [TocEntry],
) {
    if let Some(top) = stack.last_mut() {
        if let Some(src) = e
            .attributes()
            .flatten()
            .find(|a| a.key.into_inner().eq_ignore_ascii_case("src"))
            .and_then(|a| a.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok())
        {
            let (path_part, frag) = split_href(src.trim());
            let resolved = resolve_relative_path(ncx_path, path_part);
            top.spine_index =
                resolved.and_then(|p| spine_index_by_path.get(&p.to_ascii_lowercase()).copied());
            top.anchor = frag;
        }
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
