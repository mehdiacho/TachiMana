// Sync: seamless WhatsApp-style QR pairing + 1-click nearby Wi-Fi discovery, linked devices,
// Mihon-compatible .tachibk backup/restore, and an expandable Manual & Advanced section.
import { ChevronDown, ChevronUp, Laptop, Link2, Plus, RefreshCw, Save, Smartphone, Wifi } from "lucide-react";
import { useState } from "react";
import { api } from "../../api/commands";
import { queryClient, keys, useLinks, useSyncStatus } from "../../api/queries";
import { PredictiveInsightsCard } from "../../components/PredictiveInsightsCard";
import { ErrorState, Loading, OutlinedButton, PrimaryButton, TextButton } from "../../components/ui";
import type { CmdError } from "../../gen/CmdError";
import type { PeerDto } from "../../gen/PeerDto";
import { useAction } from "../../hooks/useAction";
import { cleanCode, isCode, parsePort, reportLine, spacedCode, splitAddress } from "../../lib/sync";
import o from "../../components/OneUi9.module.css";
import l from "../Library/Library.module.css";
import st from "../Settings/Settings.module.css";
import { KeepChoice, LinkedDevices, type Keep } from "./LinkedDevices";
import { RestoreBackup } from "./RestoreBackup";
import { RestoreOffer } from "./RestoreOffer";
import s from "./Sync.module.css";

const DEFAULT_PORT = "27193";

function formatPeerAddress(host: string, port: number): string {
  return host.includes(":") && !host.startsWith("[") ? `[${host}]:${port}` : `${host}:${port}`;
}

function NearbyPeerCard({
  peer,
  alreadyLinked,
  empty,
}: {
  peer: PeerDto;
  alreadyLinked: boolean;
  empty: boolean;
}) {
  const [pairing, setPairing] = useState(false);
  const [code, setCode] = useState("");
  const [other, setOther] = useState<string | null>(null);
  const [keeping, setKeeping] = useState<Keep | null>(null);
  const link = useAction(
    async (keep?: Keep) => {
      setKeeping(keep ?? null);
      try {
        const out = await api.linkDevice(formatPeerAddress(peer.host, peer.port), code, keep);
        await queryClient.invalidateQueries({ queryKey: keys.links });
        setPairing(false);
        setCode("");
        setOther(null);
        return out;
      } catch (e) {
        if ((e as CmdError).kind === "otherProfile") setOther((e as CmdError).message);
        throw e;
      } finally {
        setKeeping(null);
      }
    },
    { ok: (m) => (m.restarting ? `Paired with ${m.link.peerName}. Restarting…` : `Paired with ${m.link.peerName}.`), toastError: true },
  );

  return (
    <div className={s.card} role="listitem">
      <div className={st.row} style={{ padding: 0 }}>
        <span className={o.iconBadge}>
          <Smartphone size={20} className={st.rowIcon} />
        </span>
        <div className={st.rowText}>
          <span className={st.rowTitle}>{peer.name}</span>
          <span className={st.rowDesc}>
            {alreadyLinked ? "Already linked on this Wi-Fi" : "Found on this Wi-Fi network"}
          </span>
        </div>
        {alreadyLinked ? (
          <span className={s.readyPill}>
            <span className={s.readyDot} aria-hidden /> Linked
          </span>
        ) : (
          <PrimaryButton onClick={() => { setPairing((v) => !v); setOther(null); }}>
            <Link2 size={15} /> {pairing ? "Cancel" : "Pair"}
          </PrimaryButton>
        )}
      </div>
      {pairing && !alreadyLinked && (
        <form
          className={s.inlinePair}
          onSubmit={(e) => {
            e.preventDefault();
            if (code.length === 6 && other === null) void link.run();
          }}
        >
          <div className={st.rowDesc}>
            Enter the 6-digit code shown on <strong>{peer.name}</strong> (Settings → LAN Sync) to confirm pairing:
          </div>
          <div className={s.addRow}>
            <input
              className={`${l.field} ${s.codeInput}`}
              value={spacedCode(code)}
              onChange={(e) => { setCode(cleanCode(e.target.value)); setOther(null); }}
              placeholder="6-digit code"
              inputMode="numeric"
              autoComplete="off"
              autoFocus
            />
            <PrimaryButton type="submit" busy={link.pending && other === null} disabled={code.length !== 6 || link.pending || other !== null}>
              {link.pending ? "Pairing…" : "Confirm Pair"}
            </PrimaryButton>
            <TextButton type="button" onClick={() => { setPairing(false); setOther(null); }}>
              Cancel
            </TextButton>
          </div>
          {other !== null ? (
            <KeepChoice
              message={other}
              other={peer.name}
              empty={empty}
              busy={link.pending ? keeping : null}
              onKeep={(k) => void link.run(k)}
              onCancel={() => { setOther(null); link.setError(null); }}
            />
          ) : (
            link.error && (
              <div className={l.error} role="alert">
                {link.error}
              </div>
            )
          )}
        </form>
      )}
    </div>
  );
}

