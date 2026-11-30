//! Standard Steam, SLSsteam, and MacLua paths on macOS.
//!
//! All paths derive from an explicit `MacLuaPaths` root so both production
//! code and isolated tests operate without mutating the user's real home.

use std::path::{Component, Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum PathError {
    #[error("HOME environment variable is not set or empty")]
    HomeNotSet,
    #[error("insecure relative path rejected: {0}")]
    InsecureRelativePath(String),
}

/// Complete set of macOS filesystem paths used by MacLua.
#[derive(Debug, Clone)]
pub struct MacLuaPaths {
    home: PathBuf,
}

impl MacLuaPaths {
    /// Creates paths anchored at an explicit home directory (useful for tests).
    pub fn from_home<P: Into<PathBuf>>(home: P) -> Self {
        Self { home: home.into() }
    }

    /// Creates paths anchored at `$HOME`. Fails closed if `$HOME` is unset or empty
    /// rather than falling back to a shared/world-readable directory.
    pub fn from_env() -> Result<Self, PathError> {
        let home = std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .ok_or(PathError::HomeNotSet)?;
        Ok(Self { home })
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    pub fn maclua_support_dir(&self) -> PathBuf {
        self.home.join("Library/Application Support/MacLua")
    }

    pub fn bin_dir(&self) -> PathBuf {
        self.maclua_support_dir().join("bin")
    }

    pub fn installed_binary(&self) -> PathBuf {
        self.bin_dir().join("maclua")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.home.join("Library/Logs/MacLua")
    }

    pub fn launch_agents_dir(&self) -> PathBuf {
        self.home.join("Library/LaunchAgents")
    }

    pub fn db_path(&self) -> PathBuf {
        self.maclua_support_dir().join("maclua.db")
    }

    pub fn token_path(&self) -> PathBuf {
        self.maclua_support_dir().join("bridge_token")
    }

    pub fn vault_dir(&self) -> PathBuf {
        self.maclua_support_dir().join("vault")
    }

    pub fn config_json_path(&self) -> PathBuf {
        self.maclua_support_dir().join("config.json")
    }

    pub fn settings_json_path(&self) -> PathBuf {
        self.maclua_support_dir().join("settings.json")
    }

    pub fn updates_json_path(&self) -> PathBuf {
        self.maclua_support_dir().join("updates.json")
    }

    pub fn hook_manifest_path(&self) -> PathBuf {
        self.maclua_support_dir().join("hook_manifest.json")
    }

    pub fn collections_cache_path(&self) -> PathBuf {
        self.maclua_support_dir().join("collections_cache.json")
    }

    pub fn ensure_lock_path(&self) -> PathBuf {
        self.maclua_support_dir().join("ensure.lock")
    }

    pub fn update_lock_path(&self, appid: u32) -> PathBuf {
        self.maclua_support_dir()
            .join(format!("update_{appid}.lock"))
    }

    pub fn sls_dir(&self) -> PathBuf {
        self.home.join("Library/Application Support/SLSsteam")
    }

    pub fn sls_cache_dir(&self) -> PathBuf {
        self.sls_dir().join("cache")
    }

    pub fn sls_manifests_dir(&self) -> PathBuf {
        self.sls_dir().join("manifests")
    }

    pub fn managed_state_path(&self) -> PathBuf {
        self.sls_dir().join(".managed.json")
    }

    pub fn steam_root(&self) -> PathBuf {
        self.home.join("Library/Application Support/Steam")
    }

    pub fn steamapps_dir(&self) -> PathBuf {
        self.steam_root().join("steamapps")
    }

    pub fn appmanifest_path(&self, appid: u32) -> PathBuf {
        self.steamapps_dir()
            .join(format!("appmanifest_{appid}.acf"))
    }

    pub fn appcache_dir(&self) -> PathBuf {
        self.steam_root().join("appcache")
    }

    pub fn depotcache_dir(&self) -> PathBuf {
        self.steam_root().join("depotcache")
    }

    pub fn steam_config_dir(&self) -> PathBuf {
        self.steam_root().join("config")
    }

    pub fn stplug_in_dir(&self) -> PathBuf {
        let config_dir = self.steam_config_dir().join("stplug-in");
        if config_dir.exists() {
            return config_dir;
        }
        let common_dir = self.steamapps_dir().join("common/stplug-in");
        if common_dir.exists() {
            return common_dir;
        }
        let root_dir = self.steam_root().join("stplug-in");
        if root_dir.exists() {
            return root_dir;
        }
        config_dir
    }

    pub fn config_vdf_path(&self) -> PathBuf {
        self.steam_config_dir().join("config.vdf")
    }

    pub fn packageinfo_path(&self) -> PathBuf {
        self.appcache_dir().join("packageinfo.vdf")
    }

    pub fn appinfo_path(&self) -> PathBuf {
        self.appcache_dir().join("appinfo.vdf")
    }

    pub fn loginusers_path(&self) -> PathBuf {
        self.steam_config_dir().join("loginusers.vdf")
    }

    /// All candidate locations where Steam on macOS checks `.cef-enable-remote-debugging`.
    pub fn cef_marker_candidates(&self) -> Vec<PathBuf> {
        vec![
            self.steam_root().join(".cef-enable-remote-debugging"),
            self.steam_root()
                .join("Steam.AppBundle/Steam/Contents/MacOS/.cef-enable-remote-debugging"),
            self.home
                .join(".steam/steam/.cef-enable-remote-debugging"),
            PathBuf::from("/Applications/Steam.app/Contents/MacOS/.cef-enable-remote-debugging"),
        ]
    }
}

/// Normalizes a Steam/Windows relative path (`\` -> `/`) and validates that it cannot
/// escape `base` via `..`, root prefixes, or NUL bytes.
pub fn normalize_relative_path(raw: &str) -> Result<PathBuf, PathError> {
    if raw.is_empty() || raw.contains('\0') {
        return Err(PathError::InsecureRelativePath(raw.to_string()));
    }
    let normalized = raw.replace('\\', "/");
    if normalized.starts_with('/') {
        return Err(PathError::InsecureRelativePath(raw.to_string()));
    }

    let mut clean = PathBuf::new();
    for part in normalized.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." || part.contains(':') {
            return Err(PathError::InsecureRelativePath(raw.to_string()));
        }
        clean.push(part);
    }

    if clean.as_os_str().is_empty() {
        return Err(PathError::InsecureRelativePath(raw.to_string()));
    }

    // Double check parsed path components only contain Normal segments.
    for comp in clean.components() {
        if !matches!(comp, Component::Normal(_)) {
            return Err(PathError::InsecureRelativePath(raw.to_string()));
        }
    }

    Ok(clean)
}

