// Port of desktop/src/main/kotlin/tachimana/library/LibraryView.kt `applyLibraryView`.
import type { LibraryEntryDto } from "../gen/LibraryEntryDto";

export type LibrarySort = "TITLE" | "UNREAD" | "DATE_ADDED" | "LAST_UPDATED" | "LAST_READ" | "LATEST_CHAPTER";

export type LibraryMediaFilter = "ALL" | "MANGA" | "BOOKS";

export const MEDIA_FILTERS: { id: LibraryMediaFilter; label: string }[] = [
  { id: "ALL", label: "All" },
  { id: "MANGA", label: "Manga" },
  { id: "BOOKS", label: "Books" },
];

export const SORTS: { id: LibrarySort; label: string; defaultDescending: boolean }[] = [
  { id: "TITLE", label: "Title", defaultDescending: false },
  { id: "UNREAD", label: "Unread", defaultDescending: true },
  { id: "DATE_ADDED", label: "Date added", defaultDescending: true },
  { id: "LAST_READ", label: "Last read", defaultDescending: true },
  { id: "LATEST_CHAPTER", label: "Latest chapter", defaultDescending: true },
  { id: "LAST_UPDATED", label: "Last updated", defaultDescending: true },
];

/** Pseudo-category for manga in no category. Real ids are positive rowids. */
export const UNCATEGORIZED = -1;

export interface LibraryView {
  mediaFilter: LibraryMediaFilter;
  /** null = All. */
  categoryId: number | null;
  sort: LibrarySort;
  descending: boolean;
  unreadOnly: boolean;
  downloadedOnly: boolean;
  query: string;
  /** Show only manga with every one of these genres (compared ignoring case). */
  genres: string[];
}

export const DEFAULT_VIEW: LibraryView = {
  mediaFilter: "ALL",
  categoryId: null,
  sort: "TITLE",
  descending: false,
  unreadOnly: false,
  downloadedOnly: false,
  query: "",
  genres: [],
};

export function isSort(s: string): s is LibrarySort {
  return SORTS.some((x) => x.id === s);
}

export function isMediaFilter(s: string): s is LibraryMediaFilter {
  return s === "ALL" || s === "MANGA" || s === "BOOKS";
}

export function isBookEntry(e: Pick<LibraryEntryDto, "manga">): boolean {
  return e.manga.mediaType === 1;
}

const EBOOK_FORMATS = new Set(["EPUB", "PDF", "FB2", "MOBI", "AZW3", "TXT"]);

export function ebookFormatBadge(
  manga: Pick<LibraryEntryDto["manga"], "mediaType" | "ebookFormat" | "url">,
  latestChapter?: string | null,
): string | null {
  if (manga.mediaType !== 1) return null;
  for (const raw of [manga.ebookFormat, latestChapter, manga.url]) {
    if (!raw) continue;
    const lower = raw.trim().toLowerCase();
    if (lower === "fb2.zip" || lower.endsWith(".fb2.zip")) return "FB2";
    const ext = (lower.includes(".") ? (lower.split(".").pop() ?? lower) : lower).toUpperCase();
    if (EBOOK_FORMATS.has(ext)) return ext;
  }
  return "BOOK";
}

export function matchesMedia(e: Pick<LibraryEntryDto, "manga">, mediaFilter: LibraryMediaFilter): boolean {
  if (mediaFilter === "BOOKS") return isBookEntry(e);
  if (mediaFilter === "MANGA") return !isBookEntry(e);
  return true;
}

export function filterByMedia(entries: LibraryEntryDto[], mediaFilter: LibraryMediaFilter): LibraryEntryDto[] {
  if (mediaFilter === "ALL") return entries;
  return entries.filter((e) => matchesMedia(e, mediaFilter));
}

export function mediaCounts(entries: LibraryEntryDto[]): { all: number; manga: number; books: number } {
  let books = 0;
  for (const e of entries) {
    if (isBookEntry(e)) books += 1;
  }
  return { all: entries.length, manga: entries.length - books, books };
}

/** A genre as compared: trimmed and lower-cased, so "Action" and "action " are one genre. */
export function genreKey(g: string): string {
  return g.trim().toLowerCase();
}

function hasGenres(e: LibraryEntryDto, wanted: string[]): boolean {
  if (wanted.length === 0) return true;
  const have = new Set(e.manga.genres.map(genreKey));
  return wanted.every((g) => have.has(genreKey(g)));
}

/**
 * Every genre in the library with how many manga have it, most common first. The name shown is
 * the spelling most manga use.
 */
export function genreCounts(entries: LibraryEntryDto[]): { name: string; count: number }[] {
  const by = new Map<string, { count: number; spellings: Map<string, number> }>();
  for (const e of entries) {
    const seen = new Set<string>();
    for (const raw of e.manga.genres) {
      const k = genreKey(raw);
      if (!k || seen.has(k)) continue;
      seen.add(k);
      const g = by.get(k) ?? { count: 0, spellings: new Map<string, number>() };
      g.count += 1;
      const name = raw.trim();
      g.spellings.set(name, (g.spellings.get(name) ?? 0) + 1);
      by.set(k, g);
    }
  }
  return [...by.values()]
    .map((g) => ({ name: [...g.spellings.entries()].sort((a, b) => b[1] - a[1] || (a[0] < b[0] ? -1 : 1))[0]?.[0] ?? "", count: g.count }))
    .sort((a, b) => b.count - a.count || cmpTitle(a.name, b.name));
}

