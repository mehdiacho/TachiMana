// Linked devices (docs/rust-port/profiles-and-remote-downloads.md §2): this profile's link code as
// a QR code and as text, linking to another device, and the list with Unlink. A linked device
// talks to this one without the six-digit code.
import { Copy, Laptop, Link2, RefreshCw, Smartphone, Unlink } from "lucide-react";
import { useState } from "react";
import { api } from "../../api/commands";
import { keys, queryClient, useChangesLast, useLinkHello, useLinks, useTakeAsks } from "../../api/queries";
import { OutlinedButton, Skeleton, TextButton } from "../../components/ui";
import type { CmdError } from "../../gen/CmdError";
import type { LinkDto } from "../../gen/LinkDto";
import type { LinksDto } from "../../gen/LinksDto";
import type { RoundDto } from "../../gen/RoundDto";
import type { TakeAskDto } from "../../gen/TakeAskDto";
import { useAction } from "../../hooks/useAction";
import { relativeDate } from "../../lib/chapters";
import { cleanCode, helloLine, spacedCode } from "../../lib/sync";
import o from "../../components/OneUi9.module.css";
import l from "../Library/Library.module.css";
import st from "../Settings/Settings.module.css";
import s from "./Sync.module.css";

function since(ms: number): string {
  const d = new Date(ms);
  return Number.isNaN(d.getTime()) ? "" : d.toLocaleDateString(undefined, { day: "numeric", month: "short", year: "numeric" });
}

/** "Linked 3 Nov 2026 · last seen 5 min ago at 192.168.0.4:27193". */
export function linkLine(link: LinkDto, now = Date.now()): string {
  const seen = Number(link.lastSeen);
  const when = seen > 0 ? `last seen ${relativeDate(seen, now)}` : "not seen since linking";
  return `Linked ${since(Number(link.linkedAt))} · ${when}${link.lastAddress ? ` at ${link.lastAddress}` : ""}`;
}

type Mode = LinkDto["mode"];

/** The choices for who leads, worded for this PC and the other device. */
export function modeChoices(other: string): { mode: Mode; label: string }[] {
  return [
    { mode: "both", label: "Both ways" },
    { mode: "iLead", label: `This PC leads, ${other} follows` },
    { mode: "theyLead", label: `${other} leads, this PC follows` },
  ];
}

/** What the chosen mode means, in a sentence. */
export function modeText(mode: Mode, other: string): string {
  if (mode === "iLead") return `Changes made here reach ${other}. Changes made on ${other} stay there.`;
  if (mode === "theyLead") return `Changes made on ${other} reach this PC. Changes made here stay here.`;
  return `Reading, library and categories stay the same on both, whichever one you use.`;
}

/** "Last synced 2 min ago: 4 changes in, 1 out." */
export function roundLine(r: RoundDto | null | undefined, now = Date.now()): string {
  if (!r) return "Changes travel by themselves while both are on the same network.";
  const what = r.received === 0 && r.sent === 0 ? "nothing new" : `${r.received} ${r.received === 1 ? "change" : "changes"} in, ${r.sent} out`;
  const missed = r.missed.length > 0 ? ` Couldn't reach ${r.missed.join(", ")}.` : "";
  return `Last synced ${relativeDate(Number(r.at), now)}: ${what}.${missed}`;
}

function ModeChoice({ link }: { link: LinkDto }) {
  const [mode, setMode] = useState<Mode>(link.mode);
  const save = useAction(
    async (want: Mode) => {
      setMode(want);
      try {
        const held = await api.linkSetMode(link.peerDeviceId, want);
        setMode(held);
        await queryClient.invalidateQueries({ queryKey: keys.links });
        return held;
      } catch (e) {
        setMode(link.mode);
        throw e;
      }
    },
    { ok: (held) => (held === "both" ? `${link.peerName} and this PC now stay in step both ways.` : held === "iLead" ? `${link.peerName} now follows this PC.` : `This PC now follows ${link.peerName}.`), toastError: true },
  );
  return (
    <label className={st.rowDesc}>
      Keep in step:{" "}
      <select className={st.select} aria-label={`Who leads, this PC or ${link.peerName}`} value={mode} disabled={save.pending} onChange={(e) => void save.run(e.target.value as Mode)}>
        {modeChoices(link.peerName).map((c) => (
          <option key={c.mode} value={c.mode}>
            {c.label}
          </option>
        ))}
      </select>
      <span className={s.modeNote}>{modeText(mode, link.peerName)}</span>
    </label>
  );
}

