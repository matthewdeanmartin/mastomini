//! Versioned bot snapshots: independent configuration and runtime sections.
//! Inactive chunks are written and verified before one atomic manifest switch.
//! Legacy b.<id> records remain migration backups, never a corruption fallback.
use crate::{
    service::{BotConfig, BotRecord, RunRecord},
    store::KvStore,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub const CONFIG_MAX: usize = 8 * 1024;
pub const HISTORY_MAX: usize = 16 * 1024;
const CHUNK: usize = 3500;

#[derive(Serialize, Deserialize)]
struct Configuration {
    config: BotConfig,
    settings: BTreeMap<String, String>,
}
#[derive(Serialize, Deserialize)]
struct History {
    last_slot_ms: Option<u64>,
    last_run: Option<RunRecord>,
    last_check: Option<RunRecord>,
    runs: u64,
    failures: u64,
    state: BTreeMap<String, String>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Section {
    bank: u8,
    chunks: usize,
    bytes: usize,
    sha256: String,
}
#[derive(Serialize, Deserialize)]
struct Manifest {
    version: u8,
    id: String,
    config: Section,
    history: Section,
}

fn digest(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}
fn root(id: &str) -> String {
    format!("r{}", &digest(id)[..10])
}
fn chunk_key(root: &str, kind: char, bank: u8, index: usize) -> String {
    format!("{root}{kind}{bank}{index:02x}")
}
fn manifest(store: &impl KvStore, id: &str) -> Result<Option<Manifest>, String> {
    let Some(text) = store.get(&root(id))? else {
        return Ok(None);
    };
    if text.len() > 1000 {
        return Err("Oversized bot manifest".into());
    }
    let m: Manifest = serde_json::from_str(&text).map_err(|_| "Invalid bot manifest")?;
    if m.version != 2 || m.id != id {
        return Err("Unsupported bot storage version or identity mismatch".into());
    }
    Ok(Some(m))
}
fn read_section(
    store: &impl KvStore,
    root: &str,
    kind: char,
    s: &Section,
    limit: usize,
) -> Result<String, String> {
    if s.bank > 1 || s.bytes > limit || s.chunks == 0 || s.chunks > limit.div_ceil(CHUNK - 3) {
        return Err("Invalid bot section bounds".into());
    }
    let mut text = String::with_capacity(s.bytes);
    for i in 0..s.chunks {
        let part = store
            .get(&chunk_key(root, kind, s.bank, i))?
            .ok_or("Missing bot storage chunk")?;
        if part.len() > CHUNK || text.len() + part.len() > s.bytes {
            return Err("Invalid bot chunk size".into());
        }
        text.push_str(&part);
    }
    if text.len() != s.bytes || digest(&text) != s.sha256 {
        return Err("Bot storage checksum mismatch".into());
    }
    Ok(text)
}

fn encode(record: &BotRecord) -> Result<(String, String), String> {
    let config = serde_json::to_string(&Configuration {
        config: record.config.clone(),
        settings: record.settings.clone(),
    })
    .map_err(|_| "Could not encode bot configuration")?;
    let history = serde_json::to_string(&History {
        last_slot_ms: record.last_slot_ms,
        last_run: record.last_run.clone(),
        last_check: record.last_check.clone(),
        runs: record.runs,
        failures: record.failures,
        state: record.state.clone(),
    })
    .map_err(|_| "Could not encode bot history")?;
    Ok((config, history))
}

pub fn sizes(record: &BotRecord) -> (usize, usize) {
    encode(record)
        .map(|(c, h)| (c.len(), h.len()))
        .unwrap_or((0, 0))
}

pub fn load(store: &impl KvStore, id: &str) -> Result<Option<BotRecord>, String> {
    let Some(m) = manifest(store, id)? else {
        return store
            .get(&format!("b.{id}"))?
            .map(|s| serde_json::from_str(&s).map_err(|_| "Invalid legacy bot record".into()))
            .transpose();
    };
    let config: Configuration =
        serde_json::from_str(&read_section(store, &root(id), 'c', &m.config, CONFIG_MAX)?)
            .map_err(|_| "Invalid bot configuration")?;
    let h: History = serde_json::from_str(&read_section(
        store,
        &root(id),
        'h',
        &m.history,
        HISTORY_MAX,
    )?)
    .map_err(|_| "Invalid bot history")?;
    Ok(Some(BotRecord {
        config: config.config,
        settings: config.settings,
        state: h.state,
        last_slot_ms: h.last_slot_ms,
        last_run: h.last_run,
        last_check: h.last_check,
        runs: h.runs,
        failures: h.failures,
    }))
}

fn write_section(
    store: &mut impl KvStore,
    root: &str,
    kind: char,
    text: &str,
    previous: Option<&Section>,
) -> Result<Section, String> {
    let hash = digest(text);
    if let Some(p) = previous.filter(|p| p.sha256 == hash && p.bytes == text.len()) {
        return Ok(p.clone());
    }
    let bank = previous.map_or(0, |p| 1 - p.bank);
    let mut start = 0;
    let mut chunks = 0;
    while start < text.len() {
        let mut end = (start + CHUNK).min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let key = chunk_key(root, kind, bank, chunks);
        store.put(&key, &text[start..end])?;
        if store.get(&key)?.as_deref() != Some(&text[start..end]) {
            return Err("Bot chunk did not verify".into());
        }
        start = end;
        chunks += 1;
    }
    Ok(Section {
        bank,
        chunks,
        bytes: text.len(),
        sha256: hash,
    })
}

pub fn save(store: &mut impl KvStore, id: &str, record: &BotRecord) -> Result<(), String> {
    let old = manifest(store, id)?;
    let (config, history) = encode(record)?;
    // Validate both before a single write. Never evict state to save settings.
    if config.len() > CONFIG_MAX {
        return Err(format!(
            "Bot configuration exceeds {CONFIG_MAX} bytes; nothing saved"
        ));
    }
    if history.len() > HISTORY_MAX {
        return Err(format!(
            "Bot history exceeds {HISTORY_MAX} bytes; nothing saved"
        ));
    }
    if let Some(m) = &old {
        // Refuse corruption rather than silently returning a stale migration copy.
        read_section(store, &root(id), 'c', &m.config, CONFIG_MAX)?;
        read_section(store, &root(id), 'h', &m.history, HISTORY_MAX)?;
        if m.config.sha256 == digest(&config) && m.history.sha256 == digest(&history) {
            return Ok(());
        }
    }
    let config = write_section(
        store,
        &root(id),
        'c',
        &config,
        old.as_ref().map(|m| &m.config),
    )?;
    let history = write_section(
        store,
        &root(id),
        'h',
        &history,
        old.as_ref().map(|m| &m.history),
    )?;
    let next = Manifest {
        version: 2,
        id: id.into(),
        config,
        history,
    };
    store.put(
        &root(id),
        &serde_json::to_string(&next).map_err(|_| "Could not encode bot manifest")?,
    )
}

/// Startup migration is additive. A failed migration leaves b.<id> intact.
pub fn migrate(store: &mut impl KvStore, id: &str) -> Result<Option<BotRecord>, String> {
    let record = load(store, id)?;
    if manifest(store, id)?.is_none() {
        if let Some(record) = &record {
            save(store, id, record)?;
        }
    }
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::MemStore;

    #[derive(Clone, Default)]
    struct FaultStore {
        data: MemStore,
        fail_at: Option<usize>,
        writes: Vec<String>,
    }
    impl KvStore for FaultStore {
        fn get(&self, k: &str) -> Result<Option<String>, String> {
            self.data.get(k)
        }
        fn put(&mut self, k: &str, v: &str) -> Result<(), String> {
            if self.fail_at == Some(self.writes.len()) {
                return Err("simulated power loss".into());
            }
            assert!(k.len() <= 15 && v.len() <= 4000);
            self.writes.push(k.into());
            self.data.put(k, v)
        }
        fn delete(&mut self, k: &str) -> Result<(), String> {
            self.data.delete(k)
        }
    }
    fn record() -> BotRecord {
        let mut r = BotRecord::default();
        r.config.token = "posting-secret".into();
        r.config.enabled = true;
        r.settings
            .insert("tracker_token".into(), "tracker-secret".into());
        r.settings.insert("rules".into(), "é".repeat(2100));
        r.state.insert("history".into(), "🐈".repeat(2100));
        r.last_slot_ms = Some(12345);
        r
    }
    #[test]
    fn migration_preserves_secrets_enable_flags_and_schedule_without_touching_legacy() {
        let mut s = FaultStore::default();
        let r = record();
        let legacy = serde_json::to_string(&r).unwrap();
        s.data.put("b.sre", &legacy).unwrap();
        assert_eq!(migrate(&mut s, "sre").unwrap(), Some(r.clone()));
        assert_eq!(load(&s, "sre").unwrap(), Some(r));
        assert_eq!(s.data.get("b.sre").unwrap(), Some(legacy));
        let n = s.writes.len();
        migrate(&mut s, "sre").unwrap();
        assert_eq!(s.writes.len(), n);
    }
    #[test]
    fn every_interrupted_update_recovers_the_previous_complete_snapshot() {
        let mut s = FaultStore::default();
        let old = record();
        save(&mut s, "sre", &old).unwrap();
        let mut new = old.clone();
        new.config.token = "rotated-secret".into();
        new.state.insert("next".into(), "x".repeat(5000));
        s.writes.clear();
        let mut complete = s.clone();
        save(&mut complete, "sre", &new).unwrap();
        for at in 0..complete.writes.len() {
            let mut interrupted = s.clone();
            interrupted.fail_at = Some(at);
            assert!(save(&mut interrupted, "sre", &new).is_err());
            assert_eq!(
                load(&interrupted, "sre").unwrap(),
                Some(old.clone()),
                "write {at}"
            );
            interrupted.fail_at = None;
            save(&mut interrupted, "sre", &new).unwrap();
            assert_eq!(load(&interrupted, "sre").unwrap(), Some(new.clone()));
        }
    }
    #[test]
    fn every_interrupted_migration_still_reads_legacy_and_can_resume() {
        let mut s = FaultStore::default();
        let r = record();
        s.data
            .put("b.sre", &serde_json::to_string(&r).unwrap())
            .unwrap();
        let mut complete = s.clone();
        migrate(&mut complete, "sre").unwrap();
        for at in 0..complete.writes.len() {
            let mut interrupted = s.clone();
            interrupted.fail_at = Some(at);
            assert!(migrate(&mut interrupted, "sre").is_err());
            assert_eq!(load(&interrupted, "sre").unwrap(), Some(r.clone()));
            interrupted.fail_at = None;
            migrate(&mut interrupted, "sre").unwrap();
            assert_eq!(load(&interrupted, "sre").unwrap(), Some(r.clone()));
        }
    }
    #[test]
    fn history_updates_do_not_rewrite_credentials_and_identical_saves_write_nothing() {
        let mut s = FaultStore::default();
        let mut r = record();
        save(&mut s, "sre", &r).unwrap();
        s.writes.clear();
        save(&mut s, "sre", &r).unwrap();
        assert!(s.writes.is_empty());
        r.runs += 1;
        save(&mut s, "sre", &r).unwrap();
        assert!(s
            .writes
            .iter()
            .all(|k| k == &root("sre") || k.starts_with(&format!("{}h", root("sre")))));
    }
    #[test]
    fn oversize_fails_before_writing_and_does_not_evict_memory() {
        for config in [true, false] {
            let mut s = FaultStore::default();
            let mut r = record();
            if config {
                r.settings.insert("large".into(), "x".repeat(CONFIG_MAX));
            } else {
                r.state.insert("large".into(), "x".repeat(HISTORY_MAX));
            }
            let before = r.clone();
            assert!(save(&mut s, "sre", &r).is_err());
            assert_eq!(r, before);
            assert!(s.writes.is_empty());
        }
    }
    #[test]
    fn corruption_and_future_versions_fail_closed_not_back_to_old_credentials() {
        let mut s = FaultStore::default();
        let r = record();
        s.data
            .put("b.sre", &serde_json::to_string(&r).unwrap())
            .unwrap();
        save(&mut s, "sre", &r).unwrap();
        let m = manifest(&s, "sre").unwrap().unwrap();
        s.data
            .put(&chunk_key(&root("sre"), 'c', m.config.bank, 0), "damaged")
            .unwrap();
        assert!(load(&s, "sre").is_err());
        assert!(save(&mut s, "sre", &r).is_err());
        let mut m = m;
        m.version = 3;
        s.data
            .put(&root("sre"), &serde_json::to_string(&m).unwrap())
            .unwrap();
        assert!(load(&s, "sre").unwrap_err().contains("version"));
    }
    #[test]
    fn repeated_shrink_and_growth_reuses_bounded_keys() {
        let mut s = FaultStore::default();
        let mut r = record();
        for i in 0..20 {
            r.state.insert(
                "history".into(),
                "x".repeat(if i % 2 == 0 { 12_000 } else { 4 }),
            );
            save(&mut s, "sre", &r).unwrap();
        }
        assert!(
            s.data.map.len()
                <= 2 * (CONFIG_MAX.div_ceil(CHUNK - 3) + HISTORY_MAX.div_ceil(CHUNK - 3)) + 1
        );
        assert_eq!(load(&s, "sre").unwrap(), Some(r));
    }
}
