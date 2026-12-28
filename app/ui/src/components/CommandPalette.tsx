import { Search, X } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { useLibrary, useSetSettings } from "../api/queries";
import { filterCommands, type PaletteCommand } from "../lib/commandPalette";
import { useUi } from "../store/ui";

const SHORTCUTS: { keys: string; desc: string }[] = [
  { keys: "Ctrl+K", desc: "Open Command Palette" },
  { keys: "Ctrl+1..5", desc: "Jump between Library, Recents, Browse, Downloads, Sync" },
  { keys: "Ctrl+,", desc: "Open Settings" },
  { keys: "Ctrl+Alt+R", desc: "Rotate whole app 90°" },
  { keys: "← / →", desc: "Previous / Next page in Reader" },
  { keys: "[ / ]", desc: "Previous / Next chapter in Reader" },
  { keys: "= / - / 0", desc: "Zoom in / out / reset in Reader" },
  { keys: "?", desc: "Toggle this keyboard shortcuts cheat sheet" },
];

function isTypingTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  const tag = target.tagName;
  return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || target.isContentEditable;
}

export function CommandPalette() {
  const [open, setOpen] = useState(false);
  const [helpOpen, setHelpOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);

  const setScreen = useUi((u) => u.setScreen);
  const closeReader = useUi((u) => u.closeReader);
  const selectManga = useUi((u) => u.select);
  const library = useLibrary();
  const saveSettings = useSetSettings();

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        setHelpOpen(false);
        setOpen((v) => !v);
        setQuery("");
        setSelected(0);
        return;
      }
      if (e.key === "?" && !e.ctrlKey && !e.metaKey && !e.altKey && !isTypingTarget(e.target)) {
        e.preventDefault();
        setOpen(false);
        setHelpOpen((v) => !v);
        return;
      }
      if (e.key === "Escape" && (open || helpOpen)) {
        e.preventDefault();
        e.stopPropagation();
        if (open) setOpen(false);
        if (helpOpen) setHelpOpen(false);
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [open, helpOpen]);

  useEffect(() => {
    if (open) {
      requestAnimationFrame(() => inputRef.current?.focus());
    }
  }, [open]);

  const commands = useMemo<PaletteCommand[]>(() => {
    const go = (screen: "library" | "updates" | "recents" | "browse" | "downloads" | "sync" | "settings") => () => {
      closeReader();
      setScreen(screen);
      setOpen(false);
    };
    const base: PaletteCommand[] = [
      { id: "nav-library", label: "Library", group: "Navigate", hint: "Ctrl+1", run: go("library") },
      { id: "nav-updates", label: "Chapter Updates", group: "Navigate", hint: "Ctrl+2", run: go("updates") },
      { id: "nav-recents", label: "Recents & History", group: "Navigate", hint: "Ctrl+3", run: go("recents") },
      { id: "nav-browse", label: "Browse & Extensions", group: "Navigate", hint: "Ctrl+4", run: go("browse") },
      { id: "nav-downloads", label: "Downloads & Queue", group: "Navigate", hint: "Ctrl+5", run: go("downloads") },
      { id: "nav-sync", label: "Sync & Linked Devices", group: "Navigate", hint: "Ctrl+6", run: go("sync") },
      { id: "nav-settings", label: "Settings", group: "Navigate", hint: "Ctrl+,", run: go("settings") },
      {
        id: "eco-help",
        label: "Keyboard Shortcuts Cheat Sheet",
        group: "Ecosystem",
        hint: "?",
        run: () => {
          setOpen(false);
          setHelpOpen(true);
        },
      },
      {
        id: "theme-oneui9",
        label: "Theme: One UI 9 (Dark Glass)",
        group: "Theme",
        keywords: "one ui 9 samsung glass dark",
        run: () => {
          saveSettings.mutate({ theme: "ONE_UI_9" });
          setOpen(false);
        },
      },
      {
        id: "theme-oneui9-light",
        label: "Theme: One UI 9 Light",
        group: "Theme",
        keywords: "one ui 9 samsung glass light porcelain",
        run: () => {
          saveSettings.mutate({ theme: "ONE_UI_9_LIGHT" });
          setOpen(false);
        },
      },
      {
        id: "theme-dark",
        label: "Theme: Archival Dark",
        group: "Theme",
        keywords: "yokai dark",
        run: () => {
          saveSettings.mutate({ theme: "YOKAI_DARK" });
          setOpen(false);
        },
      },
      {
        id: "theme-oled",
        label: "Theme: Pure-Black OLED",
        group: "Theme",
        keywords: "oled amoled black",
        run: () => {
          saveSettings.mutate({ theme: "OLED_BLACK" });
          setOpen(false);
        },
      },
      {
        id: "theme-light",
        label: "Theme: Light Paper",
        group: "Theme",
        keywords: "yokai light",
        run: () => {
          saveSettings.mutate({ theme: "YOKAI_LIGHT" });
          setOpen(false);
        },
      },
    ];

    const mangaItems: PaletteCommand[] = (library.data ?? []).map((entry) => ({
      id: `manga-${entry.manga.id}`,
      label: entry.manga.title,
      group: "Library",
      keywords: entry.manga.author ?? undefined,
      run: () => {
        closeReader();
        setScreen("library");
        selectManga(entry.manga.id);
        setOpen(false);
      },
    }));

    return [...base, ...mangaItems];
  }, [library.data, closeReader, setScreen, selectManga, saveSettings]);

  const filtered = useMemo(() => filterCommands(commands, query, 16), [commands, query]);

  if (helpOpen) {
    return (
      <div
        role="dialog"
        aria-label="Keyboard shortcuts"
        onClick={() => setHelpOpen(false)}
        style={{
          position: "fixed",
          inset: 0,
          background: "var(--tm-color-backdrop)",
          display: "flex",
          alignItems: "center",
          justifyContent: "center",
          zIndex: 900,
        }}
      >
        <div
          onClick={(e) => e.stopPropagation()}
          style={{
            width: 460,
            maxWidth: "92vw",
            background: "var(--tm-surface-glass, var(--tm-color-surface))",
            backdropFilter: "var(--tm-glass-blur, none)",
            WebkitBackdropFilter: "var(--tm-glass-blur, none)",
            border: "1px solid var(--tm-border-rim, var(--tm-color-outline-faint))",
            borderRadius: "var(--tm-radius-xl)",
            boxShadow: "var(--tm-shadow-modal)",
            padding: "18px 22px",
          }}
        >
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginBottom: 12 }}>
            <strong style={{ font: "var(--tm-type-title-medium)" }}>Keyboard Shortcuts</strong>
            <button type="button" onClick={() => setHelpOpen(false)} aria-label="Close" style={{ background: "none", border: "none", color: "inherit", cursor: "pointer" }}>
              <X size={16} />
            </button>
          </div>
          <div style={{ display: "grid", gap: 8 }}>
            {SHORTCUTS.map((row) => (
              <div key={row.keys} style={{ display: "flex", justifyContent: "space-between", gap: 16, fontSize: 13.5 }}>
                <span style={{ color: "var(--tm-color-on-background-med)" }}>{row.desc}</span>
                <kbd style={{ font: "var(--tm-type-mono)", padding: "2px 6px", border: "1px solid var(--tm-color-outline-faint)", borderRadius: 4 }}>
                  {row.keys}
                </kbd>
              </div>
            ))}
          </div>
        </div>
      </div>
    );
  }

  if (!open) return null;

  return (
    <div
      role="dialog"
      aria-label="Command palette"
      onClick={() => setOpen(false)}
      style={{
        position: "fixed",
        inset: 0,
        background: "var(--tm-color-backdrop)",
        display: "flex",
        alignItems: "flex-start",
        justifyContent: "center",
        paddingTop: "12vh",
        zIndex: 900,
      }}
    >
      <div
        onClick={(e) => e.stopPropagation()}
        style={{
          width: 540,
          maxWidth: "92vw",
          background: "var(--tm-surface-glass, var(--tm-color-surface))",
          backdropFilter: "var(--tm-glass-blur, none)",
          WebkitBackdropFilter: "var(--tm-glass-blur, none)",
          border: "1px solid var(--tm-border-rim, var(--tm-color-outline-faint))",
          borderRadius: "var(--tm-radius-xl)",
          boxShadow: "var(--tm-shadow-modal)",
          overflow: "hidden",
        }}
      >
        <div style={{ display: "flex", alignItems: "center", gap: 10, padding: "10px 14px", borderBottom: "1px solid var(--tm-color-divider)" }}>
          <Search size={16} style={{ opacity: 0.6 }} />
          <input
            ref={inputRef}
            value={query}
            onChange={(e) => {
              setQuery(e.target.value);
              setSelected(0);
            }}
            onKeyDown={(e) => {
              if (e.key === "ArrowDown") {
                e.preventDefault();
                setSelected((s) => Math.min(s + 1, Math.max(0, filtered.length - 1)));
              } else if (e.key === "ArrowUp") {
                e.preventDefault();
                setSelected((s) => Math.max(0, s - 1));
              } else if (e.key === "Enter" && filtered.length > 0) {
                e.preventDefault();
                const idx = Math.min(selected, filtered.length - 1);
                filtered[idx]?.run();
              }
            }}
            placeholder="Jump to manga, screen, theme, or action…"
            style={{
              flex: 1,
              background: "transparent",
              border: "none",
              outline: "none",
              color: "var(--tm-color-on-background)",
              font: "var(--tm-type-body)",
            }}
          />
          <kbd style={{ font: "var(--tm-type-mono)", fontSize: 11, opacity: 0.6 }}>ESC</kbd>
        </div>
        <div style={{ maxHeight: 340, overflowY: "auto", padding: 6 }}>
          {filtered.length === 0 ? (
            <div style={{ padding: 16, textAlign: "center", color: "var(--tm-color-on-background-med)", fontSize: 13 }}>
              No matching commands or manga.
            </div>
          ) : (
            filtered.map((cmd, idx) => (
              <button
                key={cmd.id}
                type="button"
                onClick={cmd.run}
                onMouseEnter={() => setSelected(idx)}
                style={{
                  width: "100%",
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  padding: "8px 10px",
                  borderRadius: "var(--tm-radius-sm)",
                  border: "none",
                  cursor: "pointer",
                  textAlign: "left",
                  color: "var(--tm-color-on-background)",
                  background: idx === selected ? "var(--tm-color-accent-selected)" : "transparent",
                  font: "var(--tm-type-body-row)",
                }}
              >
                <span>
                  <span style={{ opacity: 0.55, marginRight: 8, fontSize: 11.5 }}>{cmd.group}</span>
                  {cmd.label}
                </span>
                {cmd.hint && (
                  <kbd style={{ font: "var(--tm-type-mono)", fontSize: 11, opacity: 0.6 }}>{cmd.hint}</kbd>
                )}
              </button>
            ))
          )}
        </div>
      </div>
    </div>
  );
}