function SyncNow() {
  const last = useChangesLast();
  const now = useAction(
    async () => {
      const r = await api.changesSyncNow();
      if (r) queryClient.setQueryData(keys.changesLast, r);
      return r;
    },
    { ok: (r) => (r ? roundLine(r) : "A sync is already running."), toastError: true },
  );
  return (
    <div className={o.group}>
      <div className={st.row}>
        <span className={o.iconBadge}>
          <RefreshCw size={20} className={st.rowIcon} />
        </span>
        <div className={st.rowText}>
          <span className={st.rowTitle}>Changes</span>
          <span className={st.rowDesc}>{roundLine(last.data)}</span>
        </div>
        <div className={st.buttons}>
          <OutlinedButton busy={now.pending} onClick={() => void now.run()}>
            {now.pending ? "Syncing…" : "Sync now"}
          </OutlinedButton>
        </div>
      </div>
    </div>
  );
}

type How = "merge" | "replace";

/** The one-off copies offered on a linked device, worded for this PC. */
export function copyChoices(other: string): { id: string; dir: "take" | "send"; how: How; title: string; text: string }[] {
  return [
    { id: "take-merge", dir: "take", how: "merge", title: `Merge ${other}'s library into this PC`, text: `What's missing here is added and what both have is brought up to date. Nothing here is removed.` },
    { id: "take-replace", dir: "take", how: "replace", title: `Replace this PC's library with ${other}'s`, text: `Manga ${other} doesn't have leave this PC's library. This PC's library is saved to a backup file first.` },
    { id: "send-merge", dir: "send", how: "merge", title: `Merge this PC's library into ${other}`, text: `${other} is asked first. Nothing there is removed.` },
    { id: "send-replace", dir: "send", how: "replace", title: `Replace ${other}'s library with this PC's`, text: `${other} is asked first and saves a backup of its own library before it's replaced.` },
  ];
}

/** "Copy once…" on a linked device: take its library, or send this PC's, merging or replacing. */
function CopyOnce({ link, onClose }: { link: LinkDto; onClose: () => void }) {
  const [chosen, setChosen] = useState<string | null>(null);
  const run = useAction(
    async (id: string) => {
      const c = copyChoices(link.peerName).find((x) => x.id === id);
      if (!c) return "";
      if (c.dir === "take") return api.takeFrom(link.peerDeviceId, c.how);
      await api.sendTo(link.peerDeviceId, c.how);
      return `Asked ${link.peerName}. You'll see its answer here when it comes.`;
    },
    { ok: (text) => text, toastError: true },
  );
  const choice = copyChoices(link.peerName).find((c) => c.id === chosen);
  return (
    <div className={s.choice} role="group" aria-label={`Copy once with ${link.peerName}`}>
      {copyChoices(link.peerName).map((c) => (
        <label key={c.id} className={s.option}>
          <span className={st.rowTitle}>
            <input type="radio" name={`copy-${link.peerDeviceId}`} checked={chosen === c.id} onChange={() => setChosen(c.id)} /> {c.title}
          </span>
          <span className={st.rowDesc}>{c.text}</span>
        </label>
      ))}
      <div className={st.buttons}>
        <OutlinedButton
          busy={run.pending}
          disabled={!choice || run.pending}
          onClick={async () => {
            if (!choice) return;
            const r = await run.run(choice.id);
            if (r !== undefined) onClose();
          }}
        >
          {run.pending ? (choice?.dir === "take" ? "Copying…" : "Asking…") : choice?.how === "replace" ? "Replace" : "Copy"}
        </OutlinedButton>
        <TextButton onClick={onClose}>Cancel</TextButton>
      </div>
    </div>
  );
}

/** "Pixel wants to send its library here": accept or decline. */
export function askText(a: TakeAskDto): string {
  return a.how === "replace"
    ? `${a.peerName} asks to replace this PC's ${a.libraryCount} manga with its library. This PC's library is saved to a backup file first.`
    : `${a.peerName} asks to merge its library into this PC. Nothing here is removed.`;
}

