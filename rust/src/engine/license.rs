//! Offline license management in Steam's `packageinfo.vdf`:
//! - `package0` poisoning & differential `sync` (adds managed IDs, prunes removed managed IDs, preserves native IDs)
//! - forged `FORGE_ID` (`4000001`) package so Steam sidebar lists non-zero packages
//! - exact SHA-1 recomputation of group 1 payload at header offset `0x0C..0x20`
//! - atomic writes via `atomic_write` (unique temp + fsync + rename)

use std::collections::HashSet;
use std::path::Path;

use sha1::{Digest, Sha1};

use super::bkv::{ser_node, BkvError, BkvNode, BkvReader};
use crate::util::atomic::atomic_write;

pub const HEADER_LEN: usize = 0x2C;
pub const FORGE_ID: u32 = 4_000_001;
const OPAQUE12: [u8; 12] = [
    0x1f, 0xef, 0x5a, 0x01, 0xa9, 0x51, 0x25, 0x6f, 0xea, 0x34, 0xb5, 0x6f,
];
const TERMINATOR: [u8; 4] = [0xFF, 0xFF, 0xFF, 0xFF];

#[derive(Debug, thiserror::Error)]
pub enum LicenseError {
    #[error("packageinfo.vdf file too short (expected >= 0x2C bytes)")]
    FileTooShort,
    #[error("package 0 section not found in packageinfo.vdf")]
    Package0NotFound,
    #[error("packageinfo terminator (0xFFFFFFFF) missing")]
    TerminatorMissing,
    #[error("binary VDF error: {0}")]
    Bkv(#[from] BkvError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

pub struct PackageInfoFile {
    pub header: Vec<u8>,
    pub packages: Vec<BkvNode>,
    pub rest: Vec<u8>,
}

#[derive(Debug, Default, Clone)]
pub struct LicenseSyncReport {
    pub added_apps: Vec<u32>,
    pub added_depots: Vec<u32>,
    pub removed_apps: Vec<u32>,
    pub removed_depots: Vec<u32>,
}

/// Loads group 1 binary VDF packages from `packageinfo.vdf`.
pub fn load_groups(data: &[u8]) -> Result<PackageInfoFile, LicenseError> {
    if data.len() < HEADER_LEN {
        return Err(LicenseError::FileTooShort);
    }

    let header = data[..HEADER_LEN].to_vec();
    let mut reader = BkvReader::new(&data[HEADER_LEN..]);
    let mut packages = Vec::new();

    while let Some(node) = reader.parse_node()? {
        packages.push(node);
    }

    let parsed_len = reader.offset();
    let rest = data[HEADER_LEN + parsed_len..].to_vec();

    Ok(PackageInfoFile {
        header,
        packages,
        rest,
    })
}

fn package0_vecs(pkg0: &BkvNode) -> (HashSet<u32>, HashSet<u32>) {
    let mut appids = HashSet::new();
    let mut depotids = HashSet::new();
    if let BkvNode::Section(_, children) = pkg0 {
        for c in children {
            if let BkvNode::Section(k, items) = c {
                if k == "appids" {
                    for item in items {
                        if let BkvNode::Int32(_, v) = item {
                            appids.insert(*v as u32);
                        }
                    }
                } else if k == "depotids" {
                    for item in items {
                        if let BkvNode::Int32(_, v) = item {
                            depotids.insert(*v as u32);
                        }
                    }
                }
            }
        }
    }
    (appids, depotids)
}

fn find_package0(pkgs: &[BkvNode]) -> Option<&BkvNode> {
    pkgs.iter()
        .find(|n| matches!(n, BkvNode::Section(k, _) if k == "0"))
}

fn find_package0_mut(pkgs: &mut [BkvNode]) -> Option<&mut BkvNode> {
    pkgs.iter_mut()
        .find(|n| matches!(n, BkvNode::Section(k, _) if k == "0"))
}

/// Returns `(missing_appids, missing_depotids)` not currently present in `package0`.
pub fn check_missing<P: AsRef<Path>>(
    path: P,
    appids: &HashSet<u32>,
    depotids: &HashSet<u32>,
) -> Result<(HashSet<u32>, HashSet<u32>), LicenseError> {
    let data = std::fs::read(path.as_ref())?;
    let pkg_file = load_groups(&data)?;
    let (have_app, have_dep) = find_package0(&pkg_file.packages)
        .map(package0_vecs)
        .unwrap_or_default();
    let missing_app = appids.difference(&have_app).copied().collect();
    let missing_dep = depotids.difference(&have_dep).copied().collect();
    Ok((missing_app, missing_dep))
}

fn write_back_package0(path: &Path, pkg_file: &PackageInfoFile) -> Result<(), LicenseError> {
    let mut body = Vec::new();
    for pkg in &pkg_file.packages {
        ser_node(pkg, &mut body)?;
    }
    body.push(0x08); // trailing terminator for group 1

    let mut new_file = Vec::with_capacity(HEADER_LEN + body.len() + pkg_file.rest.len());
    new_file.extend_from_slice(&pkg_file.header);
    new_file.extend_from_slice(&body);
    new_file.extend_from_slice(&pkg_file.rest);

    let sha1_digest = Sha1::digest(&new_file[HEADER_LEN..HEADER_LEN + body.len()]);
    new_file[0x0C..0x20].copy_from_slice(&sha1_digest);

    atomic_write(path, &new_file, Some(0o755))?;
    Ok(())
}

/// Injects missing `appids` and `depotids` into `package0`, recalculates SHA-1, and atomically writes back.
pub fn poison_packageinfo<P: AsRef<Path>>(
    path: P,
    appids: &HashSet<u32>,
    depotids: &HashSet<u32>,
) -> Result<(usize, usize), LicenseError> {
    let data = std::fs::read(path.as_ref())?;
    let mut pkg_file = load_groups(&data)?;

    let mut added_app = 0;
    let mut added_dep = 0;

    let p0 = find_package0_mut(&mut pkg_file.packages).ok_or(LicenseError::Package0NotFound)?;
    if let BkvNode::Section(_, children) = p0 {
        for c in children.iter_mut() {
            if let BkvNode::Section(k, items) = c {
                let target = if k == "appids" {
                    Some((appids, &mut added_app))
                } else if k == "depotids" {
                    Some((depotids, &mut added_dep))
                } else {
                    None
                };
                if let Some((want, counter)) = target {
                    let existing: HashSet<u32> = items
                        .iter()
                        .filter_map(|n| match n {
                            BkvNode::Int32(_, v) => Some(*v as u32),
                            _ => None,
                        })
                        .collect();
                    let mut to_add: Vec<u32> = want.difference(&existing).copied().collect();
                    to_add.sort_unstable();
                    for id in to_add {
                        let idx_str = items.len().to_string();
                        items.push(BkvNode::Int32(idx_str, id as i32));
                        *counter += 1;
                    }
                }
            }
        }
    }

    if added_app > 0 || added_dep > 0 {
        write_back_package0(path.as_ref(), &pkg_file)?;
    }

    Ok((added_app, added_dep))
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct ManagedStateFile {
    #[serde(default)]
    appids: Vec<u32>,
    #[serde(default)]
    depotids: Vec<u32>,
}

fn load_managed_state(state_path: &Path) -> (HashSet<u32>, HashSet<u32>) {
    let Ok(raw) = std::fs::read_to_string(state_path) else {
        return (HashSet::new(), HashSet::new());
    };
    let Ok(st) = serde_json::from_str::<ManagedStateFile>(&raw) else {
        return (HashSet::new(), HashSet::new());
    };
    (st.appids.into_iter().collect(), st.depotids.into_iter().collect())
}

fn save_managed_state(
    state_path: &Path,
    appids: &HashSet<u32>,
    depotids: &HashSet<u32>,
) -> Result<(), LicenseError> {
    let mut sorted_apps: Vec<u32> = appids.iter().copied().collect();
    let mut sorted_deps: Vec<u32> = depotids.iter().copied().collect();
    sorted_apps.sort_unstable();
    sorted_deps.sort_unstable();
    let payload = serde_json::to_vec(&ManagedStateFile {
        appids: sorted_apps,
        depotids: sorted_deps,
    })
    .map_err(|e| LicenseError::Io(std::io::Error::other(e)))?;
    atomic_write(state_path, &payload, Some(0o600))?;
    Ok(())
}

/// Reconciles `package0` with the managed set: adds missing entries and prunes
/// only previously managed IDs that are no longer wanted (native Steam IDs are always kept).
pub fn sync_packageinfo<P: AsRef<Path>, Q: AsRef<Path>>(
    path: P,
    want_app: &HashSet<u32>,
    want_dep: &HashSet<u32>,
    state_path: Q,
) -> Result<LicenseSyncReport, LicenseError> {
    let (prev_app, prev_dep) = load_managed_state(state_path.as_ref());
    let data = std::fs::read(path.as_ref())?;
    let mut pkg_file = load_groups(&data)?;

    let mut report = LicenseSyncReport::default();

    let p0 = find_package0_mut(&mut pkg_file.packages).ok_or(LicenseError::Package0NotFound)?;
    if let BkvNode::Section(_, children) = p0 {
        for c in children.iter_mut() {
            let BkvNode::Section(k, items) = c else {
                continue;
            };
            let is_app = if k == "appids" {
                true
            } else if k == "depotids" {
                false
            } else {
                continue;
            };

            let (want, prev, added_out, removed_out) = if is_app {
                (want_app, &prev_app, &mut report.added_apps, &mut report.removed_apps)
            } else {
                (want_dep, &prev_dep, &mut report.added_depots, &mut report.removed_depots)
            };

            let have: HashSet<u32> = items
                .iter()
                .filter_map(|n| match n {
                    BkvNode::Int32(_, v) => Some(*v as u32),
                    _ => None,
                })
                .collect();

            let mut to_add: Vec<u32> = want.difference(&have).copied().collect();
            to_add.sort_unstable();
            for id in to_add {
                let idx_str = items.len().to_string();
                items.push(BkvNode::Int32(idx_str, id as i32));
                added_out.push(id);
            }

            let stale: HashSet<u32> = prev
                .difference(want)
                .copied()
                .filter(|id| have.contains(id))
                .collect();
            if !stale.is_empty() {
                items.retain(|n| !matches!(n, BkvNode::Int32(_, v) if stale.contains(&(*v as u32))));
                for (i, n) in items.iter_mut().enumerate() {
                    if let BkvNode::Int32(ref mut key_str, _) = n {
                        *key_str = i.to_string();
                    }
                }
                let mut stale_vec: Vec<u32> = stale.into_iter().collect();
                stale_vec.sort_unstable();
                removed_out.extend(stale_vec);
            }
        }
    }

    let changed = !report.added_apps.is_empty()
        || !report.added_depots.is_empty()
        || !report.removed_apps.is_empty()
        || !report.removed_depots.is_empty();

    if changed {
        write_back_package0(path.as_ref(), &pkg_file)?;
    }

    save_managed_state(state_path.as_ref(), want_app, want_dep)?;
    Ok(report)
}

fn find_bytes(haystack: &[u8], needle: &[u8], start: usize) -> Option<usize> {
    if needle.is_empty() || start + needle.len() > haystack.len() {
        return None;
    }
    haystack[start..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|rel| start + rel)
}

fn rfind_terminator(data: &[u8]) -> Option<usize> {
    if data.len() < TERMINATOR.len() {
        return None;
    }
    data.windows(TERMINATOR.len())
        .rposition(|w| w == TERMINATOR)
}

/// Checks whether the forged `FORGE_ID` package is present in `packageinfo.vdf`.
pub fn has_forged_package<P: AsRef<Path>>(path: P) -> bool {
    let Ok(data) = std::fs::read(path.as_ref()) else {
        return false;
    };
    let marker = FORGE_ID.to_le_bytes();
    let tag = format!("\0{FORGE_ID}\0");
    let tag_bytes = tag.as_bytes();
    let mut probe = 0usize;
    while let Some(at) = find_bytes(&data, &marker, probe) {
        if let Some(slice) = data.get(at + 36..at + 36 + tag_bytes.len()) {
            if slice == tag_bytes {
                return true;
            }
        }
        probe = at + 4;
    }
    false
}

fn remove_forged(data: &[u8]) -> (Vec<u8>, bool) {
    let marker = FORGE_ID.to_le_bytes();
    let tag = format!("\0{FORGE_ID}\0");
    let tag_bytes = tag.as_bytes();
    let mut probe = 0usize;
    while let Some(at) = find_bytes(data, &marker, probe) {
        if let Some(slice) = data.get(at + 36..at + 36 + tag_bytes.len()) {
            if slice == tag_bytes {
                if let Some(term) = rfind_terminator(data) {
                    let mut out = Vec::with_capacity(at + (data.len() - term));
                    out.extend_from_slice(&data[..at]);
                    out.extend_from_slice(&data[term..]);
                    return (out, true);
                }
            }
        }
        probe = at + 4;
    }
    (data.to_vec(), false)
}

fn build_forged_kv(pkgid: u32, appids: &[u32], depots: &[u32]) -> Result<Vec<u8>, BkvError> {
    let kids = vec![
        BkvNode::Int32("packageid".into(), pkgid as i32),
        BkvNode::Int32("billingtype".into(), 12),
        BkvNode::Int32("licensetype".into(), 1),
        BkvNode::Int32("status".into(), 0),
        BkvNode::Section(
            "extended".into(),
            vec![
                BkvNode::Int32("allowpurchasefromrestrictedcountries".into(), 0),
                BkvNode::String("purchaserestrictedcountries".into(), "CN".into()),
            ],
        ),
        BkvNode::Section(
            "appids".into(),
            appids
                .iter()
                .enumerate()
                .map(|(i, &a)| BkvNode::Int32(i.to_string(), a as i32))
                .collect(),
        ),
        BkvNode::Section(
            "depotids".into(),
            depots
                .iter()
                .enumerate()
                .map(|(i, &d)| BkvNode::Int32(i.to_string(), d as i32))
                .collect(),
        ),
        BkvNode::Section("appitems".into(), Vec::new()),
    ];

    let mut w = Vec::new();
    w.push(0x00);
    w.extend_from_slice(pkgid.to_string().as_bytes());
    w.push(0x00);
    for k in &kids {
        ser_node(k, &mut w)?;
    }
    w.push(0x08); // Closes package section
    w.push(0x08); // Closes root map of binary KeyValues
    Ok(w)
}

/// Rebuilds the forged `4000001` package; with empty `appids`, removes it cleanly.
/// Idempotent: skips disk write when bytes are unchanged.
pub fn forge_packageinfo<P: AsRef<Path>>(
    path: P,
    appids: &HashSet<u32>,
    depots: &HashSet<u32>,
) -> Result<bool, LicenseError> {
    let orig = std::fs::read(path.as_ref())?;
    let (mut out, removed) = remove_forged(&orig);

    let mut sorted_apps: Vec<u32> = appids.iter().copied().collect();
    let mut sorted_deps: Vec<u32> = depots.iter().copied().collect();
    sorted_apps.sort_unstable();
    sorted_deps.sort_unstable();

    if !sorted_apps.is_empty() {
        let term = rfind_terminator(&out).ok_or(LicenseError::TerminatorMissing)?;
        let kv = build_forged_kv(FORGE_ID, &sorted_apps, &sorted_deps)?;
        let sha1 = Sha1::digest(&kv);
        let mut entry = Vec::with_capacity(4 + 20 + 12 + kv.len());
        entry.extend_from_slice(&FORGE_ID.to_le_bytes());
        entry.extend_from_slice(&sha1);
        entry.extend_from_slice(&OPAQUE12);
        entry.extend_from_slice(&kv);

        let mut rebuilt = Vec::with_capacity(out.len() + entry.len());
        rebuilt.extend_from_slice(&out[..term]);
        rebuilt.extend_from_slice(&entry);
        rebuilt.extend_from_slice(&out[term..]);
        out = rebuilt;
    } else if !removed {
        return Ok(false);
    }

    if out == orig {
        return Ok(false);
    }

    atomic_write(path.as_ref(), &out, Some(0o755))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_packageinfo() -> Vec<u8> {
        let mut header = vec![0u8; HEADER_LEN];
        header[0..4].copy_from_slice(&0x0656_5528u32.to_le_bytes());
        header[4..8].copy_from_slice(&1u32.to_le_bytes());

        let pkg0 = BkvNode::Section(
            "0".into(),
            vec![
                BkvNode::Int32("packageid".into(), 0),
                BkvNode::Section("appids".into(), vec![BkvNode::Int32("0".into(), 730)]),
                BkvNode::Section("depotids".into(), vec![BkvNode::Int32("0".into(), 731)]),
            ],
        );
        let mut body = Vec::new();
        ser_node(&pkg0, &mut body).unwrap();
        body.push(0x08);
        let sha = Sha1::digest(&body);
        header[0x0C..0x20].copy_from_slice(&sha);

        let mut file = Vec::new();
        file.extend_from_slice(&header);
        file.extend_from_slice(&body);
        file.extend_from_slice(&TERMINATOR);
        file
    }

    #[test]
    fn sync_and_forge_lifecycle_preserves_native_ids() {
        let mut rnd = [0u8; 6];
        let _ = getrandom::getrandom(&mut rnd);
        let dir = std::env::temp_dir().join(format!("maclua_lic_{}", hex::encode(rnd)));
        std::fs::create_dir_all(&dir).unwrap();
        let pkg = dir.join("packageinfo.vdf");
        let state = dir.join(".managed.json");
        std::fs::write(&pkg, synthetic_packageinfo()).unwrap();

        let want_apps: HashSet<u32> = [400, 1030300].into_iter().collect();
        let want_deps: HashSet<u32> = [401, 1030301].into_iter().collect();

        let rep = sync_packageinfo(&pkg, &want_apps, &want_deps, &state).unwrap();
        assert_eq!(rep.added_apps, vec![400, 1030300]);
        assert_eq!(rep.added_depots, vec![401, 1030301]);
        assert!(forge_packageinfo(&pkg, &want_apps, &want_deps).unwrap());
        assert!(has_forged_package(&pkg));
        // Second forge is idempotent
        assert!(!forge_packageinfo(&pkg, &want_apps, &want_deps).unwrap());

        // Remove 400 -> 400 pruned, native 730 preserved
        let want_apps2: HashSet<u32> = [1030300].into_iter().collect();
        let want_deps2: HashSet<u32> = [1030301].into_iter().collect();
        let rep2 = sync_packageinfo(&pkg, &want_apps2, &want_deps2, &state).unwrap();
        assert_eq!(rep2.removed_apps, vec![400]);
        assert_eq!(rep2.removed_depots, vec![401]);

        let (m_app, _) = check_missing(&pkg, &[730, 1030300].into_iter().collect(), &want_deps2).unwrap();
        assert!(m_app.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
