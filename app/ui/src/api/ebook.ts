// Typed Tauri wrappers, tm://ebook URL helpers, and TanStack Query hooks for the built-in
// ebook reader and study tools (Milestone M4).
import { invoke } from "@tauri-apps/api/core";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import type { EbookAnnotationDto } from "../gen/EbookAnnotationDto";
import type { EbookAnnotationUpsertDto } from "../gen/EbookAnnotationUpsertDto";
import type { EbookBookmarkDto } from "../gen/EbookBookmarkDto";
import type { EbookBookmarkUpsertDto } from "../gen/EbookBookmarkUpsertDto";
import type { EbookChapterContentDto } from "../gen/EbookChapterContentDto";
import type { EbookDocumentDto } from "../gen/EbookDocumentDto";
import type { EbookProgressDto } from "../gen/EbookProgressDto";
import type { EbookSearchHitDto } from "../gen/EbookSearchHitDto";
import type { MangaDto } from "../gen/MangaDto";
import { toCmdError } from "./commands";
import { keys } from "./queries";

function isWindows(): boolean {
  return typeof navigator !== "undefined" && /Windows/i.test(navigator.userAgent);
}

function tmEbookUrl(path: string, windows: boolean = isWindows()): string {
  const clean = path.replace(/^\/+/, "");
  return windows ? `http://tm.localhost/${clean}` : `tm://${clean}`;
}

/** Stream URL for raw ebook bytes (`tm://ebook/<chapterId>/file` or `http://tm.localhost/ebook/<chapterId>/file`). */
export function ebookFileUrl(chapterId: number, windows?: boolean): string {
  return tmEbookUrl(`ebook/${chapterId}/file`, windows);
}

/** URL for normalized in-book resources (`tm://ebook/<chapterId>/res/<path...>`). */
export function ebookResUrl(chapterId: number, resPath: string, windows?: boolean): string {
  const encoded = resPath
    .replace(/^\/+/, "")
    .split("/")
    .filter((seg) => seg.length > 0 && seg !== ".")
    .map((seg) => encodeURIComponent(seg))
    .join("/");
  return tmEbookUrl(`ebook/${chapterId}/res/${encoded}`, windows);
}

async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(cmd, args);
  } catch (e) {
    throw toCmdError(e);
  }
}

export const ebookApi = {
  open: (chapterId: number) => call<EbookDocumentDto>("ebook_open", { chapterId }),
  chapter: (chapterId: number, index: number) =>
    call<EbookChapterContentDto>("ebook_chapter", { chapterId, index }),
  search: (chapterId: number, query: string, maxHitsPerChapter?: number) =>
    call<EbookSearchHitDto[]>("ebook_search", {
      chapterId,
      query,
      maxHitsPerChapter: maxHitsPerChapter ?? null,
    }),
  saveProgress: (progress: EbookProgressDto) =>
    call<void>("ebook_save_progress", { progress }),
  bookmarksList: (mangaId: number) =>
    call<EbookBookmarkDto[]>("ebook_bookmarks_list", { mangaId }),
  bookmarkUpsert: (input: EbookBookmarkUpsertDto) =>
    call<EbookBookmarkDto>("ebook_bookmark_upsert", { input }),
  bookmarkDelete: (params: { id?: number; chapterId?: number; locator?: string }) =>
    call<void>("ebook_bookmark_delete", {
      id: params.id ?? null,
      chapterId: params.chapterId ?? null,
      locator: params.locator ?? null,
    }),
  annotationsList: (mangaId: number) =>
    call<EbookAnnotationDto[]>("ebook_annotations_list", { mangaId }),
  annotationUpsert: (input: EbookAnnotationUpsertDto) =>
    call<EbookAnnotationDto>("ebook_annotation_upsert", { input }),
  annotationDelete: (syncUuid: string) =>
    call<void>("ebook_annotation_delete", { syncUuid }),
  setMediaType: (mangaId: number, mediaType: number, ebookFormat?: string | null) =>
    call<MangaDto>("manga_set_media_type", {
      mangaId,
      mediaType,
      ebookFormat: ebookFormat ?? null,
    }),
  nasUploadEbook: (mangaId: number, chapterId: number, archive?: boolean) =>
    call<boolean>("nas_upload_ebook", {
      mangaId,
      chapterId,
      archive: archive ?? null,
    }),
};

export const ebookKeys = {
  doc: (chapterId: number) => ["ebook", "doc", chapterId] as const,
  chapter: (chapterId: number, index: number) => ["ebook", "chapter", chapterId, index] as const,
  search: (chapterId: number, query: string) => ["ebook", "search", chapterId, query] as const,
  bookmarks: (mangaId: number) => ["ebook", "bookmarks", mangaId] as const,
  annotations: (mangaId: number) => ["ebook", "annotations", mangaId] as const,
};

export const useEbookDocument = (chapterId: number | null) =>
  useQuery({
    queryKey: ebookKeys.doc(chapterId ?? -1),
    queryFn: () => ebookApi.open(chapterId ?? -1),
    enabled: chapterId !== null,
  });

export const useEbookChapter = (chapterId: number | null, index: number | null) =>
  useQuery({
    queryKey: ebookKeys.chapter(chapterId ?? -1, index ?? -1),
    queryFn: () => ebookApi.chapter(chapterId ?? -1, index ?? -1),
    enabled: chapterId !== null && index !== null && index >= 0,
  });

export const useEbookSearch = (chapterId: number | null, query: string, maxHitsPerChapter?: number) =>
  useQuery({
    queryKey: ebookKeys.search(chapterId ?? -1, query),
    queryFn: () => ebookApi.search(chapterId ?? -1, query, maxHitsPerChapter),
    enabled: chapterId !== null && query.trim().length > 0,
  });

export const useEbookBookmarks = (mangaId: number | null) =>
  useQuery({
    queryKey: ebookKeys.bookmarks(mangaId ?? -1),
    queryFn: () => ebookApi.bookmarksList(mangaId ?? -1),
    enabled: mangaId !== null,
  });

export const useEbookAnnotations = (mangaId: number | null) =>
  useQuery({
    queryKey: ebookKeys.annotations(mangaId ?? -1),
    queryFn: () => ebookApi.annotationsList(mangaId ?? -1),
    enabled: mangaId !== null,
  });

export function useEbookBookmarkUpsert(mangaId: number) {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (input: EbookBookmarkUpsertDto) => ebookApi.bookmarkUpsert(input),
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: ebookKeys.bookmarks(mangaId) });
    },
  });
}

export function useEbookBookmarkDelete(mangaId: number) {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (params: { id?: number; chapterId?: number; locator?: string }) =>
      ebookApi.bookmarkDelete(params),
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: ebookKeys.bookmarks(mangaId) });
    },
  });
}

export function useEbookAnnotationUpsert(mangaId: number) {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (input: EbookAnnotationUpsertDto) => ebookApi.annotationUpsert(input),
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: ebookKeys.annotations(mangaId) });
    },
  });
}

export function useEbookAnnotationDelete(mangaId: number) {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (syncUuid: string) => ebookApi.annotationDelete(syncUuid),
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: ebookKeys.annotations(mangaId) });
    },
  });
}

export function useSetMediaType() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (args: { mangaId: number; mediaType: number; ebookFormat?: string | null }) =>
      ebookApi.setMediaType(args.mangaId, args.mediaType, args.ebookFormat),
    onSuccess: (_m, args) => {
      void qc.invalidateQueries({ queryKey: keys.library });
      void qc.invalidateQueries({ queryKey: keys.detail(args.mangaId) });
    },
  });
}
