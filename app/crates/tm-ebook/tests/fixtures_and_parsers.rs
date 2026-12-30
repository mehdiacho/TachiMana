use std::io::Write;
use std::path::{Path, PathBuf};
use tm_ebook::mobi::{palmdoc_decompress, strip_trailing_extra_data};
use tm_ebook::{
    classify_epub_bytes, classify_epub_file, deserialize_ebook_locator, deserialize_pdf_locator,
    html_to_plain_text, parse_bytes, parse_file, sanitize_html, search_document,
    serialize_ebook_locator, serialize_pdf_locator, EbookClassification, EbookError, EbookFormat,
    EbookLocator, PdfLocator, PdfRect,
};
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
        .join("tests")
        .join("fixtures")
        .join("ebooks")
}

#[test]
fn parses_sample_epub_fixture() {
    let path = fixtures_dir().join("sample.epub");
    let doc = parse_file(&path).unwrap();
    assert_eq!(doc.metadata.format, EbookFormat::Epub);
    assert_eq!(doc.metadata.title.as_deref(), Some("The Clockwork Archive"));
    assert_eq!(doc.metadata.author.as_deref(), Some("Elena Vance"));
    assert!(doc
        .metadata
        .description
        .as_deref()
        .unwrap_or("")
        .contains("archival science"));
    assert_eq!(doc.metadata.subjects, vec!["Fiction", "Mystery"]);
    assert!(doc.metadata.cover_bytes.is_some());
    assert_eq!(doc.metadata.cover_mime.as_deref(), Some("image/png"));

    assert_eq!(doc.chapters.len(), 3);
    assert!(doc.chapters[0].html.contains("OEBPS/images/diagram.png"));
    assert!(doc.chapters[0]
        .plain_text
        .contains("brass astrolabe and vellum folio"));
    assert!(doc.resources.contains_key("OEBPS/images/diagram.png"));
    assert!(doc.resources.contains_key("OEBPS/styles/book.css"));

    // Hierarchical ToC from nav.xhtml
    assert_eq!(doc.toc.len(), 3);
    assert_eq!(doc.toc[0].title, "Chapter 1: The Vault");
    assert_eq!(doc.toc[0].spine_index, Some(0));
    assert_eq!(doc.toc[0].children.len(), 1);
    assert_eq!(doc.toc[0].children[0].title, "1.1 The Brass Key");
    assert_eq!(doc.toc[0].children[0].anchor.as_deref(), Some("brass-key"));

    assert_eq!(
        classify_epub_file(&path).unwrap(),
        EbookClassification::Ebook
    );

    let hits = search_document(&doc, "astrolabe", 5);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].chapter_index, 0);
    assert!(!hits[0].matches.is_empty());
}

#[test]
fn parses_sample_pdf_fixture() {
    let path = fixtures_dir().join("sample.pdf");
    let doc = parse_file(&path).unwrap();
    assert_eq!(doc.metadata.format, EbookFormat::Pdf);
    assert_eq!(
        doc.metadata.title.as_deref(),
        Some("The Clockwork Archive PDF")
    );
    assert_eq!(doc.metadata.author.as_deref(), Some("Elena Vance"));
    assert_eq!(doc.metadata.subjects, vec!["Archival Science"]);
    assert_eq!(doc.metadata.page_count, Some(3));

    assert_eq!(doc.toc.len(), 3);
    assert_eq!(doc.toc[0].title, "Chapter 1: First Folio");
    assert_eq!(doc.toc[0].spine_index, Some(0));
    assert_eq!(doc.toc[1].spine_index, Some(1));
    assert_eq!(doc.toc[2].spine_index, Some(2));

    assert_eq!(doc.chapters.len(), 3);
    assert!(doc.chapters[0].plain_text.contains("brass astrolabe"));
    assert!(doc.chapters[1].plain_text.contains("hidden cipher"));
    assert!(doc.chapters[2].plain_text.contains("provenance"));

    let hits = search_document(&doc, "cipher", 5);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].chapter_index, 1);
}

