// Built-in PDF Reader & Study Tools using offline bundled pdfjs-dist (Milestone M6).
import * as pdfjsLib from "pdfjs-dist";
import type { PDFDocumentProxy, RenderTask } from "pdfjs-dist";
import {
  ArrowLeft,
  Bookmark,
  BookmarkCheck,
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
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import {
  ebookApi,
  ebookFileUrl,
  ebookKeys,
  useEbookAnnotationDelete,
  useEbookAnnotations,
  useEbookAnnotationUpsert,
  useEbookBookmarkDelete,
  useEbookBookmarks,
  useEbookBookmarkUpsert,
  useEbookDocument,
  useEbookSearch,
} from "../../api/ebook";
import { useLibraryInvalidate } from "../../api/queries";
import { ErrorState, IconButton, Loading } from "../../components/ui";
import type { EbookAnnotationDto } from "../../gen/EbookAnnotationDto";
import type { EbookSearchHitDto } from "../../gen/EbookSearchHitDto";
import type { EbookTocEntryDto } from "../../gen/EbookTocEntryDto";
import type { MangaDetailDto } from "../../gen/MangaDetailDto";
import {
  buildPdfQuoteContext,
  clamp,
  collapseAsciiWhitespace,
  normalizeColor,
  normalizePdfRects,
  parsePdfLocator,
  searchPdfPages,
  serializePdfLocator,
  type AnnotationColor,
  type PdfRect,
} from "../../lib/ebook";
import { toast } from "../../store/activity";
import { useUi } from "../../store/ui";
import {
  AnnotationPopover,
  SelectionColorPill,
  StudyDrawer,
  type StudyDrawerTab,
} from "./EbookReader";
import s from "./EbookReader.module.css";

// Bundle worker completely offline via Vite URL resolution (zero external CDN fetches).
pdfjsLib.GlobalWorkerOptions.workerSrc = new URL(
  "pdfjs-dist/build/pdf.worker.min.mjs",
  import.meta.url,
).toString();

type PdfFitMode = "FIT_WIDTH" | "FIT_PAGE" | "CUSTOM";

interface PdfSelectionDraft {
  quote: string;
  prefix: string;
  suffix: string;
  occ: number;
  rects: PdfRect[];
  x: number;
  y: number;
}

export function PdfReader({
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
  const docQ = useEbookDocument(chapterId);
  const bookmarksQ = useEbookBookmarks(detail.manga.id);
  const annotationsQ = useEbookAnnotations(detail.manga.id);
  const upsertBookmark = useEbookBookmarkUpsert(detail.manga.id);
  const deleteBookmark = useEbookBookmarkDelete(detail.manga.id);
  const upsertAnnotation = useEbookAnnotationUpsert(detail.manga.id);
  const deleteAnnotation = useEbookAnnotationDelete(detail.manga.id);

  const chapterRow = detail.chapters.find((c) => c.id === chapterId);

  const [pdfDoc, setPdfDoc] = useState<PDFDocumentProxy | null>(null);
  const [pdfError, setPdfError] = useState<string | null>(null);
  const [pdfLoading, setPdfLoading] = useState(true);
  const [pdfOutlineToc, setPdfOutlineToc] = useState<EbookTocEntryDto[]>([]);
  const [totalPages, setTotalPages] = useState(1);
  const [pageIndex, setPageIndex] = useState(0);

  const [fitMode, setFitMode] = useState<PdfFitMode>("FIT_WIDTH");
  const [zoomScale, setZoomScale] = useState(1);
  const [stageSize, setStageSize] = useState({ width: 820, height: 680 });
  const [pageText, setPageText] = useState("");
  const pageTextCacheRef = useRef<Map<number, string>>(new Map());

  const [drawer, setDrawer] = useState<StudyDrawerTab | null>(null);
  const [searchInput, setSearchInput] = useState("");
  const [debouncedQuery, setDebouncedQuery] = useState("");
  useEffect(() => {
    const t = setTimeout(() => setDebouncedQuery(searchInput.trim()), 220);
    return () => clearTimeout(t);
  }, [searchInput]);
  const backendSearchQ = useEbookSearch(chapterId, debouncedQuery);
  const [fallbackHits, setFallbackHits] = useState<EbookSearchHitDto[]>([]);
  const [fallbackSearching, setFallbackSearching] = useState(false);

  const [selectionDraft, setSelectionDraft] = useState<PdfSelectionDraft | null>(null);
  const [noteEditor, setNoteEditor] = useState<{
    syncUuid?: string;
    page: number;
    quote: string;
    prefix: string;
    suffix: string;
    occ: number;
    rects: PdfRect[];
    note: string;
    color: AnnotationColor;
    x: number;
    y: number;
  } | null>(null);

  const stageRef = useRef<HTMLDivElement>(null);
  const pageBoxRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const textLayerRef = useRef<HTMLDivElement>(null);

  // Measure PDF viewport container
  useEffect(() => {
    const el = stageRef.current;
    if (!el) return;
    const measure = () => {
      const r = el.getBoundingClientRect();
      if (r.width > 0 && r.height > 0) {
        setStageSize({ width: Math.floor(r.width), height: Math.floor(r.height) });
      }
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [drawer]);

  // Load PDF document via streaming Range-capable tm://ebook/<chapterId>/file
  useEffect(() => {
    let cancelled = false;
    setPdfLoading(true);
    setPdfError(null);
    setPdfDoc(null);
    pageTextCacheRef.current.clear();

    const loadingTask = pdfjsLib.getDocument({
      url: ebookFileUrl(chapterId),
      rangeChunkSize: 65_536,
      disableAutoFetch: false,
      disableStream: false,
    });

    loadingTask.promise
      .then(async (loaded) => {
        if (cancelled) {
          void loadingTask.destroy();
          return;
        }
        setPdfDoc(loaded);
        setTotalPages(Math.max(1, loaded.numPages));
        setPdfLoading(false);

        // Extract PDF outline fallback if backend ToC is empty
        try {
          const outline = await loaded.getOutline();
          if (!cancelled && outline && outline.length > 0) {
            const convert = async (items: typeof outline): Promise<EbookTocEntryDto[]> => {
              const res: EbookTocEntryDto[] = [];
              for (const item of items) {
                let pageIdx: number | null = null;
                try {
                  if (typeof item.dest === "string") {
                    const dest = await loaded.getDestination(item.dest);
                    if (dest && dest[0]) pageIdx = await loaded.getPageIndex(dest[0]);
                  } else if (Array.isArray(item.dest) && item.dest[0]) {
                    pageIdx = await loaded.getPageIndex(item.dest[0]);
                  }
                } catch {
                  pageIdx = null;
                }
                const children = item.items?.length ? await convert(item.items) : [];
                res.push({
                  title: item.title || "Section",
                  spineIndex: pageIdx,
                  anchor: null,
                  children,
                });
              }
              return res;
            };
            const mapped = await convert(outline);
            if (!cancelled) setPdfOutlineToc(mapped);
          }
        } catch {
          // Outline optional
        }
      })
      .catch((err: unknown) => {
        if (cancelled) return;
        setPdfLoading(false);
        const name = (err as { name?: string } | null)?.name;
        const msg = err instanceof Error ? err.message : String(err);
        if (name === "PasswordException" || /password|encrypt|drm/i.test(msg)) {
          setPdfError("DRM-protected books are not supported");
        } else {
          setPdfError(msg || "Couldn't open PDF document.");
        }
      });

    return () => {
      cancelled = true;
      void loadingTask.destroy();
    };
  }, [chapterId]);

  // Restore initial page from locator or lastPageRead
  const initializedPageRef = useRef<number | null>(null);
  useEffect(() => {
    if (!pdfDoc || initializedPageRef.current === chapterId) return;
    initializedPageRef.current = chapterId;

    const rawLoc = initialLocator ?? docQ.data?.locatorJson ?? chapterRow?.ebookLocator ?? null;
    const parsed = parsePdfLocator(rawLoc);
    if (parsed) {
      setPageIndex(clamp(parsed.page, 0, Math.max(0, pdfDoc.numPages - 1)));
      return;
    }
    const last = docQ.data?.lastPageRead ?? chapterRow?.lastPageRead ?? 0;
    const read = docQ.data?.read ?? chapterRow?.read ?? false;
    if (!read && last > 0) {
      setPageIndex(clamp(last, 0, Math.max(0, pdfDoc.numPages - 1)));
    } else {
      setPageIndex(0);
    }
  }, [pdfDoc, chapterId, initialLocator, docQ.data, chapterRow]);

  useEffect(() => {
    if (!pdfDoc || !initialLocator) return;
    const parsed = parsePdfLocator(initialLocator);
    if (parsed) {
      setPageIndex(clamp(parsed.page, 0, Math.max(0, pdfDoc.numPages - 1)));
    }
  }, [initialLocator, pdfDoc]);

  // Render active PDF page (Canvas + TextLayer)
  useEffect(() => {
    if (!pdfDoc) return;
    const canvas = canvasRef.current;
    const textLayerEl = textLayerRef.current;
    const pageBox = pageBoxRef.current;
    if (!canvas || !textLayerEl || !pageBox) return;

    let cancelled = false;
    let renderTask: RenderTask | null = null;
    let activeTextLayer: pdfjsLib.TextLayer | null = null;

    const renderPage = async () => {
      const page = await pdfDoc.getPage(pageIndex + 1);
      if (cancelled) return;

      const baseVp = page.getViewport({ scale: 1 });
      const availW = Math.max(240, stageSize.width - 48);
      const availH = Math.max(240, stageSize.height - 48);
      let scale = zoomScale;
      if (fitMode === "FIT_WIDTH") {
        scale = clamp(availW / baseVp.width, 0.25, 4);
      } else if (fitMode === "FIT_PAGE") {
        scale = clamp(Math.min(availW / baseVp.width, availH / baseVp.height), 0.25, 4);
      }
      if (fitMode !== "CUSTOM") {
        setZoomScale(Math.round(scale * 100) / 100);
      }

      const viewport = page.getViewport({ scale });
      const dpr = typeof window !== "undefined" ? Math.min(window.devicePixelRatio || 1, 2.5) : 1;

      pageBox.style.width = `${Math.floor(viewport.width)}px`;
      pageBox.style.height = `${Math.floor(viewport.height)}px`;

      canvas.width = Math.floor(viewport.width * dpr);
      canvas.height = Math.floor(viewport.height * dpr);
      canvas.style.width = `${Math.floor(viewport.width)}px`;
      canvas.style.height = `${Math.floor(viewport.height)}px`;

      const ctx = canvas.getContext("2d");
      if (ctx) {
        ctx.clearRect(0, 0, canvas.width, canvas.height);
      }

      renderTask = page.render({
        canvas,
        viewport,
        transform: dpr !== 1 ? [dpr, 0, 0, dpr, 0, 0] : undefined,
      });

      textLayerEl.innerHTML = "";
      pdfjsLib.setLayerDimensions(textLayerEl, viewport);

      activeTextLayer = new pdfjsLib.TextLayer({
        textContentSource: page.streamTextContent(),
        container: textLayerEl,
        viewport,
      });

      const [textContent] = await Promise.all([
        page.getTextContent(),
        renderTask.promise.catch(() => undefined),
        activeTextLayer.render().catch(() => undefined),
      ]);
      if (cancelled) return;

      const joined = collapseAsciiWhitespace(
        textContent.items
          .map((it) => ("str" in it ? it.str : ""))
          .join(" "),
      );
      pageTextCacheRef.current.set(pageIndex, joined);
      setPageText(joined);
    };

    void renderPage();

    return () => {
      cancelled = true;
      renderTask?.cancel();
      activeTextLayer?.cancel();
    };
  }, [pdfDoc, pageIndex, fitMode, zoomScale, stageSize]);

  // Client-side PDF text search fallback if backend lopdf returned 0 hits
  useEffect(() => {
    if (!pdfDoc || !debouncedQuery) {
      setFallbackHits([]);
      setFallbackSearching(false);
      return;
    }
    if (backendSearchQ.isFetching) return;
    if ((backendSearchQ.data?.length ?? 0) > 0) {
      setFallbackHits([]);
      return;
    }
    let cancelled = false;
    setFallbackSearching(true);
    const run = async () => {
      const pages: { page: number; plainText: string }[] = [];
      for (let i = 0; i < pdfDoc.numPages; i++) {
        if (cancelled) return;
        let txt = pageTextCacheRef.current.get(i);
        if (txt === undefined) {
          const p = await pdfDoc.getPage(i + 1);
          const tc = await p.getTextContent();
          txt = collapseAsciiWhitespace(
            tc.items.map((it) => ("str" in it ? it.str : "")).join(" "),
          );
          pageTextCacheRef.current.set(i, txt);
        }
        pages.push({ page: i, plainText: txt });
      }
      if (!cancelled) {
        setFallbackHits(searchPdfPages(pages, debouncedQuery));
        setFallbackSearching(false);
      }
    };
    void run();
    return () => {
      cancelled = true;
    };
  }, [pdfDoc, debouncedQuery, backendSearchQ.data, backendSearchQ.isFetching]);

  // Debounced progress persistence (0-based page index + PdfLocator JSON)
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
    if (!pdfDoc) return;
    const pagesLeft = Math.max(0, totalPages - 1 - pageIndex);
    const read = totalPages > 0 && pageIndex >= totalPages - 1;
    const locatorJson = serializePdfLocator({
      page: pageIndex,
      quote: "",
      prefix: "",
      suffix: "",
      occ: 0,
      rects: [],
    });
    pendingSaveRef.current = {
      chapterId,
      lastPageRead: pageIndex,
      pagesLeft,
      read,
      locatorJson,
    };
    if (saveTimerRef.current) clearTimeout(saveTimerRef.current);
    saveTimerRef.current = setTimeout(flushProgress, 500);
  }, [pdfDoc, chapterId, pageIndex, totalPages, flushProgress]);

  useEffect(
    () => () => {
      flushProgress();
      invalidate();
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [],
  );

  // Selection -> normalized [0..1] rects + quote/prefix/suffix/occ
  const handleTextMouseUp = () => {
    const pageBox = pageBoxRef.current;
    const textEl = textLayerRef.current;
    if (!pageBox || !textEl) return;

    const sel = window.getSelection();
    if (!sel || sel.isCollapsed || sel.rangeCount === 0) {
      setSelectionDraft(null);
      return;
    }
    const range = sel.getRangeAt(0);
    if (!textEl.contains(range.commonAncestorContainer)) {
      setSelectionDraft(null);
      return;
    }
    const selectedText = collapseAsciiWhitespace(sel.toString());
    if (!selectedText) {
      setSelectionDraft(null);
      return;
    }

    const boxRect = pageBox.getBoundingClientRect();
    const rects = normalizePdfRects([...range.getClientRects()], boxRect);
    if (rects.length === 0) {
      setSelectionDraft(null);
      return;
    }

    const ctx = buildPdfQuoteContext(pageText, selectedText);
    const rangeRect = range.getBoundingClientRect();
    setNoteEditor(null);
    setSelectionDraft({
      ...ctx,
      rects,
      x: rangeRect.left + rangeRect.width / 2,
      y: rangeRect.top - 10,
    });
  };

  const savePdfAnnotation = (
    draft: {
      syncUuid?: string;
      page: number;
      quote: string;
      prefix: string;
      suffix: string;
      occ: number;
      rects: PdfRect[];
    },
    color: AnnotationColor,
    note: string,
  ) => {
    const loc = serializePdfLocator({
      page: draft.page,
      quote: draft.quote,
      prefix: draft.prefix,
      suffix: draft.suffix,
      occ: draft.occ,
      rects: draft.rects,
    });
    upsertAnnotation.mutate(
      {
        syncUuid: draft.syncUuid ?? null,
        mangaId: detail.manga.id,
        chapterId,
        locatorStart: loc,
        locatorEnd: loc,
        selectedText: draft.quote,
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

  const pageAnnotations = useMemo(() => {
    const out: { ann: EbookAnnotationDto; rects: PdfRect[] }[] = [];
    for (const ann of annotationsQ.data ?? []) {
      if (ann.chapterId !== chapterId) continue;
      const loc = parsePdfLocator(ann.locatorStart);
      if (loc && loc.page === pageIndex) {
        out.push({ ann, rects: loc.rects });
      }
    }
    return out;
  }, [annotationsQ.data, chapterId, pageIndex]);

  const currentPageBookmarks = useMemo(
    () =>
      (bookmarksQ.data ?? []).filter((b) => {
        if (b.chapterId !== chapterId) return false;
        const loc = parsePdfLocator(b.locator);
        return loc?.page === pageIndex;
      }),
    [bookmarksQ.data, chapterId, pageIndex],
  );

  const toggleQuickBookmark = () => {
    if (currentPageBookmarks.length > 0 && currentPageBookmarks[0]) {
      deleteBookmark.mutate(
        { id: currentPageBookmarks[0].id },
        { onSuccess: () => toast.info("Bookmark removed.") },
      );
      return;
    }
    const loc = serializePdfLocator({
      page: pageIndex,
      quote: pageText.slice(0, 120),
      prefix: "",
      suffix: "",
      occ: 0,
      rects: [],
    });
    upsertBookmark.mutate(
      {
        mangaId: detail.manga.id,
        chapterId,
        locator: loc,
        label: `Page ${pageIndex + 1}`,
        excerpt: pageText.slice(0, 140),
      },
      { onSuccess: () => toast.ok(`Bookmarked page ${pageIndex + 1}.`) },
    );
  };

  const goPage = useCallback(
    (next: number) => {
      setSelectionDraft(null);
      setNoteEditor(null);
      setPageIndex(clamp(next, 0, Math.max(0, totalPages - 1)));
    },
    [totalPages],
  );

  const zoomBy = (factor: number) => {
    setFitMode("CUSTOM");
    setZoomScale((z) => clamp(Math.round(z * factor * 100) / 100, 0.35, 3.5));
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
      goPage(pageIndex + 1);
    } else if (e.key === "ArrowLeft" || e.key === "PageUp") {
      e.preventDefault();
      goPage(pageIndex - 1);
    } else if (e.key === "+" || e.key === "=") {
      e.preventDefault();
      zoomBy(1.2);
    } else if (e.key === "-") {
      e.preventDefault();
      zoomBy(1 / 1.2);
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

  if (pdfError) {
    return (
      <div className={s.reader}>
        <ErrorState message={pdfError} onRetry={close} />
      </div>
    );
  }

  const toc =
    docQ.data?.toc && docQ.data.toc.length > 0 ? docQ.data.toc : pdfOutlineToc;
  const searchHits =
    (backendSearchQ.data?.length ?? 0) > 0 ? (backendSearchQ.data ?? []) : fallbackHits;
  const toggleDrawer = (t: StudyDrawerTab) => setDrawer((cur) => (cur === t ? null : t));

  return (
    <div className={s.reader} data-immersive={immersive} tabIndex={-1} onKeyDown={onKeyDown}>
      <div className={s.top}>
        <IconButton icon={ArrowLeft} label="Back to book details (Esc)" onClick={close} />
        <div className={s.titles}>
          <span className={s.manga}>{docQ.data?.title ?? detail.manga.title}</span>
          <span className={s.chapterName}>
            Page {pageIndex + 1} of {totalPages}
          </span>
        </div>
        <span className={s.formatBadge}>PDF</span>
        <IconButton
          icon={ChevronLeft}
          label="Previous page"
          size={18}
          disabled={pageIndex <= 0}
          onClick={() => goPage(pageIndex - 1)}
        />
        <IconButton
          icon={ChevronRight}
          label="Next page"
          size={18}
          disabled={pageIndex >= totalPages - 1}
          onClick={() => goPage(pageIndex + 1)}
        />
        <IconButton icon={Minus} label="Zoom out" size={18} onClick={() => zoomBy(1 / 1.2)} />
        <button
          type="button"
          className={`${s.ctl} ${s.zoomPct}`}
          title="Cycle Fit Width / Fit Page"
          onClick={() => setFitMode((m) => (m === "FIT_WIDTH" ? "FIT_PAGE" : "FIT_WIDTH"))}
        >
          {fitMode === "FIT_WIDTH"
            ? "Fit W"
            : fitMode === "FIT_PAGE"
              ? "Fit P"
              : `${Math.round(zoomScale * 100)}%`}
        </button>
        <IconButton icon={Plus} label="Zoom in" size={18} onClick={() => zoomBy(1.2)} />
        <IconButton
          icon={ListTree}
          label="Table of Contents"
          size={18}
          active={drawer === "toc"}
          onClick={() => toggleDrawer("toc")}
        />
        <IconButton
          icon={currentPageBookmarks.length > 0 ? BookmarkCheck : Bookmark}
          label={currentPageBookmarks.length > 0 ? "Remove page bookmark" : "Bookmark page"}
          size={18}
          active={currentPageBookmarks.length > 0 || drawer === "bookmarks"}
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
          label="Search in PDF (Ctrl+F)"
          size={18}
          active={drawer === "search"}
          onClick={() => toggleDrawer("search")}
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
        <div ref={stageRef} className={s.pdfStage} onMouseUp={handleTextMouseUp}>
          {pdfLoading ? (
            <Loading label="Loading PDF…" />
          ) : (
            <div ref={pageBoxRef} className={s.pdfPageBox}>
              <canvas ref={canvasRef} className={s.pdfCanvas} />
              <div ref={textLayerRef} className={s.pdfTextLayer} />
              <div className={s.pdfOverlay}>
                {pageAnnotations.map(({ ann, rects }) =>
                  rects.map((r, idx) => (
                    <button
                      key={`${ann.syncUuid}-${idx}`}
                      type="button"
                      className={s.pdfRect}
                      data-color={normalizeColor(ann.color)}
                      title={ann.note || ann.selectedText}
                      aria-label={`Highlight: ${ann.selectedText}`}
                      style={{
                        left: `${r.x * 100}%`,
                        top: `${r.y * 100}%`,
                        width: `${r.w * 100}%`,
                        height: `${r.h * 100}%`,
                      }}
                      onClick={(e) => {
                        e.stopPropagation();
                        const loc = parsePdfLocator(ann.locatorStart);
                        const box = e.currentTarget.getBoundingClientRect();
                        setSelectionDraft(null);
                        setNoteEditor({
                          syncUuid: ann.syncUuid,
                          page: loc?.page ?? pageIndex,
                          quote: ann.selectedText,
                          prefix: loc?.prefix ?? "",
                          suffix: loc?.suffix ?? "",
                          occ: loc?.occ ?? 0,
                          rects: loc?.rects ?? rects,
                          note: ann.note,
                          color: normalizeColor(ann.color),
                          x: box.left + box.width / 2,
                          y: box.bottom,
                        });
                      }}
                    />
                  )),
                )}
              </div>
            </div>
          )}

          <div className={s.progress}>
            <div
              className={s.progressFill}
              style={{
                width: `${totalPages <= 1 ? 100 : Math.round(((pageIndex + 1) / totalPages) * 100)}%`,
              }}
            />
          </div>
        </div>

        {drawer && (
          <StudyDrawer
            tab={drawer}
            onTabChange={setDrawer}
            onClose={() => setDrawer(null)}
            showSettingsTab={false}
            toc={toc}
            activeSpine={pageIndex}
            onSelectToc={(entry) => {
              if (entry.spineIndex !== null) goPage(entry.spineIndex);
            }}
            bookmarks={bookmarksQ.data ?? []}
            bookmarkDefaultLabel={`Page ${pageIndex + 1}`}
            bookmarkDefaultExcerpt={pageText.slice(0, 140)}
            onAddBookmark={(label) => {
              const loc = serializePdfLocator({
                page: pageIndex,
                quote: pageText.slice(0, 120),
                prefix: "",
                suffix: "",
                occ: 0,
                rects: [],
              });
              upsertBookmark.mutate(
                {
                  mangaId: detail.manga.id,
                  chapterId,
                  locator: loc,
                  label,
                  excerpt: pageText.slice(0, 140),
                },
                { onSuccess: () => toast.ok("Bookmark added.") },
              );
            }}
            onJumpBookmark={(b) => {
              const parsed = parsePdfLocator(b.locator);
              if (parsed) goPage(parsed.page);
            }}
            onDeleteBookmark={(b) =>
              deleteBookmark.mutate({ id: b.id }, { onSuccess: () => toast.info("Bookmark deleted.") })
            }
            annotations={annotationsQ.data ?? []}
            onJumpAnnotation={(ann) => {
              const loc = parsePdfLocator(ann.locatorStart);
              if (loc) goPage(loc.page);
            }}
            onEditAnnotation={(ann) => {
              const loc = parsePdfLocator(ann.locatorStart);
              setNoteEditor({
                syncUuid: ann.syncUuid,
                page: loc?.page ?? pageIndex,
                quote: ann.selectedText,
                prefix: loc?.prefix ?? "",
                suffix: loc?.suffix ?? "",
                occ: loc?.occ ?? 0,
                rects: loc?.rects ?? [],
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
            searchHits={searchHits}
            searchLoading={backendSearchQ.isFetching || fallbackSearching}
            onJumpSearchHit={(pg) => goPage(pg)}
          />
        )}
      </div>

      {selectionDraft && (
        <SelectionColorPill
          x={selectionDraft.x}
          y={selectionDraft.y}
          onPickColor={(color) =>
            savePdfAnnotation({ page: pageIndex, ...selectionDraft }, color, "")
          }
          onAddNote={() => {
            setNoteEditor({
              page: pageIndex,
              ...selectionDraft,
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
          title={noteEditor.syncUuid ? "Edit Note" : "Add PDF Note"}
          quote={noteEditor.quote}
          initialNote={noteEditor.note}
          initialColor={noteEditor.color}
          x={noteEditor.x}
          y={noteEditor.y}
          canDelete={!!noteEditor.syncUuid}
          onSave={(note, color) => savePdfAnnotation(noteEditor, color, note)}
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
        <span className={s.pageNum}>{pageIndex + 1}</span>
        <input
          className={s.slider}
          type="range"
          min={1}
          max={Math.max(1, totalPages)}
          value={Math.min(pageIndex + 1, Math.max(1, totalPages))}
          aria-label="PDF page"
          onChange={(e) => goPage(Number(e.target.value) - 1)}
        />
        <span className={s.pageNum}>{totalPages}</span>
      </div>
    </div>
  );
}