function LegacyPeerRow({ peer, canPull, pulling, onPull }: { peer: PeerDto; canPull: boolean; pulling: boolean; onPull: () => void }) {
  return (
    <div className={st.row} role="listitem">
      <span className={o.iconBadge}>
        <Laptop size={20} className={st.rowIcon} />
      </span>
      <div className={st.rowText}>
        <span className={st.rowTitle}>{peer.name}</span>
        <span className={st.rowDesc}>
          {peer.host}:{peer.port}
        </span>
      </div>
      <OutlinedButton onClick={onPull} disabled={!canPull} busy={pulling} title={canPull ? undefined : "Enter the other device's pairing code first"}>
        {pulling ? "Syncing…" : "Pull once"}
      </OutlinedButton>
    </div>
  );
}

export function SyncScreen() {
  const status = useSyncStatus();
  const linksQuery = useLinks();
  const [advancedOpen, setAdvancedOpen] = useState(false);
  const [code, setCode] = useState("");
  const [host, setHost] = useState("");
  const [port, setPort] = useState(DEFAULT_PORT);
  const [addNote, setAddNote] = useState<string | null>(null);
  const [adding, setAdding] = useState(false);
  const [pullingId, setPullingId] = useState<string | null>(null);
  const [backupNote, setBackupNote] = useState<{ ok: boolean; text: string } | null>(null);
  const [backupBusy, setBackupBusy] = useState<"export" | null>(null);

  if (status.isPending) return <Loading label="Starting sync…" />;
  if (status.isError) return <ErrorState message={(status.error as unknown as CmdError).message} onRetry={() => void status.refetch()} />;
  const st_ = status.data;
  const d = st_.device;
  const busy = st_.progress !== null || pullingId !== null;
  const linkedIds = new Set((linksQuery.data?.links ?? []).map((k) => k.peerDeviceId));
  const profileEmpty = linksQuery.data?.empty ?? false;

  const pull = async (peer: PeerDto) => {
    setPullingId(peer.id);
    try {
      await api.syncPull(peer.id, code);
    } catch {
      // Error surfaced via status.lastError
    } finally {
      setPullingId(null);
      void queryClient.invalidateQueries({ queryKey: keys.sync });
    }
  };

  const add = async () => {
    const p = parsePort(port);
    if (!host.trim() || p === null) {
      setAddNote("Enter an address and a port between 1 and 65535.");
      return;
    }
    setAdding(true);
    setAddNote(null);
    try {
      await api.syncAddPeer(host.trim(), p);
      setHost("");
    } catch (e) {
      setAddNote((e as CmdError).message);
    } finally {
      setAdding(false);
    }
  };

  const save = async () => {
    setBackupBusy("export");
    setBackupNote(null);
    try {
      const path = await api.backupExport();
      if (path) setBackupNote({ ok: true, text: `Saved ${path}` });
    } catch (e) {
      setBackupNote({ ok: false, text: (e as CmdError).message });
    } finally {
      setBackupBusy(null);
    }
  };

  const r = st_.lastReport;

  return (
    <div className={st.screen}>
      <div className={st.col}>
        <h1 className={st.title}>Sync &amp; Devices</h1>

        {d.error && (
          <div className={l.error} role="alert">
            {d.error}
          </div>
        )}

        <LinkedDevices showManualForm={advancedOpen} />

        <div className={st.section}>Nearby on this Wi-Fi</div>
        <div role="list" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
          {st_.peers.length === 0 ? (
            <div className={s.searching}>
              <RefreshCw size={16} className={s.spin} aria-hidden /> Listening for Mihon or TachiMana devices on your Wi-Fi…
            </div>
          ) : (
            st_.peers.map((p) => (
              <NearbyPeerCard
                key={p.id}
                peer={p}
                alreadyLinked={linkedIds.has(p.id)}
                empty={profileEmpty}
              />
            ))
          )}
        </div>

        {st_.progress && (
          <div className={s.card} role="status">
            <span className={s.progress}>
              <RefreshCw size={16} className={s.spin} aria-hidden /> {st_.progress}
            </span>
          </div>
        )}
        {!st_.progress && st_.lastError && (
          <div className={l.error} role="alert">
            Sync failed: {st_.lastError}
          </div>
        )}
        {!st_.progress && r && (
          <div className={s.card} role="status">
            <div className={st.rowTitle}>Synced from {r.peerName}</div>
            <div className={st.rowDesc}>{reportLine(r)}</div>
            {r.summary.chaptersUpdated > 0 && <div className={st.rowDesc}>{r.summary.chaptersUpdated} chapters' progress merged</div>}
          </div>
        )}

        <div className={st.section}>NAS &amp; Predictive Cache</div>
        <PredictiveInsightsCard />

        <div className={st.section}>Backup &amp; Restore</div>
        <div className={o.group}>
          <RestoreBackup disabled={backupBusy !== null || busy} />
          <div className={st.row}>
            <span className={o.iconBadge}>
              <Save size={20} className={st.rowIcon} />
            </span>
            <div className={st.rowText}>
              <span className={st.rowTitle}>Export Mihon backup</span>
              <span className={st.rowDesc}>Save a .tachibk file with your library, reading progress, categories, and trackers.</span>
            </div>
            <OutlinedButton onClick={() => void save()} busy={backupBusy !== null}>
              {backupBusy === "export" ? "Saving…" : "Export…"}
            </OutlinedButton>
          </div>
        </div>
        {backupNote && (
          <div className={backupNote.ok ? st.ok : l.error} role={backupNote.ok ? "status" : "alert"}>
            {backupNote.text}
          </div>
        )}

        <div className={st.section}>Manual &amp; Advanced</div>
        <button
          type="button"
          className={s.advancedToggle}
          aria-expanded={advancedOpen}
          onClick={() => setAdvancedOpen((v) => !v)}
        >
          <span>Manual pairing code, IP addresses &amp; one-time pull</span>
          {advancedOpen ? <ChevronUp size={16} /> : <ChevronDown size={16} />}
        </button>

        {advancedOpen && (
          <div className={s.advancedBody}>
            <div className={s.card}>
              <div className={s.deviceName}>{d.name}</div>
              <div className={st.fieldLabel}>This device's 6-digit pairing code</div>
              <div className={s.code} aria-label={`Pairing code ${d.pairingCode.split("").join(" ")}`}>
                {spacedCode(d.pairingCode)}
              </div>
              {d.port !== null && (
                <div className={s.addresses}>
                  <span className={o.iconBadge}>
                    <Wifi size={16} className={st.rowIcon} />
                  </span>
                  <span className={st.rowDesc}>
                    Port {d.port}
                    {d.addresses.length > 0 && <> · {d.addresses.map((a) => `${a}:${d.port}`).join(" · ")}</>}
                  </span>
                </div>
              )}
            </div>

            <div className={st.fieldLabel}>One-time pull by code or IP</div>
            <label className={st.field}>
              <span className={st.fieldLabel}>Their pairing code</span>
              <input
                className={`${l.field} ${s.codeInput}`}
                value={spacedCode(code)}
                onChange={(e) => setCode(cleanCode(e.target.value))}
                placeholder="6-digit code"
                inputMode="numeric"
                autoComplete="off"
                spellCheck={false}
              />
            </label>
            {st_.peers.length > 0 && (
              <div role="list">
                {st_.peers.map((p) => (
                  <LegacyPeerRow key={p.id} peer={p} canPull={isCode(code) && !busy} pulling={pullingId === p.id} onPull={() => void pull(p)} />
                ))}
              </div>
            )}
            <div className={s.addRow}>
              <input
                className={l.field}
                value={host}
                onChange={(e) => {
                  const sp = splitAddress(e.target.value);
                  setHost(sp.host);
                  if (sp.port) setPort(sp.port);
                  setAddNote(null);
                }}
                onKeyDown={(e) => e.key === "Enter" && void add()}
                placeholder="192.168.x.x"
                aria-label="Address"
                spellCheck={false}
                maxLength={255}
              />
              <input className={`${l.field} ${s.port}`} value={port} onChange={(e) => setPort(e.target.value.replace(/\D/g, "").slice(0, 5))} aria-label="Port" inputMode="numeric" />
              <OutlinedButton onClick={() => void add()} disabled={!host.trim()} busy={adding}>
                {!adding && <Plus size={16} />} {adding ? "Checking…" : "Add"}
              </OutlinedButton>
            </div>
            {addNote && (
              <div className={l.error} role="alert">
                {addNote}
              </div>
            )}
          </div>
        )}

        <RestoreOffer offer={st_.offer} />
      </div>
    </div>
  );
}