#[test]
fn parses_sample_fb2_and_fb2_zip() {
    let path = fixtures_dir().join("sample.fb2");
    let doc = parse_file(&path).unwrap();
    assert_eq!(doc.metadata.format, EbookFormat::Fb2);
    assert_eq!(
        doc.metadata.title.as_deref(),
        Some("The Clockwork Archive FB2")
    );
    assert_eq!(doc.metadata.author.as_deref(), Some("Elena Vance"));
    assert_eq!(doc.metadata.subjects, vec!["sf_history"]);
    assert!(doc
        .metadata
        .description
        .as_deref()
        .unwrap_or("")
        .contains("FictionBook sample"));
    assert!(doc.metadata.cover_bytes.is_some());
    assert_eq!(doc.metadata.cover_mime.as_deref(), Some("image/png"));
    assert!(doc.resources.contains_key("cover.png"));

    assert_eq!(doc.chapters.len(), 3);
    assert_eq!(doc.toc.len(), 3);
    assert!(doc.chapters[0].html.contains("fb2-epigraph"));
    assert!(doc.chapters[1].html.contains("fb2-poem"));
    assert!(doc.chapters[1].html.contains("fb2-cite"));
    assert!(doc.chapters[1]
        .plain_text
        .contains("Wheels within wheels turn slow"));

    let hits = search_document(&doc, "escapement", 5);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].chapter_index, 1);

    // Also test `.fb2.zip`
    let fb2_bytes = std::fs::read(&path).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let zip_path = dir.path().join("book.fb2.zip");
    {
        let f = std::fs::File::create(&zip_path).unwrap();
        let mut zw = ZipWriter::new(f);
        zw.start_file("sample.fb2", SimpleFileOptions::default())
            .unwrap();
        zw.write_all(&fb2_bytes).unwrap();
        zw.finish().unwrap();
    }
    let zipped_doc = parse_file(&zip_path).unwrap();
    assert_eq!(zipped_doc.metadata.title, doc.metadata.title);
    assert_eq!(zipped_doc.chapters.len(), 3);
}

#[test]
fn parses_sample_mobi_fixture_with_lz77_and_extra_data_flags() {
    let path = fixtures_dir().join("sample.mobi");
    let doc = parse_file(&path).unwrap();
    assert_eq!(doc.metadata.format, EbookFormat::Mobi);
    assert_eq!(
        doc.metadata.title.as_deref(),
        Some("The Clockwork Archive MOBI")
    );
    assert_eq!(doc.metadata.author.as_deref(), Some("Elena Vance"));
    assert_eq!(doc.metadata.subjects, vec!["Fiction"]);
    assert!(doc.metadata.cover_bytes.is_some());
    assert_eq!(doc.metadata.cover_mime.as_deref(), Some("image/png"));
    assert!(doc.resources.contains_key("images/0001.png"));

    assert_eq!(doc.chapters.len(), 3);
    assert!(doc.chapters[0].html.contains("images/0001.png"));
    assert!(doc.chapters[0].plain_text.contains("vernier scale"));
    assert!(doc.chapters[1].plain_text.contains("arriving from Prague"));
    assert!(doc.chapters[2].plain_text.contains("ticked steadily"));

    let hits = search_document(&doc, "Prague", 5);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].chapter_index, 1);
}

#[test]
fn parses_sample_azw3_combo_kf8_fixture_with_exth121_and_fdst() {
    let path = fixtures_dir().join("sample.azw3");
    let doc = parse_file(&path).unwrap();
    assert_eq!(doc.metadata.format, EbookFormat::Azw3);
    assert_eq!(
        doc.metadata.title.as_deref(),
        Some("The Clockwork Archive AZW3")
    );
    assert_eq!(doc.metadata.author.as_deref(), Some("Elena Vance"));
    assert_eq!(doc.metadata.subjects, vec!["Science Fiction"]);
    assert!(doc.metadata.cover_bytes.is_some());
    assert!(doc.resources.contains_key("images/0001.png"));
    assert!(doc.resources.contains_key("flows/flow_0001.css"));

    assert_eq!(doc.chapters.len(), 3);
    assert!(doc.chapters[0].html.contains("images/0001.png"));
    assert!(doc.chapters[0].plain_text.contains("calibrated brass rule"));
    assert!(doc.chapters[1].plain_text.contains("Foundry artisans"));
    assert!(doc.chapters[2]
        .plain_text
        .contains("northern meridian stone"));

    // Confirm KF8 content replaced MOBI6 fallback content via EXTH 121
    assert!(search_document(&doc, "Fallback MOBI6", 5).is_empty());
    let hits = search_document(&doc, "Foundry", 5);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].chapter_index, 1);
}