function inCategory(e: LibraryEntryDto, id: number | null): boolean {
  if (id === null) return true;
  if (id === UNCATEGORIZED) return e.categoryIds.length === 0;
  return e.categoryIds.includes(id);
}

function sortKey(e: LibraryEntryDto, sort: LibrarySort): number {
  switch (sort) {
    case "UNREAD":
      return e.unread;
    case "DATE_ADDED":
      return e.manga.dateAdded;
    case "LAST_UPDATED":
      return e.manga.lastUpdate;
    case "LAST_READ":
      return e.lastRead;
    case "LATEST_CHAPTER":
      return e.latestUpload;
    case "TITLE":
      return 0;
  }
}

// Kotlin compares `title.lowercase()` with String.compareTo (UTF-16 code units).
function cmpTitle(a: string, b: string): number {
  const x = a.toLowerCase();
  const y = b.toLowerCase();
  return x < y ? -1 : x > y ? 1 : 0;
}

/**
 * MediaTab, Category, search, filters, then sort. `descending` reverses the whole order, ties included.
 * A search looks through the whole active media tab whatever category is picked (unlike the Kotlin app),
 * so finding a manga never means trying each category in turn; `withinCategory` keeps the
 * category, for the grouped view where each section is searched on its own.
 */
export function applyLibraryView(entries: LibraryEntryDto[], view: LibraryView, withinCategory = false): LibraryEntryDto[] {
  const q = view.query.trim().toLowerCase();
  const category = q === "" || withinCategory ? view.categoryId : null;
  const out = entries.filter(
    (e) =>
      matchesMedia(e, view.mediaFilter) &&
      inCategory(e, category) &&
      (q === "" ||
        e.manga.title.toLowerCase().includes(q) ||
        (e.manga.author?.toLowerCase().includes(q) ?? false)) &&
      (!view.unreadOnly || e.unread > 0) &&
      (!view.downloadedOnly || e.downloaded) &&
      hasGenres(e, view.genres),
  );
  const cmp = (a: LibraryEntryDto, b: LibraryEntryDto) =>
    sortKey(a, view.sort) - sortKey(b, view.sort) || cmpTitle(a.manga.title, b.manga.title);
  out.sort(view.descending ? (a, b) => cmp(b, a) : cmp);
  return out;
}

export interface LibrarySection {
  /** A category id, or [`UNCATEGORIZED`]. */
  id: number;
  name: string;
  entries: LibraryEntryDto[];
}

/**
 * The library as one page of sections, one per category in the user's order and Uncategorised
 * last, each filtered and sorted by `view` (its `categoryId` is ignored). Sections with nothing
 * to show are left out. A manga in two categories is in both sections.
 */
export function librarySections(entries: LibraryEntryDto[], categories: { id: number; name: string }[], view: LibraryView): LibrarySection[] {
  const all = [...categories.map((c) => ({ id: c.id, name: c.name })), { id: UNCATEGORIZED, name: categories.length ? "Uncategorised" : "All" }];
  return all
    .map((c) => ({ ...c, entries: applyLibraryView(entries, { ...view, categoryId: c.id }, true) }))
    .filter((x) => x.entries.length > 0);
}

/** Live chip counts for the active media tab: All, each category, Uncategorised. */
export function categoryCounts(entries: LibraryEntryDto[], mediaFilter: LibraryMediaFilter = "ALL"): Map<number | null, number> {
  const filtered = filterByMedia(entries, mediaFilter);
  const m = new Map<number | null, number>();
  m.set(null, filtered.length);
  for (const e of filtered) {
    if (e.categoryIds.length === 0) m.set(UNCATEGORIZED, (m.get(UNCATEGORIZED) ?? 0) + 1);
    for (const c of e.categoryIds) m.set(c, (m.get(c) ?? 0) + 1);
  }
  return m;
}

/** Clicking the active sort flips direction; a new sort starts at its own default direction. */
export function nextSort(view: LibraryView, sort: LibrarySort): Pick<LibraryView, "sort" | "descending"> {
  if (view.sort === sort) return { sort, descending: !view.descending };
  const def = SORTS.find((s) => s.id === sort)?.defaultDescending ?? false;
  return { sort, descending: def };
}

/** Why a non-empty library shows nothing with this view (`NoMatchesHint` in the Kotlin app). */
export function noMatchesLine(view: LibraryView): string {
  const q = view.query.trim();
  if (q) return `Nothing matches "${q}".`;
  if (view.genres.length > 0) return `Nothing here is ${view.genres.join(" and ")}.`;
  if (view.unreadOnly && view.downloadedOnly) return "Nothing here is both unread and downloaded.";
  if (view.unreadOnly) return "Everything here is read.";
  if (view.downloadedOnly) return "Nothing here is downloaded yet.";
  if (view.categoryId === UNCATEGORIZED) {
    return view.mediaFilter === "BOOKS" ? "Every book is in a category." : "Every manga is in a category.";
  }
  if (view.categoryId === null) {
    if (view.mediaFilter === "BOOKS") return "No books in your library yet.";
    if (view.mediaFilter === "MANGA") return "No manga in your library yet.";
  }
  return "This category is empty.";
}
