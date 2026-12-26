import { useQuery } from "@tanstack/react-query";
import { Cloud, Sparkles, Trash2 } from "lucide-react";
import { useState } from "react";
import { api } from "../api/commands";
import { OutlinedButton } from "./ui";
import st from "../screens/Settings/Settings.module.css";
import s from "../screens/Sync/Sync.module.css";

function fmtMb(bytes: number): string {
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(0)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

/**
 * Predictive Cache Insights & Async NAS Relay Card (Master Blueprint §3.3, §3.4 & §6):
 * displays live OnlineReadingPredictor hit-rate, platform divergence, top predicted series,
 * plus one-click Idle TTL Decay and Encrypted NAS Relay Sync.
 */
export function PredictiveInsightsCard() {
  const [relayNote, setRelayNote] = useState<string | null>(null);
  const [relayBusy, setRelayBusy] = useState(false);
  const [evictNote, setEvictNote] = useState<string | null>(null);
  const [evictBusy, setEvictBusy] = useState(false);

  const insights = useQuery({
    queryKey: ["predict-insights"],
    queryFn: () => api.predictInsights(5),
    staleTime: 30_000,
    retry: false,
  });

  const runRelay = async () => {
    setRelayBusy(true);
    setRelayNote(null);
    try {
      const r = await api.relaySyncNow();
      setRelayNote(`Synced ${r.peersSynced} peer(s): ${r.segmentsRead} encrypted segment(s), ${r.entriesApplied} change(s) applied.`);
    } catch (e) {
      setRelayNote((e as { message?: string })?.message ?? "NAS relay sync unavailable.");
    } finally {
      setRelayBusy(false);
    }
  };

  const runEvict = async () => {
    setEvictBusy(true);
    setEvictNote(null);
    try {
      const r = await api.nasEvictIdleNow();
      setEvictNote(
        r.evictedFiles > 0
          ? `Evicted ${r.evictedFiles} stale file(s) (${fmtMb(r.freedBytes)} freed); kept ${r.skippedPinned} pinned, ${r.skippedRecent} recent.`
          : `Cache is clean (${r.skippedPinned} pinned, ${r.skippedRecent} recent, ${r.skippedUnverified} unverified on NAS).`,
      );
    } catch (e) {
      setEvictNote((e as { message?: string })?.message ?? "Idle TTL eviction unavailable.");
    } finally {
      setEvictBusy(false);
    }
  };

  const d = insights.data;

  return (
    <div className={s.card}>
      <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12, flexWrap: "wrap" }}>
        <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
          <Sparkles size={16} style={{ color: "var(--tm-color-accent)" }} />
          <span className={s.deviceName} style={{ margin: 0 }}>NAS Relay &amp; Predictive Cache</span>
        </div>
        <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
          <OutlinedButton onClick={() => void runRelay()} busy={relayBusy}>
            <Cloud size={14} /> {relayBusy ? "Syncing…" : "Sync via NAS Relay"}
          </OutlinedButton>
          <OutlinedButton onClick={() => void runEvict()} busy={evictBusy}>
            <Trash2 size={14} /> {evictBusy ? "Checking…" : "Clean Idle Cache"}
          </OutlinedButton>
        </div>
      </div>

      {d && (
        <div style={{ display: "flex", gap: 16, flexWrap: "wrap", fontSize: 12, color: "var(--tm-color-on-background-med)" }}>
          <span>Opens tracked: <strong>{d.totalOpens}</strong></span>
          <span>Cache hit rate: <strong>{(d.hitRate * 100).toFixed(0)}%</strong></span>
          <span>Desktop / Mobile: <strong>{d.desktopSessions} / {d.mobileSessions}</strong></span>
          <span>Platform divergence: <strong>{(d.platformDivergence * 100).toFixed(0)}%</strong></span>
        </div>
      )}

      {d && d.topSeries.length > 0 && (
        <div className={st.rowDesc}>
          Next predicted: {d.topSeries.map((p) => `${p.mangaKey} (${(p.score * 100).toFixed(0)}%)`).join(" · ")}
        </div>
      )}

      {relayNote && <div className={st.rowDesc} role="status">{relayNote}</div>}
      {evictNote && <div className={st.rowDesc} role="status">{evictNote}</div>}
    </div>
  );
}
