# MacLua — 100% Native Rust Steam Manager for macOS

[![Platform](https://img.shields.io/badge/Platform-macOS%20Universal%20(arm64%20%2B%20x86__64)-black?logo=apple)](https://apple.com)
[![Rust](https://img.shields.io/badge/Rust-100%25%20Native-orange?logo=rust)](https://www.rust-lang.org/)
[![Version](https://img.shields.io/badge/Release-v2.0.0-38bdf8)](CHANGELOG.md)
[![License](https://img.shields.io/badge/License-MIT-green.svg)](LICENSE)

**MacLua** is a standalone, zero-binary-patch Steam game manager and in-client integration written entirely in Rust for macOS (Apple Silicon & Intel).

It ships as a single native universal binary with embedded Steam UI assets (`maclua.js` v14 and `maclua.css`), unified SQLite WAL storage, and an async Tokio/Axum bridge daemon. Steam binaries inside `/Applications/Steam.app` are never modified.

> **Upgrading from v1.0.0 (Python)?** Your settings, API keys, managed `.lua` files, and snapshots migrate automatically—no manual cleanup needed. See [CHANGELOG.md](CHANGELOG.md) for everything changed since v1.0.0.

---

## Quick Download & Install

Choose the option that fits you best—**no Python or Rust required** for options 1 and 2:

### Option 1 — Graphical 1-Click Installer (Recommended)

1. Open the **[Latest GitHub Release](https://github.com/iFrancys/MacLua/releases/latest)** and download **`MacLua-v2.0.0-macOS-Installer.dmg`** (or the `.zip`).
2. Open the disk image and double-click **`Install MacLua.app`**.
   - *(If macOS Gatekeeper asks about an unsigned app, right-click `Install MacLua.app` → **Open**, or use Option 2 below.)*
3. Click **Install MacLua**, then **Restart Steam Now**.
4. Open Steam → **Store** → click the **MacLua icon** next to the Cart button!

### Option 2 — One-Line Terminal Installer (Automatic)

Downloads the official universal macOS binary (`arm64` + `x86_64`), verifies its SHA-256 checksum, installs `maclua`, configures Steam CEF integration, and starts the background daemon:

```bash
curl -fsSL https://raw.githubusercontent.com/iFrancys/MacLua/main/install.sh | bash
```

### Option 3 — Installable Source Code / Build from Source

Download `MacLua-v2.0.0-source-installable.zip` from [Releases](https://github.com/iFrancys/MacLua/releases/latest) (or clone the repo) and double-click **`Install MacLua.command`**, or run:

```bash
git clone https://github.com/iFrancys/MacLua.git
cd MacLua
./install.sh
```

> Building locally from source requires the Rust toolchain (`curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh`). If Rust is not installed, `./install.sh` automatically falls back to downloading the official prebuilt universal binary.

### Clean Uninstall

Double-click **`Uninstall MacLua.app`** (from the DMG) or run `./uninstall.sh` to disable the Steam hook, unload LaunchAgents, remove the binary/symlinks, and restore Steam to vanilla state.

---

## Core Capabilities

- **Smart Multi-Source Manifest Engine**:
  - Separate, independent API keys for **Hubcap** (`hubcapmanifest.com`) and **Morrenus** (`manifest.morrenus.xyz`, configurable base URL), alongside free **Sushi** and **Ryuu** databases.
  - In `auto` mode, queries all configured sources in parallel, inspects manifest `creation_time`, live `appinfo.vdf` target GIDs, and native macOS depot coverage, and automatically selects and merges the newest build.
- **Windows Games & NotProton Integration**:
  - Distinguishes native macOS games (including official Intel/Rosetta 2 builds) from Windows-only games and Windows-only manifests using `appinfo.vdf` (`common/oslist`, `manifests/public/gid`) and staged manifest inspection.
  - Displays a clear warning pop-up inside Steam when adding a Windows manifest:
    - Detects your Mac chip, RAM, macOS version, and **CrossOver** installation to configure **[NotProton](https://github.com/NotProtonNot/NotProton)** automatically (**Rosetta** default, optional **FEX** on Apple Silicon macOS 26+) via surgical `CompatToolMapping` updates in `config.vdf`.
    - When CrossOver is not installed, detects and links free open-source alternatives for macOS: **Kegworks / Sikarugir**, **Whisky**, **Heroic Games Launcher**, **Mythic**, **Wine**, and related projects credited in NotProton's README (**Kaon** and **Neutron**).
  - **License notice**: MacLua is MIT-licensed and never vendors or bundles NotProton code or binaries. NotProton is an external companion app licensed under **GPLv3 + Valve Steamworks SDK License**, installed on demand from official upstream GitHub Releases (`brew install --cask notprotonnot/notproton/notproton` or `maclua notproton install`).
- **5-Language In-Steam Store & Library Integration**:
  - Full localization in **English, Italiano, Deutsch, Español, and Français** (`maclua.js` v14).
  - Injects the MacLua Settings icon beside the Steam Store Cart over local CDP (`127.0.0.1:8080`) and keeps managed games + the `"Lua"` collection synchronized safely in `SharedJSContext`.
- **Streaming In-Place Delta Updates**:
  - Downloads encrypted Steam CDN chunks asynchronously with connection pooling and streaming `seek` + `read_exact` Steam Adler-32 verification (constant memory usage even on 60+ GB games).
  - Tracks real update status (`ok`, `pending`, `updating`, `error`) with 30-minute automatic retry backoff.
- **Race-Proof Offline Licensing & Security Hardening**:
  - Parses Steam's binary `appinfo.vdf` (v27/v28/v29) and `packageinfo.vdf` (v28) natively, running `ensure` single-flight under a kernel `flock` lock (`ensure.lock`).
  - Monitors both `packageinfo.vdf` and `config.vdf` so stripped licenses or depot keys heal automatically.
  - Fail-closed OS CSPRNG (`getrandom`) bridge tokens, constant-time auth (`subtle`), `0600` atomic writes, `0700` private logs (`~/Library/Logs/MacLua/`), decompression-bomb limits, depth caps, and path traversal / symlink guards.

---

## Common CLI Commands

```bash
maclua doctor                            # Verify Steam, appinfo/packageinfo, keys, DB & hardware
maclua search "<game>"                   # Search Steam Store (auto-resolves DLCs to base games)
maclua add --appid <id>                  # Fetch latest manifests across sources & apply licenses
maclua update <appid> [-j 8] [--windows] # Streaming in-place delta update (macOS or Windows depots)
maclua verify <appid>                    # Streaming Adler-32 integrity check of installed files
maclua status [appid]                    # Inspect managed games and license health
maclua ensure                            # Reapply licenses, manifests, and depot keys (single-flight)
maclua depots <appid>                    # Inspect depots, OS targets, keys, and staged manifests
maclua config show                       # Check Hubcap and Morrenus key status (masked)
maclua config set-hubcap-key             # Save Hubcap API key independently (0600 permissions)
maclua config set-morrenus-key           # Save Morrenus API key independently (0600 permissions)
maclua notproton status|install|configure # Detect Mac/CrossOver, install NotProton, or map Windows app
maclua steam-hook status|restart         # Check CDP status or cleanly restart Steam with CEF enabled
maclua bridge serve [--port 6767]        # Run the local bridge HTTP daemon + CDP sentinel
maclua agent install|remove|status       # Manage login ensure LaunchAgent
```

All commands accept `--json` for machine-readable output.

---

## Building Release Assets & Development

```bash
# Strict lint (zero warnings, zero unwrap/expect/panic in production code)
cargo clippy --manifest-path rust/Cargo.toml --all-targets --all-features -- -D warnings

# Run all 45 unit, integration, live Steam format, and fuzz-regression tests
cargo test --manifest-path rust/Cargo.toml --all-targets

# Package universal macOS .dmg, .zip, standalone tarball, installable source archives & SHA256SUMS.txt
./scripts/build-release.sh

# Optional: continuous libFuzzer run (requires nightly + cargo-fuzz)
cd rust && cargo +nightly fuzz run fuzz_parsers
```

For full version history, see [CHANGELOG.md](CHANGELOG.md).
