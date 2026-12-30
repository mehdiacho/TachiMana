use crate::model::EbookClassification;
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use std::io::Read;

/// Normalize a relative or archive-internal path and reject path traversal (`..`, absolute, drive prefix, NUL).
pub fn normalize_archive_path(raw: &str) -> Option<String> {
    if raw.contains('\0') {
        return None;
    }
    let replaced = raw.replace('\\', "/");
    let stripped = replaced.split(['#', '?']).next().unwrap_or("");
    if stripped.starts_with('/') {
        return None;
    }
    // Reject Windows drive prefixes such as `C:foo` or `C:/foo`.
    let bytes = stripped.as_bytes();
    if bytes.len() >= 2
        && bytes.get(1) == Some(&b':')
        && bytes.first().is_some_and(u8::is_ascii_alphabetic)
    {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for seg in stripped.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return None;
        }
        parts.push(seg);
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

/// Resolve a relative href/src against a base archive file path (e.g., `OEBPS/text/ch1.xhtml` + `../images/a.png` -> `OEBPS/images/a.png`).
pub fn resolve_relative_path(base_file: &str, rel: &str) -> Option<String> {
    let trimmed = rel.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return None;
    }
    let no_frag = trimmed.split(['#', '?']).next().unwrap_or("");
    if no_frag.is_empty() {
        return normalize_archive_path(base_file);
    }
    let replaced = no_frag.replace('\\', "/");
    if replaced.starts_with('/') {
        return None;
    }
    let bytes = replaced.as_bytes();
    if bytes.len() >= 2
        && bytes.get(1) == Some(&b':')
        && bytes.first().is_some_and(u8::is_ascii_alphabetic)
    {
        return None;
    }
    let mut stack: Vec<&str> = Vec::new();
    let base_normalized = base_file.replace('\\', "/");
    if let Some(parent) = base_normalized.rsplit_once('/').map(|(p, _)| p) {
        for seg in parent.split('/') {
            if !seg.is_empty() && seg != "." && seg != ".." {
                stack.push(seg);
            }
        }
    }
    for seg in replaced.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            stack.pop()?;
        } else {
            stack.push(seg);
        }
    }
    if stack.is_empty() {
        None
    } else {
        Some(stack.join("/"))
    }
}

/// Split `href#anchor` into `(Option<path>, Option<anchor>)`.
pub fn split_href(raw: &str) -> (&str, Option<String>) {
    match raw.split_once('#') {
        Some((p, frag)) => (
            p,
            if frag.trim().is_empty() {
                None
            } else {
                Some(frag.trim().to_owned())
            },
        ),
        None => (raw, None),
    }
}

/// Read up to `limit` bytes from a reader; returns `None` if it exceeds `limit`.
pub fn read_bounded<R: Read>(
    reader: R,
    limit: u64,
) -> std::io::Result<std::result::Result<Vec<u8>, u64>> {
    let mut buf = Vec::new();
    let mut limited = reader.take(limit.saturating_add(1));
    limited.read_to_end(&mut buf)?;
    let len = u64::try_from(buf.len()).unwrap_or(u64::MAX);
    if len > limit {
        Ok(Err(len))
    } else {
        Ok(Ok(buf))
    }
}

pub fn sniff_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12
        && bytes.get(0..4) == Some(b"RIFF")
        && bytes.get(8..12) == Some(b"WEBP")
    {
        Some("image/webp")
    } else {
        None
    }
}

pub fn guess_mime_from_path(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    let ext = lower.rsplit('.').next().unwrap_or("");
    match ext {
        "xhtml" | "html" | "htm" => "application/xhtml+xml",
        "css" => "text/css",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "otf" => "font/otf",
        "ttf" => "font/ttf",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ncx" => "application/x-dtbncx+xml",
        "xml" => "application/xml",
        _ => "application/octet-stream",
    }
}

pub fn escape_html_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