function TakeAsk({ ask }: { ask: TakeAskDto }) {
  const [remember, setRemember] = useState(false);
  const answer = useAction(
    async (accept: boolean) => {
      await api.takeAnswer(ask.requestId, accept, remember);
      await queryClient.invalidateQueries({ queryKey: keys.takeAsks });
      return accept;
    },
    { ok: (accept) => (accept ? `Copying ${ask.peerName}'s library…` : `Declined. ${ask.peerName} is told.`), toastError: true },
  );
  return (
    <div className={s.card} role="alert">
      <div className={s.deviceName}>{ask.peerName} wants to send its library here</div>
      <div className={st.rowDesc}>{askText(ask)}</div>
      {ask.how === "merge" && (
        <label className={st.rowDesc}>
          <input type="checkbox" checked={remember} onChange={(e) => setRemember(e.target.checked)} /> Don't ask again when {ask.peerName} merges
        </label>
      )}
      <div className={st.buttons}>
        <OutlinedButton busy={answer.pending} onClick={() => void answer.run(true)}>
          {ask.how === "replace" ? "Replace" : "Merge"}
        </OutlinedButton>
        <TextButton disabled={answer.pending} onClick={() => void answer.run(false)}>
          Decline
        </TextButton>
      </div>
    </div>
  );
}

function TakeAsks() {
  const q = useTakeAsks();
  if (!q.data || q.data.length === 0) return null;
  return (
    <>
      {q.data.map((a) => (
        <TakeAsk key={a.requestId} ask={a} />
      ))}
    </>
  );
}

function LinkRow({ link }: { link: LinkDto }) {
  const [confirm, setConfirm] = useState(false);
  const [copying, setCopying] = useState(false);
  const unlink = useAction(
    async () => {
      const links = await api.unlinkDevice(link.peerDeviceId);
      queryClient.setQueryData<LinksDto>(keys.links, (old) => (old ? { ...old, links } : old));
      return links;
    },
    { ok: () => `Unlinked ${link.peerName}.`, toastError: true },
  );
  const Icon = link.platform === "android" ? Smartphone : Laptop;
  const cant = helloLine(useLinkHello(link.peerDeviceId).data, link.peerName);
  return (
    <div className={st.row} role="listitem">
      <span className={o.iconBadge}>
        <Icon size={20} className={st.rowIcon} />
      </span>
      <div className={st.rowText}>
        <span className={st.rowTitle}>{link.peerName}</span>
        <span className={st.rowDesc}>
          {confirm ? "It will need the pairing code again to link." : linkLine(link)}
        </span>
        {!confirm && cant && <span className={st.rowDesc}>{cant}</span>}
        {!confirm && <ModeChoice link={link} />}
        {copying && <CopyOnce link={link} onClose={() => setCopying(false)} />}
      </div>
      <div className={st.buttons}>
        {confirm ? (
          <>
            <OutlinedButton busy={unlink.pending} onClick={() => void unlink.run()}>
              {unlink.pending ? "Unlinking…" : "Unlink"}
            </OutlinedButton>
            <TextButton onClick={() => setConfirm(false)}>Cancel</TextButton>
          </>
        ) : (
          <>
            {!copying && (
              <TextButton onClick={() => setCopying(true)} aria-label={`Copy once with ${link.peerName}`}>
                <Copy size={16} /> Copy once…
              </TextButton>
            )}
            <TextButton onClick={() => setConfirm(true)} aria-label={`Unlink ${link.peerName}`}>
              <Unlink size={16} /> Unlink
            </TextButton>
          </>
        )}
      </div>
    </div>
  );
}

/** How the other device's library comes into this PC. */
export type Keep = "merge" | "new";

/** What each choice does, in a sentence. */
function keepText(keep: Keep, empty: boolean, other: string): string {
  const text = keepSentence(keep, empty, other);
  return text.charAt(0).toUpperCase() + text.slice(1);
}

function keepSentence(keep: Keep, empty: boolean, other: string): string {
  if (keep === "merge") {
    return empty
      ? `This profile is empty, so it becomes ${other}'s profile and copies its library. TachiMana restarts to do it.`
      : `${other}'s library is merged into this profile: what's missing here is added and what both have is brought up to date. Nothing here is deleted, and your NAS and extensions stay set up. TachiMana restarts to do it.`;
  }
  return `This profile stays as it is, and ${other}'s library goes into a profile of its own. TachiMana restarts into it.`;
}

