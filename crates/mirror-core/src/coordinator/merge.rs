use super::types::{Ledger, Receipt};
use crate::http_util::{detect_lan_ip, valid_endpoint_url, Device};
use crate::model::{hash_bytes, valid_path, Change, Entry};
use anyhow::{bail, Result};
use std::collections::{BTreeMap, HashMap, HashSet};
use unicode_normalization::UnicodeNormalization;

pub(crate) fn validate_devices(
    devices: Vec<Device>,
    peer_secret: &str,
) -> Result<BTreeMap<String, Device>> {
    if peer_secret.len() < 32 {
        bail!("peer secret must be at least 32 characters");
    }
    let mut map: BTreeMap<String, Device> = BTreeMap::new();
    for mut device in devices {
        if !valid_device_id(&device.id)
            || device.secret.len() < 32
            || device.secret == peer_secret
            || (!device.peer.is_empty() && !valid_endpoint_url(&device.peer))
        {
            bail!("invalid device ID, secret, or peer URL");
        }
        for existing in map.values() {
            if existing.id == device.id || existing.secret == device.secret {
                bail!("duplicate device ID or secret");
            }
        }
        if device.role.is_empty() {
            device.role = if device.write { "write" } else { "read" }.to_string();
        }
        map.insert(device.id.clone(), device);
    }
    Ok(map)
}

pub(crate) fn default_advertise_url(port: u16) -> String {
    match detect_lan_ip() {
        Some(ip) => format!("http://{}:{}", ip, port),
        None => format!("http://127.0.0.1:{}", port),
    }
}

pub fn valid_device_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id != "cloud"
        && id
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
}

pub(crate) fn replay(receipt: &Receipt, body: &[u8]) -> Result<Receipt> {
    if receipt.body_hash != hash_bytes(body) {
        bail!("operation ID already used with a different body");
    }
    Ok(receipt.clone())
}

pub(crate) fn merge(
    state: &mut Ledger,
    device: &str,
    changes: &[Change],
    staged: Vec<Entry>,
) -> Result<Vec<Entry>> {
    let _ = state.projected();
    let mut result = Vec::with_capacity(changes.len());
    for (change, mut entry) in changes.iter().zip(staged.into_iter()) {
        let current = state.head.entries.get(&change.path).cloned();
        let current_rev = current.as_ref().map(|e| e.revision.as_str()).unwrap_or("");
        if current_rev != change.base {
            if let (Some(mut curr), Some(inc_manifest)) = (current.clone(), &entry.manifest) {
                if let Some(curr_manifest) = &curr.manifest {
                    if curr_manifest.equal_content(inc_manifest) {
                        if !curr.protected() && entry.protected() {
                            for (pid, pl) in curr.peers {
                                entry.peers.entry(pid).or_insert(pl);
                            }
                            state
                                .head
                                .entries
                                .insert(change.path.clone(), entry.clone());
                            state
                                .projection
                                .as_mut()
                                .unwrap()
                                .entries
                                .insert(change.path.clone(), entry.clone());
                            state.history.insert(entry.revision.clone(), entry.clone());
                            result.push(entry);
                            continue;
                        }
                        for (pid, pl) in entry.peers {
                            curr.peers.insert(pid, pl);
                        }
                        state.head.entries.insert(change.path.clone(), curr.clone());
                        state.history.insert(curr.revision.clone(), curr.clone());
                        result.push(curr);
                        continue;
                    }
                }
            }
            entry.conflict = true;
            if entry.manifest.is_some() {
                let short_rev = &entry.revision[..10.min(entry.revision.len())];
                entry.path = format!("{}.conflict-{}-{}", entry.path, device, short_rev);
            }
        }
        if !entry.conflict || entry.manifest.is_some() {
            state.head.entries.insert(entry.path.clone(), entry.clone());
            if entry.manifest.is_none() || entry.protected() {
                state
                    .projection
                    .as_mut()
                    .unwrap()
                    .entries
                    .insert(entry.path.clone(), entry.clone());
            }
        }
        state.history.insert(entry.revision.clone(), entry.clone());
        result.push(entry);
    }
    validate_tree(&state.head.entries)?;
    state.head.sequence += 1;
    state.projection.as_mut().unwrap().sequence = state.head.sequence;
    Ok(result)
}

pub(crate) fn validate_tree(entries: &BTreeMap<String, Entry>) -> Result<()> {
    let mut names: HashMap<String, String> = HashMap::new();
    let mut files: HashSet<String> = HashSet::new();
    for entry in entries.values() {
        if entry.manifest.is_none() {
            continue;
        }
        if !valid_path(&entry.path) {
            bail!("generated path cannot be represented: {:?}", entry.path);
        }
        let parts: Vec<&str> = entry.path.split('/').collect();
        for index in 0..parts.len() {
            let name = parts[..=index].join("/");
            let key: String = name.nfc().collect::<String>().to_lowercase();
            if let Some(previous) = names.get(&key) {
                if previous != &name {
                    bail!(
                        "case or normalization collision: {:?} and {:?}",
                        previous,
                        name
                    );
                }
            }
            if index + 1 == parts.len() {
                files.insert(key.clone());
            }
            names.insert(key, name);
        }
    }
    for (key, orig) in &names {
        let mut slice = key.as_str();
        while let Some(idx) = slice.rfind('/') {
            slice = &slice[..idx];
            if files.contains(slice) {
                bail!("file collides with ancestor of {:?}", orig);
            }
        }
    }
    Ok(())
}
