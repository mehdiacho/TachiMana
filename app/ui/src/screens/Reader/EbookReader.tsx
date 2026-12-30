// Reflowable Ebook Reader & Study Tools (EPUB, FB2, MOBI, AZW3, TXT) — Milestone M6.
import {
  AlignJustify,
  AlignLeft,
  ArrowLeft,
  Bookmark,
  BookmarkCheck,
  BookOpen,
  ChevronLeft,
  ChevronRight,
  Highlighter,
  ListTree,
  Maximize,
  Minimize,
  Minus,
  PanelLeftClose,
  PanelLeftOpen,
  Plus,
  Search,
  SlidersHorizontal,
  StickyNote,
  Trash2,
  X,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import {
  ebookApi,
  ebookKeys,
  useEbookAnnotationDelete,
  useEbookAnnotations,
  useEbookAnnotationUpsert,
  useEbookBookmarkDelete,
  useEbookBookmarks,
  useEbookBookmarkUpsert,
  useEbookChapter,
  useEbookDocument,
  useEbookSearch,
} from "../../api/ebook";
import { useLibraryInvalidate, useSetSettings, useSettings } from "../../api/queries";
import { ErrorState, IconButton, Loading, OutlinedButton, PrimaryButton, TextButton } from "../../components/ui";
import type { CmdError } from "../../gen/CmdError";
import type { EbookAnnotationDto } from "../../gen/EbookAnnotationDto";
import type { EbookBookmarkDto } from "../../gen/EbookBookmarkDto";
import type { EbookSearchHitDto } from "../../gen/EbookSearchHitDto";
import type { EbookTocEntryDto } from "../../gen/EbookTocEntryDto";
import type { MangaDetailDto } from "../../gen/MangaDetailDto";
import {
  ANNOTATION_COLORS,
  applyHighlightMarks,
  charOffsetFromNodeOffset,
  clamp,
  collapseAsciiWhitespace,
  EBOOK_FONT_FAMILIES,
  EBOOK_THEMES,
  extractHighlightsForSpine,
  fractionFromPermille,
  getNormalizedContainerText,
  normalizeColor,
  parseEbookLocator,
  permilleFromFraction,
  rangeFromNormalizedOffsets,
  resolveTypographySettings,
  rewriteChapterHtmlUrls,
  serializeEbookLocator,
  splitSearchSnippet,
  type AnnotationColor,
  type EbookFontFamily,
  type EbookLocator,
  type EbookTheme,
} from "../../lib/ebook";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "../../store/activity";
import { useUi } from "../../store/ui";
import s from "./EbookReader.module.css";

export type StudyDrawerTab = "toc" | "bookmarks" | "highlights" | "search" | "settings";

// ---- Reusable Study UI Components (shared with PdfReader.tsx) ----

export function SelectionColorPill({
  x,
  y,
  onPickColor,
  onAddNote,
}: {
  x: number;
  y: number;
  onPickColor: (color: AnnotationColor) => void;
  onAddNote: () => void;
}) {
  const clampedX = clamp(x, 120, typeof window !== "undefined" ? window.innerWidth - 120 : x);
  const clampedY = Math.max(54, y);
  return (
    <div
      className={s.selectionPill}
      style={{ left: clampedX, top: clampedY }}
      role="toolbar"
      aria-label="Highlight selection"
      onMouseDown={(e) => e.preventDefault()}
    >
      {ANNOTATION_COLORS.map((c) => (
        <button
          key={c.id}
          type="button"
          className={s.swatch}
          data-color={c.id}
          title={`Highlight ${c.label}`}
          aria-label={`Highlight ${c.label}`}
          onClick={() => onPickColor(c.id)}
        />
      ))}
      <span className={s.pillDivider} />
      <button type="button" className={s.pillBtn} onClick={onAddNote}>
        <StickyNote size={14} /> Add note
      </button>
    </div>
  );
}

export function AnnotationPopover({
  title,
  quote,
  initialNote,
  initialColor,
  x,
  y,
  canDelete,
  onSave,
  onDelete,
  onClose,
}: {
  title: string;
  quote: string;
  initialNote: string;
  initialColor: AnnotationColor;
  x: number;
  y: number;
  canDelete?: boolean;
  onSave: (note: string, color: AnnotationColor) => void;
  onDelete?: () => void;
  onClose: () => void;
}) {
  const [note, setNote] = useState(initialNote);
  const [color, setColor] = useState<AnnotationColor>(initialColor);
  const maxLeft = typeof window !== "undefined" ? Math.max(12, window.innerWidth - 336) : x;
  const maxTop = typeof window !== "undefined" ? Math.max(12, window.innerHeight - 280) : y;
  const left = clamp(x - 160, 12, maxLeft);
  const top = clamp(y + 12, 56, maxTop);

  return (
    <div className={s.popoverCard} style={{ left, top }} role="dialog" aria-label={title}>
      <div className={s.popoverHead}>
        <span className={s.popoverTitle}>{title}</span>
        <IconButton icon={X} label="Close" size={16} onClick={onClose} />
      </div>
      {quote && <div className={s.popoverQuote}>{quote}</div>}
      <div className={s.segRow}>
        {ANNOTATION_COLORS.map((c) => (
          <button
            key={c.id}
            type="button"
            className={s.swatch}
            data-color={c.id}
            data-selected={color === c.id}
            aria-label={c.label}
            title={c.label}
            onClick={() => setColor(c.id)}
          />
        ))}
      </div>
      <textarea
        className={s.noteInput}
        value={note}
        onChange={(e) => setNote(e.target.value)}
        placeholder="Write a note (optional)…"
        autoFocus
      />
      <div className={s.popoverActions}>
        {canDelete && onDelete && (
          <TextButton onClick={onDelete} aria-label="Delete highlight">
            <Trash2 size={15} /> Delete
          </TextButton>
        )}
        <span style={{ flex: 1 }} />
        <OutlinedButton onClick={onClose}>Cancel</OutlinedButton>
        <PrimaryButton onClick={() => onSave(note, color)}>Save</PrimaryButton>
      </div>
    </div>
  );
}

export function TocTreeList({
  entries,
  activeSpine,
  onSelect,
  depth = 0,
}: {
  entries: EbookTocEntryDto[];
  activeSpine: number | null;
  onSelect: (entry: EbookTocEntryDto) => void;
  depth?: number;
}) {
  return (
    <>
      {entries.map((entry, idx) => {
        const active = entry.spineIndex !== null && entry.spineIndex === activeSpine;
        return (
          <div key={`${depth}-${idx}-${entry.title}`}>
            <button
              type="button"
              className={s.tocItem}
              data-active={active}
              style={{ paddingLeft: 10 + depth * 14 }}
              onClick={() => onSelect(entry)}
            >
              <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                {entry.title}
              </span>
            </button>
            {entry.children.length > 0 && (
              <TocTreeList
                entries={entry.children}
                activeSpine={activeSpine}
                onSelect={onSelect}
                depth={depth + 1}
              />
            )}
          </div>
        );
      })}
    </>
  );
}

export function StudyDrawer({
  tab,
  onTabChange,
  onClose,
  showSettingsTab,
  toc,
  activeSpine,
  onSelectToc,
  bookmarks,
  bookmarkDefaultLabel,
  bookmarkDefaultExcerpt,
  onAddBookmark,
  onJumpBookmark,
  onDeleteBookmark,
  annotations,
  onJumpAnnotation,
  onEditAnnotation,
  onDeleteAnnotation,
  searchQuery,
  onSearchQueryChange,
  searchHits,
  searchLoading,
  onJumpSearchHit,
  settingsContent,
}: {
  tab: StudyDrawerTab;
  onTabChange: (t: StudyDrawerTab) => void;
  onClose: () => void;
  showSettingsTab: boolean;
  toc: EbookTocEntryDto[];
  activeSpine: number | null;
  onSelectToc: (entry: EbookTocEntryDto) => void;
  bookmarks: EbookBookmarkDto[];
  bookmarkDefaultLabel: string;
  bookmarkDefaultExcerpt: string;
  onAddBookmark: (label: string) => void;
  onJumpBookmark: (b: EbookBookmarkDto) => void;
  onDeleteBookmark: (b: EbookBookmarkDto) => void;
  annotations: EbookAnnotationDto[];
  onJumpAnnotation: (a: EbookAnnotationDto) => void;
  onEditAnnotation: (a: EbookAnnotationDto) => void;
  onDeleteAnnotation: (a: EbookAnnotationDto) => void;
  searchQuery: string;
  onSearchQueryChange: (q: string) => void;
  searchHits: EbookSearchHitDto[];
  searchLoading: boolean;
  onJumpSearchHit: (chapterIndex: number, charOffset: number, query: string) => void;
  settingsContent?: ReactNode;
}) {
  const [bmLabel, setBmLabel] = useState("");
  const tabs: { id: StudyDrawerTab; label: string }[] = [
    { id: "toc", label: "Contents" },
    { id: "bookmarks", label: `Marks (${bookmarks.length})` },
    { id: "highlights", label: `Notes (${annotations.length})` },
    { id: "search", label: "Search" },
    ...(showSettingsTab ? [{ id: "settings" as const, label: "Display" }] : []),
  ];

  const titles: Record<StudyDrawerTab, string> = {
    toc: "Table of Contents",
    bookmarks: "Bookmarks",
    highlights: "Highlights & Notes",
    search: "Search in Book",
    settings: "Reading Display",
  };

  return (
    <aside className={s.drawer} aria-label={titles[tab]}>
      <div className={s.drawerHead}>
        <span className={s.drawerTitle}>{titles[tab]}</span>
        <IconButton icon={X} label="Close drawer" size={18} onClick={onClose} />
      </div>
      <div className={s.drawerTabs} role="tablist">
        {tabs.map((t) => (
          <button
            key={t.id}
            type="button"
            role="tab"
            aria-selected={tab === t.id}
            className={s.drawerTab}
            data-active={tab === t.id}
            onClick={() => onTabChange(t.id)}
          >
            {t.label}
          </button>
        ))}
      </div>
      <div className={s.drawerBody}>
        {tab === "toc" &&
          (toc.length === 0 ? (
            <div className={s.drawerEmpty}>No table of contents entries in this book.</div>
          ) : (
            <TocTreeList entries={toc} activeSpine={activeSpine} onSelect={onSelectToc} />
          ))}

        {tab === "bookmarks" && (
          <>
            <form
              className={s.addForm}
              onSubmit={(e) => {
                e.preventDefault();
                onAddBookmark(bmLabel.trim() || bookmarkDefaultLabel);
                setBmLabel("");
              }}
            >
              <input
                className={s.textField}
                type="text"
                value={bmLabel}
                onChange={(e) => setBmLabel(e.target.value)}
                placeholder={`Label (${bookmarkDefaultLabel})`}
              />
              {bookmarkDefaultExcerpt && (
                <div className={s.studyExcerpt}>{bookmarkDefaultExcerpt}</div>
              )}
              <PrimaryButton type="submit">
                <Bookmark size={15} /> Bookmark current position
              </PrimaryButton>
            </form>
            {bookmarks.length === 0 ? (
              <div className={s.drawerEmpty}>No bookmarks yet.</div>
            ) : (
              bookmarks.map((b) => (
                <div key={b.id} className={s.studyCard}>
                  <div className={s.studyCardHead}>
                    <button
                      type="button"
                      className={s.studyJump}
                      onClick={() => onJumpBookmark(b)}
                    >
                      <span className={s.studyLabel}>{b.label}</span>
                      {b.excerpt && <span className={s.studyExcerpt}>{b.excerpt}</span>}
                    </button>
                    <IconButton
                      icon={Trash2}
                      label={`Delete bookmark ${b.label}`}
                      size={16}
                      onClick={() => onDeleteBookmark(b)}
                    />
                  </div>
                </div>
              ))
            )}
          </>
        )}

        {tab === "highlights" &&
          (annotations.length === 0 ? (
            <div className={s.drawerEmpty}>
              Select text in the book to highlight or add a study note.
            </div>
          ) : (
            annotations.map((ann) => (
              <div key={ann.syncUuid} className={s.studyCard}>
                <div className={s.studyCardHead}>
                  <span className={s.colorDot} data-color={normalizeColor(ann.color)} />
                  <button
                    type="button"
                    className={s.studyJump}
                    onClick={() => onJumpAnnotation(ann)}
                  >
                    <span className={s.studyExcerpt}>{ann.selectedText || "(Highlight)"}</span>
                  </button>
                  <IconButton
                    icon={StickyNote}
                    label="Edit note"
                    size={16}
                    onClick={() => onEditAnnotation(ann)}
                  />
                  <IconButton
                    icon={Trash2}
                    label="Delete highlight"
                    size={16}
                    onClick={() => onDeleteAnnotation(ann)}
                  />
                </div>
                {ann.note && <div className={s.studyNote}>{ann.note}</div>}
              </div>
            ))
          ))}

        {tab === "search" && (
          <>
            <div className={s.searchBar}>
              <Search size={15} />
              <input
                type="search"
                value={searchQuery}
                onChange={(e) => onSearchQueryChange(e.target.value)}
                placeholder="Search text in book…"
                aria-label="Search in book"
                autoFocus
              />
              {searchQuery && (
                <IconButton
                  icon={X}
                  label="Clear search"
                  size={15}
                  onClick={() => onSearchQueryChange("")}
                />
              )}
            </div>
            {searchQuery.trim().length === 0 ? (
              <div className={s.drawerEmpty}>Type a phrase to search across the entire book.</div>
            ) : searchLoading ? (
              <Loading label="Searching…" />
            ) : searchHits.length === 0 ? (
              <div className={s.drawerEmpty}>No matches found for “{searchQuery.trim()}”.</div>
            ) : (
              searchHits.map((hit) => (
                <div key={hit.chapterIndex}>
                  <div className={s.searchGroupTitle}>{hit.chapterTitle}</div>
                  {hit.matches.map((m, idx) => {
                    const seg = splitSearchSnippet(m.snippet, m.matchStart, m.matchLen);
                    return (
                      <button
                        key={`${hit.chapterIndex}-${m.charOffset}-${idx}`}
                        type="button"
                        className={s.searchHit}
                        onClick={() =>
                          onJumpSearchHit(hit.chapterIndex, m.charOffset, searchQuery.trim())
                        }
                      >
                        {seg.before}
                        <mark className={s.searchMatch}>{seg.match}</mark>
                        {seg.after}
                      </button>
                    );
                  })}
                </div>
              ))
            )}
          </>
        )}

        {tab === "settings" && settingsContent}
      </div>
    </aside>
  );
}

// ---- Reflowable Ebook Reader ----

interface PendingJump {
  spineIndex: number;
  charOffset?: number;
  anchor?: string;
  fraction?: number;
  toEnd?: boolean;
}

interface SelectionDraft {
  startOffset: number;
  endOffset: number;
  selectedText: string;
  x: number;
  y: number;
}

export function EbookReader({
  detail,
  chapterId,
  initialLocator,
}: {
  detail: MangaDetailDto;
  chapterId: number;
  initialLocator?: string | null;
}) {
  const close = useUi((u) => u.closeReader);
  const immersive = useUi((u) => u.immersive);
  const setImmersive = useUi((u) => u.setImmersive);
  const beside = useUi((u) => u.besideLibrary);
  const setBeside = useUi((u) => u.setBesideLibrary);
  const onLibrary = useUi((u) => u.screen === "library");

  const qc = useQueryClient();
  const invalidate = useLibraryInvalidate();
  const settingsQ = useSettings();
  const saveSettings = useSetSettings();
  const typo = useMemo(() => resolveTypographySettings(settingsQ.data), [settingsQ.data]);

  const docQ = useEbookDocument(chapterId);
  const bookmarksQ = useEbookBookmarks(detail.manga.id);
  const annotationsQ = useEbookAnnotations(detail.manga.id);
  const upsertBookmark = useEbookBookmarkUpsert(detail.manga.id);
  const deleteBookmark = useEbookBookmarkDelete(detail.manga.id);
  const upsertAnnotation = useEbookAnnotationUpsert(detail.manga.id);
  const deleteAnnotation = useEbookAnnotationDelete(detail.manga.id);

  const chapterRow = detail.chapters.find((c) => c.id === chapterId);
  const [spineIndex, setSpineIndex] = useState(0);
  const initializedRef = useRef<number | null>(null);
  const pendingJumpRef = useRef<PendingJump | null>(null);

  const [drawer, setDrawer] = useState<StudyDrawerTab | null>(null);
  const [searchInput, setSearchInput] = useState("");
  const [debouncedQuery, setDebouncedQuery] = useState("");
  useEffect(() => {
    const t = setTimeout(() => setDebouncedQuery(searchInput.trim()), 220);
    return () => clearTimeout(t);
  }, [searchInput]);
  const searchQ = useEbookSearch(chapterId, debouncedQuery);

  // Initialize starting position once document opens
  useEffect(() => {
    const doc = docQ.data;
    if (!doc || initializedRef.current === chapterId) return;
    initializedRef.current = chapterId;

    const rawLoc = initialLocator ?? doc.locatorJson ?? chapterRow?.ebookLocator ?? null;
    const parsed = parseEbookLocator(rawLoc);
    if (parsed) {
      const targetSpine = clamp(parsed.spineIndex, 0, Math.max(0, doc.chapterCount - 1));
      pendingJumpRef.current = {
        spineIndex: targetSpine,
        charOffset: parsed.charOffset,
        elementId: parsed.elementId,
        fraction: parsed.fraction,
      } as PendingJump;
      setSpineIndex(targetSpine);
    } else if (!doc.read && doc.lastPageRead > 0 && doc.chapterCount > 0) {
      const frac = fractionFromPermille(doc.lastPageRead);
      const targetSpine = clamp(
        Math.floor(frac * doc.chapterCount),
        0,
        Math.max(0, doc.chapterCount - 1),
      );
      const inSpineFrac = clamp(frac * doc.chapterCount - targetSpine, 0, 1);
      pendingJumpRef.current = { spineIndex: targetSpine, fraction: inSpineFrac };
      setSpineIndex(targetSpine);
    } else {
      setSpineIndex(0);
    }
  }, [docQ.data, chapterId, initialLocator, chapterRow?.ebookLocator]);

  // Also respond when initialLocator changes while already open
  useEffect(() => {
    const doc = docQ.data;
    if (!doc || !initialLocator) return;
    const parsed = parseEbookLocator(initialLocator);
    if (!parsed) return;
    const targetSpine = clamp(parsed.spineIndex, 0, Math.max(0, doc.chapterCount - 1));
    pendingJumpRef.current = {
      spineIndex: targetSpine,
      charOffset: parsed.charOffset,
      fraction: parsed.fraction,
    };
    setSpineIndex(targetSpine);
  }, [initialLocator, docQ.data]);

  const chapterQ = useEbookChapter(chapterId, docQ.data ? spineIndex : null);
  const rewrittenHtml = useMemo(
    () => rewriteChapterHtmlUrls(chapterQ.data?.html ?? "", chapterId),
    [chapterQ.data?.html, chapterId],
  );

  // Refs for reading surfaces
  const contentRef = useRef<HTMLDivElement>(null);
  const scrollViewportRef = useRef<HTMLDivElement>(null);
  const pagedViewportRef = useRef<HTMLDivElement>(null);
  const [viewportSize, setViewportSize] = useState({ width: 760, height: 600 });
  const [pageIndex, setPageIndex] = useState(0);
  const [totalPages, setTotalPages] = useState(1);
  const [scrollFrac, setScrollFrac] = useState(0);

  // Floating selection & note popovers
  const [selectionDraft, setSelectionDraft] = useState<SelectionDraft | null>(null);
  const [noteEditor, setNoteEditor] = useState<{
    syncUuid?: string;
    startOffset: number;
    endOffset: number;
    quote: string;
    note: string;
    color: AnnotationColor;
    x: number;
    y: number;
  } | null>(null);

  // Measure paginated viewport size
  useEffect(() => {
    const el = pagedViewportRef.current;
    if (!el || !typo.paginated) return;
    const update = () => {
      const r = el.getBoundingClientRect();
      if (r.width > 0 && r.height > 0) {
        setViewportSize({ width: Math.floor(r.width), height: Math.floor(r.height) });
      }
    };
    update();
    const ro = new ResizeObserver(update);
    ro.observe(el);
    return () => ro.disconnect();
  }, [typo.paginated, drawer]);

  const frameW = Math.max(280, Math.min(viewportSize.width, 760 + typo.margin * 2));
  const colW = Math.max(200, frameW - typo.margin * 2);
  const colGap = typo.margin * 2;

  const spineSpans = useMemo(
    () => extractHighlightsForSpine(annotationsQ.data ?? [], chapterId, spineIndex),
    [annotationsQ.data, chapterId, spineIndex],
  );

  const recomputePages = useCallback(() => {
    const colEl = contentRef.current;
    if (!colEl || !typo.paginated) return;
    const sw = colEl.scrollWidth;
    const pages = Math.max(1, Math.ceil((sw - 4) / frameW));
    setTotalPages(pages);
    setPageIndex((p) => clamp(p, 0, pages - 1));
  }, [typo.paginated, frameW]);

  const jumpInsideDom = useCallback(
    (jump: PendingJump) => {
      const el = contentRef.current;
      if (!el) return;
      if (typo.paginated) {
        const sw = el.scrollWidth;
        const pages = Math.max(1, Math.ceil((sw - 4) / frameW));
        setTotalPages(pages);
        if (jump.toEnd) {
          setPageIndex(pages - 1);
          return;
        }
        if (jump.anchor) {
          const target = el.querySelector<HTMLElement>(`#${CSS.escape(jump.anchor)}`);
          if (target) {
            const left = target.getBoundingClientRect().left - el.getBoundingClientRect().left;
            setPageIndex(clamp(Math.floor(left / frameW), 0, pages - 1));
            return;
          }
        }
        if (jump.charOffset !== undefined && jump.charOffset > 0) {
          const range = rangeFromNormalizedOffsets(el, jump.charOffset, jump.charOffset + 1);
          if (range) {
            const r = range.getBoundingClientRect();
            const elRect = el.getBoundingClientRect();
            if (r.width > 0 || r.height > 0) {
              const left = r.left - elRect.left;
              setPageIndex(clamp(Math.floor(left / frameW), 0, pages - 1));
              return;
            }
          }
        }
        if (jump.fraction !== undefined && jump.fraction > 0) {
          setPageIndex(clamp(Math.round(jump.fraction * Math.max(0, pages - 1)), 0, pages - 1));
          return;
        }
        setPageIndex(0);
      } else {
        const sv = scrollViewportRef.current;
        if (!sv) return;
        if (jump.toEnd) {
          sv.scrollTop = sv.scrollHeight;
          return;
        }
        if (jump.anchor) {
          const target = el.querySelector<HTMLElement>(`#${CSS.escape(jump.anchor)}`);
          if (target) {
            target.scrollIntoView({ block: "start" });
            return;
          }
        }
        if (jump.charOffset !== undefined && jump.charOffset > 0) {
          const range = rangeFromNormalizedOffsets(el, jump.charOffset, jump.charOffset + 1);
          if (range) {
            const r = range.getBoundingClientRect();
            const svRect = sv.getBoundingClientRect();
            sv.scrollTop = Math.max(0, sv.scrollTop + (r.top - svRect.top) - 24);
            return;
          }
        }
        if (jump.fraction !== undefined && jump.fraction > 0) {
          sv.scrollTop = jump.fraction * Math.max(0, sv.scrollHeight - sv.clientHeight);
          return;
        }
        sv.scrollTop = 0;
      }
    },
    [typo.paginated, frameW],
  );

  // Inject chapter HTML into contentRef without React clobbering <mark> elements
  useEffect(() => {
    const el = contentRef.current;
    if (!el || !chapterQ.data || chapterQ.data.index !== spineIndex) return;
    el.innerHTML = rewrittenHtml;
    applyHighlightMarks(el, spineSpans);

    const imgs = [...el.querySelectorAll("img")];
    const onImgLoad = () => recomputePages();
    for (const img of imgs) img.addEventListener("load", onImgLoad);

    const raf = requestAnimationFrame(() => {
      recomputePages();
      const pending = pendingJumpRef.current;
      if (pending && pending.spineIndex === spineIndex) {
        pendingJumpRef.current = null;
        jumpInsideDom(pending);
      } else if (typo.paginated) {
        setPageIndex(0);
      } else if (scrollViewportRef.current) {
        scrollViewportRef.current.scrollTop = 0;
        setScrollFrac(0);
      }
    });

    return () => {
      cancelAnimationFrame(raf);
      for (const img of imgs) img.removeEventListener("load", onImgLoad);
    };
  }, [
    rewrittenHtml,
    chapterQ.data,
    spineIndex,
    typo.paginated,
    recomputePages,
    jumpInsideDom,
    // eslint-disable-next-line react-hooks/exhaustive-deps
  ]);

  // Re-apply highlight marks when annotations update without resetting scroll/page
  useEffect(() => {
    const el = contentRef.current;
    if (!el || !chapterQ.data || chapterQ.data.index !== spineIndex) return;
    applyHighlightMarks(el, spineSpans);
  }, [spineSpans, chapterQ.data, spineIndex]);

  // Re-layout page count when typography or frame size changes
  useEffect(() => {
    if (!typo.paginated) return;
    const raf = requestAnimationFrame(() => recomputePages());
    return () => cancelAnimationFrame(raf);
  }, [typo, viewportSize, recomputePages]);

  const chapterCount = docQ.data?.chapterCount ?? 1;
  const chapterFraction = typo.paginated
    ? totalPages <= 1
      ? 0
      : pageIndex / (totalPages - 1)
    : scrollFrac;
  const overallFraction =
    chapterCount <= 1
      ? chapterFraction
      : clamp((spineIndex + chapterFraction) / chapterCount, 0, 1);

  const computeCurrentCharOffset = useCallback((): number => {
    const root = contentRef.current;
    if (!root) return 0;
    const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
    const frameRect = typo.paginated
      ? pagedViewportRef.current?.getBoundingClientRect()
      : scrollViewportRef.current?.getBoundingClientRect();
    if (!frameRect) return 0;
    let node = walker.nextNode();
    while (node) {
      if (node.textContent && node.textContent.trim().length > 0) {
        const range = document.createRange();
        range.selectNodeContents(node);
        const r = range.getBoundingClientRect();
        if (typo.paginated) {
          if (r.right >= frameRect.left && r.left <= frameRect.right) {
            return charOffsetFromNodeOffset(root, node, 0);
          }
        } else if (r.bottom >= frameRect.top) {
          return charOffsetFromNodeOffset(root, node, 0);
        }
      }
      node = walker.nextNode();
    }
    return 0;
  }, [typo.paginated]);

  const buildCurrentLocator = useCallback((): EbookLocator => {
    const charOffset = computeCurrentCharOffset();
    return {
      spineIndex,
      charOffset,
      fraction: Math.round(overallFraction * 10_000) / 10_000,
      page: typo.paginated ? pageIndex + 1 : undefined,
      totalPages: typo.paginated ? totalPages : undefined,
    };
  }, [computeCurrentCharOffset, spineIndex, overallFraction, typo.paginated, pageIndex, totalPages]);

  const getCurrentExcerpt = useCallback((): string => {
    const root = contentRef.current;
    if (!root) return "";
    const text = getNormalizedContainerText(root);
    const offset = computeCurrentCharOffset();
    return text.slice(offset, offset + 140).trim();
  }, [computeCurrentCharOffset]);

  // Debounced progress saving + flush on close
  const pendingSaveRef = useRef<{
    chapterId: number;
    lastPageRead: number;
    pagesLeft: number;
    read: boolean;
    locatorJson: string;
  } | null>(null);
  const saveTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const flushProgress = useCallback(() => {
    if (saveTimerRef.current) clearTimeout(saveTimerRef.current);
    saveTimerRef.current = null;
    const payload = pendingSaveRef.current;
    pendingSaveRef.current = null;
    if (!payload) return;
    void ebookApi
      .saveProgress(payload)
      .then(() => {
        void qc.invalidateQueries({ queryKey: ebookKeys.doc(payload.chapterId) });
      })
      .catch(() => undefined);
  }, [qc]);

  useEffect(() => {
    if (!docQ.data || !chapterQ.data) return;
    const permille = permilleFromFraction(overallFraction);
    const isFinished =
      spineIndex >= chapterCount - 1 &&
      ((typo.paginated && pageIndex >= totalPages - 1 && totalPages > 1) || permille >= 9900);
    const loc = serializeEbookLocator({
      spineIndex,
      charOffset: computeCurrentCharOffset(),
      fraction: overallFraction,
      page: typo.paginated ? pageIndex + 1 : undefined,
      totalPages: typo.paginated ? totalPages : undefined,
    });
    pendingSaveRef.current = {
      chapterId,
      lastPageRead: permille,
      pagesLeft: Math.max(0, 10_000 - permille),
      read: isFinished,
      locatorJson: loc,
    };
    if (saveTimerRef.current) clearTimeout(saveTimerRef.current);
    saveTimerRef.current = setTimeout(flushProgress, 500);
  }, [
    docQ.data,
    chapterQ.data,
    chapterId,
    spineIndex,
    chapterCount,
    overallFraction,
    pageIndex,
    totalPages,
    typo.paginated,
    computeCurrentCharOffset,
    flushProgress,
  ]);

  useEffect(
    () => () => {
      flushProgress();
      invalidate();
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [],
  );

  // Navigation helpers
  const navigateTo = useCallback(
    (targetSpine: number, opts?: Omit<PendingJump, "spineIndex">) => {
      if (!docQ.data) return;
      const clampedSpine = clamp(targetSpine, 0, Math.max(0, docQ.data.chapterCount - 1));
      setSelectionDraft(null);
      setNoteEditor(null);
      if (clampedSpine === spineIndex) {
        jumpInsideDom({ spineIndex: clampedSpine, ...opts });
      } else {
        pendingJumpRef.current = { spineIndex: clampedSpine, ...opts };
        setSpineIndex(clampedSpine);
      }
    },
    [docQ.data, spineIndex, jumpInsideDom],
  );

  const turnPage = useCallback(
    (dir: 1 | -1) => {
      setSelectionDraft(null);
      if (typo.paginated) {
        if (dir === 1) {
          if (pageIndex + 1 < totalPages) setPageIndex((p) => p + 1);
          else if (spineIndex + 1 < chapterCount) navigateTo(spineIndex + 1);
        } else {
          if (pageIndex > 0) setPageIndex((p) => p - 1);
          else if (spineIndex > 0) navigateTo(spineIndex - 1, { toEnd: true });
        }
      } else {
        const sv = scrollViewportRef.current;
        if (sv) {
          sv.scrollBy({ top: dir * sv.clientHeight * 0.85, behavior: "smooth" });
        }
      }
    },
    [typo.paginated, pageIndex, totalPages, spineIndex, chapterCount, navigateTo],
  );

  // Selection & <mark> click handlers
  const handleContentMouseUp = () => {
    const root = contentRef.current;
    if (!root) return;
    const sel = window.getSelection();
    if (!sel || sel.isCollapsed || sel.rangeCount === 0) {
      setSelectionDraft(null);
      return;
    }
    const range = sel.getRangeAt(0);
    if (!root.contains(range.commonAncestorContainer)) {
      setSelectionDraft(null);
      return;
    }
    const rawText = collapseAsciiWhitespace(sel.toString());
    if (!rawText) {
      setSelectionDraft(null);
      return;
    }
    const a = charOffsetFromNodeOffset(root, range.startContainer, range.startOffset);
    const b = charOffsetFromNodeOffset(root, range.endContainer, range.endOffset);
    const startOffset = Math.min(a, b);
    const endOffset = Math.max(a, b);
    if (endOffset <= startOffset) {
      setSelectionDraft(null);
      return;
    }
    const rect = range.getBoundingClientRect();
    setNoteEditor(null);
    setSelectionDraft({
      startOffset,
      endOffset,
      selectedText: rawText,
      x: rect.left + rect.width / 2,
      y: rect.top - 10,
    });
  };

  const handleContentClick = (e: React.MouseEvent<HTMLDivElement>) => {
    const target = e.target as HTMLElement | null;
    if (!target) return;

    const sel = window.getSelection();
    if (sel && !sel.isCollapsed && sel.toString().trim().length > 0) return;

    const mark = target.closest<HTMLElement>("mark[data-ann-id]");
    if (mark) {
      const uuid = mark.getAttribute("data-ann-id");
      const ann = annotationsQ.data?.find((a) => a.syncUuid === uuid);
      if (ann) {
        e.stopPropagation();
        const r = mark.getBoundingClientRect();
        const sLoc = parseEbookLocator(ann.locatorStart);
        const eLoc = parseEbookLocator(ann.locatorEnd);
        setSelectionDraft(null);
        setNoteEditor({
          syncUuid: ann.syncUuid,
          startOffset: sLoc?.charOffset ?? 0,
          endOffset: eLoc?.charOffset ?? (sLoc?.charOffset ?? 0) + ann.selectedText.length,
          quote: ann.selectedText,
          note: ann.note,
          color: normalizeColor(ann.color),
          x: r.left + r.width / 2,
          y: r.bottom,
        });
        return;
      }
    }

    const link = target.closest<HTMLAnchorElement>("a");
    if (link) {
      const href = link.getAttribute("href") ?? "";
      e.preventDefault();
      if (href.startsWith("#spine-")) {
        const rest = href.slice("#spine-".length);
        const [idxStr, anchor] = rest.split(":", 2);
        const targetIdx = Number(idxStr);
        if (Number.isFinite(targetIdx)) {
          navigateTo(targetIdx, { anchor: anchor || undefined });
        }
      } else if (href.startsWith("#") && href.length > 1) {
        navigateTo(spineIndex, { anchor: href.slice(1) });
      }
    }
  };

  const saveHighlight = (
    startOffset: number,
    endOffset: number,
    selectedText: string,
    color: AnnotationColor,
    note: string,
    syncUuid?: string,
  ) => {
    const frac = overallFraction;
    const locatorStart = serializeEbookLocator({
      spineIndex,
      charOffset: startOffset,
      fraction: frac,
    });
    const locatorEnd = serializeEbookLocator({
      spineIndex,
      charOffset: endOffset,
      fraction: frac,
    });
    upsertAnnotation.mutate(
      {
        syncUuid: syncUuid ?? null,
        mangaId: detail.manga.id,
        chapterId,
        locatorStart,
        locatorEnd,
        selectedText,
        note,
        color,
      },
      {
        onSuccess: () => {
          window.getSelection()?.removeAllRanges();
          setSelectionDraft(null);
          setNoteEditor(null);
          toast.ok(note ? "Note saved." : "Highlight saved.");
        },
        onError: (err) => toast.error(`Couldn't save highlight: ${(err as Error).message}`),
      },
    );
  };

  const currentSpineBookmarks = useMemo(
    () =>
      (bookmarksQ.data ?? []).filter((b) => {
        if (b.chapterId !== chapterId) return false;
        const loc = parseEbookLocator(b.locator);
        return loc?.spineIndex === spineIndex;
      }),
    [bookmarksQ.data, chapterId, spineIndex],
  );

  const toggleQuickBookmark = () => {
    if (currentSpineBookmarks.length > 0 && currentSpineBookmarks[0]) {
      const bm = currentSpineBookmarks[0];
      deleteBookmark.mutate(
        { id: bm.id },
        { onSuccess: () => toast.info("Bookmark removed.") },
      );
      return;
    }
    const loc = serializeEbookLocator(buildCurrentLocator());
    const label = docQ.data?.chapters[spineIndex]?.title || `Section ${spineIndex + 1}`;
    const excerpt = getCurrentExcerpt();
    upsertBookmark.mutate(
      { mangaId: detail.manga.id, chapterId, locator: loc, label, excerpt },
      { onSuccess: () => toast.ok("Bookmarked.") },
    );
  };

  const onKeyDown = (e: React.KeyboardEvent) => {
    const target = e.target as HTMLElement | null;
    if (target && (target.tagName === "INPUT" || target.tagName === "TEXTAREA")) {
      if (e.key === "Escape") {
        setDrawer(null);
        setNoteEditor(null);
      }
      return;
    }
    if (e.key === "Escape") {
      e.preventDefault();
      if (noteEditor) setNoteEditor(null);
      else if (selectionDraft) setSelectionDraft(null);
      else if (drawer) setDrawer(null);
      else if (immersive) setImmersive(false);
      else close();
    } else if (e.key === "ArrowRight" || e.key === "PageDown" || e.key === " ") {
      e.preventDefault();
      turnPage(1);
    } else if (e.key === "ArrowLeft" || e.key === "PageUp") {
      e.preventDefault();
      turnPage(-1);
    } else if (e.key === "f" || e.key === "F" || e.key === "F11") {
      if (!e.ctrlKey && !e.metaKey && !e.altKey) {
        e.preventDefault();
        setImmersive(!immersive);
      }
    } else if (e.ctrlKey && (e.key === "f" || e.key === "F")) {
      e.preventDefault();
      setDrawer("search");
    }
  };

  if (docQ.isLoading) {
    return (
      <div className={s.reader}>
        <Loading label="Opening book…" />
      </div>
    );
  }
  if (docQ.isError || !docQ.data) {
    return (
      <div className={s.reader}>
        <ErrorState
          message={(docQ.error as unknown as CmdError | null)?.message ?? "Couldn't open this ebook."}
          onRetry={() => void docQ.refetch()}
        />
      </div>
    );
  }

  const doc = docQ.data;
  const activeFont =
    EBOOK_FONT_FAMILIES.find((f) => f.id === typo.fontFamily) ?? EBOOK_FONT_FAMILIES[0]!;
  const currentTitle = doc.chapters[spineIndex]?.title ?? chapterRow?.name ?? "";

  const proseStyle: React.CSSProperties = {
    fontFamily: activeFont.css,
    fontSize: `${typo.fontSize}px`,
    lineHeight: typo.lineHeight,
    textAlign: typo.textAlign,
  };

  const toggleDrawer = (t: StudyDrawerTab) => setDrawer((cur) => (cur === t ? null : t));

  const settingsPanel = (
    <>
      <div className={s.settingGroup}>
        <div className={s.settingLabel}>Reading mode</div>
        <div className={s.segRow}>
          <button
            type="button"
            className={s.segBtn}
            data-active={typo.paginated}
            onClick={() => saveSettings.mutate({ ebookPaginated: true })}
          >
            Paginated
          </button>
          <button
            type="button"
            className={s.segBtn}
            data-active={!typo.paginated}
            onClick={() => saveSettings.mutate({ ebookPaginated: false })}
          >
            Vertical scroll
          </button>
        </div>
      </div>

      <div className={s.settingGroup}>
        <div className={s.settingLabel}>Theme</div>
        <div className={s.segRow}>
          {EBOOK_THEMES.map((t) => (
            <button
              key={t.id}
              type="button"
              className={s.themeBtn}
              data-active={typo.theme === t.id}
              style={{ background: t.bg, color: t.fg }}
              onClick={() => saveSettings.mutate({ ebookTheme: t.id as EbookTheme })}
            >
              {t.label}
            </button>
          ))}
        </div>
      </div>

      <div className={s.settingGroup}>
        <div className={s.settingLabel}>Font</div>
        <div className={s.segRow}>
          {EBOOK_FONT_FAMILIES.map((f) => (
            <button
              key={f.id}
              type="button"
              className={s.segBtn}
              data-active={typo.fontFamily === f.id}
              style={{ fontFamily: f.css }}
              onClick={() => saveSettings.mutate({ ebookFontFamily: f.id as EbookFontFamily })}
            >
              {f.label}
            </button>
          ))}
        </div>
      </div>

      <div className={s.settingGroup}>
        <div className={s.settingLabel}>
          <span>Font size</span>
          <span>{typo.fontSize}px</span>
        </div>
        <div className={s.stepperRow}>
          <IconButton
            icon={Minus}
            label="Decrease font size"
            size={16}
            disabled={typo.fontSize <= 12}
            onClick={() => saveSettings.mutate({ ebookFontSize: Math.max(12, typo.fontSize - 1) })}
          />
          <span className={s.stepperVal}>{typo.fontSize} px</span>
          <IconButton
            icon={Plus}
            label="Increase font size"
            size={16}
            disabled={typo.fontSize >= 36}
            onClick={() => saveSettings.mutate({ ebookFontSize: Math.min(36, typo.fontSize + 1) })}
          />
        </div>
      </div>

      <div className={s.settingGroup}>
        <div className={s.settingLabel}>
          <span>Line spacing</span>
          <span>{typo.lineHeight.toFixed(1)}</span>
        </div>
        <div className={s.stepperRow}>
          <IconButton
            icon={Minus}
            label="Tighter line height"
            size={16}
            disabled={typo.lineHeight <= 1.1}
            onClick={() =>
              saveSettings.mutate({
                ebookLineHeight: Math.round(Math.max(1.1, typo.lineHeight - 0.1) * 10) / 10,
              })
            }
          />
          <span className={s.stepperVal}>{typo.lineHeight.toFixed(1)}×</span>
          <IconButton
            icon={Plus}
            label="Wider line height"
            size={16}
            disabled={typo.lineHeight >= 2.2}
            onClick={() =>
              saveSettings.mutate({
                ebookLineHeight: Math.round(Math.min(2.2, typo.lineHeight + 0.1) * 10) / 10,
              })
            }
          />
        </div>
      </div>

      <div className={s.settingGroup}>
        <div className={s.settingLabel}>
          <span>Horizontal margin</span>
          <span>{typo.margin}px</span>
        </div>
        <div className={s.stepperRow}>
          <IconButton
            icon={Minus}
            label="Narrower margin"
            size={16}
            disabled={typo.margin <= 8}
            onClick={() => saveSettings.mutate({ ebookMargin: Math.max(8, typo.margin - 4) })}
          />
          <span className={s.stepperVal}>{typo.margin} px</span>
          <IconButton
            icon={Plus}
            label="Wider margin"
            size={16}
            disabled={typo.margin >= 48}
            onClick={() => saveSettings.mutate({ ebookMargin: Math.min(48, typo.margin + 4) })}
          />
        </div>
      </div>

      <div className={s.settingGroup} style={{ borderBottom: 0 }}>
        <div className={s.settingLabel}>Alignment</div>
        <div className={s.segRow}>
          <button
            type="button"
            className={s.segBtn}
            data-active={typo.textAlign === "start"}
            onClick={() => saveSettings.mutate({ ebookTextAlign: "start" })}
          >
            <AlignLeft size={14} style={{ verticalAlign: "middle", marginRight: 4 }} />
            Left
          </button>
          <button
            type="button"
            className={s.segBtn}
            data-active={typo.textAlign === "justify"}
            onClick={() => saveSettings.mutate({ ebookTextAlign: "justify" })}
          >
            <AlignJustify size={14} style={{ verticalAlign: "middle", marginRight: 4 }} />
            Justify
          </button>
        </div>
      </div>
    </>
  );

  return (
    <div className={s.reader} data-immersive={immersive} tabIndex={-1} onKeyDown={onKeyDown}>
      <div className={s.top}>
        <IconButton icon={ArrowLeft} label="Back to book details (Esc)" onClick={close} />
        <div className={s.titles}>
          <span className={s.manga}>{doc.title ?? detail.manga.title}</span>
          <span className={s.chapterName}>{currentTitle}</span>
        </div>
        <span className={s.formatBadge}>{doc.format}</span>
        <IconButton
          icon={ChevronLeft}
          label="Previous section"
          size={18}
          disabled={spineIndex <= 0}
          onClick={() => navigateTo(spineIndex - 1)}
        />
        <IconButton
          icon={ChevronRight}
          label="Next section"
          size={18}
          disabled={spineIndex >= chapterCount - 1}
          onClick={() => navigateTo(spineIndex + 1)}
        />
        <IconButton
          icon={ListTree}
          label="Table of Contents"
          size={18}
          active={drawer === "toc"}
          onClick={() => toggleDrawer("toc")}
        />
        <IconButton
          icon={currentSpineBookmarks.length > 0 ? BookmarkCheck : Bookmark}
          label={currentSpineBookmarks.length > 0 ? "Remove section bookmark" : "Bookmark position"}
          size={18}
          active={currentSpineBookmarks.length > 0 || drawer === "bookmarks"}
          onClick={toggleQuickBookmark}
        />
        <IconButton
          icon={Highlighter}
          label="Highlights & Notes"
          size={18}
          active={drawer === "highlights"}
          onClick={() => toggleDrawer("highlights")}
        />
        <IconButton
          icon={Search}
          label="Search in book (Ctrl+F)"
          size={18}
          active={drawer === "search"}
          onClick={() => toggleDrawer("search")}
        />
        <IconButton
          icon={SlidersHorizontal}
          label="Typography & Display"
          size={18}
          active={drawer === "settings"}
          onClick={() => toggleDrawer("settings")}
        />
        {onLibrary && !immersive && (
          <IconButton
            icon={beside ? PanelLeftOpen : PanelLeftClose}
            label={beside ? "Read over the whole window" : "Read beside the library"}
            size={18}
            onClick={() => setBeside(!beside)}
          />
        )}
        <IconButton
          icon={immersive ? Minimize : Maximize}
          label={immersive ? "Leave full screen (F or Esc)" : "Full screen (F)"}
          size={18}
          onClick={() => setImmersive(!immersive)}
        />
      </div>

      <div className={s.main}>
        <div className={s.stage} data-ebook-theme={typo.theme}>
          {chapterQ.isLoading ? (
            <Loading label="Loading chapter…" />
          ) : chapterQ.isError || !chapterQ.data ? (
            <ErrorState
              message={(chapterQ.error as unknown as CmdError | null)?.message ?? "Couldn't load chapter."}
              onRetry={() => void chapterQ.refetch()}
            />
          ) : typo.paginated ? (
            <div ref={pagedViewportRef} className={s.pagedViewport}>
              <div
                className={s.tapZone + " " + s.tapZoneLeft}
                aria-label="Previous page"
                onClick={() => {
                  if (!window.getSelection()?.toString()) turnPage(-1);
                }}
              />
              <div className={s.pagedFrame} style={{ width: frameW }}>
                <div
                  ref={contentRef}
                  className={`${s.prose} ${s.pagedColumns}`}
                  style={{
                    ...proseStyle,
                    width: frameW,
                    columnWidth: `${colW}px`,
                    columnGap: `${colGap}px`,
                    padding: `24px ${typo.margin}px`,
                    transform: `translateX(-${pageIndex * frameW}px)`,
                  }}
                  onMouseUp={handleContentMouseUp}
                  onClick={handleContentClick}
                />
              </div>
              <div
                className={s.tapZone + " " + s.tapZoneRight}
                aria-label="Next page"
                onClick={() => {
                  if (!window.getSelection()?.toString()) turnPage(1);
                }}
              />
            </div>
          ) : (
            <div
              ref={scrollViewportRef}
              className={s.scrollViewport}
              onScroll={(e) => {
                const el = e.currentTarget;
                const max = Math.max(1, el.scrollHeight - el.clientHeight);
                setScrollFrac(clamp(el.scrollTop / max, 0, 1));
              }}
            >
              <div
                ref={contentRef}
                className={`${s.prose} ${s.scrollInner}`}
                style={{ ...proseStyle, padding: `0 ${typo.margin}px` }}
                onMouseUp={handleContentMouseUp}
                onClick={handleContentClick}
              />
            </div>
          )}

          <div className={s.progress}>
            <div className={s.progressFill} style={{ width: `${Math.round(overallFraction * 100)}%` }} />
          </div>
        </div>

        {drawer && (
          <StudyDrawer
            tab={drawer}
            onTabChange={setDrawer}
            onClose={() => setDrawer(null)}
            showSettingsTab
            toc={doc.toc}
            activeSpine={spineIndex}
            onSelectToc={(entry) => {
              if (entry.spineIndex !== null) {
                navigateTo(entry.spineIndex, { anchor: entry.anchor ?? undefined });
              }
            }}
            bookmarks={bookmarksQ.data ?? []}
            bookmarkDefaultLabel={currentTitle || `Section ${spineIndex + 1}`}
            bookmarkDefaultExcerpt={getCurrentExcerpt()}
            onAddBookmark={(label) => {
              const loc = serializeEbookLocator(buildCurrentLocator());
              upsertBookmark.mutate(
                {
                  mangaId: detail.manga.id,
                  chapterId,
                  locator: loc,
                  label,
                  excerpt: getCurrentExcerpt(),
                },
                { onSuccess: () => toast.ok("Bookmark added.") },
              );
            }}
            onJumpBookmark={(b) => {
              const parsed = parseEbookLocator(b.locator);
              if (parsed) {
                navigateTo(parsed.spineIndex, {
                  charOffset: parsed.charOffset,
                  fraction: parsed.fraction,
                });
              }
            }}
            onDeleteBookmark={(b) =>
              deleteBookmark.mutate({ id: b.id }, { onSuccess: () => toast.info("Bookmark deleted.") })
            }
            annotations={annotationsQ.data ?? []}
            onJumpAnnotation={(ann) => {
              const sLoc = parseEbookLocator(ann.locatorStart);
              if (sLoc) {
                navigateTo(sLoc.spineIndex, {
                  charOffset: sLoc.charOffset,
                  fraction: sLoc.fraction,
                });
              }
            }}
            onEditAnnotation={(ann) => {
              const sLoc = parseEbookLocator(ann.locatorStart);
              const eLoc = parseEbookLocator(ann.locatorEnd);
              setNoteEditor({
                syncUuid: ann.syncUuid,
                startOffset: sLoc?.charOffset ?? 0,
                endOffset: eLoc?.charOffset ?? (sLoc?.charOffset ?? 0) + ann.selectedText.length,
                quote: ann.selectedText,
                note: ann.note,
                color: normalizeColor(ann.color),
                x: typeof window !== "undefined" ? window.innerWidth / 2 : 400,
                y: 120,
              });
            }}
            onDeleteAnnotation={(ann) =>
              deleteAnnotation.mutate(ann.syncUuid, {
                onSuccess: () => toast.info("Highlight deleted."),
              })
            }
            searchQuery={searchInput}
            onSearchQueryChange={setSearchInput}
            searchHits={searchQ.data ?? []}
            searchLoading={searchQ.isFetching}
            onJumpSearchHit={(chIdx, charOffset) => navigateTo(chIdx, { charOffset })}
            settingsContent={settingsPanel}
          />
        )}
      </div>

      {selectionDraft && (
        <SelectionColorPill
          x={selectionDraft.x}
          y={selectionDraft.y}
          onPickColor={(color) =>
            saveHighlight(
              selectionDraft.startOffset,
              selectionDraft.endOffset,
              selectionDraft.selectedText,
              color,
              "",
            )
          }
          onAddNote={() => {
            setNoteEditor({
              startOffset: selectionDraft.startOffset,
              endOffset: selectionDraft.endOffset,
              quote: selectionDraft.selectedText,
              note: "",
              color: "yellow",
              x: selectionDraft.x,
              y: selectionDraft.y + 12,
            });
            setSelectionDraft(null);
          }}
        />
      )}

      {noteEditor && (
        <AnnotationPopover
          title={noteEditor.syncUuid ? "Edit Note" : "Add Highlight Note"}
          quote={noteEditor.quote}
          initialNote={noteEditor.note}
          initialColor={noteEditor.color}
          x={noteEditor.x}
          y={noteEditor.y}
          canDelete={!!noteEditor.syncUuid}
          onSave={(note, color) =>
            saveHighlight(
              noteEditor.startOffset,
              noteEditor.endOffset,
              noteEditor.quote,
              color,
              note,
              noteEditor.syncUuid,
            )
          }
          onDelete={
            noteEditor.syncUuid
              ? () => {
                  const uuid = noteEditor.syncUuid!;
                  deleteAnnotation.mutate(uuid, {
                    onSuccess: () => {
                      setNoteEditor(null);
                      toast.info("Highlight deleted.");
                    },
                  });
                }
              : undefined
          }
          onClose={() => setNoteEditor(null)}
        />
      )}

      <div className={s.bottom}>
        <span className={s.pageNum}>
          <BookOpen size={13} style={{ verticalAlign: "middle", marginRight: 4 }} />
          {spineIndex + 1}/{chapterCount}
        </span>
        {typo.paginated ? (
          <input
            className={s.slider}
            type="range"
            min={1}
            max={Math.max(1, totalPages)}
            value={Math.min(pageIndex + 1, Math.max(1, totalPages))}
            aria-label="Page in section"
            onChange={(e) => setPageIndex(clamp(Number(e.target.value) - 1, 0, Math.max(0, totalPages - 1)))}
          />
        ) : (
          <input
            className={s.slider}
            type="range"
            min={1}
            max={Math.max(1, chapterCount)}
            value={spineIndex + 1}
            aria-label="Section"
            onChange={(e) => navigateTo(Number(e.target.value) - 1)}
          />
        )}
        <span className={s.pageNum}>
          {typo.paginated
            ? `${pageIndex + 1} / ${totalPages}`
            : `${Math.round(overallFraction * 100)}%`}
        </span>
      </div>
    </div>
  );
}