/** The choice when the two devices are on different profiles. */
export function KeepChoice({ message, other, empty, busy, onKeep, onCancel }: { message: string; other: string; empty: boolean; busy: Keep | null; onKeep: (k: Keep) => void; onCancel: () => void }) {
  return (
    <div className={s.choice} role="alertdialog" aria-label={`Choose how to bring in ${other}'s library`}>
      <div className={st.rowDesc}>{message}</div>
      <div className={s.option}>
        <div className={st.rowTitle}>{empty ? `Use ${other}'s library here` : "Merge into this profile"}</div>
        <div className={st.rowDesc}>{keepText("merge", empty, other)}</div>
        <OutlinedButton busy={busy === "merge"} disabled={busy !== null} onClick={() => onKeep("merge")}>
          {busy === "merge" ? "Linking…" : empty ? "Use it here" : "Merge"}
        </OutlinedButton>
      </div>
      {!empty && (
        <div className={s.option}>
          <div className={st.rowTitle}>Put it in a new profile</div>
          <div className={st.rowDesc}>{keepText("new", empty, other)}</div>
          <OutlinedButton busy={busy === "new"} disabled={busy !== null} onClick={() => onKeep("new")}>
            {busy === "new" ? "Linking…" : "New profile"}
          </OutlinedButton>
        </div>
      )}
      <div className={s.option}>
        <div className={st.rowTitle}>Keep this PC's library on {other}</div>
        <div className={st.rowDesc}>That replaces {other}'s library, so choose it there: scan this PC's code from {other} and pick "Keep the computer's". Its library is backed up on {other} first.</div>
      </div>
      <TextButton onClick={onCancel}>Cancel</TextButton>
    </div>
  );
}

function LinkForm({ empty }: { empty: boolean }) {
  const [address, setAddress] = useState("");
  const [code, setCode] = useState("");
  const [other, setOther] = useState<string | null>(null);
  const [keeping, setKeeping] = useState<Keep | null>(null);
  const pasted = address.trim().startsWith("tachimana://");
  const link = useAction(
    async (keep?: Keep) => {
      setKeeping(keep ?? null);
      try {
        const out = await api.linkDevice(address, code, keep);
        await queryClient.invalidateQueries({ queryKey: keys.links });
        setOther(null);
        return out;
      } catch (e) {
        if ((e as CmdError).kind === "otherProfile") setOther((e as CmdError).message);
        throw e;
      } finally {
        setKeeping(null);
      }
    },
    { ok: (m) => (m.restarting ? `Linked to ${m.link.peerName}. Restarting into its profile…` : `Linked to ${m.link.peerName}.`) },
  );
  const submit = async () => {
    const r = await link.run();
    if (r !== undefined) {
      setAddress("");
      setCode("");
    }
  };
  return (
    <form
      className={s.card}
      onSubmit={(e) => {
        e.preventDefault();
        void submit();
      }}
    >
      <div className={st.rowDesc}>Enter the other device's address and the pairing code it shows, or paste its link code.</div>
      <div className={s.addRow}>
        <input className={l.field} value={address} onChange={(e) => (setAddress(e.target.value), link.setError(null), setOther(null))} placeholder="192.168.x.x:27193 or tachimana://link?…" aria-label="Address or link code" spellCheck={false} maxLength={4096} />
        {!pasted && (
          <input className={`${l.field} ${s.codeInput}`} value={spacedCode(code)} onChange={(e) => (setCode(cleanCode(e.target.value)), setOther(null))} placeholder="6-digit code" inputMode="numeric" aria-label="Their pairing code" autoComplete="off" />
        )}
        <OutlinedButton type="submit" busy={link.pending && other === null} disabled={!address.trim() || (!pasted && code.length !== 6) || other !== null}>
          {!link.pending && <Link2 size={16} />} {link.pending ? "Linking…" : "Link"}
        </OutlinedButton>
      </div>
      {other !== null ? (
        <KeepChoice message={other} other="the other device" empty={empty} busy={link.pending ? keeping : null} onKeep={(k) => void link.run(k)} onCancel={() => (setOther(null), link.setError(null))} />
      ) : (
        link.error && (
          <div className={l.error} role="alert">
            {link.error}
          </div>
        )
      )}
    </form>
  );
}

