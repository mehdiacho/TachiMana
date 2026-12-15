# TachiMana

A local-first desktop manga reader and ecosystem companion for **Windows** and **Linux**, built with **Rust + Tauri 2 + React/TypeScript** and a lazy-spawned headless Kotlin extension host (`ext-host`) compatible with Mihon / Tachiyomi extensions.

Designed to work seamlessly alongside the custom [Mihon Android fork](https://github.com/mehdiacho/mihon) and a home NAS (SMB `LocalMount`, WebDAV, or the `tachimana-server` companion).

---

## Highlights

- **Local-First Library & Zero-Wait Reading:** Reads local folders/CBZ archives and NAS chapters with HTTP `Range` CBZ streaming, a sliding-window prefetcher (10 chapters on LAN, 2 on Remote/Tailscale), Idle TTL Decay, and offline pinning.
- **Cross-Device Sync (`TachiMana Link Protocol`):** QR-code pairing (`link/2`), incremental change journaling (`changes/1`), leader/follower roles (`roles/1`), encrypted asynchronous NAS relay (`relay-storage/1`), and Mihon `.tachibk` backup/restore compatibility.
- **Distributed Download Router (`queue/2`):** Offload heavy multi-series downloads from phone to PC → NAS with chapter-by-chapter streaming availability, dynamic chapter reprioritization, NAS pending outbox, and Wake-on-LAN.
- **Tray-Resident Rust Core:** Closing the window destroys the WebView renderer while keeping the pure Rust core alive in the system tray at minimal memory.
- **Mihon-Compatible Extension Host (`ext-host`):** Headless JVM helper spawned lazily on demand with auto-idle shutdown, supporting Keiyoushi index v2 JAR/APK extensions and AniList tracking.
- **Desktop Ergonomics:** Non-Material archival design with Pure-Black OLED / Dark / Light / Midnight / Ink & Vermilion themes, `Ctrl+K` Command Palette, `?` keyboard cheat sheet, whole-app 90° rotation (`Ctrl+Alt+R`), and per-manga reader preferences.

---

## Architecture

| Component | Path | Stack |
| --- | --- | --- |
| Desktop Core & Crates | `app/crates/tm-*` | Rust (`tm-core`, `tm-db`, `tm-archive`, `tm-cache`, `tm-local`, `tm-exthost`, `tm-download`, `tm-remote`, `tm-router`, `tm-backup`, `tm-sync`, `tm-track`, `tm-update`) |
| Desktop Shell | `app/src-tauri/` | Rust + Tauri 2 (tray-resident core + `tm://` image protocol) |
| Desktop UI | `app/ui/` | React 18 + TypeScript + Vite + Vitest |
| Headless Extension Host | `ext-host/` | Kotlin JVM + Ktor CIO |
| Protocol Specs & Golden Vectors | `docs/protocol/` | Shared JSON test vectors verified by both Rust and Kotlin |

See [docs/plan/master-blueprint.md](docs/plan/master-blueprint.md) for the full architecture and [docs/rust-port/STATUS.md](docs/rust-port/STATUS.md) for live progress.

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

## Credits & Licensing

TachiMana is licensed under the **Apache License 2.0** (see [LICENSE](LICENSE)).

- **`engine/`**: Vendored and modified from [Yōkai](https://github.com/null2264/yokai) (Apache-2.0) for Mihon-lineage database schema and domain compatibility.
- **`android-compat/` & `extension/`**: `AndroidCompat` vendored from [Suwayomi-Server](https://github.com/Suwayomi/Suwayomi-Server) (Apache-2.0 / MPL-2.0 loader glue).
- **Original work (`app/`, `ext-host/`, `sync/`, `docs/protocol/`, `designs/`):** Rust + Tauri 2 architecture, `tm-*` crates, TachiMana Link Protocol (`changes/1`, `roles/1`, `relay-storage/1`, `queue/2`), headless `ext-host`, desktop UI, and NAS storage pipeline by Mehdi Acho.
