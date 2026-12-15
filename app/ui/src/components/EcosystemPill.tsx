import { HardDrive, RefreshCw } from "lucide-react";
import { useDownloads } from "../store/downloads";
import { useUi } from "../store/ui";

/**
 * Calm, hairline-bordered Titlebar Ecosystem Status Pill (blueprint §7):
 * shows active download count and provides one-click access to Sync / Downloads.
 */
export function EcosystemPill() {
  const jobs = useDownloads((d) => d.jobs);
  const setScreen = useUi((u) => u.setScreen);
  const closeReader = useUi((u) => u.closeReader);

  const activeCount = jobs.filter((j) => j.status === "QUEUED" || j.status === "DOWNLOADING").length;

  return (
    <button
      type="button"
      title="Ecosystem status — click to open Sync & Downloads (Ctrl+K for Command Palette)"
      onClick={() => {
        closeReader();
        setScreen(activeCount > 0 ? "downloads" : "sync");
      }}
      style={{
        display: "inline-flex",
        alignItems: "center",
        gap: 6,
        height: 24,
        padding: "0 9px",
        marginRight: 8,
        borderRadius: 4,
        border: "1px solid var(--tm-color-outline-faint)",
        background: "var(--tm-color-surface)",
        color: "var(--tm-color-on-background-med)",
        font: "var(--tm-type-caption)",
        fontVariantNumeric: "tabular-nums",
        cursor: "pointer",
      }}
    >
      <HardDrive size={12} />
      <span>NAS</span>
      {activeCount > 0 && (
        <>
          <span style={{ opacity: 0.35 }}>·</span>
          <RefreshCw size={11} />
          <span style={{ color: "var(--tm-color-primary)" }}>{activeCount}</span>
        </>
      )}
    </button>
  );
}
