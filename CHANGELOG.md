# Changelog

Everything notable that changed in MacLua, release by release.

## [2.0.0] - 100% Rust rewrite, smart sources, and NotProton support

MacLua 2.0.0 drops the old Python + Rust split from 1.0.0 and moves the whole project into one native Universal macOS binary (`arm64` + `x86_64`). No Python install, no virtualenvs, and no separate bridge scripts.

If you are coming from 1.0.0, your settings, API keys, `.lua` files, and vault snapshots move into the local SQLite database on first launch automatically.

### What's new

**Pure Rust codebase**
- Deleted the Python side (`maclua.py`, `core/*.py`, `requirements.txt`, `scripts/`, `assets/launcher_helper`, and the old pytest suite).
- Bundled `assets/steamui/maclua.js` and `assets/steamui/maclua.css` right inside the executable via `include_str!`.
- Finished native Rust implementations for every CLI command (`search`, `add`, `update`, `verify`, `remove`, `status`, `install`, `ensure`, `doctor`, `config`, `notproton`, `agent`, `bridge`, `steam-hook`, `collections`, `vault`, `fixes`, `depots`, `queue`), all supporting `--json`.
- Moved the installed binary to `~/Library/Application Support/MacLua/bin/maclua` and updated the `dev.maclua.bridge` LaunchAgent to run it there, sidestepping macOS TCC permission prompts on Desktop and Documents folders.

**1-click macOS installer**
- Packaged `Install MacLua.app` and `Uninstall MacLua.app` inside `MacLua-v2.0.0-macOS-Installer.dmg` (and a matching `.zip`). Just double-click to set everything up on Apple Silicon or Intel, without opening Terminal or installing Rust.
- Updated `install.sh` so the same script handles three setups cleanly: installing a bundled binary, one-line remote installs (`curl -fsSL https://raw.githubusercontent.com/iFrancys/MacLua/main/install.sh | bash`) with SHA-256 verification, and local source builds (`./install.sh --from-source`).
- Added double-clickable `Install MacLua.command` and `Uninstall MacLua.command` launchers inside the installable source archives, along with GitHub Actions workflows for CI (`ci.yml`) and tagged releases (`release.yml`).

**Separate Hubcap and Morrenus keys**
- Split the old combined key field into two independent settings: `hubcap_key` (`hubcapmanifest.com`) and `morrenus_key` (`manifest.morrenus.xyz`, with an optional `morrenus_base_url` override).
- Saving or clearing one key leaves the other untouched in both SQLite and `config.json`.
- Moved API authentication out of URL query strings into HTTP headers (`Authorization: Bearer` and `X-API-Key`), and switched availability probes from `HEAD` (which returned `405 Method Not Allowed`) to `GET /api/v1/status/{appid}`.
- Added dedicated CLI commands (`maclua config set-hubcap-key`, `set-morrenus-key`, `clear-hubcap-key`, `clear-morrenus-key`, `set-morrenus-url`) and separate key inputs in the Steam Store Settings popup.

**Automatic latest-version source selection**
- In `auto` mode, MacLua now checks all configured sources in parallel (`Sushi`, `Sushi-Alt`, `Ryuu`, `Hubcap`, `Morrenus`) instead of taking whatever answers first.
- Every downloaded `.lua` and `.manifest` is parsed and ranked by native macOS depot coverage, live `appinfo.vdf` GID matches, newest manifest `creation_time`, and key/DLC count. Extra keys and newer per-depot manifests from secondary sources get merged automatically.

