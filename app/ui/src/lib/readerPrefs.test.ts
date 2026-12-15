import { beforeEach, describe, expect, it } from "vitest";
import {
  DEFAULT_KEYBINDS,
  loadKeybinds,
  loadMangaReaderPrefs,
  resetKeybinds,
  saveKeybinds,
  saveMangaReaderPrefs,
} from "./readerPrefs";

describe("per-manga reader settings and custom keybinds", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("persists per-manga mode, fit, and zoom independently", () => {
    saveMangaReaderPrefs(10, { mode: "STRIP", fit: "FIT_WIDTH", zoom: 1.25 });
    saveMangaReaderPrefs(20, { mode: "RTL", fit: "FIT_SCREEN" });

    expect(loadMangaReaderPrefs(10)).toEqual({ mode: "STRIP", fit: "FIT_WIDTH", zoom: 1.25 });
    expect(loadMangaReaderPrefs(20)).toEqual({ mode: "RTL", fit: "FIT_SCREEN" });
    expect(loadMangaReaderPrefs(99)).toEqual({});
  });

  it("saves and resets custom reader keybinds", () => {
    expect(loadKeybinds()).toEqual(DEFAULT_KEYBINDS);
    const updated = saveKeybinds({ nextPage: "d", prevPage: "a" });
    expect(updated.nextPage).toBe("d");
    expect(updated.prevPage).toBe("a");
    expect(loadKeybinds().nextPage).toBe("d");

    expect(resetKeybinds()).toEqual(DEFAULT_KEYBINDS);
    expect(loadKeybinds()).toEqual(DEFAULT_KEYBINDS);
  });
});
