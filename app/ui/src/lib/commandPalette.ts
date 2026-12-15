// Pure fuzzy-search and command registry for the Ctrl+K Command Palette (blueprint §7).

export interface PaletteCommand {
  id: string;
  label: string;
  group: "Navigate" | "Library" | "Ecosystem" | "Theme";
  hint?: string;
  keywords?: string;
  run: () => void;
}

/**
 * Case-insensitive subsequence + substring fuzzy scorer.
 * Returns a positive score when `query` matches `target`, or `0` on mismatch.
 */
export function fuzzyScore(query: string, target: string): number {
  const q = query.trim().toLowerCase();
  if (!q) return 1;
  const t = target.toLowerCase();
  const idx = t.indexOf(q);
  if (idx === 0) return 1000 - t.length;
  if (idx > 0) return 500 - idx;

  // Subsequence match
  let qi = 0;
  let consecutive = 0;
  let score = 0;
  for (let ti = 0; ti < t.length && qi < q.length; ti++) {
    if (t[ti] === q[qi]) {
      qi++;
      consecutive++;
      score += 10 + consecutive * 5;
    } else {
      consecutive = 0;
    }
  }
  return qi === q.length ? score : 0;
}

export function filterCommands(
  commands: readonly PaletteCommand[],
  query: string,
  limit = 20,
): PaletteCommand[] {
  const q = query.trim();
  if (!q) return commands.slice(0, limit);
  return commands
    .map((cmd) => {
      const text = `${cmd.label} ${cmd.group} ${cmd.keywords ?? ""}`;
      return { cmd, score: fuzzyScore(q, text) };
    })
    .filter((entry) => entry.score > 0)
    .sort((a, b) => b.score - a.score)
    .slice(0, limit)
    .map((entry) => entry.cmd);
}
