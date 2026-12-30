import { describe, expect, it } from "vitest";
import {
  applyHighlightMarks,
  buildPdfQuoteContext,
  charOffsetFromNodeOffset,
  clearHighlightMarks,
  collapseAsciiWhitespace,
  extractHighlightsForSpine,
  findPdfQuoteOffsets,
  fractionFromPermille,
  getNormalizedContainerText,
  inferEbookFormat,
  isEpubUrl,
  normalizePdfRects,
  parseEbookLocator,
  parsePdfLocator,
  permilleFromFraction,
  rangeFromNormalizedOffsets,
  resolveTypographySettings,
  rewriteChapterHtmlUrls,
  searchPdfPages,
  serializeEbookLocator,
  serializePdfLocator,
  splitSearchSnippet,
} from "./ebook";
import type { EbookAnnotationDto } from "../gen/EbookAnnotationDto";

describe("ebook locator serialization & permille math", () => {
  it("round-trips reflowable EbookLocator and clamps fraction", () => {
    const raw = serializeEbookLocator({
      spineIndex: 3,
      elementId: "p_42",
      charOffset: 184,
      fraction: 0.4215,
      page: 112,
      totalPages: 266,
    });
    const parsed = parseEbookLocator(raw);
    expect(parsed).toEqual({
      spineIndex: 3,
      elementId: "p_42",
      charOffset: 184,
      fraction: 0.4215,
      page: 112,
      totalPages: 266,
    });

    expect(parseEbookLocator("not-json")).toBeNull();
    expect(parseEbookLocator("{}")).toBeNull();
    expect(permilleFromFraction(0.4215)).toBe(4215);
    expect(permilleFromFraction(1.4)).toBe(10_000);
    expect(permilleFromFraction(-0.2)).toBe(0);
    expect(fractionFromPermille(4215)).toBeCloseTo(0.4215, 4);
  });

  it("round-trips PdfLocator with [0..1] rects and quote anchors", () => {
    const raw = serializePdfLocator({
      page: 12,
      quote: "exact selected text",
      prefix: "up to 24 chars before ",
      suffix: " up to 24 chars after",
      occ: 1,
      rects: [{ x: 0.12345, y: 0.34, w: 0.65, h: 0.025 }],
    });
    const parsed = parsePdfLocator(raw);
    expect(parsed).toEqual({
      page: 12,
      quote: "exact selected text",
      prefix: "up to 24 chars before ",
      suffix: " up to 24 chars after",
      occ: 1,
      rects: [{ x: 0.1235, y: 0.34, w: 0.65, h: 0.025 }],
    });
    expect(parsePdfLocator('{"quote":"missing page"}')).toBeNull();
  });
});

describe("DOM-mark-safe normalized charOffset", () => {
  it("collapses ASCII whitespace and block boundaries identically to Rust plain text", () => {
    const container = document.createElement("div");
    container.innerHTML =
      "  <p>Hello   \n\t world!</p> <p>Second <em>italic</em>  line.</p><script>evil()</script> ";

    expect(collapseAsciiWhitespace("  a \n\t b  ")).toBe("a b");
    expect(getNormalizedContainerText(container)).toBe("Hello world! Second italic line.");
  });

  it("keeps charOffset identical before and after wrapping spans in <mark data-ann-id>", () => {
    const container = document.createElement("div");
    container.innerHTML =
      "<p>The quick <strong>brown</strong> fox jumps over the lazy dog.</p><p>Another paragraph follows here.</p>";

    const fullBefore = getNormalizedContainerText(container);
    expect(fullBefore).toBe(
      "The quick brown fox jumps over the lazy dog. Another paragraph follows here.",
    );

    const foxStart = fullBefore.indexOf("brown fox");
    const foxEnd = foxStart + "brown fox".length;
    const paraStart = fullBefore.indexOf("follows");
    const paraEnd = paraStart + "follows".length;

    // Wrap first highlight spanning inline <strong> and sibling text node
    applyHighlightMarks(container, [
      {
        syncUuid: "ann-1",
        startOffset: foxStart,
        endOffset: foxEnd,
        color: "yellow",
        note: "First note",
      },
    ]);

    expect(container.querySelectorAll('mark[data-ann-id="ann-1"]').length).toBe(2);
    // Plain text and subsequent charOffsets MUST NOT shift!
    expect(getNormalizedContainerText(container)).toBe(fullBefore);

    const restoredPara = rangeFromNormalizedOffsets(container, paraStart, paraEnd);
    expect(restoredPara).not.toBeNull();
    expect(restoredPara!.toString()).toBe("follows");

    // Computing charOffset from a selection inside/after an existing <mark> matches un-marked offsets
    const computedParaStart = charOffsetFromNodeOffset(
      container,
      restoredPara!.startContainer,
      restoredPara!.startOffset,
    );
    expect(computedParaStart).toBe(paraStart);

    const markText = container.querySelector('mark[data-ann-id="ann-1"]')!.firstChild!;
    expect(charOffsetFromNodeOffset(container, markText, 0)).toBe(foxStart);

    // Apply both highlights together, verify extraction & clearing
    const anns: EbookAnnotationDto[] = [
      {
        id: 1,
        syncUuid: "ann-1",
        mangaId: 10,
        chapterId: 20,
        locatorStart: serializeEbookLocator({ spineIndex: 2, charOffset: foxStart, fraction: 0.1 }),
        locatorEnd: serializeEbookLocator({ spineIndex: 2, charOffset: foxEnd, fraction: 0.1 }),
        selectedText: "brown fox",
        note: "First note",
        color: "yellow",
        createdAt: 1,
        modifiedAt: 1,
      },
      {
        id: 2,
        syncUuid: "ann-2",
        mangaId: 10,
        chapterId: 20,
        locatorStart: serializeEbookLocator({ spineIndex: 2, charOffset: paraStart, fraction: 0.5 }),
        locatorEnd: serializeEbookLocator({ spineIndex: 2, charOffset: paraEnd, fraction: 0.5 }),
        selectedText: "follows",
        note: "",
        color: "blue",
        createdAt: 2,
        modifiedAt: 2,
      },
    ];
    const spans = extractHighlightsForSpine(anns, 20, 2);
    expect(spans).toHaveLength(2);
    applyHighlightMarks(container, spans);
    expect(container.querySelectorAll("mark[data-ann-id]").length).toBe(3);
    expect(getNormalizedContainerText(container)).toBe(fullBefore);

    clearHighlightMarks(container);
    expect(container.querySelectorAll("mark[data-ann-id]").length).toBe(0);
    expect(getNormalizedContainerText(container)).toBe(fullBefore);
  });
});

