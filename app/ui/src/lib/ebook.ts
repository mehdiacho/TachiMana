// Ebook locator serialization, normalized DOM-mark-safe charOffset math, PDF rect/quote
// locators, search snippet helpers, and typography defaults (SPEC §§2.1, 2.4).
import { ebookResUrl } from "../api/ebook";
import type { EbookAnnotationDto } from "../gen/EbookAnnotationDto";
import type { EbookSearchHitDto } from "../gen/EbookSearchHitDto";
import type { UiSettings } from "../gen/UiSettings";

export type EbookFormat = "epub" | "pdf" | "fb2" | "mobi" | "azw3" | "txt";
export type EbookFontFamily = "sans" | "serif" | "literata" | "mono";
export type EbookTextAlign = "start" | "justify";
export type EbookTheme = "light" | "sepia" | "dark" | "oled";
export type AnnotationColor = "yellow" | "green" | "blue" | "pink";

export interface EbookTypographySettings {
  fontFamily: EbookFontFamily;
  fontSize: number;
  lineHeight: number;
  margin: number;
  textAlign: EbookTextAlign;
  theme: EbookTheme;
  paginated: boolean;
}

export interface EbookLocator {
  spineIndex: number;
  elementId?: string;
  charOffset: number;
  fraction: number;
  page?: number;
  totalPages?: number;
}