/** A device that scanned this PC's code from another profile and was turned away. */
function RefusedOffer({ refused, empty }: { refused: NonNullable<LinksDto["refused"]>; empty: boolean }) {
  const [code, setCode] = useState("");
  const [choosing, setChoosing] = useState<Keep | null>(null);
  const take = useAction(async (keep: Keep) => api.linkRefused(code, keep), {
    ok: (m) => `Linked to ${m.link.peerName}. Restarting into its profile…`,
  });
  const dismiss = useAction(async () => {
    await api.dismissRefused();
    await queryClient.invalidateQueries({ queryKey: keys.links });
  });
  const who = refused.peerName;
  return (
    <div className={s.card} role="alert">
      <div className={s.deviceName}>
        {who} tried to link from its own profile, “{refused.profileName}”
      </div>
      {choosing === null ? (
        <>
          <div className={st.rowDesc}>Choose how to bring its library into this PC.</div>
          <div className={st.buttons}>
            <OutlinedButton onClick={() => setChoosing("merge")}>{empty ? "Use it here" : "Merge into this profile"}</OutlinedButton>
            {!empty && <OutlinedButton onClick={() => setChoosing("new")}>Put it in a new profile</OutlinedButton>}
            <TextButton busy={dismiss.pending} onClick={() => void dismiss.run()}>
              Not now
            </TextButton>
          </div>
          <div className={st.rowDesc}>To keep this PC's library on {who} instead, scan again on {who} and pick "Keep the computer's".</div>
        </>
      ) : (
        <>
          <div className={st.rowDesc}>{keepText(choosing, empty, who)} Enter the pairing code shown on {who} (Settings, then LAN sync).</div>
          <div className={s.addRow}>
            <input className={`${l.field} ${s.codeInput}`} value={spacedCode(code)} onChange={(e) => setCode(cleanCode(e.target.value))} placeholder="6-digit code" inputMode="numeric" aria-label={`${who}'s pairing code`} autoComplete="off" autoFocus />
            <OutlinedButton busy={take.pending} disabled={code.length !== 6} onClick={() => void take.run(choosing)}>
              {take.pending ? "Linking…" : choosing === "merge" ? "Link and merge" : "Link and copy its library"}
            </OutlinedButton>
            <TextButton onClick={() => setChoosing(null)}>Back</TextButton>
          </div>
          {take.error && (
            <div className={l.error} role="alert">
              {take.error}
            </div>
          )}
        </>
      )}
    </div>
  );
}

export function LinkedDevices({ showManualForm = false }: { showManualForm?: boolean } = {}) {
  const q = useLinks();
  const [showText, setShowText] = useState(false);
  if (q.isPending) {
    return (
      <div className={s.card}>
        <Skeleton width="220px" height={220} radius="8px" />
      </div>
    );
  }
  if (q.isError || !q.data) return <div className={l.error}>Couldn't read the linked devices.</div>;
  const d = q.data;
  const ready = d.addresses.length > 0;
  return (
    <>
      {d.refused && <RefusedOffer refused={d.refused} empty={d.empty} />}
      <TakeAsks />

      <div className={s.card}>
        <div className={s.linkCode}>
          <div className={s.qrFrame}>
            {d.qrSvg ? (
              <img className={s.qr} src={`data:image/svg+xml;utf8,${encodeURIComponent(d.qrSvg)}`} alt="Link code as a QR code" width={176} height={176} />
            ) : (
              <Skeleton width="176px" height={176} radius="8px" />
            )}
          </div>
          <div className={s.linkText}>
            <div className={s.deviceName}>Link a phone or tablet{d.profileName ? ` to “${d.profileName}”` : ""}</div>
            <ol className={s.steps}>
              <li>Open <strong>Mihon</strong> on your phone</li>
              <li>Go to <strong>More → Settings → LAN Sync → Link to a computer</strong></li>
              <li>Point your camera at this QR code to pair automatically</li>
            </ol>
            {ready ? (
              <div className={s.readyPill}>
                <span className={s.readyDot} aria-hidden /> Ready on this Wi-Fi
              </div>
            ) : (
              <div className={st.rowDesc}>Starting local sync server…</div>
            )}
            {showManualForm && d.uri && (
              <TextButton onClick={() => setShowText((v) => !v)} aria-expanded={showText}>
                {showText ? "Hide link URI" : "Show link URI as text"}
              </TextButton>
            )}
            {showManualForm && showText && d.uri && <code className={s.uri}>{d.uri}</code>}
          </div>
        </div>
      </div>

      <div className={st.section}>Linked devices</div>
      <div role="list" aria-label="Linked devices" className={d.links.length > 0 ? o.group : undefined}>
        {d.links.length === 0 ? (
          <div className={s.searching}>No devices linked yet. Scan the QR code above or pick a nearby device below.</div>
        ) : (
          d.links.map((k) => <LinkRow key={k.peerDeviceId} link={k} />)
        )}
      </div>
      {d.links.length > 0 && <SyncNow />}

      {showManualForm && (
        <>
          <div className={st.fieldLabel}>Link manually by address or URI</div>
          <LinkForm empty={d.empty} />
        </>
      )}
    </>
  );
}
