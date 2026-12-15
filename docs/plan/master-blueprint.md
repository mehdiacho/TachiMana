# TachiMana & Mihon Ecosystem — Master Architecture & System Blueprint

**Status:** Locked Planning Specification (2026-12-13; reconciled with repo issues & PRs 2026-12-15)  
**Repositories:** `mehdiacho/TachiMana` (Desktop & NAS Server — Rust + Tauri 2 + React/TS + headless Kotlin `ext-host`, branch `main`) and `mehdiacho/mihon` (Android fork, `app.mihon.custom`, canonical branch `main`)  
**Target Storage Hardware:** UGREEN NASync DXP2800 (2.5GbE LAN, SMB3 mounted on PC as `V:\` → `\\ACHO-CLOUD\Manga`, WebDAV on port `25601` + native UGOS Pro / Docker companion server `tachimana-server`)

---

## 1. Core Design Principles

1. **Two Views of One Truth:** Phone (`mihon` custom fork) and Desktop (`TachiMana`) are equal peers converging on a single logical library state. Neither device requires the other to be awake to stay in step.
2. **Zero-Wait Reading First:** Reading latency is the primary UX metric. A chapter on the LAN NAS should open as fast as local flash storage, with background prefetching and predictive warming eliminating chapter-transition pauses.
3. **Self-Cleaning Local Storage:** Device storage is a transient high-speed cache; the NAS is the canonical archive. Warmed chapters decay automatically after inactivity once verified on the NAS.
4. **Right Device for the Right Work:** Heavy network/CPU/disk work (bulk downloading 20–50 series) belongs on the plugged-in Desktop PC (or future NAS worker), never melting the phone's battery.
5. **Protocol-First Decoupling:** Rust and Kotlin never share internal database schemas or UI code. They interoperate strictly through versioned **TachiMana Link Protocol (TLP)** capabilities verified by shared golden test vectors (`docs/protocol/vectors/`).
6. **Upstream Fork Longevity:** The Mihon fork stays cheaply mergeable with `mihonapp/mihon` forever by isolating all custom logic behind thin hooks and sidecar storage—zero edits to upstream SQLDelight schemas.
7. **Desktop-Native Identity (Non-Material):** TachiMana Desktop abandons Android Material 3 patterns in favor of a calm, dense, archival desktop design language built for mouse, keyboard, and large displays.

---

## 2. System Topology & Runtime Architecture

```mermaid
flowchart LR
    Phone["Mihon Custom (Android)"]
    PC["TachiMana Desktop (Rust + Tauri 2)"]
    ExtHost["ext-host (Headless Kotlin JVM)"]
    NAS["UGREEN DXP2800 NAS"]

    Phone -- "Direct LAN HTTP / WebSocket (Fast Path)" --> PC
    Phone -- "WebDAV / tachimana-server (LAN or Tailscale)" --> NAS
    PC -- "Direct Mounted SMB Folder (LocalMount)" --> NAS
    PC -- "Localhost HTTP + Bearer Token (Lazy Spawn)" --> ExtHost
```

### 2.1 Desktop Runtime (`mehdiacho/TachiMana`)

Legacy Compose Desktop (`desktop/`) is retired from the architecture (removed in Phase 4). TachiMana Desktop runs on **Rust + Tauri 2 + React/TypeScript**, keeping only the extension runtime in Kotlin (`ext-host/`):

- **Tray-Resident Rust Core (WebView Destroyed on Close):**
  - Closing the desktop window destroys the WebView2/WebKitGTK renderer (dropping ~150–250 MB UI RAM to 0 MB) while keeping the pure Rust core (`tm-db`, `tm-sync`, `tm-download`, `tm-remote`, `tm-cache`) alive in the system tray at **~15–30 MB RAM and ~0% CPU**.
  - Runs in the logged-in user session, preserving direct access to the mounted UGREEN SMB drive and allowing interactive JCEF Cloudflare windows or desktop notifications when needed.
  - Tray menu controls: *Open TachiMana*, *Sync Now*, *Pause/Resume Downloads*, *Bandwidth Throttle*, *Start on Login*, and *Quit Completely*.
- **Headless Kotlin `ext-host` Lifecycle:**
  - Spawned lazily only when Browse, Library Update, or an online Download needs an extension.
  - Auto-exits after 10 minutes of idle with no active downloads.
  - Hardened with a **single-restart circuit breaker**: if `ext-host` crashes unexpectedly, restart once; if it crashes again on the same call, surface the structured error to the UI instead of looping.
- **Workspace Crate Map (`app/crates/`):**
  - Existing: `tm-core`, `tm-db`, `tm-archive`, `tm-cache`, `tm-local`, `tm-exthost`, `tm-download`, `tm-remote`, `tm-backup`, `tm-sync`, `tm-track`, `tm-update`.
  - New: `tm-router` (download routing policy engine shared across desktop and protocol vectors), `tm-predict` (on-device reading prediction engine & hit-rate telemetry), and `tachimana-server` (binary crate for the UGREEN NAS app & Docker image).

### 2.2 UGREEN NAS Companion Server (`tachimana-server`)

Built from the exact same Rust workspace (`tm-sync`, `tm-archive`, `tm-backup`, `tm-remote`), packaged as:
1. **Native UGREEN UGOS Pro App** (via UGREEN developer key) with a built-in web dashboard showing per-manga/per-source storage consumption, library health, connected peers, active queue/sync status, and one-click server configuration.
2. **Standard Docker Container** for non-UGREEN NAS hardware.
3. **Zero-Server Fallback:** Plain `WebDAV` (phone) + `LocalMount` (PC) continue working against the exact same folder layout if `tachimana-server` is not installed.

When `tachimana-server` is running on the DXP2800, it accelerates the ecosystem by providing:
- Instant JSON library indexing (replacing slow recursive WebDAV `PROPFIND` sweeps).
- Direct single-page CBZ extraction (`GET /v1/page/{chapterHash}/{pageIndex}`) with optional on-the-fly WebP transcoding/resizing for mobile reading over Tailscale.
- Always-on HTTP/WebSocket sync and download queue relay.

---

## 3. Pillar 1: Remote Storage, Zero-Wait Caching & Predictive Pre-Warming

### 3.1 Storage Abstraction & Dual-Endpoint Auto-Switching

`tm-remote` (Rust) and `RemoteMirror` (Kotlin) talk to storage through a pluggable `StorageBackend` interface sharing identical Mihon-compatible paths (`DiskFilenames`) and a hidden `.tachimana/` metadata directory:

| Device | Primary Backend | Fallback Backend | Purpose |
| --- | --- | --- | --- |
| Desktop PC | `LocalMount` (mounted UGREEN SMB folder) | `WebDav` / `TachiServer` | Native OS filesystem I/O, zero HTTP/XML overhead, full 2.5GbE write speed for bulk downloads |
| Android Phone | `TachiServer` (when NAS app runs) or `WebDav` (LAN IP) | `TachiServer` / `WebDav` (Tailscale / Remote IP) | Seamless roaming between home Wi-Fi and away-from-home Tailscale VPN |

**Dual-Endpoint Auto-Switching:**
- Each storage profile stores a **LAN endpoint** and a **Remote/Tailscale endpoint** (plus optional mDNS `_tachimana._tcp` discovery).
- On network transition or connect, the client probes LAN first with a **500–800 ms timeout**. If unreachable, it switches silently to the Remote endpoint and toggles the active prefetch profile from **LAN Mode** to **Remote Mode**.
- When `tachimana-server` is reachable over Tailscale or LAN, `/hello` advertises its current LAN IP so clients self-heal if router DHCP leases change.

### 3.2 Zero-Loading Read Pipeline & CBZ Streaming

Read fallback order on both devices:
1. In-memory decoded page cache
2. Local download or local mirror cache (`cache/remote_mirror/`)
3. NAS (`LocalMount` on PC; `TachiServer` page endpoint or WebDAV HTTP `Range` CBZ streaming on Phone)
4. Linked Peer (`file/1` over LAN)
5. Online Source (`ext-host` / Android extension)

**HTTP `Range` CBZ Streaming (WebDAV Mode):**
Instead of blocking Chapter 1 until a 40–80 MB `.cbz` finishes downloading, the reader fetches the last ~64 KB via an HTTP `Range` request to parse the ZIP Central Directory, immediately streams pages 1–3 by byte range, and lets a background task finish caching the full `.cbz`. If a WebDAV server rejects `Range`, it falls back transparently to a full GET.

**Offline-First LAN Behavior:**
A local snapshot of the NAS index lets both apps open and read any NAS-archived chapter over home Wi-Fi even when the ISP/internet connection is completely down.

### 3.3 Two-Bucket Cache, Idle TTL Decay & Pinning

| Cache Bucket | Default Budget (Phone / PC) | Prefetch Policy | Eviction / Decay Rule |
| --- | --- | --- | --- |
| **Active Reading Cache** | 2–4 GB / 10 GB | Next **10 chapters** on LAN, **2** on Remote; keep 1–2 behind; immediate preemption on chapter jump | **Idle TTL Decay (2–3 days):** If a series is not opened for `D` days, delete local copies after verifying canonical copy exists on NAS (upload first if originated locally) |
| **Predictive Cache (Experimental)** | 500 MB–1 GB / 2 GB | Top 3–5 predicted series, 1–3 chapters each; runs only on LAN Wi-Fi + battery threshold | **48-hour TTL Decay** if unopened; strict cap so misses never evict Active Reading Cache |
| **Pinned / Offline Travel** | User-controlled | Explicit *"Pin series"* or *"Pin next N chapters"* | **Exempt from TTL decay** until unpinned or marked read |

### 3.4 Predictive Reading Engine (`tm-predict` / Pure Kotlin)

Designed as an experimental, privacy-preserving, on-device learning system behind a swappable `ReadingPredictor` interface:

- **Unified Telemetry Signal (Phase 1):** Bootstrapped immediately from Mihon's existing reading history, chapter release dates, categories, and genres, synced across both devices. Every new reading session appends a lightweight `reading_session` event containing `(manga_key, chapter_url, started_at, duration_sec, pages_read, device_platform: "mobile" | "desktop")`.
- **Feature Signals:**
  - Time-of-day and day-of-week reading cadence
  - Binge velocity (chapters consumed per sitting per series)
  - New-chapter response latency (series read immediately upon release vs. accumulated)
  - Recency decay and genre/category affinity
- **Online Learning & Measurement:** Starts with an interpretable weighted/logistic online learner whose weights update after each completed session. Logs a live **Cache Hit Rate** metric (*percentage of opened chapters that were already warm in cache*) and per-platform divergence stats.
- **Phase 2 Evolution:** Once Desktop accumulates sufficient `device_platform`-tagged history, evaluate whether mobile and desktop habits diverge; if measurable divergence exists, enable platform-weighted or independent per-device predictors, and revisit whether to unify the two cache buckets.

---

## 4. Pillar 2: Sync & Source-of-Truth (`changes/1`, `roles/1`, `relay-storage/1`)

### 4.1 User-Facing Sync Model

- **Default:** Plain **Bidirectional Sync** (`changes/1`). Pairing via QR code sets up two-way sync automatically with zero jargon.
- **Advanced Option:** **Leader / Follower (`roles/1`)** tucked under *Sync → Advanced* for secondary or read-only devices (follower still journals locally so switching roles later loses nothing).
- **One-Shot Escape Hatches:** *"Send snapshot to peer"* and *"Take snapshot from peer"* (Merge or Replace). Any Replace operation automatically writes a timestamped `.tachibk` rollback backup first (`before-replace-<computer>-<yyyy-MM-dd_HH-mm>.tachibk`).
- **Full-State Backups:** Preserve extended `.tachibk` backups (repos, installed extensions, AniList token, Argon2id + AES-256-GCM sealed NAS credentials `TMP1`, download state) with optional scheduled rolling snapshots saved to `.tachimana/backups/` on the NAS.

### 4.2 Existing Phone Wire Contracts (`TachiMana#43` & `#44`)

`changes/1` and `roles/1` are already built and merged on the phone (`mehdiacho/mihon#19`) using a sidecar `lansync_journal.db`. Desktop `tm-sync` and shared golden vectors must honor these established phone contracts:
- Extra `manga.viewer` kind (`{"viewer": <flags>}`) for per-manga reader mode.
- Page progress (`lastPageRead`) is coalesced after 15 s of quiet; read/unread toggles journal immediately.
- Journal retention is 100 days (exceeding the 90-day tombstone floor); `410` advances cursor to `oldest` without auto-running a full merge.
- `GET /outbox?since=<eventId>` delivers `take` outcomes (`eventId`, `kind`, `to`, `requestId`, `ok`, `message`, `at`).
- "Change…" includes *"Leave both as they are"* so switching leader/follower roles never forces a copy.

### 4.3 Dual-Carrier Transport (`Direct LAN` + `relay-storage/1`)

One unified set of TLP change messages travels over the best available carrier automatically:

1. **Direct LAN HTTP / WebSocket (Fast Path):** Used when both devices are online on the same network; syncs changes within ~2 seconds and carries live download progress (`live/1`).
2. **NAS Shared Storage / `tachimana-server` (`relay-storage/1`):** Each device writes encrypted journal segments (key derived from the shared `X-Link-Key`) into `.tachimana/sync/<profileId>/<deviceId>/` (or posts them to `tachimana-server`). Devices catch up asynchronously whenever they connect—no hosted cloud account required.

### 4.4 Deterministic Merge Rules

| Entity | Conflict Resolution Rule |
| --- | --- |
| Library membership | Latest explicit action wins; **90+ day tombstones** prevent deleted manga from resurrecting |
| Chapter read / unread & last page | Latest explicit user action wins (deliberate "mark unread" propagates); exact timestamp ties keep `read = true` and furthest page |
| Categories & assignments | Latest change wins per category and per manga |
| Reading history & session telemetry | Append-only union (with `device_platform` tag) |
| Bookmarks, per-manga reader mode, chapter filters/sorts | Latest change wins |
| Date added / Tracking links | Earlier `date_added`; latest tracking update (never lowering remote tracker progress) |
| App settings (theme, cache budgets, window state) | **Device-local by default** |

---

## 5. Pillar 3: Distributed Download Router (`queue/2` & `download-worker/1`)

### 5.1 Unified Queue & Pluggable Workers

Downloads initiated on either Phone or Desktop enter one shared logical queue (`queue/2`). Any node advertising `download-worker/1` (Desktop PC today, with JCEF Cloudflare support; optionally `tachimana-server` on the UGREEN NAS later for non-Cloudflare sources) can claim and execute jobs.

- **Chapter-by-Chapter Streaming Availability:** As soon as Chapter 1 of a 1,000-chapter batch finishes downloading and lands on the NAS, the worker emits a completion event and the phone marks Chapter 1 immediately readable (even page-by-page) while Chapters 2–1,000 continue in the background.
- **Dynamic Reprioritization:** Opening a queued chapter (e.g., jumping to Chapter 50) automatically bumps it to the front of the active worker's queue.
- **Cross-Device Control:** Pause, resume, reorder, or cancel any queued job from either Phone or Desktop.

### 5.2 Two-Tier Routing Configuration

**Simple Mode (Default):** Three one-tap presets—*Offload-First (Recommended)*, *Balanced*, and *Always Local*—plus a per-download quick override in the action menu (*Download Here* / *PC → NAS* / *PC → Phone*).

**Advanced Rule Builder:** Ordered rules evaluated top-to-bottom on the initiating device:

| Rule Input | Android / Desktop Source | Example Condition |
| --- | --- | --- |
| Batch size | Chapter count & series count | `chapters >= 20` or `series >= 3` |
| Network state | LAN Wi-Fi / Tailscale / Cellular | `network == LAN` |
| Battery % band | `BatteryManager.EXTRA_LEVEL / SCALE` | `< 20%` block; `20–30%` require charging; `> 30%` allow |
| Battery temperature | `BatteryManager.EXTRA_TEMPERATURE` (0.1°C) | Pause/offload local download if `temp >= 40.0°C` |
| Net charging wattage | `BATTERY_PROPERTY_CURRENT_NOW × EXTRA_VOLTAGE` | Allow heavy local downloads only when net charging power exceeds threshold (graceful fallback to `BATTERY_STATUS_CHARGING` if device reports 0) |

**Offline Worker Fallbacks & Smart Gate Prompts:**
- Each rule specifies a fallback when no remote worker is online: **Wait for PC on NAS** (park jobs in `.tachimana/queue/pending.jsonl` + optional **Wake-on-LAN** magic packet) or **Fall back to Phone after `N` minutes**.
- When a rule blocks a local download (e.g., PC offline + battery 18% or battery > 40°C), show a non-blocking banner: *"Study PC is offline and phone battery is at 18%. Queue for PC / wait for charger?"* with a one-tap **"Download anyway"** override.

---

## 6. Mihon Fork Hygiene & Upstream Mergeability

To ensure `mehdiacho/mihon` (`main` branch) merges `mihonapp/mihon` (`upstream/main`) cleanly over the long term:

1. **Thin `ForkHooks` Facade:** Consolidate all calls from upstream files (`AppGraph`, `Downloader`, `DownloadManager`, `ChapterLoader`, `ReaderViewModel`, `BackupCreator`, `BackupRestorer`, `SettingsMainScreen`, `MainActivity`, `App`, `LibraryViewModel`, `MangaViewModel`) into 1–3 line calls into a single `mihon/fork/ForkHooks.kt` entry point. Zero business logic inside upstream files.
2. **Zero Upstream Schema Edits:** Never modify Mihon's SQLDelight `.sq` or `.sqm` files. All fork-specific state (change journal, remote index, two-bucket cache metadata, routing rules, predictive telemetry, linked peers) lives in isolated sidecar SQLite DBs and `PreferenceStore` keys.
3. **Pure-Kotlin Core Logic:** Keep TLP wire models, `ChangeRules`, `DownloadRouter`, `RemoteIndex`, and `ReadingPredictor` free of Android framework imports so they compile and test on plain JVM and survive AndroidX/Compose upgrades.
4. **Automated Merge Watch & Keystore:**
   - Add a scheduled weekly GitHub Actions workflow that runs a dry-run merge of `upstream/main` into `main` and opens an issue on any conflict.
   - Generate and configure a dedicated long-lived release keystore (`keystore.properties`) for `app.mihon.custom` instead of relying on `~/.android/debug.keystore`.

---

## 7. Desktop UX & Non-Material Design Direction

TachiMana Desktop moves decisively **away from Material 3 / Material You** toward an original, calm, archival desktop design language:

- **Visual Language:**
  - Crisp `1px` hairline borders and tonal surface separation instead of heavy drop shadows, puffy M3 pills, or floating action buttons.
  - Purposeful typographic hierarchy (clear title/metadata contrast, tabular numerals for chapter numbers, counts, and speeds) with tight desktop information density.
  - Refined palettes: dark archival default, **Pure-Black OLED** dark mode, light paper mode, Midnight, Ink & Vermilion, and **optional subtle cover-tinted backdrop** on Manga Detail headers.
- **Toggleable Library Layout:**
  - Switchable anytime between **Master–Detail Split** (with optional *"Read beside the library"* pane) and **Full-Width Cover Grid → Dedicated Detail View**.
- **Calm Ecosystem Visibility:**
  - **Titlebar Ecosystem Status Pill:** Single compact indicator showing NAS connection (`LAN` / `Remote` / `Offline`), Linked Phone status, and active sync/download count; clicking opens a quick-control popover (*Sync now*, *Pause queue*, *Recent activity*).
  - **Per-Chapter Availability Badges:** Minimal, readable markers distinguishing *Local on PC*, *Cached from NAS*, *On NAS*, *On Phone*, and *Online only*.
  - **Unified Downloads Screen:** Grouped cleanly into *Running (PC / Phone)*, *Waiting for PC / Conditions*, *Uploading to NAS*, and *Completed*, with drag-to-reorder, pause/resume, and destination badges.
- **V1 Desktop-First Ergonomics (All Included):**
  - **Updates Screen:** Chronological feed of newly fetched chapters across your library.
  - **Command Palette (`Ctrl+K`):** Instant fuzzy jump to any manga, screen, setting, or ecosystem action.
  - **Per-Manga Reader Settings:** Persist reading mode (Webtoon strip vs. L→R / R→L / 2-up), fit, and zoom per title.
  - **Reader Chapter Drawer & Custom Keybinds:** Slide-over chapter switcher inside the reader + remappable keyboard shortcuts and `?` cheat sheet.
  - **Window Memory & Native Notifications:** Persist window size/position/maximized state; desktop notifications for finished offloaded batches and new chapters.
  - **Predictive Cache Insights Card:** Live Cache Hit Rate %, top predicted next-to-read series, platform divergence stats, and manual toggle/reset.

---

## 8. 4-Layer Testing Pyramid (Mandatory Phase Gates)

No phase ships without green gates across all four layers:

1. **Layer 1 — Shared Protocol Golden Vectors (`docs/protocol/vectors/`):** Canonical JSON fixtures for `hello/1`, `link/2`, `changes/1`, `roles/1`, `relay-storage/1`, `queue/2`, and download routing rules. Both `cargo test` (TachiMana) and `./gradlew test` (Mihon) run against the exact same vectors.
2. **Layer 2 — Cross-App Contract Tests:** Automated CI harness running the Rust `tm-sync` stand-in peer against Mihon's JVM `LanSyncServer` and vice versa, plus a shared fake NAS/WebDAV server exercising end-to-end upload, read-mirror, and `relay-storage/1` sync.
3. **Layer 3 — Fault-Injection & Chaos Tests:** Automated tests simulating NAS disconnect mid-CBZ-stream, corrupted/partial uploads, PC going offline mid-1,000-chapter batch, Android battery/thermal gate triggers, duplicate event delivery, and clock skew between devices.
4. **Layer 4 — UI, Logic & Regression Tests:** Vitest suites for library filtering/sorting, routing rule evaluation, reader paging math, and predictive scoring, plus Xvfb desktop smoke tests.

---

## 9. Phased Implementation Roadmap

| Phase | Scope | Primary Deliverables | Exit Gate |
| --- | --- | --- | --- |
| **Phase 0** *(Done 2026-12-15)* | **Workspace Hygiene & Triage** | Synced `TachiMana` & `mihon` `main` branches, merged `mihon#20` & `TachiMana#50`, closed superseded issues (`TachiMana#37`, `mihon#11`, `mihon#13`), locked `docs/plan/master-blueprint.md` | Both repos clean on `main`, open PRs merged |
| **Phase 1** | **Storage & Zero-Wait Reading** | `StorageBackend` (`LocalMount` + `WebDav`), dual LAN/Tailscale auto-switching, WebDAV HTTP `Range` CBZ streaming, 10-chapter sliding prefetcher, Idle TTL Decay (2–3 days), Pin/Offline mode | Chaos tests pass (NAS drop mid-read, LAN→Tailscale failover); Chapter 1 opens via Range stream without full CBZ download |
| **Phase 2** | **Async Sync (`relay-storage/1`) & Fork Hygiene** | Align desktop `tm-sync` & golden vectors with phone `changes/1` & `roles/1` (`TachiMana#43`/`#44`), `relay-storage/1` encrypted NAS journal carrier, bidirectional default UX + Advanced `roles/1`, `ForkHooks` facade refactor in `mihon`, weekly upstream merge CI, dedicated `keystore.properties` | Cross-app Rust↔Kotlin contract tests pass both Direct LAN and NAS-relay sync with one peer offline; `#43`/`#44` closed |
| **Phase 3** | **Distributed Download Router (`queue/2`) & Tray Core** | `tm-router` + pure-Kotlin `DownloadRouter`, Simple presets + Advanced rule builder (count/network/battery/temp/wattage), NAS pending outbox + optional WoL, chapter-by-chapter streaming completion, Tray-Resident Rust Core (WebView destroyed on close) | Golden routing vectors pass on both repos; 100-chapter simulated offload from phone → PC → NAS streams Chapter 1 immediately while PC runs tray-resident |
| **Phase 4** | **Desktop Redesign, V1 Ergonomics & Repo Polish** | New non-M3 design tokens & components, toggleable Master–Detail / Full-Width Grid, Ecosystem Status Pill, Unified Downloads screen, Updates tab, `Ctrl+K` Command Palette, per-manga reader settings, chapter drawer & keybinds, window memory & notifications, retire `desktop/`, `README.md` + `LICENSE` (`TachiMana#49`), optional `mihon#14` screenshots | Vitest + Xvfb visual smoke tests green across breakpoints; `desktop/` cleanly removed; `#49` closed |
| **Phase 5** | **UGREEN NAS App (`tachimana-server`)** | Standalone Rust NAS binary + web dashboard (storage breakdown, health, controls), native page-serving & instant index endpoints, UGOS Pro app package + Docker image | Integration tests verify phone & PC auto-upgrade from plain WebDAV to `tachimana-server` with zero config loss |
| **Phase 6** | **Predictive Pre-Caching Engine** | `ReadingPredictor` interface, `device_platform`-tagged session telemetry, online learner bootstrapped from Mihon history, Predictive Cache bucket (48h TTL) + Insights Card with live Cache Hit Rate | Offline replay benchmark on real reading history demonstrates measurable hit-rate improvement over naive recency |
