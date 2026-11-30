# MacLua

[![Platform](https://img.shields.io/badge/Platform-macOS%20Universal%20(arm64%20%2B%20x86__64)-black?logo=apple)](https://apple.com)
[![Rust](https://img.shields.io/badge/Rust-100%25%20Native-orange?logo=rust)](https://www.rust-lang.org/)
[![Version](https://img.shields.io/badge/Release-v2.0.0-38bdf8)](CHANGELOG.md)
[![License](https://img.shields.io/badge/License-MIT-green.svg)](LICENSE)

**MacLua** is a native macOS game manager and Steam client integration written 100% in Rust. It compiles into a single Universal binary (`arm64` + `x86_64`) with no Python runtime, no virtualenvs, and zero modifications to `/Applications/Steam.app`.

Everything MacLua does happens through Steam's own local interfaces and data files: Chrome DevTools Protocol (CDP) for the in-client UI, binary KeyValues (`packageinfo.vdf`, `appinfo.vdf`, `config.vdf`) for local package and depot registration, official Steam CDN endpoints for in-place delta updates, and an optional external companion flow for Windows games via NotProton or free macOS wrappers.

> **Coming from v1.0.0 (Python)?** Your old config, API keys, managed `.lua` files, and snapshots are imported into the SQLite database automatically on first launch. See [CHANGELOG.md](CHANGELOG.md) for the full list of changes.

---

## How MacLua Works

Instead of patching Steam binaries or injecting dylibs into the Steam process, MacLua runs alongside Steam as a quiet local daemon (`~/Library/Application Support/MacLua/bin/maclua`). Every piece of the pipeline lives inside that single Rust executable, including the Steam UI assets embedded at compile time via `include_str!`.

```text
+-------------------------------------------------------------------+
|                           Steam Client                            |
|   +----------------------------+   +---------------------------+  |
|   |  Store & Library (CEF UI)  |   |  Local Steam State Files  |  |
|   |  [MacLua Settings Drawer]  |   |  packageinfo.vdf          |  |
|   |  [Store Button + Modals]   |   |  appinfo.vdf / config.vdf |  |
|   |  ["Lua" Collection Sync]   |   |  depotcache / steamapps   |  |
|   +-------------^--------------+   +-------------^-------------+  |
+-----------------|--------------------------------|----------------+
                  | WebSocket CDP                  | Atomic 0600 writes
                  | ws://127.0.0.1:8080            | + flock single-flight
+-----------------|--------------------------------|----------------+
|                 v     MacLua Native Rust Engine  v                |
|                                                                   |
|  server/app.rs + cdp.rs    : Axum local bridge (:6767) & injector |
|  engine/sources.rs         : Parallel manifest ranker & merger    |
|  engine/license.rs         : Binary packageinfo.vdf packager      |
|  engine/depotkeys.rs       : Decryption key writer (config.vdf)   |
|  engine/appinfo.rs         : Binary appinfo.vdf (v27-v29) parser  |
|  engine/fetch.rs           : Anonymous Steam CDN chunk fetcher    |
|  engine/updates.rs         : Streaming Adler-32 delta updater     |
|  engine/notproton.rs       : Hardware check & Windows game setup  |
|  storage/db.rs             : Unified SQLite WAL state + migration |
+-------------------------------------------------------------------+
```

Here is what happens under the hood, step by step:

### 1. In-Steam UI Injection Over Local CDP (`server/cdp.rs`, `engine/steamhook.rs`)
Steam's desktop interface is built on Chromium Embedded Framework (CEF). When you install MacLua, `steamhook.rs` writes Steam's `.cef-enable-remote-debugging` flag so Chromium opens its local debugging socket on `127.0.0.1:8080`.

The background daemon (`dev.maclua.bridge`, launched via `launchd` and listening on `127.0.0.1:6767`) watches active Steam CEF tabs over WebSocket. Whenever you open a Store page or the Steam `SharedJSContext` initializes, the bridge injects the embedded UI bundle (`maclua.js` v14 + `maclua.css`) along with a per-install random authentication token. All API calls between Steam and the local Rust server authenticate with constant-time comparison (`subtle`) and strict local CORS rules.

### 2. Smart Multi-Source Manifest Fetching (`engine/sources.rs`, `engine/lua.rs`, `engine/manifest.rs`)
When you add a game from Steam or the CLI, MacLua needs two things: the depot decryption keys (usually inside a `.lua` definition) and the binary `.manifest` files describing the game's files and chunks.

In `auto` mode, MacLua does not just settle for whichever mirror responds first. It queries all configured sources in parallel:
- **Free public mirrors**: Sushi (`raw.githubusercontent.com`), Sushi-Alt, and Ryuu.
- **Authenticated sources** (configured with two completely independent keys): **Hubcap** (`hubcapmanifest.com`) and **Morrenus** (`manifest.morrenus.xyz`, with optional custom base URL). API keys are sent in HTTP headers (`Authorization: Bearer` / `X-API-Key`), never in query strings.

Each candidate response is parsed in memory and scored on four signals:
1. Native macOS depot coverage (checked against Steam's own `appinfo.vdf` `manifests/public/gid` entries).
2. Exact GID matches against the latest public build known to your Steam client.
3. Newest manifest `creation_time` timestamp.
4. Number of valid decryption keys and DLC depots included.

After picking the winning build, MacLua also merges any extra depot keys or newer per-depot manifests found in secondary sources so you get the most complete set possible.

### 3. Offline Package Registration & Decryption Keys (`engine/license.rs`, `engine/depotkeys.rs`, `engine/ensure.rs`)
Steam decides which titles appear in your Library and which depots it is allowed to decrypt using two local files:
- **`appcache/packageinfo.vdf`** (binary KeyValues v28): MacLua registers managed AppIDs and DepotIDs inside `package0` and synthetic local subscription records, recomputing each entry's SHA-1 checksum and preserving changenumbers so Steam accepts the cache cleanly.
- **`config/config.vdf`** (text KeyValues): MacLua writes each depot's 32-byte AES decryption key into `depots -> <depot_id> -> DecryptionKey` and stages matching `.manifest` files into `depotcache/`.

Writing `config.vdf` is what prevents Steam's classic **"Content Still Encrypted"** error during downloads. Before launching a download, MacLua cross-checks your local `appinfo.vdf` to verify whether every required native macOS depot actually has a decryption key staged, and tells you upfront if a key is missing.

To avoid race conditions when Steam restarts or updates itself, `ensure` runs under a kernel `flock` lock (`ensure.lock`) and writes every file atomically (`tempfile` -> `fsync` -> `rename` with `0600` permissions). The background bridge also monitors both `packageinfo.vdf` and `config.vdf` and heals stripped entries automatically.

### 4. Streaming In-Place Delta Updates & Verification (`engine/fetch.rs`, `engine/updates.rs`, `engine/adler.rs`)
Once a game is installed on disk, updating it does not require deleting and redownloading the whole folder.

`updates.rs` compares the installed depot manifest against the target manifest at the chunk level:
1. For each file on disk, MacLua seeks chunk by chunk and checks its Steam Adler-32 checksum with constant memory usage (even on 60+ GB games).
2. Only missing or changed chunks are fetched from official Steam CDN servers (`content*.steampowered.com/depot/<depot_id>/chunk/<sha1>`) over pooled async connections.
3. Each chunk is decrypted with AES-256 (`cipher.rs`), decompressed (`VZa`, `VSZa`, or `ZIP` via `decompress.rs` with decompression-bomb caps), verified against its SHA-1 and Adler-32 digests, and written directly in place.
4. `appmanifest_<appid>.acf` is updated cleanly while keeping your saves and local configs intact.

Update outcomes (`ok`, `pending`, `updating`, `error`) are saved in SQLite and displayed right in the Steam UI. If public mirrors do not have a brand-new patch yet, MacLua reports `pending` honestly and retries automatically after a 30-minute backoff.

### 5. Native macOS vs. Windows Games & NotProton Companion (`engine/appinfo.rs`, `engine/notproton.rs`)
Because some manifest databases mainly host Windows depots, MacLua checks `appinfo.vdf` (`common/oslist` and active `manifests/public/gid` depots) plus any staged manifest files on disk to distinguish three cases:
- **Native macOS titles** (including Apple Silicon Universal builds and official Intel/Rosetta 2 Mac builds): treated as normal macOS games with no false Windows warnings.
- **Windows-only games or Windows-only manifests**: clearly tagged `[Windows]` in the UI, triggering a dedicated compatibility dialog inside Steam.

When a Windows manifest is detected, `notproton.rs` inspects your Mac's chip (`arm64` / `x86_64`), RAM, macOS version, installed CrossOver builds (26.3, Preview, ARM64 FEX), and local compatibility tools:
- **If CrossOver is installed**: MacLua lets you install or open **[NotProton](https://github.com/NotProtonNot/NotProton)** and automatically sets up Steam's `CompatToolMapping` in `config.vdf` using the profile recommended for your hardware (**Rosetta** by default, with an optional **FEX** toggle on Apple Silicon Macs running macOS 26+).
- **If CrossOver is not installed**: MacLua explains that NotProton requires CrossOver (14-day trial available) and shows free open-source alternatives for macOS, highlighting any already installed on your system: **Kegworks / Sikarugir**, **Whisky**, **Heroic Games Launcher**, **Mythic**, **Wine**, plus **Kaon** and **Neutron** (credited in NotProton's README).

> **Licensing separation**: MacLua is MIT-licensed and never copies or bundles NotProton source code or binaries. NotProton is a separate external companion app under **GPLv3 + Valve Steamworks SDK License**, downloaded directly from upstream GitHub Releases (`~/Applications/NotProton.app`) only when you ask for it.

### 6. Storage, Privacy & Security Architecture (`storage/db.rs`, `server/auth.rs`, `util/atomic.rs`)
- **Single SQLite WAL database**: tracked games, snapshots, update queue, and config live in `~/Library/Application Support/MacLua/maclua.db`.
- **No TCC permission pop-ups**: the installed binary runs from `~/Library/Application Support/MacLua/bin/maclua` instead of `~/Desktop` or `~/Documents`, so macOS background `launchd` agents do not trigger Desktop folder access prompts.
- **Local-only security defaults**: OS CSPRNG (`getrandom`) bridge token stored with `0600` permissions, private logs in `~/Library/Logs/MacLua/` (`0700`), strict path-traversal and symlink guards during installs, and recursion depth limits in all binary/text parsers.

---

## Requirements

- **macOS**: macOS 11.0 (Big Sur) or newer, Apple Silicon (`arm64`) or Intel (`x86_64`).
- **Steam**: Official Steam client installed at `/Applications/Steam.app`.
- **Runtime dependencies**: **None** for prebuilt releases. (Building from source only requires the Rust toolchain via `rustup`.)

---

## Quick Download & Install

Pick whichever installation method you prefer. Options 1 and 2 require neither Python nor Rust.

### Option 1: Graphical 1-Click Installer (Recommended)

1. Open the **[Latest GitHub Release](https://github.com/iFrancys/MacLua/releases/latest)** and download **`MacLua-v2.0.0-macOS-Installer.dmg`** (or the `.zip`).
2. Open the disk image and double-click **`Install MacLua.app`**.
   - If macOS Gatekeeper warns about an unsigned app, right-click `Install MacLua.app` -> **Open** (or use Option 2 below).
3. Click **Install MacLua**, then click **Restart Steam Now**.
4. Open Steam -> **Store** -> click the **MacLua icon** next to the Cart button.

### Option 2: One-Line Terminal Installer

Downloads the official Universal macOS binary (`arm64` + `x86_64`), verifies its SHA-256 checksum against `SHA256SUMS.txt`, installs `maclua`, enables Steam CEF debugging, and starts the background daemon:

```bash
curl -fsSL https://raw.githubusercontent.com/iFrancys/MacLua/main/install.sh | bash
```

### Option 3: Installable Source Code / Build from Source

Download `MacLua-v2.0.0-source-installable.zip` from [Releases](https://github.com/iFrancys/MacLua/releases/latest) (or clone this repo) and double-click **`Install MacLua.command`**, or run:

```bash
git clone https://github.com/iFrancys/MacLua.git
cd MacLua
./install.sh
```

If Rust (`cargo`) is installed, you can also force a local source build with `./install.sh --from-source`. If Rust is missing, `./install.sh` automatically falls back to downloading the verified Universal release binary.

What the installer sets up:
1. Installs the Universal `maclua` binary into `~/Library/Application Support/MacLua/bin/maclua` and symlinks `~/.local/bin/maclua`.
2. Migrates any existing v1.0.0 Python settings/games into SQLite automatically.
3. Enables Steam CEF remote debugging (`.cef-enable-remote-debugging`) without touching Steam's binary.
4. Loads the background bridge LaunchAgent (`~/Library/LaunchAgents/dev.maclua.bridge.plist`).
5. Prompts to restart Steam cleanly so the UI button appears immediately.

---

## Using the In-Steam Interface

Once Steam restarts with MacLua active:

1. Open any page in the **Steam Store**.
2. Click the **MacLua icon** next to the Cart button in the top-right header to open the Settings & Library drawer.
3. Inside the drawer you can:
   - Switch interface language (**English**, **Italiano**, **Deutsch**, **Espanol**, **Francais**).
   - Enter separate API keys for **Hubcap** and **Morrenus** (or leave them blank to use free mirrors) and choose your source mode (`auto` recommended).
   - Inspect all managed games, installation status, update badges (`up to date`, `update available`, `pending`), Windows/NotProton status, and missing-key alerts.
   - Click **Repair Steam Library** (`ensure`) or **Restart Steam** at any time.
4. On any individual Store game page, use the injected **MacLua action button** to add the game, inspect its depots, trigger an in-place delta update, or configure NotProton for Windows-only titles.
5. Managed games are kept in sync with your **"Lua"** Steam Library collection via Steam's own collection APIs (diff-only and idempotent).

---

## CLI Command Reference

Every subcommand works from Terminal and accepts `--json` for scripting or automation:

| Command | Description |
|---|---|
| `maclua doctor` | Check Steam paths, `appinfo.vdf`/`packageinfo.vdf`, bridge health, SQLite DB, API keys, and Mac hardware |
| `maclua search "<query>"` | Search the Steam catalog and resolve DLCs back to their base game AppID |
| `maclua add --appid <id>` | Fetch and rank manifests across configured sources, stage keys, and apply offline licenses |
| `maclua add --appid <id> --lua <path>` | Import a game from a local `.lua` file |
| `maclua install <appid>` | Download encrypted chunks from Steam CDN, verify Adler-32, and assemble files in `steamapps/common` |
| `maclua update <appid> [-j 8] [--windows]` | Run an in-place delta update (macOS depots by default, or Windows depots with `--windows`) |
| `maclua verify <appid>` | Stream-verify installed depot files against manifest Adler-32 checksums |
| `maclua status [appid]` | Show managed games, install paths, depot states, and license status |
| `maclua depots <appid>` | List all depots, target OS, key availability, and staged manifests for an AppID |
| `maclua remove <appid>` | Remove a game from MacLua tracking, managed licenses, and snapshots |
| `maclua ensure` | Re-apply licenses, manifests, and depot keys single-flight under `flock` |
| `maclua config show` | Display current source settings and masked Hubcap / Morrenus key status |
| `maclua config set-hubcap-key` | Save or update your Hubcap API key independently (`0600` permissions) |
| `maclua config set-morrenus-key` | Save or update your Morrenus API key independently (`0600` permissions) |
| `maclua config clear-hubcap-key` | Remove only the Hubcap API key |
| `maclua config clear-morrenus-key` | Remove only the Morrenus API key |
| `maclua config set-morrenus-url <url>` | Override the Morrenus API base URL |
| `maclua notproton status` | Inspect Mac chip, macOS version, CrossOver, NotProton, and free alternatives |
| `maclua notproton install` | Download and install the official NotProton release into `~/Applications/NotProton.app` |
| `maclua notproton configure <appid>` | Configure `CompatToolMapping` for a Windows AppID (Rosetta default, `--fex` optional) |
| `maclua notproton open` | Launch NotProton directly |
| `maclua steam-hook status` | Check CEF remote debugging flag, CDP port `8080`, and bridge daemon health |
| `maclua steam-hook restart` | Gracefully restart Steam with CEF debugging enabled |
| `maclua bridge serve [--port 6767]` | Start the local Axum HTTP bridge and CDP tab watcher |
| `maclua agent install\|remove\|status` | Manage the login `ensure` LaunchAgent |

---

## Uninstallation

To remove MacLua completely and return Steam to a stock setup:

- **From the DMG / ZIP**: double-click **`Uninstall MacLua.app`** (or `Uninstall MacLua.command` from the source archive).
- **From Terminal**:
  ```bash
  ./uninstall.sh
  ```
- **Quick hook disable only**:
  ```bash
  maclua steam-hook disable
  ```

Uninstalling stops and removes the `launchd` agents, deletes the binary and `~/.local/bin/maclua` symlink, removes the Steam CEF debugging flag, and leaves `/Applications/Steam.app` untouched.

---

## Development, Testing & Release Packaging

The entire workspace lives under `rust/` with strict Clippy lints (`unwrap`, `expect`, and `panic` denied in production code) and 45 automated tests covering binary VDF parsers, manifests, crypto, delta updates, source ranking, SQLite migration, NotProton detection, and fuzz-regression inputs.

```bash
# Lint with zero warnings allowed
cargo clippy --manifest-path rust/Cargo.toml --all-targets --all-features -- -D warnings

# Run all 45 unit, integration, and fuzz-regression tests
cargo test --manifest-path rust/Cargo.toml --all-targets

# Verify embedded Steam UI syntax
node --check assets/steamui/maclua.js

# Build Universal macOS .dmg, .zip, binary tarball, installable source archives & SHA256SUMS.txt
./scripts/build-release.sh

# Optional: continuous fuzzing of binary/text parsers (requires Rust nightly + cargo-fuzz)
cd rust && cargo +nightly fuzz run fuzz_parsers
```

---

## License

MacLua is licensed under the [MIT License](LICENSE). See the [LICENSE](LICENSE) file for full details.

Third-party companion tools such as [NotProton](https://github.com/NotProtonNot/NotProton) are separate projects distributed under their own licenses (GPLv3 + Valve Steamworks SDK License) and are not bundled inside MacLua.

## Disclaimer

MacLua is built for technical research, interoperability, and offline archival management on macOS. Please support game developers by buying original titles on Steam.

AI was used to help write code for this project. I do not always have much spare time to maintain everything on my own, so community contributions, bug reports, and pull requests are always welcome.