/// Safely joins an untrusted relative path (`installdir` or manifest entry) under `base`.
pub fn safe_join_relative(base: &Path, untrusted_rel: &str) -> Result<PathBuf, PathError> {
    let rel = normalize_relative_path(untrusted_rel)?;
    Ok(base.join(rel))
}

/// Convenience helper returning default paths from `$HOME`.
pub fn default_paths() -> Result<MacLuaPaths, PathError> {
    MacLuaPaths::from_env()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_relative_path_accepts_normal_and_windows_separators() {
        assert_eq!(
            normalize_relative_path(r"Contents\MacOS\Game").unwrap(),
            PathBuf::from("Contents/MacOS/Game")
        );
        assert_eq!(
            normalize_relative_path("./data//file.bin").unwrap(),
            PathBuf::from("data/file.bin")
        );
    }

    #[test]
    fn normalize_relative_path_rejects_traversal_and_absolute_paths() {
        assert!(normalize_relative_path("../etc/passwd").is_err());
        assert!(normalize_relative_path("a/../../b").is_err());
        assert!(normalize_relative_path("/etc/passwd").is_err());
        assert!(normalize_relative_path(r"\Windows\System32").is_err());
        assert!(normalize_relative_path("C:\\evil").is_err());
        assert!(normalize_relative_path("bad\0name").is_err());
        assert!(normalize_relative_path("").is_err());
        assert!(normalize_relative_path(".").is_err());
    }
}
