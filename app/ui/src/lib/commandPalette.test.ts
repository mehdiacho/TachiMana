import { describe, expect, it } from "vitest";
import { filterCommands, fuzzyScore, type PaletteCommand } from "./commandPalette";

const noop = () => {};

const SAMPLE: PaletteCommand[] = [
  { id: "nav-library", label: "Go to Library", group: "Navigate", hint: "Ctrl+1", run: noop },
  { id: "nav-updates", label: "Go to Updates", group: "Navigate", hint: "Ctrl+2", run: noop },
  { id: "eco-sync", label: "Sync Now", group: "Ecosystem", keywords: "lan nas phone", run: noop },
  { id: "manga-1", label: "Chainsaw Man", group: "Library", run: noop },
  { id: "manga-2", label: "Frieren: Beyond Journey's End", group: "Library", run: noop },
];

describe("commandPalette fuzzy search", () => {
  it("ranks exact prefix matches above substring and subsequence matches", () => {
    expect(fuzzyScore("sync", "Sync Now")).toBeGreaterThan(fuzzyScore("sync", "Go to Sync"));
    expect(fuzzyScore("csm", "Chainsaw Man")).toBeGreaterThan(0);
    expect(fuzzyScore("zzz", "Chainsaw Man")).toBe(0);
  });

  it("filters and orders commands by relevance", () => {
    const res = filterCommands(SAMPLE, "frieren");
    expect(res.map((c) => c.id)).toEqual(["manga-2"]);

    const nas = filterCommands(SAMPLE, "nas");
    expect(nas.map((c) => c.id)).toEqual(["eco-sync"]);
  });

  it("returns up to limit when query is empty", () => {
    expect(filterCommands(SAMPLE, "", 3)).toHaveLength(3);
  });
});