export interface PdfRect {
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface PdfLocator {
  page: number;
  quote: string;
  prefix: string;
  suffix: string;
  occ: number;
  rects: PdfRect[];
}

export const ANNOTATION_COLORS: { id: AnnotationColor; label: string }[] = [
  { id: "yellow", label: "Yellow" },
  { id: "green", label: "Green" },
  { id: "blue", label: "Blue" },
  { id: "pink", label: "Pink" },
];

export const EBOOK_FONT_FAMILIES: { id: EbookFontFamily; label: string; css: string }[] = [
  {
    id: "sans",
    label: "Sans",
    css: '"One UI Sans", "Inter", "Segoe UI Variable", system-ui, sans-serif',
  },
  {
    id: "serif",
    label: "Serif",
    css: 'Georgia, "Noto Serif", "Times New Roman", serif',
  },
  {
    id: "literata",
    label: "Literata",
    css: '"Literata", "Bookerly", Georgia, "Noto Serif", serif',
  },
  {
    id: "mono",
    label: "Mono",
    css: 'ui-monospace, "Cascadia Mono", "DejaVu Sans Mono", monospace',
  },
];

export const EBOOK_THEMES: { id: EbookTheme; label: string; bg: string; fg: string; muted: string }[] = [
  { id: "light", label: "Light", bg: "#FFFFFF", fg: "#181A1F", muted: "#5A6478" },
  { id: "sepia", label: "Sepia", bg: "#F4ECD8", fg: "#3B2F23", muted: "#75604A" },
  { id: "dark", label: "Dark", bg: "#14161B", fg: "#E6E8EE", muted: "#9CA3B2" },
  { id: "oled", label: "OLED", bg: "#000000", fg: "#E6E8EE", muted: "#8D95A5" },
];

export function clamp(value: number, min: number, max: number): number {
  if (!Number.isFinite(value)) return min;
  return Math.min(max, Math.max(min, value));
}

export function resolveTypographySettings(s?: UiSettings | null): EbookTypographySettings {
  const ff = s?.ebookFontFamily;
  const fontFamily: EbookFontFamily =
    ff === "sans" || ff === "serif" || ff === "literata" || ff === "mono" ? ff : "sans";
  const fontSize = Math.round(clamp(s?.ebookFontSize ?? 18, 12, 36));
  const lineHeight = Math.round(clamp(s?.ebookLineHeight ?? 1.6, 1.1, 2.2) * 10) / 10;
  const margin = Math.round(clamp(s?.ebookMargin ?? 24, 8, 48));
  const textAlign: EbookTextAlign = s?.ebookTextAlign === "justify" ? "justify" : "start";
  const th = s?.ebookTheme;
  const theme: EbookTheme =
    th === "light" || th === "sepia" || th === "dark" || th === "oled" ? th : "light";
  const paginated = s?.ebookPaginated ?? true;
  return { fontFamily, fontSize, lineHeight, margin, textAlign, theme, paginated };
}

export function inferEbookFormat(
  explicitFormat?: string | null,
  chapterUrl?: string | null,
): EbookFormat | null {
  const candidates = [explicitFormat, chapterUrl];
  for (const c of candidates) {
    if (!c) continue;
    const lower = c.trim().toLowerCase();
    if (lower === "fb2.zip" || lower.endsWith(".fb2.zip")) return "fb2";
    const ext = lower.includes(".") ? (lower.split(".").pop() ?? lower) : lower;
    switch (ext) {
      case "epub":
        return "epub";
      case "pdf":
        return "pdf";
      case "fb2":
        return "fb2";
      case "mobi":
      case "prc":
        return "mobi";
      case "azw3":
      case "azw":
      case "kf8":
        return "azw3";
      case "txt":
        return "txt";
    }
  }
  return null;
}

export function isEpubUrl(url?: string | null): boolean {
  return !!url && url.trim().toLowerCase().endsWith(".epub");
}

export function permilleFromFraction(fraction: number): number {
  return Math.round(clamp(fraction, 0, 1) * 10_000);
}

export function fractionFromPermille(permille: number): number {
  return clamp(permille / 10_000, 0, 1);
}

export function serializeEbookLocator(loc: EbookLocator): string {
  const out: EbookLocator = {
    spineIndex: Math.max(0, Math.floor(loc.spineIndex)),
    charOffset: Math.max(0, Math.floor(loc.charOffset)),
    fraction: clamp(loc.fraction, 0, 1),
  };
  if (loc.elementId) out.elementId = loc.elementId;
  if (loc.page !== undefined && Number.isFinite(loc.page)) out.page = Math.max(0, Math.floor(loc.page));
  if (loc.totalPages !== undefined && Number.isFinite(loc.totalPages)) {
    out.totalPages = Math.max(0, Math.floor(loc.totalPages));
  }
  return JSON.stringify(out);
}

export function parseEbookLocator(raw: string | null | undefined): EbookLocator | null {
  if (!raw) return null;
  try {
    const parsed = JSON.parse(raw) as Partial<EbookLocator> | null;
    if (!parsed || typeof parsed !== "object") return null;
    if (typeof parsed.spineIndex !== "number" && typeof parsed.charOffset !== "number") return null;
    return {
      spineIndex: typeof parsed.spineIndex === "number" && Number.isFinite(parsed.spineIndex)
        ? Math.max(0, Math.floor(parsed.spineIndex))
        : 0,
      elementId: typeof parsed.elementId === "string" && parsed.elementId ? parsed.elementId : undefined,
      charOffset: typeof parsed.charOffset === "number" && Number.isFinite(parsed.charOffset)
        ? Math.max(0, Math.floor(parsed.charOffset))
        : 0,
      fraction: typeof parsed.fraction === "number" && Number.isFinite(parsed.fraction)
        ? clamp(parsed.fraction, 0, 1)
        : 0,
      page: typeof parsed.page === "number" && Number.isFinite(parsed.page)
        ? Math.max(0, Math.floor(parsed.page))
        : undefined,
      totalPages: typeof parsed.totalPages === "number" && Number.isFinite(parsed.totalPages)
        ? Math.max(0, Math.floor(parsed.totalPages))
        : undefined,
    };
  } catch {
    return null;
  }
}

export function serializePdfLocator(loc: PdfLocator): string {
  return JSON.stringify({
    page: Math.max(0, Math.floor(loc.page)),
    quote: loc.quote,
    prefix: loc.prefix,
    suffix: loc.suffix,
    occ: Math.max(0, Math.floor(loc.occ)),
    rects: loc.rects.map((r) => ({
      x: roundRectVal(clamp(r.x, 0, 1)),
      y: roundRectVal(clamp(r.y, 0, 1)),
      w: roundRectVal(clamp(r.w, 0, 1)),
      h: roundRectVal(clamp(r.h, 0, 1)),
    })),
  });
}

function roundRectVal(v: number): number {
  return Math.round(v * 10_000) / 10_000;
}

export function parsePdfLocator(raw: string | null | undefined): PdfLocator | null {
  if (!raw) return null;
  try {
    const parsed = JSON.parse(raw) as Partial<PdfLocator> | null;
    if (!parsed || typeof parsed !== "object" || typeof parsed.page !== "number") return null;
    const rects: PdfRect[] = Array.isArray(parsed.rects)
      ? parsed.rects
          .filter(
            (r): r is PdfRect =>
              !!r &&
              typeof r === "object" &&
              typeof r.x === "number" &&
              typeof r.y === "number" &&
              typeof r.w === "number" &&
              typeof r.h === "number",
          )
          .map((r) => ({
            x: clamp(r.x, 0, 1),
            y: clamp(r.y, 0, 1),
            w: clamp(r.w, 0, 1),
            h: clamp(r.h, 0, 1),
          }))
      : [];
    return {
      page: Math.max(0, Math.floor(parsed.page)),
      quote: typeof parsed.quote === "string" ? parsed.quote : "",
      prefix: typeof parsed.prefix === "string" ? parsed.prefix : "",
      suffix: typeof parsed.suffix === "string" ? parsed.suffix : "",
      occ: typeof parsed.occ === "number" && Number.isFinite(parsed.occ) ? Math.max(0, Math.floor(parsed.occ)) : 0,
      rects,
    };
  } catch {
    return null;
  }
}

export function normalizeColor(raw: string | null | undefined): AnnotationColor {
  const c = raw?.trim().toLowerCase();
  if (c === "green" || c === "blue" || c === "pink") return c;
  return "yellow";
}

// ---- Normalized DOM-mark-safe charOffset helpers (SPEC §2.1) ----

const BLOCK_TAGS = new Set([
  "p",
  "div",
  "h1",
  "h2",
  "h3",
  "h4",
  "h5",
  "h6",
  "li",
  "blockquote",
  "br",
  "hr",
  "tr",
  "td",
  "th",
  "section",
  "article",
  "header",
  "footer",
  "figure",
  "figcaption",
  "pre",
]);

const SKIP_TAGS = new Set(["script", "style", "head", "title", "iframe", "object"]);

function isAsciiWhitespace(ch: string): boolean {
  return ch === " " || ch === "\t" || ch === "\n" || ch === "\r" || ch === "\f";
}

/** Collapse ASCII whitespace runs into single spaces and trim edges, matching `tm_ebook::sanitize::collapse_ascii_whitespace`. */
export function collapseAsciiWhitespace(input: string): string {
  let out = "";
  let inWs = true;
  for (const ch of input) {
    if (isAsciiWhitespace(ch)) {
      if (!inWs) {
        out += " ";
        inWs = true;
      }
    } else {
      out += ch;
      inWs = false;
    }
  }
  if (out.endsWith(" ")) out = out.slice(0, -1);
  return out;
}

interface TextCharEntry {
  utf16Start: number;
  utf16End: number;
  normStart: number;
  normEnd: number;
}

interface NormalizedTextNode {
  node: Text;
  /** Inclusive start normalized offset of this node's first emitted char (or cursor if all collapsed). */
  normStart: number;
  /** Exclusive end normalized offset after this node's last emitted char. */
  normEnd: number;
  entries: TextCharEntry[];
}

function closestBlockAncestor(node: Node, root: Element): Element | null {
  let cur: Node | null = node.parentNode;
  while (cur && cur !== root) {
    if (cur.nodeType === 1) {
      const tag = (cur as Element).tagName.toLowerCase();
      // `<mark data-ann-id="...">` is strictly transparent, never a block boundary.
      if (tag !== "mark" && BLOCK_TAGS.has(tag)) {
        return cur as Element;
      }
    }
    cur = cur.parentNode;
  }
  return null;
}

function analyzeDomText(root: Element): { normalizedText: string; nodes: NormalizedTextNode[] } {
  const doc = root.ownerDocument;
  const walker = doc.createTreeWalker(root, 1 | 4 /* SHOW_ELEMENT | SHOW_TEXT */, {
    acceptNode(n) {
      if (n.nodeType === 1) {
        const tag = (n as Element).tagName.toLowerCase();
        if (SKIP_TAGS.has(tag)) return 2; // FILTER_REJECT (skips subtree)
        return 1; // FILTER_ACCEPT
      }
      return 1;
    },
  });

  let normalized = "";
  let normLen = 0;
  let hasEmitted = false;
  let pendingSpace = false;
  let lastBlock: Element | null = null;
  const nodes: NormalizedTextNode[] = [];

  let cur: Node | null = walker.nextNode();
  while (cur) {
    if (cur.nodeType === 1) {
      const tag = (cur as Element).tagName.toLowerCase();
      if (tag !== "mark" && BLOCK_TAGS.has(tag) && hasEmitted) {
        pendingSpace = true;
      }
    } else if (cur.nodeType === 3) {
      const textNode = cur as Text;
      const block = closestBlockAncestor(textNode, root);
      if (hasEmitted && block !== lastBlock) {
        pendingSpace = true;
      }
      lastBlock = block;

      const raw = textNode.data;
      const entries: TextCharEntry[] = [];
      let nodeStart: number | null = null;
      let nodeEnd = normLen;
      let utf16 = 0;

      for (const ch of raw) {
        const utf16Len = ch.length;
        const utf16Start = utf16;
        const utf16End = utf16 + utf16Len;
        utf16 = utf16End;

        if (isAsciiWhitespace(ch)) {
          if (hasEmitted) {
            // Track where the space will sit if a non-ws char follows.
            const spacePos = normLen;
            entries.push({
              utf16Start,
              utf16End,
              normStart: spacePos,
              normEnd: pendingSpace ? spacePos : spacePos + 1,
            });
            pendingSpace = true;
          } else {
            entries.push({ utf16Start, utf16End, normStart: normLen, normEnd: normLen });
          }
        } else {
          if (pendingSpace && hasEmitted) {
            normalized += " ";
            normLen += 1;
            pendingSpace = false;
          }
          const charStart = normLen;
          normalized += ch;
          normLen += 1;
          hasEmitted = true;
          if (nodeStart === null) nodeStart = charStart;
          nodeEnd = normLen;
          entries.push({ utf16Start, utf16End, normStart: charStart, normEnd: normLen });
        }
      }

      nodes.push({
        node: textNode,
        normStart: nodeStart ?? normLen,
        normEnd: nodeStart === null ? normLen : nodeEnd,
        entries,
      });
    }
    cur = walker.nextNode();
  }

  // Clamp any trailing space entries that were never flushed at EOF.
  for (const n of nodes) {
    for (const e of n.entries) {
      if (e.normStart > normLen) e.normStart = normLen;
      if (e.normEnd > normLen) e.normEnd = normLen;
    }
    if (n.normStart > normLen) n.normStart = normLen;
    if (n.normEnd > normLen) n.normEnd = normLen;
  }

  return { normalizedText: normalized, nodes };
}

/** Extract normalized plain text under `root` via `TreeWalker`, ignoring `<mark data-ann-id="...">` wrappers. */
export function getNormalizedContainerText(root: Element): string {
  return analyzeDomText(root).normalizedText;
}

/** Compute normalized `charOffset` for a DOM `(node, offset)` position, invariant under `<mark data-ann-id="...">` wrapping. */
export function charOffsetFromNodeOffset(root: Element, targetNode: Node, targetOffset: number): number {
  const { normalizedText, nodes } = analyzeDomText(root);
  const totalNorm = [...normalizedText].length;
  if (nodes.length === 0) return 0;

  if (targetNode.nodeType === 3) {
    const rec = nodes.find((n) => n.node === targetNode);
    if (!rec) return 0;
    const clamped = Math.max(0, Math.min(targetOffset, rec.node.data.length));
    for (const e of rec.entries) {
      if (clamped <= e.utf16Start) return e.normStart;
      if (clamped < e.utf16End) return e.normStart;
      if (clamped === e.utf16End) return e.normEnd;
    }
    return rec.normEnd;
  }

  // Element boundary: map `(element, childIndex)` to the first text node at/after `childIndex`.
  const children = targetNode.childNodes;
  const idx = Math.max(0, Math.min(targetOffset, children.length));
  const afterNode = children[idx] ?? null;
  if (afterNode) {
    const pos = findFirstNodeAtOrAfter(nodes, afterNode);
    if (pos !== null) return pos;
  }
  const beforeNode = idx > 0 ? children[idx - 1] ?? null : null;
  if (beforeNode) {
    const pos = findLastNodeEndInside(nodes, beforeNode);
    if (pos !== null) return pos;
  }
  return totalNorm;
}

function findFirstNodeAtOrAfter(nodes: NormalizedTextNode[], target: Node): number | null {
  for (const n of nodes) {
    if (target === n.node || target.contains(n.node)) {
      return n.entries[0]?.normStart ?? n.normStart;
    }
    if (
      typeof target.compareDocumentPosition === "function" &&
      (target.compareDocumentPosition(n.node) & 4 /* DOCUMENT_POSITION_FOLLOWING */) !== 0
    ) {
      return n.entries[0]?.normStart ?? n.normStart;
    }
  }
  return null;
}

function findLastNodeEndInside(nodes: NormalizedTextNode[], target: Node): number | null {
  let found: number | null = null;
  for (const n of nodes) {
    if (target === n.node || target.contains(n.node)) {
      found = n.normEnd;
    }
  }
  return found;
}

/** Resolve `[startOffset, endOffset]` in normalized text back to a DOM `Range`, ignoring `<mark data-ann-id="...">`. */
export function rangeFromNormalizedOffsets(
  root: Element,
  startOffset: number,
  endOffset: number,
): Range | null {
  const { nodes } = analyzeDomText(root);
  if (nodes.length === 0) return null;
  const start = Math.max(0, startOffset);
  const end = Math.max(start, endOffset);

  const startPos = locateNormPos(nodes, start, "start");
  const endPos = locateNormPos(nodes, end, "end");
  if (!startPos || !endPos) return null;

  const range = root.ownerDocument.createRange();
  range.setStart(startPos.node, startPos.offset);
  range.setEnd(endPos.node, endPos.offset);
  return range;
}

function locateNormPos(
  nodes: NormalizedTextNode[],
  normOffset: number,
  edge: "start" | "end",
): { node: Text; offset: number } | null {
  for (const n of nodes) {
    for (const e of n.entries) {
      if (e.normStart === e.normEnd) continue;
      if (edge === "start") {
        if (normOffset <= e.normStart) return { node: n.node, offset: e.utf16Start };
        if (normOffset < e.normEnd) return { node: n.node, offset: e.utf16Start };
      } else {
        if (normOffset <= e.normStart) return { node: n.node, offset: e.utf16Start };
        if (normOffset <= e.normEnd) return { node: n.node, offset: e.utf16End };
      }
    }
  }
  const last = nodes[nodes.length - 1];
  return last ? { node: last.node, offset: last.node.data.length } : null;
}

/** Remove all injected `<mark data-ann-id="...">` wrappers and normalize adjacent text nodes. */
export function clearHighlightMarks(root: Element): void {
  const marks = root.querySelectorAll("mark[data-ann-id]");
  for (const mark of marks) {
    const parent = mark.parentNode;
    if (!parent) continue;
    while (mark.firstChild) {
      parent.insertBefore(mark.firstChild, mark);
    }
    parent.removeChild(mark);
  }
  root.normalize();
}

export interface AppliedHighlightSpan {
  syncUuid: string;
  startOffset: number;
  endOffset: number;
  color: AnnotationColor;
  note: string;
}

/**
 * Wrap normalized character ranges in `<mark data-ann-id="..." data-color="...">` elements.
 * Splits across inline/block element boundaries per text-node slice so DOM structure stays valid
 * and `charOffset` remains invariant.
 */
export function applyHighlightMarks(
  root: Element,
  spans: AppliedHighlightSpan[],
): void {
  clearHighlightMarks(root);
  if (spans.length === 0) return;

  const sorted = [...spans]
    .filter((s) => s.endOffset > s.startOffset)
    .sort((a, b) => a.startOffset - b.startOffset);

  for (const span of sorted) {
    // Re-analyze after previous wraps since wrapping splits Text nodes cleanly without changing norm offsets.
    const { nodes } = analyzeDomText(root);
    const slices: { node: Text; utf16Start: number; utf16End: number }[] = [];

    for (const n of nodes) {
      let sliceStart: number | null = null;
      let sliceEnd: number | null = null;
      for (const e of n.entries) {
        if (e.normEnd <= span.startOffset || e.normStart >= span.endOffset) continue;
        // Skip pure collapsed whitespace at boundary unless strictly inside span
        if (e.normStart === e.normEnd) continue;
        if (sliceStart === null) sliceStart = e.utf16Start;
        sliceEnd = e.utf16End;
      }
      if (sliceStart !== null && sliceEnd !== null && sliceEnd > sliceStart) {
        slices.push({ node: n.node, utf16Start: sliceStart, utf16End: sliceEnd });
      }
    }

    for (const sl of slices) {
      const range = root.ownerDocument.createRange();
      range.setStart(sl.node, sl.utf16Start);
      range.setEnd(sl.node, sl.utf16End);
      const mark = root.ownerDocument.createElement("mark");
      mark.setAttribute("data-ann-id", span.syncUuid);
      mark.setAttribute("data-color", span.color);
      if (span.note) mark.setAttribute("title", span.note);
      range.surroundContents(mark);
    }
  }
}

export function extractHighlightsForSpine(
  annotations: EbookAnnotationDto[],
  chapterId: number,
  spineIndex: number,
): AppliedHighlightSpan[] {
  const out: AppliedHighlightSpan[] = [];
  for (const ann of annotations) {
    if (ann.chapterId !== chapterId) continue;
    const s = parseEbookLocator(ann.locatorStart);
    const e = parseEbookLocator(ann.locatorEnd);
    if (!s || !e) continue;
    if (s.spineIndex !== spineIndex) continue;
    const startOffset = s.charOffset;
    const endOffset = e.spineIndex === spineIndex ? Math.max(startOffset, e.charOffset) : startOffset + ann.selectedText.length;
    if (endOffset <= startOffset) continue;
    out.push({
      syncUuid: ann.syncUuid,
      startOffset,
      endOffset,
      color: normalizeColor(ann.color),
      note: ann.note,
    });
  }
  return out;
}

// ---- Chapter HTML resource URL rewriting & defensive sanitization ----

const DANGEROUS_URL_RE = /^\s*(javascript|vbscript):/i;

export function rewriteChapterHtmlUrls(
  html: string,
  chapterId: number,
  windows?: boolean,
): string {
  if (!html) return "";
  if (typeof DOMParser === "undefined") return html;
  const doc = new DOMParser().parseFromString(html, "text/html");
  // Remove any blocked elements defensively
  for (const bad of doc.querySelectorAll("script, iframe, object, embed, applet, form, base")) {
    bad.remove();
  }
  const rewriteRel = (raw: string): string => {
    const trimmed = raw.trim();
    if (!trimmed) return trimmed;
    if (DANGEROUS_URL_RE.test(trimmed)) return "#";
    if (trimmed.startsWith("data:")) {
      return /^data:image\//i.test(trimmed) ? trimmed : "#";
    }
    if (
      trimmed.startsWith("#") ||
      trimmed.startsWith("http://") ||
      trimmed.startsWith("https://") ||
      trimmed.startsWith("tm://") ||
      trimmed.startsWith("http://tm.localhost/")
    ) {
      return trimmed;
    }
    return ebookResUrl(chapterId, trimmed, windows);
  };

  for (const el of doc.body.querySelectorAll("*")) {
    // Strip inline event handlers
    for (const attr of [...el.attributes]) {
      if (attr.name.toLowerCase().startsWith("on")) {
        el.removeAttribute(attr.name);
      }
    }
    const tag = el.tagName.toLowerCase();
    for (const attrName of ["src", "poster", "xlink:href"]) {
      const val = el.getAttribute(attrName);
      if (val !== null) el.setAttribute(attrName, rewriteRel(val));
    }
    const href = el.getAttribute("href");
    if (href !== null) {
      if (tag === "a") {
        const trimmed = href.trim();
        if (DANGEROUS_URL_RE.test(trimmed)) {
          el.setAttribute("href", "#");
        }
      } else {
        el.setAttribute("href", rewriteRel(href));
      }
    }
  }
  return doc.body.innerHTML;
}

// ---- PDF [0..1] rect + quote/prefix/suffix/occ helpers ----

export interface RectLike {
  left: number;
  top: number;
  width: number;
  height: number;
  right: number;
  bottom: number;
}

/**
 * Convert viewport pixel client rects from a DOM selection into page-normalized `[0..1]`
 * top-left-origin `PdfRect`s compatible with Android `pdfbox-android`.
 */
export function normalizePdfRects(rects: RectLike[], container: RectLike): PdfRect[] {
  if (container.width <= 0 || container.height <= 0) return [];
  const raw: PdfRect[] = [];
  for (const r of rects) {
    if (r.width <= 0.5 || r.height <= 0.5) continue;
    const x1 = clamp((r.left - container.left) / container.width, 0, 1);
    const y1 = clamp((r.top - container.top) / container.height, 0, 1);
    const x2 = clamp((r.right - container.left) / container.width, 0, 1);
    const y2 = clamp((r.bottom - container.top) / container.height, 0, 1);
    const w = x2 - x1;
    const h = y2 - y1;
    if (w <= 0 || h <= 0) continue;
    raw.push({
      x: roundRectVal(x1),
      y: roundRectVal(y1),
      w: roundRectVal(w),
      h: roundRectVal(h),
    });
  }
  // Merge adjacent rects on the same line (similar y and h, small horizontal gap)
  raw.sort((a, b) => (Math.abs(a.y - b.y) < 0.008 ? a.x - b.x : a.y - b.y));
  const merged: PdfRect[] = [];
  for (const r of raw) {
    const prev = merged[merged.length - 1];
    if (
      prev &&
      Math.abs(prev.y - r.y) < 0.008 &&
      Math.abs(prev.h - r.h) < 0.01 &&
      r.x <= prev.x + prev.w + 0.012
    ) {
      const right = Math.max(prev.x + prev.w, r.x + r.w);
      const top = Math.min(prev.y, r.y);
      const bottom = Math.max(prev.y + prev.h, r.y + r.h);
      prev.x = roundRectVal(Math.min(prev.x, r.x));
      prev.y = roundRectVal(top);
      prev.w = roundRectVal(right - prev.x);
      prev.h = roundRectVal(bottom - top);
    } else {
      merged.push({ ...r });
    }
  }
  return merged;
}

const CONTEXT_LEN = 24;

export function buildPdfQuoteContext(
  pageText: string,
  selectedText: string,
  hintOffset?: number,
): { quote: string; prefix: string; suffix: string; occ: number } {
  const quote = collapseAsciiWhitespace(selectedText);
  if (!quote) return { quote: "", prefix: "", suffix: "", occ: 0 };
  const normPage = collapseAsciiWhitespace(pageText);
  if (!normPage) return { quote, prefix: "", suffix: "", occ: 0 };

  const indices: number[] = [];
  let cursor = 0;
  while (cursor <= normPage.length) {
    const idx = normPage.indexOf(quote, cursor);
    if (idx < 0) break;
    indices.push(idx);
    cursor = idx + Math.max(1, quote.length);
  }
  if (indices.length === 0) {
    return { quote, prefix: "", suffix: "", occ: 0 };
  }

  let occ = 0;
  if (hintOffset !== undefined && Number.isFinite(hintOffset)) {
    let bestDist = Infinity;
    for (let i = 0; i < indices.length; i++) {
      const d = Math.abs((indices[i] ?? 0) - hintOffset);
      if (d < bestDist) {
        bestDist = d;
        occ = i;
      }
    }
  }
  const matchIdx = indices[occ] ?? 0;
  const prefix = normPage.slice(Math.max(0, matchIdx - CONTEXT_LEN), matchIdx);
  const suffix = normPage.slice(matchIdx + quote.length, matchIdx + quote.length + CONTEXT_LEN);
  return { quote, prefix, suffix, occ };
}

export function findPdfQuoteOffsets(
  pageText: string,
  locator: Pick<PdfLocator, "quote" | "prefix" | "suffix" | "occ">,
): { start: number; end: number } | null {
  const quote = collapseAsciiWhitespace(locator.quote);
  if (!quote) return null;
  const normPage = collapseAsciiWhitespace(pageText);
  const matches: number[] = [];
  let cursor = 0;
  while (cursor <= normPage.length) {
    const idx = normPage.indexOf(quote, cursor);
    if (idx < 0) break;
    matches.push(idx);
    cursor = idx + Math.max(1, quote.length);
  }
  if (matches.length === 0) return null;

  // Prefer match where prefix/suffix context also agrees
  if (locator.prefix || locator.suffix) {
    let bestIdx = -1;
    let bestScore = 0;
    for (const m of matches) {
      let score = 0;
      if (locator.prefix) {
        const pre = normPage.slice(Math.max(0, m - locator.prefix.length), m);
        if (pre === locator.prefix) score += 2;
        else if (pre.endsWith(locator.prefix.slice(-8))) score += 1;
      }
      if (locator.suffix) {
        const suf = normPage.slice(m + quote.length, m + quote.length + locator.suffix.length);
        if (suf === locator.suffix) score += 2;
        else if (suf.startsWith(locator.suffix.slice(0, 8))) score += 1;
      }
      if (score > bestScore) {
        bestScore = score;
        bestIdx = m;
      }
    }
    if (bestIdx >= 0) return { start: bestIdx, end: bestIdx + quote.length };
  }

  const chosen = matches[Math.min(Math.max(0, locator.occ), matches.length - 1)] ?? matches[0]!;
  return { start: chosen, end: chosen + quote.length };
}

// ---- Search snippet & client-side PDF text search fallback ----

export function splitSearchSnippet(
  snippet: string,
  matchStart: number,
  matchLen: number,
): { before: string; match: string; after: string } {
  const chars = [...snippet];
  const s = clamp(Math.floor(matchStart), 0, chars.length);
  const e = clamp(s + Math.max(0, Math.floor(matchLen)), s, chars.length);
  return {
    before: chars.slice(0, s).join(""),
    match: chars.slice(s, e).join(""),
    after: chars.slice(e).join(""),
  };
}

export function searchPdfPages(
  pages: { page: number; title?: string; plainText: string }[],
  query: string,
  maxHitsPerPage = 20,
): EbookSearchHitDto[] {
  const q = query.trim().toLowerCase();
  if (!q || maxHitsPerPage <= 0) return [];
  const qChars = [...q].length;
  const out: EbookSearchHitDto[] = [];

  for (const p of pages) {
    if (!p.plainText) continue;
    const lower = p.plainText.toLowerCase();
    const matches: EbookSearchHitDto["matches"] = [];
    let cursor = 0;
    while (matches.length < maxHitsPerPage) {
      const idx = lower.indexOf(q, cursor);
      if (idx < 0) break;
      const charOffset = [...p.plainText.slice(0, idx)].length;
      const chars = [...p.plainText];
      const snipStart = Math.max(0, charOffset - 36);
      const snipEnd = Math.min(chars.length, charOffset + qChars + 48);
      const pre = snipStart > 0 ? "..." : "";
      const suf = snipEnd < chars.length ? "..." : "";
      const snippet = pre + chars.slice(snipStart, snipEnd).join("") + suf;
      matches.push({
        charOffset,
        snippet,
        matchStart: [...pre].length + (charOffset - snipStart),
        matchLen: qChars,
      });
      cursor = idx + Math.max(1, q.length);
    }
    if (matches.length > 0) {
      out.push({
        chapterIndex: p.page,
        chapterTitle: p.title ?? `Page ${p.page + 1}`,
        matches,
      });
    }
  }
  return out;
}