#[test]
fn parses_sample_txt_fixture_and_utf16_boms() {
    let path = fixtures_dir().join("sample.txt");
    let doc = parse_file(&path).unwrap();
    assert_eq!(doc.metadata.format, EbookFormat::Txt);
    assert_eq!(
        doc.metadata.title.as_deref(),
        Some("The Clockwork Archive TXT")
    );
    assert_eq!(doc.metadata.author.as_deref(), Some("Elena Vance"));
    assert_eq!(doc.chapters.len(), 3);
    assert_eq!(doc.toc.len(), 3);
    assert!(doc.chapters[1].plain_text.contains("glass lantern slides"));

    let hits = search_document(&doc, "lantern", 5);
    assert_eq!(hits.len(), 2);

    // UTF-16LE with BOM
    let sample_str = "Chapter 1: Dawn\n\nMorning light arrived.\n";
    let mut utf16_le = vec![0xFF, 0xFE];
    for u in sample_str.encode_utf16() {
        utf16_le.extend_from_slice(&u.to_le_bytes());
    }
    let le_doc = parse_bytes(&utf16_le, EbookFormat::Txt, Some("Fallback")).unwrap();
    assert_eq!(le_doc.chapters.len(), 1);
    assert!(le_doc.chapters[0]
        .plain_text
        .contains("Morning light arrived"));

    // UTF-16BE with BOM
    let mut utf16_be = vec![0xFE, 0xFF];
    for u in sample_str.encode_utf16() {
        utf16_be.extend_from_slice(&u.to_be_bytes());
    }
    let be_doc = parse_bytes(&utf16_be, EbookFormat::Txt, Some("Fallback")).unwrap();
    assert_eq!(be_doc.chapters.len(), 1);
    assert!(be_doc.chapters[0]
        .plain_text
        .contains("Morning light arrived"));
}

#[test]
fn classifies_comic_epub_vs_reflowable_epub() {
    // Build a synthetic image-only comic EPUB
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zw = ZipWriter::new(&mut buf);
        let opts = SimpleFileOptions::default();
        zw.start_file("META-INF/container.xml", opts).unwrap();
        zw.write_all(
            br#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="content.opf" media-type="application/epub+zip"/></rootfiles></container>"#,
        )
        .unwrap();
        zw.start_file("content.opf", opts).unwrap();
        zw.write_all(
            br#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Comic EPUB</dc:title></metadata><manifest><item id="p1" href="p1.xhtml" media-type="application/xhtml+xml"/><item id="p2" href="p2.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="p1"/><itemref idref="p2"/></spine></package>"#,
        )
        .unwrap();
        zw.start_file("p1.xhtml", opts).unwrap();
        zw.write_all(br#"<html><body><img src="01.jpg"/></body></html>"#)
            .unwrap();
        zw.start_file("p2.xhtml", opts).unwrap();
        zw.write_all(br#"<html><body><img src="02.jpg"/></body></html>"#)
            .unwrap();
        zw.finish().unwrap();
    }
    assert_eq!(
        classify_epub_bytes(&buf.into_inner()).unwrap(),
        EbookClassification::Manga
    );
}

#[test]
fn sanitizes_dangerous_html_and_rejects_zip_slip() {
    let dirty = r#"<html><body><script>alert(1)</script><iframe src="https://evil.test"></iframe><p onclick="evil()">Hello <a href="javascript:alert(2)">World</a><img src="data:image/png;base64,AAAA" onerror="bad()"/></p><meta http-equiv="refresh" content="0;url=http://evil"/></body></html>"#;
    let clean = sanitize_html(dirty, None);
    assert!(!clean.contains("<script"));
    assert!(!clean.contains("<iframe"));
    assert!(!clean.contains("onclick"));
    assert!(!clean.contains("onerror"));
    assert!(!clean.contains("javascript:"));
    assert!(!clean.contains("refresh"));
    assert!(clean.contains("data:image/png;base64,AAAA"));
    assert_eq!(html_to_plain_text(&clean), "Hello World");

    // Zip-slip guard
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zw = ZipWriter::new(&mut buf);
        zw.start_file("../evil.xhtml", SimpleFileOptions::default())
            .unwrap();
        zw.write_all(b"<html/>").unwrap();
        zw.finish().unwrap();
    }
    let err = parse_bytes(&buf.into_inner(), EbookFormat::Epub, None).unwrap_err();
    assert!(matches!(err, EbookError::UnsafePath(_)));
}

