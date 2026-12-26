<div align="center">

<img src="app/src-tauri/icons/icon.png" alt="TachiMana logo" width="84" />

# TachiMana

**Local-first desktop manga reader and ecosystem companion for Windows & Linux, built with Rust, Tauri 2, React, and a lazy-spawned Mihon-compatible Kotlin extension host.**

<p>
  <a href="https://github.com/mehdiacho/tachimana-releases/releases/latest"><strong>Download</strong></a>
  ·
  <a href="docs/plan/master-blueprint.md">Master Blueprint</a>
  ·
  <a href="docs/rust-port/STATUS.md">Status</a>
  ·
  <a href="https://github.com/mehdiacho/TachiMana/issues">Report Bug</a>
  ·
  <a href="https://github.com/mehdiacho/TachiMana/issues">Request Feature</a>
</p>

[![Rust CI](https://img.shields.io/github/actions/workflow/status/mehdiacho/TachiMana/rust-port.yml?style=flat-square&label=Rust%20%2B%20UI%20CI&logo=githubactions&logoColor=white)](https://github.com/mehdiacho/TachiMana/actions/workflows/rust-port.yml)
[![Ext-Host CI](https://img.shields.io/github/actions/workflow/status/mehdiacho/TachiMana/ext-host.yml?style=flat-square&label=ext-host&logo=kotlin&logoColor=white)](https://github.com/mehdiacho/TachiMana/actions/workflows/ext-host.yml)
[![Release](https://img.shields.io/github/v/release/mehdiacho/tachimana-releases?style=flat-square&label=release&color=0877d2)](https://github.com/mehdiacho/tachimana-releases/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/mehdiacho/tachimana-releases/total?style=flat-square&color=0D1117&logo=github)](https://github.com/mehdiacho/tachimana-releases/releases)
[![License: Apache-2.0](https://img.shields.io/github/license/mehdiacho/TachiMana?style=flat-square&color=0877d2)](LICENSE)

</div>

> [!NOTE]
> **Disclaimer:** TachiMana is a local-first reader and library manager. It hosts zero content and has no affiliation with any third-party content providers or extensions.

<details>
  <summary><strong>Table of Contents</strong></summary>

- [Highlights](#highlights)
- [Download](#download)
- [Architecture](#architecture)
- [Tech Stack](#tech-stack)
- [Repo Layout](#repo-layout)
- [Building & Testing](#building--testing)
- [Related Repositories](#related-repositories)
- [Contributing](#contributing)
- [Credits & Licensing](#credits--licensing)

</details>

---

## Highlights

- **Local-First Library & Zero-Wait Reading:** Reads local folders/CBZ archives and NAS chapters (SMB `LocalMount`, WebDAV, or `tachimana-server`) with HTTP `Range` CBZ streaming, a sliding-window prefetcher (10 chapters on LAN, 2 on Remote/Tailscale), Idle TTL Decay, and offline pinning.
- **Cross-Device Sync (`TachiMana Link Protocol`):** QR-code pairing (`link/2`), incremental change journaling (`changes/1`), leader/follower roles (`roles/1`), encrypted asynchronous NAS relay (`relay-storage/1`), and Mihon `.tachibk` backup/restore compatibility alongside the custom [Mihon Android fork](https://github.com/mehdiacho/mihon).
- **Distributed Download Router (`queue/2`):** Offload heavy multi-series downloads from phone to PC → NAS with chapter-by-chapter streaming availability, dynamic chapter reprioritization, NAS pending outbox, and Wake-on-LAN.
- **Tray-Resident Rust Core:** Closing the window destroys the WebView renderer while keeping the pure Rust core alive in the system tray at minimal memory.
- **Mihon-Compatible Extension Host (`ext-host`):** Headless JVM helper spawned lazily on demand with auto-idle shutdown, supporting Keiyoushi index v2 JAR/APK extensions and AniList tracking.
- **Desktop Ergonomics:** Non-Material archival design with Pure-Black OLED / Dark / Light / Midnight / Ink & Vermilion themes, `Ctrl+K` Command Palette, `?` keyboard cheat sheet, whole-app 90° rotation (`Ctrl+Alt+R`), and per-manga reader preferences.

---

## Download

<div align="center">

[![Download Latest](https://img.shields.io/github/v/release/mehdiacho/tachimana-releases?style=for-the-badge&label=Latest%20Release&labelColor=06599d&color=043b69)](https://github.com/mehdiacho/tachimana-releases/releases/latest)

*Requires Windows 10/11 (Edge WebView2) or Linux x86_64 (WebKitGTK 4.1). Installers are published in [mehdiacho/tachimana-releases](https://github.com/mehdiacho/tachimana-releases).*

</div>

---

## Architecture

```mermaid
flowchart LR
    subgraph Desktop["TachiMana Desktop (Windows / Linux)"]
        UI["React 18 + TypeScript UI<br/>(app/ui · tm:// image protocol)"]
        Core["Tray-Resident Rust Core<br/>(Tauri 2 + tm-* crates)"]
        ExtHost["Lazy Headless ext-host<br/>(Kotlin JVM + Ktor CIO)"]
        UI <--> Core
        Core <-->|Local HTTP| ExtHost
    end

    subgraph Ecosystem["Companion Ecosystem"]
        Phone["Mihon Android Fork<br/>(Link Protocol · QR Sync)"]
        NAS["Home NAS<br/>(SMB · WebDAV · tachimana-server)"]
    end

    Core <-->|link/2 · changes/1 · queue/2| Phone
    Core <-->|Range CBZ · relay-storage/1| NAS
    Phone <-->|Encrypted Relay / WebDAV| NAS
```

| Component | Path | Stack |
| :--- | :--- | :--- |
| Desktop Core & Crates | `app/crates/tm-*` | Rust (`tm-core`, `tm-db`, `tm-archive`, `tm-cache`, `tm-local`, `tm-exthost`, `tm-download`, `tm-remote`, `tm-router`, `tm-backup`, `tm-sync`, `tm-track`, `tm-update`) |
| Desktop Shell | `app/src-tauri/` | Rust + Tauri 2 (tray-resident core + `tm://` image protocol) |
| Desktop UI | `app/ui/` | React 18 + TypeScript + Vite + Vitest |
| Headless Extension Host | `ext-host/` | Kotlin JVM + Ktor CIO |
| Protocol Specs & Golden Vectors | `docs/protocol/` | Shared JSON test vectors verified by both Rust and Kotlin |

See [docs/plan/master-blueprint.md](docs/plan/master-blueprint.md) for the full architecture and [docs/rust-port/STATUS.md](docs/rust-port/STATUS.md) for live progress.

---

## Tech Stack

<p align="center">
  <img src="https://img.shields.io/badge/Rust-000000?style=for-the-badge&logo=rust&logoColor=white" alt="Rust" />
  <img src="https://img.shields.io/badge/Tauri_2-24C8D8?style=for-the-badge&logo=tauri&logoColor=white" alt="Tauri 2" />
  <img src="https://img.shields.io/badge/React_18-20232A?style=for-the-badge&logo=react&logoColor=61DAFB" alt="React 18" />
  <img src="https://img.shields.io/badge/TypeScript-3178C6?style=for-the-badge&logo=typescript&logoColor=white" alt="TypeScript" />
  <img src="https://img.shields.io/badge/Vite-646CFF?style=for-the-badge&logo=vite&logoColor=white" alt="Vite" />
  <img src="https://img.shields.io/badge/Kotlin_JVM-7F52FF?style=for-the-badge&logo=kotlin&logoColor=white" alt="Kotlin JVM" />
  <img src="https://img.shields.io/badge/SQLite-003B57?style=for-the-badge&logo=sqlite&logoColor=white" alt="SQLite" />
</p>

---

## Repo Layout

```text
TachiMana/
├── app/
│   ├── crates/tm-*       # Pure Rust workspace crates (core, db, archive, cache, sync, router, etc.)
│   ├── src-tauri/        # Tauri 2 desktop shell, tray host & tm:// protocol handler
│   └── ui/               # React 18 + TypeScript + Vite archival desktop frontend
├── ext-host/             # Lazy-spawned headless Kotlin/Ktor Mihon extension host
├── engine/               # Vendored Mihon-lineage database schema & domain models
├── android-compat/       # AndroidCompat shim for Mihon/Tachiyomi extension APKs
├── extension/            # Extension loader glue
├── nas/                  # NAS companion tooling & deployment configs
├── sync/                 # Cross-device sync protocol components
└── docs/                 # Master blueprint, protocol specs & golden test vectors
```

---

## Building & Testing

### Prerequisites

- **Rust** (stable toolchain with `cargo`, `clippy`, `rustfmt`)
- **Node.js 22+** and `npm`
- **JDK 21** (for `ext-host`)
- **Windows:** Visual Studio Build Tools (MSVC) & Edge WebView2 Runtime
- **Linux:** WebKitGTK (`libwebkit2gtk-4.1-dev`), `libappindicator3-dev`

### Run Tests

```bash
# Rust workspace tests
cargo test --manifest-path app/Cargo.toml

# Frontend typecheck & Vitest suite
cd app/ui && npm ci && npm run typecheck && npm test

# Headless Kotlin extension host self-test
./gradlew :ext-host:selfTest
```

### Run Desktop App in Dev Mode

```bash
cd app/ui && npm run dev
# In another terminal:
cargo run --manifest-path app/Cargo.toml -p tachimana
```

---

## Related Repositories

<div align="center">

[![mehdiacho/tachimana-releases](https://github-stats-extended.vercel.app/api/pin/?username=mehdiacho&repo=tachimana-releases&bg_color=161B22&text_color=c9d1d9&title_color=58a6ff&icon_color=58a6ff&border_radius=8&hide_border=true&description_lines_count=2)](https://github.com/mehdiacho/tachimana-releases)
[![mehdiacho/mihon](https://github-stats-extended.vercel.app/api/pin/?username=mehdiacho&repo=mihon&bg_color=161B22&text_color=c9d1d9&title_color=58a6ff&icon_color=58a6ff&border_radius=8&hide_border=true&description_lines_count=2)](https://github.com/mehdiacho/mihon)

</div>

---

## Contributing

Issues and pull requests are welcome. For major architectural or protocol changes, please open an issue first to discuss what you would like to change.

## Credits & Licensing

TachiMana is licensed under the **Apache License 2.0** (see [LICENSE](LICENSE)).

- **`engine/`**: Vendored and modified from [Yōkai](https://github.com/null2264/yokai) (Apache-2.0) for Mihon-lineage database schema and domain compatibility.
- **`android-compat/` & `extension/`**: `AndroidCompat` vendored from [Suwayomi-Server](https://github.com/Suwayomi/Suwayomi-Server) (Apache-2.0 / MPL-2.0 loader glue).
- **Original work (`app/`, `ext-host/`, `sync/`, `docs/protocol/`, `designs/`):** Rust + Tauri 2 architecture, `tm-*` crates, TachiMana Link Protocol (`changes/1`, `roles/1`, `relay-storage/1`, `queue/2`), headless `ext-host`, desktop UI, and NAS storage pipeline by Mehdi Acho.
