//! External NotProton & Windows-on-macOS compatibility orchestration.
//!
//! ## License Boundary
//! [NotProton](https://github.com/NotProtonNot/NotProton) is licensed under **GPLv3**
//! (with Valve Steamworks SDK / BSD-3-Clause / LGPLv2 components). MacLua is **MIT**.
//! Therefore MacLua **never vendors or embeds** NotProton source code or binaries:
//! it strictly detects, installs (from official upstream GitHub Releases), launches,
//! and configures Steam's `CompatToolMapping` externally on behalf of the user.
//!
//! When CrossOver (required by NotProton) is not installed, MacLua transparently
//! detects and recommends free, open-source macOS Windows-compatibility alternatives
//! (Kegworks / Sikarugir, Whisky, Heroic, Mythic, Homebrew Wine) as well as related
//! community projects credited in NotProton's README (Kaon, Neutron).

use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::engine::depotkeys;
use crate::util::paths::MacLuaPaths;

pub const NOTPROTON_REPO_URL: &str = "https://github.com/NotProtonNot/NotProton";
pub const NOTPROTON_LATEST_ZIP_URL: &str =
    "https://github.com/NotProtonNot/NotProton/releases/latest/download/NotProton.zip";
pub const NOTPROTON_BREW_CASK: &str = "notprotonnot/notproton/notproton";
pub const MAX_NOTPROTON_ZIP_BYTES: usize = 128 * 1024 * 1024;