#[test]
fn rejects_drm_protected_epub_mobi_and_pdf() {
    // 1. Encrypted EPUB (META-INF/encryption.xml)
    let mut epub_buf = std::io::Cursor::new(Vec::new());
    {
        let mut zw = ZipWriter::new(&mut epub_buf);
        let opts = SimpleFileOptions::default();
        zw.start_file("META-INF/encryption.xml", opts).unwrap();
        zw.write_all(b"<encryption/>").unwrap();
        zw.finish().unwrap();
    }
    let epub_err = parse_bytes(&epub_buf.into_inner(), EbookFormat::Epub, None).unwrap_err();
    assert!(matches!(epub_err, EbookError::DrmProtected));
    assert_eq!(
        epub_err.to_string(),
        "DRM-protected books are not supported"
    );

    // 2. Encrypted MOBI (encryption_type != 0 in record 0)
    let mut mobi_bytes = std::fs::read(fixtures_dir().join("sample.mobi")).unwrap();
    // Record 0 starts at offset read from PDB entry 0 (bytes 78..82)
    let rec0_off = u32::from_be_bytes([
        mobi_bytes[78],
        mobi_bytes[79],
        mobi_bytes[80],
        mobi_bytes[81],
    ]) as usize;
    mobi_bytes[rec0_off + 12] = 0x00;
    mobi_bytes[rec0_off + 13] = 0x02; // Mobipocket DRM
    let mobi_err = parse_bytes(&mobi_bytes, EbookFormat::Mobi, None).unwrap_err();
    assert!(matches!(mobi_err, EbookError::DrmProtected));

    // 3. Encrypted PDF (/Encrypt dictionary in trailer)
    let pdf_with_encrypt = b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n2 0 obj\n<< /Type /Pages /Kids [] /Count 0 >>\nendobj\n3 0 obj\n<< /Filter /Standard /V 1 /R 2 >>\nendobj\ntrailer\n<< /Size 4 /Root 1 0 R /Encrypt 3 0 R >>\nstartxref\n0\n%%EOF\n";
    let pdf_err = parse_bytes(pdf_with_encrypt, EbookFormat::Pdf, None).unwrap_err();
    assert!(matches!(pdf_err, EbookError::DrmProtected));
}

#[test]
fn strips_extra_data_flags_and_decompresses_palmdoc() {
    // Bit 0 (multibyte: 2 bytes) + Bit 1 (VWI 4 bytes: 3 payload + [0x84])
    let mut rec = b"Hello".to_vec();
    rec.extend_from_slice(&[0xAA, 0x01]); // bit 0 strips 2 bytes
    rec.extend_from_slice(&[0x11, 0x22, 0x33, 0x84]); // bit 1 strips 4 bytes
    let stripped = strip_trailing_extra_data(&rec, 0x0003);
    assert_eq!(stripped, b"Hello");

    // PalmDOC space+char pair (`0xC0 | ('W' ^ 0x80)`? No: `b ^ 0x80`) + literal
    let compressed = [b'A', b'W' ^ 0x80, 0x02, 0x01, 0x02];
    let decompressed = palmdoc_decompress(&compressed).unwrap();
    assert_eq!(decompressed, vec![b'A', b' ', b'W', 0x01, 0x02]);
}

#[test]
fn locator_json_round_trip() {
    let loc = EbookLocator {
        spine_index: 3,
        element_id: Some("p_42".to_owned()),
        char_offset: 184,
        fraction: 0.4215,
        page: Some(112),
        total_pages: Some(266),
    };
    let json = serialize_ebook_locator(&loc).unwrap();
    assert!(json.contains("\"spineIndex\":3"));
    assert!(json.contains("\"elementId\":\"p_42\""));
    assert!(json.contains("\"charOffset\":184"));
    let parsed = deserialize_ebook_locator(&json).unwrap();
    assert_eq!(parsed, loc);

    let pdf_loc = PdfLocator {
        page: 12,
        quote: "exact selected text".to_owned(),
        prefix: "before".to_owned(),
        suffix: "after".to_owned(),
        occ: 0,
        rects: vec![PdfRect {
            x: 0.12,
            y: 0.34,
            w: 0.65,
            h: 0.025,
        }],
    };
    let pdf_json = serialize_pdf_locator(&pdf_loc).unwrap();
    let parsed_pdf = deserialize_pdf_locator(&pdf_json).unwrap();
    assert_eq!(parsed_pdf, pdf_loc);
}