pub fn escape_html_attr(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

pub type UrlRewriter<'a> = &'a dyn Fn(&str, &str) -> String;

/// Sanitize untrusted HTML/XHTML:
/// - Strip `<script>`, `<iframe>`, `<object>`, `<embed>`, `<applet>`, `<form>`, `<base>` and their subtrees.
/// - Strip `<meta http-equiv="refresh" ...>`.
/// - Strip all `on*` event handler attributes.
/// - Strip `javascript:`, `vbscript:`, and unsafe `data:` URLs (allowing `data:image/*`).
/// - Optionally rewrite relative resource links (`src`, `xlink:href`, `href` stylesheet/local) via `rewrite_url`.
pub fn sanitize_html(html: &str, rewrite_url: Option<UrlRewriter<'_>>) -> String {
    let mut reader = Reader::from_str(html);
    reader.config_mut().check_end_names = false;
    reader.config_mut().trim_text(false);

    let mut out = String::with_capacity(html.len());
    let mut skip_depth: usize = 0;

    loop {
        match reader.read_event() {
            Ok(Event::Eof) => break,
            Ok(Event::Start(ref e)) => {
                let tag = e.name().into_inner().to_ascii_lowercase();
                if skip_depth > 0 {
                    skip_depth = skip_depth.saturating_add(1);
                    continue;
                }
                if is_blocked_container_tag(&tag) {
                    skip_depth = 1;
                    continue;
                }
                if is_blocked_void_tag(e, &tag) {
                    continue;
                }
                write_sanitized_tag(&mut out, e, &tag, false, rewrite_url);
            }
            Ok(Event::Empty(ref e)) => {
                if skip_depth > 0 {
                    continue;
                }
                let tag = e.name().into_inner().to_ascii_lowercase();
                if is_blocked_container_tag(&tag) || is_blocked_void_tag(e, &tag) {
                    continue;
                }
                write_sanitized_tag(&mut out, e, &tag, true, rewrite_url);
            }
            Ok(Event::End(ref e)) => {
                let tag_raw = e.name().into_inner();
                let tag = tag_raw.to_ascii_lowercase();
                if skip_depth > 0 {
                    skip_depth = skip_depth.saturating_sub(1);
                    continue;
                }
                if is_blocked_container_tag(&tag) {
                    continue;
                }
                out.push_str("</");
                out.push_str(tag_raw);
                out.push('>');
            }
            Ok(Event::Text(e)) => {
                if skip_depth == 0 {
                    let text = e.xml10_content();
                    out.push_str(&escape_html_text(&text));
                }
            }
            Ok(Event::GeneralRef(e)) => {
                if skip_depth == 0 {
                    let raw: &str = &e;
                    if let Some(decoded) = decode_html_entity(raw) {
                        out.push_str(&escape_html_text(&decoded));
                    } else {
                        out.push('&');
                        out.push_str(raw);
                        out.push(';');
                    }
                }
            }
            Ok(Event::CData(e)) => {
                if skip_depth == 0 {
                    let text: &str = &e;
                    out.push_str(&escape_html_text(text));
                }
            }
            Ok(Event::Comment(_))
            | Ok(Event::Decl(_))
            | Ok(Event::PI(_))
            | Ok(Event::DocType(_)) => {}
            Err(_) => break,
        }
    }
    out
}

fn is_blocked_container_tag(tag: &str) -> bool {
    let local = tag.rsplit(':').next().unwrap_or(tag);
    matches!(
        local,
        "script" | "iframe" | "object" | "embed" | "applet" | "form"
    )
}

fn is_blocked_void_tag(e: &BytesStart<'_>, tag: &str) -> bool {
    let local = tag.rsplit(':').next().unwrap_or(tag);
    if local == "base" {
        return true;
    }
    if local == "meta" {
        for attr in e.attributes().flatten() {
            let key = attr.key.into_inner().to_ascii_lowercase();
            if key == "http-equiv" {
                let val = attr
                    .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                    .map(|v| v.trim().to_ascii_lowercase())
                    .unwrap_or_default();
                if val == "refresh" {
                    return true;
                }
            }
        }
    }
    false
}

fn is_url_attribute(key_lower: &str) -> bool {
    matches!(
        key_lower,
        "href" | "src" | "xlink:href" | "action" | "formaction" | "poster" | "data"
    )
}

fn is_safe_url(url: &str) -> bool {
    let trimmed: String = url
        .chars()
        .filter(|c| !c.is_ascii_control() && !c.is_ascii_whitespace())
        .collect();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("javascript:") || lower.starts_with("vbscript:") {
        return false;
    }
    if lower.starts_with("data:") {
        return lower.starts_with("data:image/");
    }
    true
}

fn write_sanitized_tag(
    out: &mut String,
    e: &BytesStart<'_>,
    tag_lower: &str,
    self_closing: bool,
    rewrite_url: Option<UrlRewriter<'_>>,
) {
    let raw_name = e.name().into_inner();
    out.push('<');
    out.push_str(raw_name);

    for attr in e.attributes().flatten() {
        let key_raw = attr.key.into_inner();
        let key_lower = key_raw.to_ascii_lowercase();
        if key_lower.starts_with("on") || key_lower == "srcdoc" {
            continue;
        }
        let val = match attr.normalized_value(quick_xml::XmlVersion::Implicit1_0) {
            Ok(v) => v.into_owned(),
            Err(_) => attr.value.into_owned(),
        };
        if is_url_attribute(&key_lower) {
            if !is_safe_url(&val) {
                continue;
            }
            let rewritten = match rewrite_url {
                Some(f) => f(tag_lower, &val),
                None => val,
            };
            out.push(' ');
            out.push_str(key_raw);
            out.push_str("=\"");
            out.push_str(&escape_html_attr(&rewritten));
            out.push('"');
        } else {
            out.push(' ');
            out.push_str(key_raw);
            out.push_str("=\"");
            out.push_str(&escape_html_attr(&val));
            out.push('"');
        }
    }

    if self_closing {
        out.push_str(" />");
    } else {
        out.push('>');
    }
}

pub fn decode_html_entity(name: &str) -> Option<String> {
    match name {
        "amp" => Some("&".to_owned()),
        "lt" => Some("<".to_owned()),
        "gt" => Some(">".to_owned()),
        "quot" => Some("\"".to_owned()),
        "apos" => Some("'".to_owned()),
        "nbsp" => Some(" ".to_owned()),
        "ndash" => Some("\u{2013}".to_owned()),
        "mdash" => Some("\u{2014}".to_owned()),
        "lsquo" => Some("\u{2018}".to_owned()),
        "rsquo" => Some("\u{2019}".to_owned()),
        "ldquo" => Some("\u{201C}".to_owned()),
        "rdquo" => Some("\u{201D}".to_owned()),
        "hellip" => Some("\u{2026}".to_owned()),
        _ if name.starts_with("#x") || name.starts_with("#X") => {
            let hex = name.get(2..)?;
            let cp = u32::from_str_radix(hex, 16).ok()?;
            char::from_u32(cp).map(|c| c.to_string())
        }
        _ if name.starts_with('#') => {
            let dec = name.get(1..)?;
            let cp = dec.parse::<u32>().ok()?;
            char::from_u32(cp).map(|c| c.to_string())
        }
        _ => None,
    }
}

/// Extract deterministic normalized plain text from sanitized HTML.
/// Collapses ASCII whitespace sequences into single spaces (mirroring the DOM text-walker rule).
pub fn html_to_plain_text(html: &str) -> String {
    let mut reader = Reader::from_str(html);
    reader.config_mut().check_end_names = false;
    reader.config_mut().trim_text(false);

    let mut raw_text = String::with_capacity(html.len() / 2);
    let mut skip_depth: usize = 0;

    loop {
        match reader.read_event() {
            Ok(Event::Eof) => break,
            Ok(Event::Start(ref e)) => {
                let tag = e.name().into_inner().to_ascii_lowercase();
                let local = tag.rsplit(':').next().unwrap_or(tag.as_str());
                if skip_depth > 0 {
                    skip_depth = skip_depth.saturating_add(1);
                    continue;
                }
                if matches!(
                    local,
                    "script" | "style" | "head" | "title" | "iframe" | "object"
                ) {
                    skip_depth = 1;
                    continue;
                }
                if is_block_tag(local) && !raw_text.ends_with(' ') {
                    raw_text.push(' ');
                }
            }
            Ok(Event::Empty(ref e)) => {
                if skip_depth == 0 {
                    let tag = e.name().into_inner().to_ascii_lowercase();
                    let local = tag.rsplit(':').next().unwrap_or(tag.as_str());
                    if is_block_tag(local) && !raw_text.ends_with(' ') {
                        raw_text.push(' ');
                    }
                }
            }
            Ok(Event::End(ref e)) => {
                let tag = e.name().into_inner().to_ascii_lowercase();
                let local = tag.rsplit(':').next().unwrap_or(tag.as_str());
                if skip_depth > 0 {
                    skip_depth = skip_depth.saturating_sub(1);
                    continue;
                }
                if is_block_tag(local) && !raw_text.ends_with(' ') {
                    raw_text.push(' ');
                }
            }
            Ok(Event::Text(e)) => {
                if skip_depth == 0 {
                    raw_text.push_str(&e.xml10_content());
                }
            }
            Ok(Event::GeneralRef(e)) => {
                if skip_depth == 0 {
                    let name: &str = &e;
                    if let Some(decoded) = decode_html_entity(name) {
                        raw_text.push_str(&decoded);
                    }
                }
            }
            Ok(Event::CData(e)) => {
                if skip_depth == 0 {
                    let s: &str = &e;
                    raw_text.push_str(s);
                }
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }

    collapse_ascii_whitespace(&raw_text)
}

fn is_block_tag(local: &str) -> bool {
    matches!(
        local,
        "p" | "div"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "li"
            | "blockquote"
            | "br"
            | "hr"
            | "tr"
            | "td"
            | "th"
            | "section"
            | "article"
            | "header"
            | "footer"
            | "figure"
            | "figcaption"
            | "pre"
    )
}

pub fn collapse_ascii_whitespace(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_ws = true;
    for ch in s.chars() {
        if ch.is_ascii_whitespace() {
            if !in_ws {
                out.push(' ');
                in_ws = true;
            }
        } else {
            out.push(ch);
            in_ws = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Extract the first `<title>` or `<h1>..<h3>` text from HTML for chapter title fallback.
pub fn extract_heading_or_title(html: &str) -> Option<String> {
    let mut reader = Reader::from_str(html);
    reader.config_mut().check_end_names = false;
    let mut capture_tag: Option<String> = None;
    let mut buf = String::new();
    let mut title_fallback: Option<String> = None;

    loop {
        match reader.read_event() {
            Ok(Event::Eof) => break,
            Ok(Event::Start(ref e)) => {
                let tag = e.name().into_inner().to_ascii_lowercase();
                let local = tag.rsplit(':').next().unwrap_or(tag.as_str());
                if capture_tag.is_none() && matches!(local, "h1" | "h2" | "h3" | "title") {
                    capture_tag = Some(local.to_owned());
                    buf.clear();
                }
            }
            Ok(Event::End(ref e)) => {
                let tag = e.name().into_inner().to_ascii_lowercase();
                let local = tag.rsplit(':').next().unwrap_or(tag.as_str());
                if capture_tag.as_deref() == Some(local) {
                    let cleaned = collapse_ascii_whitespace(&buf);
                    if !cleaned.is_empty() {
                        if local == "title" {
                            if title_fallback.is_none() {
                                title_fallback = Some(cleaned);
                            }
                        } else {
                            return Some(cleaned);
                        }
                    }
                    capture_tag = None;
                }
            }
            Ok(Event::Text(e)) if capture_tag.is_some() => {
                buf.push_str(&e.xml10_content());
            }
            Ok(Event::GeneralRef(e)) if capture_tag.is_some() => {
                let name: &str = &e;
                if let Some(decoded) = decode_html_entity(name) {
                    buf.push_str(&decoded);
                }
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    title_fallback
}

/// Inspect sanitized XHTML spine items to determine whether an EPUB is a reflowable ebook or an image-only comic EPUB.
/// Rule: `totalTextChars >= 200` and `< 85%` of spine items are image-only wrappers -> `Ebook`, else `Manga`.
pub fn classify_spine_items<'a, I>(spine_html_and_plain: I) -> EbookClassification
where
    I: IntoIterator<Item = (&'a str, &'a str)>,
{
    let mut total_items: usize = 0;
    let mut image_only_items: usize = 0;
    let mut total_text_chars: usize = 0;

    for (html, plain) in spine_html_and_plain {
        total_items = total_items.saturating_add(1);
        let non_ws_chars = plain.chars().filter(|c| !c.is_whitespace()).count();
        total_text_chars = total_text_chars.saturating_add(non_ws_chars);
        let has_image = html_contains_image(html);
        if has_image && non_ws_chars < 40 {
            image_only_items = image_only_items.saturating_add(1);
        }
    }

    if total_items == 0 {
        return EbookClassification::Manga;
    }

    // `image_only_items / total_items < 0.85` <=> `image_only_items * 100 < total_items * 85`
    let under_85_pct = image_only_items.saturating_mul(100) < total_items.saturating_mul(85);
    if total_text_chars >= 200 && under_85_pct {
        EbookClassification::Ebook
    } else {
        EbookClassification::Manga
    }
}

fn html_contains_image(html: &str) -> bool {
    let mut reader = Reader::from_str(html);
    reader.config_mut().check_end_names = false;
    loop {
        match reader.read_event() {
            Ok(Event::Eof) | Err(_) => return false,
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => {
                let tag = e.name().into_inner().to_ascii_lowercase();
                let local = tag.rsplit(':').next().unwrap_or(tag.as_str());
                if matches!(local, "img" | "image") {
                    return true;
                }
            }
            Ok(_) => {}
        }
    }
}
