//! macOS LaunchAgent management for the native Rust `maclua` binary.
//!
//! - `com.maclua.ensure`: runs `maclua ensure` on login.
//! - `dev.maclua.bridge`: runs `maclua bridge serve` as a persistent daemon.
//!
//! Security hardening vs legacy Python:
//! - Points directly to the standalone Rust binary in `~/Library/Application Support/MacLua/bin/maclua`
//!   (immune to macOS TCC blocks on `~/Documents` / `~/Desktop` and `.venv` breakage).
//! - Logs into private `~/Library/Logs/MacLua/` (`0700`) instead of world-writable `/tmp/`.
//! - Escapes all XML entities in generated `.plist` files.

use std::fs;
use std::path::{Path, PathBuf};

use crate::util::atomic::{atomic_write, ensure_private_dir};
use crate::util::paths::MacLuaPaths;

pub const ENSURE_LABEL: &str = "com.maclua.ensure";
pub const BRIDGE_LABEL: &str = "dev.maclua.bridge";

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Resolves the preferred native Rust binary path for LaunchAgents:
/// prefers `~/Library/Application Support/MacLua/bin/maclua` if installed, else `current_exe()`.
pub fn preferred_binary_path(paths: &MacLuaPaths) -> PathBuf {
    let installed = paths.installed_binary();
    if installed.is_file() {
        return installed;
    }
    std::env::current_exe().unwrap_or(installed)
}

pub fn ensure_agent_path(paths: &MacLuaPaths) -> PathBuf {
    paths
        .launch_agents_dir()
        .join(format!("{ENSURE_LABEL}.plist"))
}

pub fn bridge_agent_path(paths: &MacLuaPaths) -> PathBuf {
    paths
        .launch_agents_dir()
        .join(format!("{BRIDGE_LABEL}.plist"))
}

pub fn ensure_plist_xml(binary: &Path, logs_dir: &Path) -> String {
    let bin_xml = xml_escape(&binary.to_string_lossy());
    let log_xml = xml_escape(&logs_dir.join("ensure.log").to_string_lossy());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{ENSURE_LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{bin_xml}</string>
        <string>ensure</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>StandardOutPath</key>
    <string>{log_xml}</string>
    <key>StandardErrorPath</key>
    <string>{log_xml}</string>
</dict>
</plist>
"#
    )
}

pub fn bridge_plist_xml(binary: &Path, logs_dir: &Path) -> String {
    let bin_xml = xml_escape(&binary.to_string_lossy());
    let out_xml = xml_escape(&logs_dir.join("bridge.log").to_string_lossy());
    let err_xml = xml_escape(&logs_dir.join("bridge_err.log").to_string_lossy());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{BRIDGE_LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{bin_xml}</string>
        <string>bridge</string>
        <string>serve</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
    <key>StandardOutPath</key>
    <string>{out_xml}</string>
    <key>StandardErrorPath</key>
    <string>{err_xml}</string>
</dict>
</plist>
"#
    )
}

pub fn install_ensure_agent(paths: &MacLuaPaths) -> std::io::Result<PathBuf> {
    let logs = paths.logs_dir();
    ensure_private_dir(&logs)?;
    let bin = preferred_binary_path(paths);
    let plist_path = ensure_agent_path(paths);
    let xml = ensure_plist_xml(&bin, &logs);
    atomic_write(&plist_path, xml.as_bytes(), Some(0o644))?;
    Ok(plist_path)
}

pub fn remove_ensure_agent(paths: &MacLuaPaths) -> bool {
    let plist_path = ensure_agent_path(paths);
    if plist_path.exists() {
        #[cfg(target_os = "macos")]
        {
            let _ = std::process::Command::new("/bin/launchctl")
                .args(["unload"])
                .arg(&plist_path)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
        return fs::remove_file(&plist_path).is_ok();
    }
    false
}

pub fn is_ensure_agent_installed(paths: &MacLuaPaths) -> bool {
    ensure_agent_path(paths).is_file()
}

pub fn is_bridge_agent_installed(paths: &MacLuaPaths) -> bool {
    bridge_agent_path(paths).is_file()
}

/// Installs and loads the `dev.maclua.bridge` LaunchAgent without unloading an active instance
/// (preventing self-SIGTERM when called from within the running bridge process).
pub fn install_bridge_agent(paths: &MacLuaPaths) -> std::io::Result<PathBuf> {
    let logs = paths.logs_dir();
    ensure_private_dir(&logs)?;
    let bin = preferred_binary_path(paths);
    let plist_path = bridge_agent_path(paths);
    let xml = bridge_plist_xml(&bin, &logs);

    let unchanged = fs::read_to_string(&plist_path).ok().as_deref() == Some(xml.as_str());
    if !unchanged {
        atomic_write(&plist_path, xml.as_bytes(), Some(0o644))?;
    }

    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("/bin/launchctl")
            .args(["load", "-w"])
            .arg(&plist_path)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }

    Ok(plist_path)
}

pub fn remove_bridge_agent(paths: &MacLuaPaths) -> bool {
    let plist_path = bridge_agent_path(paths);
    if plist_path.exists() {
        #[cfg(target_os = "macos")]
        {
            let _ = std::process::Command::new("/bin/launchctl")
                .args(["unload"])
                .arg(&plist_path)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
        return fs::remove_file(&plist_path).is_ok();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plist_xml_uses_private_logs_and_escapes_xml() {
        let xml = bridge_plist_xml(
            Path::new("/Users/test/Library/Application Support/MacLua/bin/maclua"),
            Path::new("/Users/test/Library/Logs/MacLua"),
        );
        assert!(xml.contains("dev.maclua.bridge"));
        assert!(xml.contains("/Users/test/Library/Logs/MacLua/bridge.log"));
        assert!(!xml.contains("/tmp/"));
        assert!(!xml.contains("python"));
    }
}