**Windows games & NotProton companion**
- Added `rust/src/engine/notproton.rs` to inspect your Mac hardware (chip, `arm64`/`x86_64`, RAM, macOS version), installed CrossOver builds (26.3, Preview, ARM64 FEX), NotProton status, and free open-source alternatives.
- Picks the best compatibility profile for your machine (Rosetta by default, matching NotProton's recommendation, with an optional FEX toggle on Apple Silicon Macs running macOS 26+) and updates Steam's `CompatToolMapping` block in `config.vdf` surgically.
- Whenever you add a Windows-only game or a Windows-only manifest, Steam now pops up a clear warning:
  - With CrossOver installed, you get a one-click button to install or open NotProton and configure the game automatically.
  - Without CrossOver, MacLua explains that NotProton needs CrossOver (14-day free trial) and lists free open-source options on macOS, highlighting any you already have installed: Kegworks / Sikarugir, Whisky, Heroic Games Launcher, Mythic, Wine, plus Kaon and Neutron (credited in NotProton's README).
- Added `maclua notproton status|install|configure|open` and `maclua update <appid> --windows`.
- Licensing note: NotProton is GPLv3 (plus Valve Steamworks SDK / BSD-3-Clause / LGPLv2 components), while MacLua is MIT. MacLua never bundles NotProton code or binaries; it downloads official upstream releases into `~/Applications/NotProton.app` only when asked.

**Full 5-language Steam UI (v14)**
- Every modal, settings panel, hardware recommendation, Windows warning dialog, free-alternative card, badge, tooltip, and toast is now translated across English (`en`), Italian (`it`), German (`de`), Spanish (`es`), and French (`fr`), covering all 114 UI strings with matching placeholders.

### Bug fixes

- **Steam "Content Still Encrypted" / "Contenuto ancora crittografato" (`Missing decryption key`)**: free repos like Sushi often only carry Windows depot keys even when a game has a macOS port. `fetch_game` now merges missing macOS keys from your other configured sources, the background sentinel watches `config.vdf` alongside `packageinfo.vdf` to heal stripped keys automatically, `check_ryuu` no longer mistakes Luie-only listings for available Ryuu downloads, and missing macOS keys show up clearly in `maclua doctor`, `maclua status`, and Steam UI.
- **Wrong Windows/macOS labels**: parsed `common/oslist`, `config/language`, and `dlcappid` from binary `appinfo.vdf` (v27/v28/v29). Depots with no `config/oslist` now inherit the app's `common/oslist`, so Windows-only titles properly show `[Windows]` and the NotProton button. On the flip side, macOS key checks now ignore empty unpublished depots (no `manifests/public/gid`) and optional extra language packs, stopping false warnings on native macOS titles (including official Intel/Rosetta 2 macOS builds). For newly added games missing from `appinfo.vdf`, MacLua also inspects staged `.manifest` files on disk so Windows manifests are still flagged accurately.
- **UI layout and safe rendering**: fixed wrapping and clipping on the `NotProton` button inside the Managed Games list, escaped dynamic strings (`escapeHtml`) before injecting them into DOM modals/toasts, and ensured `config.vdf` edits leave unrelated Valve entries and escaped strings untouched byte-for-byte.

### Security & reliability

- Enabled strict Clippy lints (`unwrap_used`, `expect_used`, `panic`, `perf`, `all`) and kept the build at zero warnings with `-D warnings`.
- Generated local bridge tokens via OS CSPRNG (`getrandom`, fail-closed) with constant-time comparison (`subtle::ConstantTimeEq`), restricting `?token=` query auth strictly to the SSE `/events` stream.
- Switched secret files, SQLite storage, and `.lua` writes to atomic `0600` temp-file + `fsync` + `rename` writes, and moved LaunchAgent logs to private `0700` files under `~/Library/Logs/MacLua/`.
- Guarded `ensure` and per-app updates with kernel `libc::flock` single-flight locks (`ensure.lock`, `update_<appid>.lock`).
- Added decompression-bomb caps (64 MiB per `VSZa`/Zstd, `VZa`/LZMA, or ZIP manifest; 1 GiB expanded ZIP cap; `VSZa` CRC32 check), `MAX_DEPTH = 64` nesting limits on VDF/KV1 parsers, overflow-checked protobuf/appinfo bounds (`checked_add`), and path traversal + symlink checks across ZIP extraction, `.acf` `installdir`, and Mach-O executable repair.
- Streamed Adler-32 chunk verification via `seek` + `read_exact` so delta downloads and `maclua verify` keep constant memory usage on large games.
- Added 45 automated unit, HTTP/pipeline integration, live Steam parser, and fuzz-regression tests, plus a `cargo-fuzz` harness in `rust/fuzz`.

## [1.0.0] - Initial release (legacy Python + Rust)

- First plug-and-play release built around the Python CLI/bridge (`maclua.py`, `core/*.py`) and a PyO3 Rust helper module.
- Initial in-Steam Store UI injection, "Lua" collection sync, offline `packageinfo.vdf` licensing, and in-place delta updates.
