import { useQuery } from "@tanstack/react-query";
import { HardDrive, RefreshCw } from "lucide-react";
import { api } from "../api/commands";
import { useDownloads } from "../store/downloads";
import { useUi } from "../store/ui";

/**
 * Calm, hairline-bordered Titlebar Ecosystem Status Pill (blueprint §7):
 * polls live backend EndpointMode (LAN / SMB / Remote / Offline) + active downloads
 * and provides one-click access to Sync / Downloads.
 */
export function EcosystemPill() {
  const jobs = useDownloads((d) => d.jobs);
  const setScreen = useUi((u) => u.setScreen);
  const closeReader = useUi((u) => u.closeReader);

  const status = useQuery({
    queryKey: ["ecosystem-status"],
    queryFn: () => api.ecosystemStatus(),
    refetchInterval: 15_000,
    retry: false,
  });

  const activeCount = jobs.filter((j) => j.status === "QUEUED" || j.status === "DOWNLOADING").length;
  const eco = status.data;

  const dotColor = !eco || !eco.nasEnabled
    ? "var(--tm-color-on-background-med)"
    : eco.endpointMode === "lan"
      ? "#34d399"
      : eco.endpointMode === "remote"
        ? "#fbbf24"
        : "#f87171";

  const modeLabel = !eco || !eco.nasEnabled
    ? "NAS"
    : eco.localMountActive
      ? "NAS · SMB"
      : eco.endpointMode === "lan"
        ? "NAS · LAN"
        : eco.endpointMode === "remote"
          ? "NAS · Remote"
          : "NAS · Offline";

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
        height: 26,
        padding: "0 11px",
        marginRight: 8,
        borderRadius: "var(--tm-radius-pill)",
        border: "1px solid var(--tm-border-rim, var(--tm-color-outline-faint))",
        background: "var(--tm-surface-glass, var(--tm-color-surface))",
        backdropFilter: "var(--tm-glass-blur, none)",
        WebkitBackdropFilter: "var(--tm-glass-blur, none)",
        color: "var(--tm-color-on-background-med)",
        font: "var(--tm-type-caption)",
        fontVariantNumeric: "tabular-nums",
        cursor: "pointer",
      }}
    >
      <span
        style={{
          width: 6,
          height: 6,
          borderRadius: "50%",
          background: dotColor,
          flex: "none",
        }}
        aria-hidden
      />
      <HardDrive size={12} />
      <span>{modeLabel}</span>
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
