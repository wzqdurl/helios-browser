# Helios Engine (Open Core)

**Helios** is a high-performance, ultra-low-RAM web browser engine written in **Rust**, combining pure domain state orchestration, true per-container session isolation, lock-free network ad/tracker blocking (`adblock-rust` + `arc-swap`), SQLite FTS5 persistence, and a lazy-booted Chromium Embedded Framework (CEF 158) bridge.

This public repository contains the **GNU AGPL-3.0 Open Core** workspace (`helios-core`, `helios-shield`, `helios-cef`, `helios-storage`). Prebuilt desktop binaries for Windows x64 (`Helios-windows-x64.exe`) and macOS Apple Silicon (`Helios-macos-arm64.dmg`) are distributed via [GitHub Releases](../../releases).

---

## Verified Benchmarks (`v0.1.0 --release`)

Measured on Windows 11 x64 (`opt-level = 3`, `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, `mimalloc` + `SetProcessWorkingSetSize` + Lazy-Boot CEF):

| Metric | Measured Result |
|---|---|
| **Idle RAM on Home (`Inicio`)** | **16.04 MB** Working Set |
| **Active Shell RAM (`Navegar`)** | **16.81 MB** Working Set |
| **Compiled `helios.exe` binary** | **15.39 MB** (stripped, fat LTO) |
| **Portable Windows single `.exe` (with CEF 158)** | **116.12 MB** (LZMA2 solid from 391 MiB) |
| **Helios Shield binary cache cold-load** | **< 30 ms** (lock-free `ArcSwap`) |
| **Pruned CEF locale footprint** | **-49.25 MB** (218 unused `.pak` locales removed) |

---

## Architecture (Open Core Workspace)

| Crate | License | Responsibility |
|---|---|---|
| `crates/helios-core` | AGPL-3.0 | 100 % pure Rust domain models (`Space`, `ContainerProfile`, `Tab`, `SplitNode`), `CoreEngine` event/command bus, `TabSuspender`, and `nucleo-matcher` fuzzy `CommandRegistry`. Zero UI/CEF/SQLite dependencies. |
| `crates/helios-shield` | AGPL-3.0 | Lock-free `adblock-rust` + `ArcSwap` blocker running synchronously on CEF's `TID_IO` thread. Blocks ads, trackers, telemetry, and VOD pre-rolls while protecting live channels via **Stream-Safe** (`.m3u8`, `.mpd`, `.ts`, `.m4s`, live tokens/WS). |
| `crates/helios-cef` | AGPL-3.0 | Lazy-booted CEF 158 bridge (`external_message_pump = true`), zero-telemetry switches, `--js-flags=--max-old-space-size=96 --optimize-for-size`, `--renderer-process-limit=2`, `ContainerContextManager` (persistent + RAM-only Incognito), and zero-reallocation `OsrFrameBuffer`. |
| `crates/helios-storage` | AGPL-3.0 | SQLite WAL + FTS5 history search, dedicated writer thread, strict 1 MB cache budget (`PRAGMA cache_size = -1024`, `mmap_size = 0`), dynamic visit-frequency Quick Access, favicon cache, and copy-on-read Chrome / Edge / Brave importer. |

---

## Quick Start (Build & Test from Source)

```bash
# 1. Verify compilation and zero-unwrap discipline
cargo check --workspace
cargo clippy --workspace -- -D warnings

# 2. Run the full Open Core unit test suite
cargo test --workspace

# 3. (Optional) Fetch & prune minimal CEF 158 SDK for native linking
python scripts/fetch-cef.py --type minimal
```

---

## Downloads

Download the latest signed/checksummed desktop builds directly from **[GitHub Releases](../../releases)**:

- **Windows x64**: `Helios-windows-x64.exe` — direct portable executable (double-click to run, no installer wizard).
- **macOS (Apple Silicon)**: `Helios-macos-arm64.dmg` — drag `Helios.app` into `/Applications`.

---

## License

All crates in this repository (`helios-core`, `helios-shield`, `helios-cef`, `helios-storage`) are licensed under the **GNU Affero General Public License v3.0 (`AGPL-3.0-only`)**. See [LICENSE](./LICENSE).