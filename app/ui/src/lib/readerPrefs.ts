// Per-manga reader settings and custom reader keybind store (blueprint §7).

export type ReaderMode = "STRIP" | "LTR" | "RTL" | "TWO_UP";
export type ReaderFit = "FIT_SCREEN" | "FIT_WIDTH" | "FIT_HEIGHT" | "ORIGINAL";

export interface PerMangaReaderSettings {
  mode?: ReaderMode;
  fit?: ReaderFit;
  zoom?: number;
}

export interface ReaderKeybinds {
  nextPage: string;
  prevPage: string;
  nextChapter: string;
  prevChapter: string;
  toggleDrawer: string;
  zoomIn: string;
  zoomOut: string;
  resetZoom: string;
  closeReader: string;
}

export const DEFAULT_KEYBINDS: ReaderKeybinds = {
  nextPage: "ArrowRight",
  prevPage: "ArrowLeft",
  nextChapter: "]",
  prevChapter: "[",
  toggleDrawer: "c",
  zoomIn: "=",
  zoomOut: "-",
  resetZoom: "0",
  closeReader: "Escape",
};

const MANGA_PREFS_KEY = "tm.reader.perManga.v1";
const KEYBINDS_KEY = "tm.reader.keybinds.v1";

export function loadMangaReaderPrefs(mangaId: number): PerMangaReaderSettings {
  try {
    const raw = localStorage.getItem(MANGA_PREFS_KEY);
    if (!raw) return {};
    const map = JSON.parse(raw) as Record<string, PerMangaReaderSettings>;
    return map[String(mangaId)] ?? {};
  } catch {
    return {};
  }
}

export function saveMangaReaderPrefs(mangaId: number, patch: PerMangaReaderSettings): PerMangaReaderSettings {
  let map: Record<string, PerMangaReaderSettings> = {};
  try {
    const raw = localStorage.getItem(MANGA_PREFS_KEY);
    if (raw) map = JSON.parse(raw) as Record<string, PerMangaReaderSettings>;
  } catch {
    map = {};
  }
  const next: PerMangaReaderSettings = { ...map[String(mangaId)], ...patch };
  map[String(mangaId)] = next;
  try {
    localStorage.setItem(MANGA_PREFS_KEY, JSON.stringify(map));
  } catch {
    // Ignore quota errors in restricted webviews.
  }
  return next;
}

export function loadKeybinds(): ReaderKeybinds {
  try {
    const raw = localStorage.getItem(KEYBINDS_KEY);
    if (!raw) return { ...DEFAULT_KEYBINDS };
    return { ...DEFAULT_KEYBINDS, ...(JSON.parse(raw) as Partial<ReaderKeybinds>) };
  } catch {
    return { ...DEFAULT_KEYBINDS };
  }
}

export function saveKeybinds(patch: Partial<ReaderKeybinds>): ReaderKeybinds {
  const next = { ...loadKeybinds(), ...patch };
  try {
    localStorage.setItem(KEYBINDS_KEY, JSON.stringify(next));
  } catch {
    // Ignore quota errors.
  }
  return next;
}

export function resetKeybinds(): ReaderKeybinds {
  try {
    localStorage.removeItem(KEYBINDS_KEY);
  } catch {
    // Ignore.
  }
  return { ...DEFAULT_KEYBINDS };
}