describe("PDF rect normalization & quote context anchors", () => {
  it("normalizes client rects into [0..1] and merges adjacent same-line boxes", () => {
    const container = { left: 100, top: 200, width: 500, height: 1000, right: 600, bottom: 1200 };
    const rects = normalizePdfRects(
      [
        { left: 150, top: 300, width: 100, height: 20, right: 250, bottom: 320 },
        { left: 252, top: 301, width: 80, height: 20, right: 332, bottom: 321 },
        { left: 150, top: 340, width: 120, height: 20, right: 270, bottom: 360 },
      ],
      container,
    );
    expect(rects).toHaveLength(2);
    expect(rects[0]).toEqual({ x: 0.1, y: 0.1, w: 0.364, h: 0.021 });
    expect(rects[1]).toEqual({ x: 0.1, y: 0.14, w: 0.24, h: 0.02 });
  });

  it("builds and resolves PDF quote/prefix/suffix/occ anchors across repeated occurrences", () => {
    const pageText =
      "In the first section, alpha beta appears early. Later on, alpha beta appears with distinct neighbors.";
    const secondIdx = pageText.lastIndexOf("alpha beta");
    const ctx = buildPdfQuoteContext(pageText, "alpha  beta", secondIdx);
    expect(ctx.occ).toBe(1);
    expect(ctx.quote).toBe("alpha beta");
    expect(ctx.prefix).toContain("Later on, ");
    expect(ctx.suffix).toContain(" appears with");

    const found = findPdfQuoteOffsets(pageText, ctx);
    expect(found).toEqual({ start: secondIdx, end: secondIdx + "alpha beta".length });
  });
});

describe("HTML resource URL rewriting, search snippets & format helpers", () => {
  it("rewrites relative assets to ebookResUrl and strips dangerous URLs/handlers", () => {
    const html =
      '<p onclick="alert(1)"><img src="OEBPS/images/fig 1.png" /><a href="#spine-2:sec">Next</a><a href="javascript:alert(1)">Bad</a><script>bad()</script></p>';
    const out = rewriteChapterHtmlUrls(html, 7, false);
    expect(out).toContain("tm://ebook/7/res/OEBPS/images/fig%201.png");
    expect(out).toContain('href="#spine-2:sec"');
    expect(out).not.toContain("javascript:");
    expect(out).not.toContain("onclick");
    expect(out).not.toContain("<script");
  });

  it("splits search snippets safely with Unicode and searches PDF pages", () => {
    const split = splitSearchSnippet("…emoji 😀 target word…", 9, 6);
    expect(split).toEqual({ before: "…emoji 😀 ", match: "target", after: " word…" });

    const hits = searchPdfPages(
      [
        { page: 0, plainText: "Intro page with nothing" },
        { page: 1, plainText: "Chapter two mentions Quantum mechanics and quantum fields." },
      ],
      "quantum",
    );
    expect(hits).toHaveLength(1);
    expect(hits[0]!.chapterIndex).toBe(1);
    expect(hits[0]!.chapterTitle).toBe("Page 2");
    expect(hits[0]!.matches).toHaveLength(2);
  });

  it("infers ebook format and resolves typography defaults", () => {
    expect(inferEbookFormat("fb2", null)).toBe("fb2");
    expect(inferEbookFormat(null, "Books/novel.fb2.zip")).toBe("fb2");
    expect(inferEbookFormat(null, "single.azw3")).toBe("azw3");
    expect(isEpubUrl("comic.EPUB")).toBe(true);
    expect(isEpubUrl("book.pdf")).toBe(false);

    const typo = resolveTypographySettings({
      theme: "ONE_UI_9",
      readerFit: "FIT_SCREEN",
      readerZoom: 1,
      readerCoverSolo: true,
      libraryGrid: true,
      librarySort: "TITLE",
      librarySortDescending: false,
      libraryUnreadOnly: false,
      libraryDownloadedOnly: false,
      diskCacheMb: 10240,
      rotated: false,
      cloudflareBypassEnabled: false,
      showNsfwSources: true,
      ebookFontFamily: "literata",
      ebookFontSize: 99,
      ebookLineHeight: 1.8,
      ebookMargin: 2,
      ebookTextAlign: "justify",
      ebookTheme: "sepia",
      ebookPaginated: false,
    });
    expect(typo).toEqual({
      fontFamily: "literata",
      fontSize: 36,
      lineHeight: 1.8,
      margin: 8,
      textAlign: "justify",
      theme: "sepia",
      paginated: false,
    });
  });
});