pub const LICENSE_NOTICE: &str = "NotProton è un companion open-source esterno con licenza GPLv3 + Valve Steamworks SDK License (non incluso nel codice MIT di MacLua). MacLua lo scarica dalle release ufficiali e configura Steam automaticamente.";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HardwareProfile {
    pub arch: String,
    pub is_apple_silicon: bool,
    pub chip: String,
    pub ram_gb: u64,
    pub macos_version: String,
    pub macos_major: u32,
    pub supports_rosetta: bool,
    pub supports_fex: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CrossOverInfo {
    pub installed: bool,
    pub path: Option<String>,
    pub version: Option<String>,
    pub build: Option<String>,
    pub is_preview: bool,
    pub is_fex_build: bool,
    pub notproton_supported: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotProtonTool {
    pub name: String,
    pub build: String,
    pub flavor: String,
    pub display: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FreeAlternative {
    pub id: String,
    pub name: String,
    pub installed: bool,
    pub path: Option<String>,
    pub url: String,
    pub category: String,
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotProtonStatus {
    pub hardware: HardwareProfile,
    pub notproton_installed: bool,
    pub notproton_app_path: Option<String>,
    pub notproton_deployed: bool,
    pub registered_tools: Vec<NotProtonTool>,
    pub recommended_tool: Option<String>,
    pub recommended_flavor: String,
    pub recommended_reason: String,
    pub crossover: CrossOverInfo,
    pub free_alternatives: Vec<FreeAlternative>,
    pub detected_free_alternatives: Vec<String>,
    pub mode: String,
    pub license_notice: String,
    pub repo_url: String,
    pub brew_command: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallNotProtonReport {
    pub ok: bool,
    pub already_installed: bool,
    pub app_path: String,
    pub launched: bool,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigureCompatReport {
    pub ok: bool,
    pub appid: u32,
    pub tool_name: String,
    pub flavor: String,
    pub config_vdf_updated: bool,
    pub notproton_installed: bool,
    pub notproton_deployed: bool,
    pub crossover_installed: bool,
    pub restart_required: bool,
    pub needs_notproton_app_setup: bool,
    pub message: String,
}

#[derive(Debug, thiserror::Error)]
pub enum NotProtonError {
    #[error("richiesta di rete fallita: {0}")]
    Network(#[from] reqwest::Error),
    #[error("errore I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("errore archivio NotProton.zip: {0}")]
    Zip(String),
    #[error("errore configurazione Steam config.vdf: {0}")]
    ConfigVdf(#[from] depotkeys::DepotKeyError),
    #[error("{0}")]
    Unavailable(String),
}

fn run_cmd_stdout(program: &str, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(program).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

/// Detects the current Mac hardware (chip, architecture, RAM) and macOS version
/// to select the optimal NotProton flavor (Rosetta vs FEX).
pub fn detect_hardware() -> HardwareProfile {
    let arch = std::env::consts::ARCH.to_string();
    let is_apple_silicon = arch == "aarch64" || arch == "arm64";

    #[cfg(target_os = "macos")]
    let chip = run_cmd_stdout("/usr/sbin/sysctl", &["-n", "machdep.cpu.brand_string"])
        .unwrap_or_else(|| {
            if is_apple_silicon {
                "Apple Silicon".into()
            } else {
                "Intel Mac".into()
            }
        });
    #[cfg(not(target_os = "macos"))]
    let chip = format!("Host ({arch})");

    #[cfg(target_os = "macos")]
    let ram_gb = run_cmd_stdout("/usr/sbin/sysctl", &["-n", "hw.memsize"])
        .and_then(|s| s.parse::<u64>().ok())
        .map(|bytes| bytes / (1024 * 1024 * 1024))
        .unwrap_or(0);
    #[cfg(not(target_os = "macos"))]
    let ram_gb = 0u64;

    #[cfg(target_os = "macos")]
    let macos_version = run_cmd_stdout("/usr/bin/sw_vers", &["-productVersion"])
        .unwrap_or_else(|| "0.0".into());
    #[cfg(not(target_os = "macos"))]
    let macos_version = "0.0".to_string();

    let macos_major = macos_version
        .split('.')
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);

    // Per NotProton SupportedRunner.swift:
    // - Rosetta works on Apple Silicon macOS 15+ (Sequoia and newer)
    // - FEX requires Apple Silicon macOS 26+ (Tahoe and newer)
    let supports_rosetta = is_apple_silicon && macos_major >= 15;
    let supports_fex = is_apple_silicon && macos_major >= 26;

    HardwareProfile {
        arch,
        is_apple_silicon,
        chip,
        ram_gb,
        macos_version,
        macos_major,
        supports_rosetta,
        supports_fex,
    }
}

fn read_plist_json(plist_path: &Path) -> Option<Value> {
    if !plist_path.is_file() {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("/usr/bin/plutil")
            .args(["-convert", "json", "-o", "-", "--"])
            .arg(plist_path)
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        serde_json::from_slice(&out.stdout).ok()
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = plist_path;
        None
    }
}

fn parse_version_tuple(v: &str) -> (u32, u32) {
    let mut parts = v.split('.').filter_map(|p| p.parse::<u32>().ok());
    let major = parts.next().unwrap_or(0);
    let minor = parts.next().unwrap_or(0);
    (major, minor)
}

/// Inspects a CrossOver `.app` bundle (supports both CrossOver and CrossOver Preview).
pub fn inspect_crossover_bundle(app_path: &Path) -> Option<CrossOverInfo> {
    if !app_path.is_dir() {
        return None;
    }
    let plist_path = app_path.join("Contents/Info.plist");
    let plist = read_plist_json(&plist_path);
    let short_ver = plist
        .as_ref()
        .and_then(|v| v.get("CFBundleShortVersionString"))
        .and_then(|v| v.as_str())
        .map(String::from);
    let build_ver = plist
        .as_ref()
        .and_then(|v| v.get("CFBundleVersion"))
        .and_then(|v| v.as_str())
        .map(String::from);
    let bundle_name = plist
        .as_ref()
        .and_then(|v| v.get("CFBundleName"))
        .and_then(|v| v.as_str())
        .unwrap_or("");

    let fname = app_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let is_preview = fname.to_ascii_lowercase().contains("preview")
        || bundle_name.to_ascii_lowercase().contains("preview")
        || short_ver
            .as_deref()
            .is_some_and(|v| v.starts_with("2026") || v.starts_with("2027"));

    // CrossOver ARM64/FEX builds include aarch64-unix wine libs
    let is_fex_build = app_path
        .join("Contents/SharedSupport/CrossOver/lib/wine/aarch64-unix")
        .is_dir()
        || app_path
            .join("Contents/SharedSupport/CrossOver/lib64/wine/aarch64-unix")
            .is_dir();

    // NotProton supports CrossOver 26.3+ or CrossOver Preview 20260821+ (bundleVersion 27.x+)
    let notproton_supported = if is_preview {
        true
    } else {
        let ver_str = short_ver
            .as_deref()
            .or(build_ver.as_deref())
            .unwrap_or("0.0");
        let (maj, min) = parse_version_tuple(ver_str);
        maj > 26 || (maj == 26 && min >= 3)
    };

    Some(CrossOverInfo {
        installed: true,
        path: Some(app_path.to_string_lossy().into_owned()),
        version: short_ver,
        build: build_ver,
        is_preview,
        is_fex_build,
        notproton_supported,
    })
}

/// Scans `/Applications` and `~/Applications` for CrossOver (preferring supported Preview/FEX builds).
pub fn detect_crossover(paths: &MacLuaPaths) -> CrossOverInfo {
    let search_dirs = [
        PathBuf::from("/Applications"),
        paths.home().join("Applications"),
    ];

    let mut found: Vec<CrossOverInfo> = Vec::new();
    for dir in &search_dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let lower = name.to_ascii_lowercase();
            if lower.starts_with("crossover") && lower.ends_with(".app") {
                if let Some(info) = inspect_crossover_bundle(&entry.path()) {
                    found.push(info);
                }
            }
        }
    }

    found.sort_by_key(|a| {
        std::cmp::Reverse((a.notproton_supported, a.is_fex_build, a.is_preview))
    });
    found.into_iter().next().unwrap_or_default()
}

/// Parses NotProton's tab-separated `tools` file (`name\tbuild\tflavor\tdisplay`).
pub fn parse_notproton_tools_file(content: &str) -> Vec<NotProtonTool> {
    let mut tools = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parts: Vec<&str> = trimmed.split('\t').collect();
        if parts.len() < 4 {
            continue;
        }
        let name = parts[0].trim();
        let build = parts[1].trim();
        let flavor = parts[2].trim();
        let display = parts[3].trim();
        if name.is_empty() || !matches!(flavor, "rosetta" | "fex") {
            continue;
        }
        if !tools.iter().any(|t: &NotProtonTool| t.name == name) {
            tools.push(NotProtonTool {
                name: name.to_string(),
                build: build.to_string(),
                flavor: flavor.to_string(),
                display: display.to_string(),
            });
        }
    }
    tools
}

fn find_notproton_app(paths: &MacLuaPaths) -> Option<PathBuf> {
    let candidates = [
        PathBuf::from("/Applications/NotProton.app"),
        paths.home().join("Applications/NotProton.app"),
    ];
    candidates.into_iter().find(|p| p.is_dir())
}

fn notproton_support_dir(paths: &MacLuaPaths) -> PathBuf {
    paths.home().join("Library/Application Support/notproton")
}

/// Picks the optimal NotProton tool given registered tools, hardware profile, and user preference.
/// Follows NotProton's official guidance: Rosetta is recommended by default for broadest game
/// compatibility, while FEX is selected when `prefer_fex` is true and the Mac runs macOS 26+ on Apple Silicon.
pub fn select_recommended_tool(
    tools: &[NotProtonTool],
    hw: &HardwareProfile,
    crossover: &CrossOverInfo,
    prefer_fex: bool,
) -> (Option<String>, String, String) {
    if !hw.is_apple_silicon {
        return (
            None,
            "none".into(),
            format!(
                "Mac Intel ({}) rilevato: NotProton è progettato per Apple Silicon. Usa CrossOver diretto oppure un'alternativa gratuita (Kegworks / Wine).",
                hw.chip
            ),
        );
    }

    let want_fex = prefer_fex && hw.supports_fex;
    let preferred_flavor = if want_fex { "fex" } else { "rosetta" };

    // First look among actually deployed NotProton tools
    if let Some(exact) = tools.iter().find(|t| t.flavor == preferred_flavor) {
        let reason = if want_fex {
            format!(
                "{} (macOS {}) supporta FEX nativo ARM64: selezionato '{}' per massime prestazioni.",
                hw.chip, hw.macos_version, exact.display
            )
        } else {
            format!(
                "{} (macOS {}): selezionato '{}' (Rosetta consigliato da NotProton per la massima compatibilità).",
                hw.chip, hw.macos_version, exact.display
            )
        };
        return (Some(exact.name.clone()), exact.flavor.clone(), reason);
    }

    if let Some(any_tool) = tools.first() {
        return (
            Some(any_tool.name.clone()),
            any_tool.flavor.clone(),
            format!(
                "{} (macOS {}): selezionato tool NotProton installato '{}'.",
                hw.chip, hw.macos_version, any_tool.display
            ),
        );
    }

    // No registered tools yet: compute the expected tool flavor for this hardware + CrossOver
    if !hw.supports_rosetta {
        return (
            None,
            "none".into(),
            format!(
                "macOS {} rilevato: NotProton richiede macOS 15+ (Sequoia) per Rosetta o macOS 26+ (Tahoe) per FEX.",
                hw.macos_version
            ),
        );
    }

    let predicted_tool = if crossover.is_fex_build || hw.supports_fex {
        if want_fex {
            "notproton-fex"
        } else {
            "notproton-fex-rosetta"
        }
    } else if crossover.is_preview {
        "notproton-preview"
    } else {
        "notproton-26.3"
    };

    let reason = if hw.supports_fex {
        format!(
            "{} ({} GB RAM, macOS {}) supporta sia Rosetta che FEX: configurazione consigliata '{}'.",
            hw.chip, hw.ram_gb, hw.macos_version, preferred_flavor
        )
    } else {
        format!(
            "{} ({} GB RAM, macOS {}): configurazione ottimale Rosetta (FEX richiede macOS 26+).",
            hw.chip, hw.ram_gb, hw.macos_version
        )
    };

    (
        Some(predicted_tool.to_string()),
        preferred_flavor.to_string(),
        reason,
    )
}

fn find_app_in_standard_dirs(paths: &MacLuaPaths, names: &[&str]) -> Option<String> {
    let dirs = [
        PathBuf::from("/Applications"),
        paths.home().join("Applications"),
    ];
    for dir in &dirs {
        for name in names {
            let cand = dir.join(name);
            if cand.is_dir() {
                return Some(cand.to_string_lossy().into_owned());
            }
        }
    }
    None
}

fn find_binary_in_paths(bin_names: &[&str]) -> Option<String> {
    let dirs = ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"];
    for dir in dirs {
        for bin in bin_names {
            let p = Path::new(dir).join(bin);
            if p.is_file() {
                return Some(p.to_string_lossy().into_owned());
            }
        }
    }
    None
}

/// Detects free open-source Windows-on-macOS alternatives and related community projects
/// (including projects referenced in NotProton's README: Kaon and Neutron).
pub fn detect_free_alternatives(paths: &MacLuaPaths) -> Vec<FreeAlternative> {
    let kegworks_path = find_app_in_standard_dirs(
        paths,
        &[
            "Kegworks Winery.app",
            "Sikarugir.app",
            "Sikarugir Creator.app",
            "Wineskin Winery.app",
        ],
    );
    let whisky_path = find_app_in_standard_dirs(paths, &["Whisky.app"]);
    let heroic_path = find_app_in_standard_dirs(paths, &["Heroic.app", "Heroic Games Launcher.app"]);
    let mythic_path = find_app_in_standard_dirs(paths, &["Mythic.app"]);
    let wine_path = find_binary_in_paths(&["wine64", "wine"]);

    vec![
        FreeAlternative {
            id: "kegworks".into(),
            name: "Kegworks / Sikarugir".into(),
            installed: kegworks_path.is_some(),
            path: kegworks_path,
            url: "https://github.com/Sikarugir-App/Sikarugir".into(),
            category: "free_wrapper".into(),
            description: "Alternativa 100% gratuita e open-source basata su Wine + Apple GPTK/D3DMetal (senza CrossOver).".into(),
        },
        FreeAlternative {
            id: "whisky".into(),
            name: "Whisky".into(),
            installed: whisky_path.is_some(),
            path: whisky_path,
            url: "https://github.com/Whisky-App/Whisky".into(),
            category: "free_wrapper".into(),
            description: "Wrapper gratuito open-source con interfaccia macOS nativa e Apple Game Porting Toolkit.".into(),
        },
        FreeAlternative {
            id: "heroic".into(),
            name: "Heroic Games Launcher".into(),
            installed: heroic_path.is_some(),
            path: heroic_path,
            url: "https://heroicgameslauncher.com".into(),
            category: "free_launcher".into(),
            description: "Launcher gratuito open-source con supporto Wine/GPTK integrato per giochi Windows.".into(),
        },
        FreeAlternative {
            id: "mythic".into(),
            name: "Mythic".into(),
            installed: mythic_path.is_some(),
            path: mythic_path,
            url: "https://getmythic.app".into(),
            category: "free_launcher".into(),
            description: "Launcher macOS gratuito open-source basato su Apple Game Porting Toolkit.".into(),
        },
        FreeAlternative {
            id: "wine".into(),
            name: "Wine (Homebrew)".into(),
            installed: wine_path.is_some(),
            path: wine_path,
            url: "https://www.winehq.org".into(),
            category: "free_runtime".into(),
            description: "Runtime Wine gratuito da terminale (`brew install --cask wine-stable`).".into(),
        },
        FreeAlternative {
            id: "kaon".into(),
            name: "Kaon (citato in NotProton)".into(),
            installed: false,
            path: None,
            url: "https://github.com/natbro/kaon".into(),
            category: "related_steam_play".into(),
            description: "Progetto open-source citato nel README di NotProton con obiettivi simili per Steam Play su macOS.".into(),
        },
        FreeAlternative {
            id: "neutron".into(),
            name: "Neutron (citato in NotProton)".into(),
            installed: false,
            path: None,
            url: "https://github.com/mont127/Neutron".into(),
            category: "related_steam_play".into(),
            description: "Progetto open-source alternativo citato nel README di NotProton per eseguire titoli Windows da Steam su macOS.".into(),
        },
    ]
}

/// Computes the complete hardware + NotProton + CrossOver + free alternatives diagnostic snapshot.
pub fn detect_status(paths: &MacLuaPaths, prefer_fex: bool) -> NotProtonStatus {
    let hardware = detect_hardware();
    let crossover = detect_crossover(paths);
    let app_path = find_notproton_app(paths);
    let notproton_installed = app_path.is_some();

    let support = notproton_support_dir(paths);
    let tools_file = support.join("tools");
    let mut registered_tools = fs::read_to_string(&tools_file)
        .map(|s| parse_notproton_tools_file(&s))
        .unwrap_or_default();

    // Also scan Steam's compatibilitytools.d for any deployed notproton-* directories
    let compat_dir = paths.steam_root().join("compatibilitytools.d");
    let mut compat_dir_has_notproton = false;
    if let Ok(entries) = fs::read_dir(&compat_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("notproton") && entry.path().is_dir() {
                compat_dir_has_notproton = true;
                if !registered_tools.iter().any(|t| t.name == name) {
                    let flavor = if name.contains("fex") && !name.contains("rosetta") {
                        "fex"
                    } else {
                        "rosetta"
                    };
                    registered_tools.push(NotProtonTool {
                        name: name.clone(),
                        build: "detected".into(),
                        flavor: flavor.into(),
                        display: name,
                    });
                }
            }
        }
    }

    let bundles_file = support.join("notproton-steam-bundles.json");
    let notproton_deployed = !registered_tools.is_empty()
        || compat_dir_has_notproton
        || bundles_file.is_file()
        || support.join("notproton.dylib").is_file();

    let (recommended_tool, recommended_flavor, recommended_reason) =
        select_recommended_tool(&registered_tools, &hardware, &crossover, prefer_fex);

    let free_alternatives = detect_free_alternatives(paths);
    let detected_free_alternatives: Vec<String> = free_alternatives
        .iter()
        .filter(|a| a.installed)
        .map(|a| a.name.clone())
        .collect();

    let mode = if notproton_deployed && crossover.installed {
        "notproton_ready"
    } else if notproton_installed && crossover.installed {
        "notproton_needs_setup"
    } else if crossover.installed {
        "crossover_ready_install_notproton"
    } else if !detected_free_alternatives.is_empty() {
        "free_alternative_available"
    } else {
        "needs_runner"
    }
    .to_string();

    NotProtonStatus {
        hardware,
        notproton_installed,
        notproton_app_path: app_path.map(|p| p.to_string_lossy().into_owned()),
        notproton_deployed,
        registered_tools,
        recommended_tool,
        recommended_flavor,
        recommended_reason,
        crossover,
        free_alternatives,
        detected_free_alternatives,
        mode,
        license_notice: LICENSE_NOTICE.to_string(),
        repo_url: NOTPROTON_REPO_URL.to_string(),
        brew_command: format!("brew install --cask {NOTPROTON_BREW_CASK}"),
    }
}

/// Opens `NotProton.app` via macOS `/usr/bin/open`.
pub fn launch_notproton(app_path: Option<&str>) -> bool {
    #[cfg(target_os = "macos")]
    {
        let mut cmd = std::process::Command::new("/usr/bin/open");
        if let Some(p) = app_path {
            cmd.arg(p);
        } else {
            cmd.args(["-a", "NotProton"]);
        }
        cmd.stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app_path;
        false
    }
}

/// Safely opens one of the allowlisted official project URLs in the default browser.
pub fn open_known_url(target_id: &str) -> Option<String> {
    let url = match target_id.trim().to_ascii_lowercase().as_str() {
        "notproton" => NOTPROTON_REPO_URL,
        "crossover" => "https://www.codeweavers.com/crossover",
        "crossover_preview" => "https://www.codeweavers.com/preview",
        "kegworks" | "sikarugir" => "https://github.com/Sikarugir-App/Sikarugir",
        "whisky" => "https://github.com/Whisky-App/Whisky",
        "heroic" => "https://heroicgameslauncher.com",
        "mythic" => "https://getmythic.app",
        "wine" => "https://www.winehq.org",
        "kaon" => "https://github.com/natbro/kaon",
        "neutron" => "https://github.com/mont127/Neutron",
        _ => return None,
    };

    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("/usr/bin/open")
            .arg(url)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }

    Some(url.to_string())
}

/// Downloads and installs the official upstream `NotProton.app` release into `~/Applications/NotProton.app`
/// (preserving code signatures via `ditto -xk` after verifying ZIP entries against path traversal).
/// Does NOT bundle NotProton inside MacLua, keeping strict MIT / GPLv3 license separation.
pub async fn install_notproton(
    client: &reqwest::Client,
    paths: &MacLuaPaths,
    launch_after: bool,
) -> Result<InstallNotProtonReport, NotProtonError> {
    if let Some(existing) = find_notproton_app(paths) {
        let path_str = existing.to_string_lossy().into_owned();
        let launched = if launch_after {
            launch_notproton(Some(&path_str))
        } else {
            false
        };
        return Ok(InstallNotProtonReport {
            ok: true,
            already_installed: true,
            app_path: path_str,
            launched,
            message: "NotProton.app è già installato su questo Mac.".into(),
        });
    }

    let mut res = client
        .get(NOTPROTON_LATEST_ZIP_URL)
        .header("User-Agent", "MacLua/1.0")
        .timeout(Duration::from_secs(60))
        .send()
        .await?;

    if !res.status().is_success() {
        return Err(NotProtonError::Unavailable(format!(
            "Download ufficiale NotProton fallito (HTTP {})",
            res.status()
        )));
    }
    if let Some(len) = res.content_length() {
        if len as usize > MAX_NOTPROTON_ZIP_BYTES {
            return Err(NotProtonError::Zip(format!(
                "NotProton.zip supera il limite di sicurezza ({len} byte)"
            )));
        }
    }

    let mut bytes = Vec::new();
    while let Some(chunk) = res.chunk().await? {
        if bytes.len().saturating_add(chunk.len()) > MAX_NOTPROTON_ZIP_BYTES {
            return Err(NotProtonError::Zip(
                "NotProton.zip supera il limite massimo di 128 MB".into(),
            ));
        }
        bytes.extend_from_slice(&chunk);
    }

    // Validate every ZIP entry before extraction (prevent Zip Slip)
    {
        let mut archive = zip::ZipArchive::new(Cursor::new(&bytes))
            .map_err(|e| NotProtonError::Zip(e.to_string()))?;
        let mut has_app_bundle = false;
        for i in 0..archive.len() {
            let entry = archive
                .by_index(i)
                .map_err(|e| NotProtonError::Zip(e.to_string()))?;
            let norm = entry.name().replace('\\', "/");
            if norm.starts_with('/') || norm.split('/').any(|p| p == "..") {
                return Err(NotProtonError::Zip(format!(
                    "percorso non sicuro in NotProton.zip: {norm}"
                )));
            }
            if norm.starts_with("NotProton.app/") {
                has_app_bundle = true;
            }
        }
        if !has_app_bundle {
            return Err(NotProtonError::Zip(
                "NotProton.app non trovato dentro l'archivio ufficiale".into(),
            ));
        }
    }

    let mut rnd = [0u8; 6];
    let _ = getrandom::getrandom(&mut rnd);
    let staging_dir = std::env::temp_dir().join(format!("maclua_notproton_{}", hex::encode(rnd)));
    fs::create_dir_all(&staging_dir)?;
    let zip_path = staging_dir.join("NotProton.zip");
    fs::write(&zip_path, &bytes)?;

    let extract_dir = staging_dir.join("extracted");
    fs::create_dir_all(&extract_dir)?;

    #[cfg(target_os = "macos")]
    {
        let status = tokio::process::Command::new("/usr/bin/ditto")
            .args(["-xk", "--"])
            .arg(&zip_path)
            .arg(&extract_dir)
            .status()
            .await?;
        if !status.success() {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(NotProtonError::Zip(
                "Estrazione ditto di NotProton.zip fallita".into(),
            ));
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(NotProtonError::Unavailable(
            "Installazione NotProton.app supportata solo su macOS".into(),
        ));
    }

    let extracted_app = extract_dir.join("NotProton.app");
    if !extracted_app.is_dir() {
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(NotProtonError::Zip(
            "NotProton.app non presente dopo l'estrazione".into(),
        ));
    }

    let user_apps = paths.home().join("Applications");
    fs::create_dir_all(&user_apps)?;
    let target_app = user_apps.join("NotProton.app");
    if target_app.exists() {
        let _ = fs::remove_dir_all(&target_app);
    }

    // Move atomically if same volume, otherwise copy with ditto
    if fs::rename(&extracted_app, &target_app).is_err() {
        #[cfg(target_os = "macos")]
        {
            let cp = tokio::process::Command::new("/usr/bin/ditto")
                .arg("--")
                .arg(&extracted_app)
                .arg(&target_app)
                .status()
                .await?;
            if !cp.success() {
                let _ = fs::remove_dir_all(&staging_dir);
                return Err(NotProtonError::Io(std::io::Error::other(
                    "Copia di NotProton.app in ~/Applications fallita",
                )));
            }
        }
    }

    let _ = fs::remove_dir_all(&staging_dir);
    let path_str = target_app.to_string_lossy().into_owned();
    let launched = if launch_after {
        launch_notproton(Some(&path_str))
    } else {
        false
    };

    Ok(InstallNotProtonReport {
        ok: true,
        already_installed: false,
        app_path: path_str,
        launched,
        message:
            "NotProton.app installato in ~/Applications. Completa l'attivazione del runner CrossOver in NotProton e riavvia Steam."
                .into(),
    })
}

/// Automatically configures Steam's `CompatToolMapping` in `config.vdf` for `appid`
/// using the hardware-optimal NotProton compatibility tool.
pub fn configure_game_compat(
    paths: &MacLuaPaths,
    appid: u32,
    tool_override: Option<&str>,
    prefer_fex: bool,
) -> Result<ConfigureCompatReport, NotProtonError> {
    let status = detect_status(paths, prefer_fex);

    let chosen_tool = tool_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .or_else(|| status.recommended_tool.clone())
        .ok_or_else(|| {
            NotProtonError::Unavailable(status.recommended_reason.clone())
        })?;

    let updated = depotkeys::set_compat_tool_mapping(
        paths.config_vdf_path(),
        appid,
        &chosen_tool,
        true,
    )?;

    let needs_setup = !status.notproton_deployed;
    if needs_setup && status.notproton_installed {
        let _ = launch_notproton(status.notproton_app_path.as_deref());
    }

    let message = if status.notproton_deployed {
        format!(
            "CompatToolMapping impostato su '{chosen_tool}' ({}) per app {appid}. Riavvia Steam per scaricare e avviare il gioco Windows con NotProton.",
            status.recommended_flavor
        )
    } else if status.notproton_installed {
        format!(
            "CompatToolMapping impostato su '{chosen_tool}' per app {appid}. Apri NotProton per completare la patch del runner CrossOver, poi riavvia Steam."
        )
    } else {
        format!(
            "CompatToolMapping preparato su '{chosen_tool}' per app {appid}. Installa NotProton (GPLv3) con CrossOver 26.3 / Preview per attivare Steam Play su macOS."
        )
    };

    Ok(ConfigureCompatReport {
        ok: true,
        appid,
        tool_name: chosen_tool,
        flavor: status.recommended_flavor,
        config_vdf_updated: updated,
        notproton_installed: status.notproton_installed,
        notproton_deployed: status.notproton_deployed,
        crossover_installed: status.crossover.installed,
        restart_required: true,
        needs_notproton_app_setup: needs_setup,
        message,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_notproton_tools_parses_tab_separated_entries() {
        let sample = "\
notproton-fex-41303\t27.0.0.41303-fex\tfex\tCrossOver 2026 11 11-ARM64 - FEX\n\
notproton-fex-rosetta-41303\t27.0.0.41303-fex\trosetta\tCrossOver 2026 11 11-ARM64 - Rosetta\n\
invalid_line\n";
        let parsed = parse_notproton_tools_file(sample);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].name, "notproton-fex-41303");
        assert_eq!(parsed[0].flavor, "fex");
        assert_eq!(parsed[1].name, "notproton-fex-rosetta-41303");
        assert_eq!(parsed[1].flavor, "rosetta");
    }

    #[test]
    fn select_recommended_tool_respects_hardware_and_rosetta_default() {
        let tools = vec![
            NotProtonTool {
                name: "notproton-fex-41303".into(),
                build: "27.0.0.41303-fex".into(),
                flavor: "fex".into(),
                display: "CrossOver ARM64 - FEX".into(),
            },
            NotProtonTool {
                name: "notproton-fex-rosetta-41303".into(),
                build: "27.0.0.41303-fex".into(),
                flavor: "rosetta".into(),
                display: "CrossOver ARM64 - Rosetta".into(),
            },
        ];
        let hw_tahoe = HardwareProfile {
            arch: "aarch64".into(),
            is_apple_silicon: true,
            chip: "Apple M4".into(),
            ram_gb: 24,
            macos_version: "26.1".into(),
            macos_major: 26,
            supports_rosetta: true,
            supports_fex: true,
        };
        let cx = CrossOverInfo {
            installed: true,
            is_preview: true,
            is_fex_build: true,
            notproton_supported: true,
            ..Default::default()
        };

        // Default recommends Rosetta per NotProton README
        let (tool_def, flavor_def, _) = select_recommended_tool(&tools, &hw_tahoe, &cx, false);
        assert_eq!(tool_def.as_deref(), Some("notproton-fex-rosetta-41303"));
        assert_eq!(flavor_def, "rosetta");

        // Explicit prefer_fex picks FEX on macOS 26+
        let (tool_fex, flavor_fex, _) = select_recommended_tool(&tools, &hw_tahoe, &cx, true);
        assert_eq!(tool_fex.as_deref(), Some("notproton-fex-41303"));
        assert_eq!(flavor_fex, "fex");

        // On Sequoia (macOS 15), even prefer_fex stays on Rosetta
        let hw_seq = HardwareProfile {
            macos_version: "15.4".into(),
            macos_major: 15,
            supports_fex: false,
            ..hw_tahoe
        };
        let (tool_seq, flavor_seq, _) = select_recommended_tool(&tools, &hw_seq, &cx, true);
        assert_eq!(tool_seq.as_deref(), Some("notproton-fex-rosetta-41303"));
        assert_eq!(flavor_seq, "rosetta");
    }
}
