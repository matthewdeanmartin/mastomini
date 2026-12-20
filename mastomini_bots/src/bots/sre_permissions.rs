//! Explicit per-board standing restart permission, separate from bot history.
use crate::{http::Response, mastodon::normalize_instance, service::Service, store::KvStore};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const KEY: &str = "sre.restart";
pub const COOLDOWN: u64 = 86_400_000;

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Permission {
    pub board: String,
    pub enabled: bool,
    pub safe_key: String,
    pub approval_key: String,
    #[serde(default)]
    pub last_attempt: Option<u64>,
    #[serde(default)]
    pub sample: u64,
    #[serde(default)]
    pub paused: bool,
}

pub fn load(store: &impl KvStore) -> Result<Vec<Permission>, String> {
    match store.get(KEY)? {
        Some(s) if s.len() <= 4000 => {
            serde_json::from_str(&s).map_err(|_| "Invalid restart permissions".into())
        }
        Some(_) => Err("Restart permissions exceed storage limit".into()),
        None => Ok(Vec::new()),
    }
}

pub fn save(store: &mut impl KvStore, rows: &[Permission]) -> Result<(), String> {
    let text = serde_json::to_string(rows).map_err(|_| "Could not encode permissions")?;
    if text.len() > 4000 || rows.len() > 12 {
        return Err("Restart permissions exceed capacity (12 boards / 4000 bytes)".into());
    }
    store.put(KEY, &text)
}

pub fn monitored<S: KvStore>(svc: &Service<S>, board: &str) -> bool {
    svc.index("sre").is_some_and(|i| {
        svc.settings(i).get("targets").lines().any(|line| {
            normalize_instance(line.split('#').next().unwrap_or("").trim())
                .ok()
                .as_deref()
                == Some(board)
        })
    })
}

pub fn authorized<S: KvStore>(svc: &Service<S>, board: &str) -> Option<Permission> {
    if !monitored(svc, board) {
        return None;
    }
    load(&svc.store).ok()?.into_iter().find(|p| {
        p.board == board
            && p.enabled
            && !p.paused
            && !p.safe_key.is_empty()
            && !p.approval_key.is_empty()
    })
}

/// Authenticated PATCH upserts one board. Omitted credentials are preserved.
pub fn api<S: KvStore>(svc: &mut Service<S>, method: &str, body: &Value) -> Response {
    let result = (|| -> Result<Value, String> {
        let mut rows = load(&svc.store)?;
        if method == "PATCH" && body.get("all").is_some() {
            let enabled = body["all"].as_bool().ok_or("all must be true or false")?;
            if !enabled {
                if let Some(i) = svc
                    .index("sre")
                    .filter(|&i| svc.settings(i).yes("ops_enabled"))
                {
                    svc.configure(
                        i,
                        crate::service::ConfigUpdate {
                            settings: Some([("ops_enabled".into(), "no".into())].into()),
                            ..Default::default()
                        },
                        None,
                    )?;
                }
            }
            for row in &mut rows {
                row.enabled = enabled
                    && monitored(svc, &row.board)
                    && !row.safe_key.is_empty()
                    && !row.approval_key.is_empty();
            }
            save(&mut svc.store, &rows)?;
        } else if method == "PATCH" {
            let board =
                normalize_instance(body["board"].as_str().ok_or("Board address required")?)?;
            if !board.starts_with("https://") || !monitored(svc, &board) {
                return Err("Choose an HTTPS board from the monitored boards".into());
            }
            let index = rows
                .iter()
                .position(|p| p.board == board)
                .unwrap_or(rows.len());
            if index == rows.len() {
                rows.push(Permission {
                    board,
                    ..Permission::default()
                });
            }
            let row = &mut rows[index];
            if let Some(enabled) = body.get("enabled") {
                row.enabled = enabled.as_bool().ok_or("enabled must be true or false")?;
            }
            for (name, target) in [
                ("safe_key", &mut row.safe_key),
                ("approval_key", &mut row.approval_key),
            ] {
                if let Some(value) = body.get(name) {
                    let value = value.as_str().ok_or("Credential must be text")?;
                    if value.len() > 256 || value.contains(['\r', '\n']) {
                        return Err("Invalid credential".into());
                    }
                    *target = value.into();
                }
            }
            if body["resume"].as_bool() == Some(true) {
                row.paused = false;
            }
            if row.enabled && (row.safe_key.is_empty() || row.approval_key.is_empty()) {
                return Err(
                    "Connect this board's maintenance credentials before allowing restarts".into(),
                );
            }
            save(&mut svc.store, &rows)?;
        }
        Ok(json!({"boards": rows.iter().map(|p| json!({
            "board": p.board, "enabled": p.enabled, "credentials_set": !p.safe_key.is_empty() && !p.approval_key.is_empty(),
            "paused": p.paused, "last_attempt_ms": p.last_attempt,
        })).collect::<Vec<_>>()}))
    })();
    match result {
        Ok(v) => Response::ok(v),
        Err(e) => Response::error(422, &e),
    }
    .with_header("Cache-Control", "no-store")
}

pub fn record(
    store: &mut impl KvStore,
    board: &str,
    now: u64,
    sample: u64,
    paused: bool,
) -> Result<(), String> {
    let mut rows = load(store)?;
    let p = rows
        .iter_mut()
        .find(|p| p.board == board)
        .ok_or("Permission removed")?;
    p.last_attempt = Some(now);
    p.sample = sample;
    p.paused = paused;
    save(store, &rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::MemStore;
    fn service() -> Service<MemStore> {
        let mut s =
            Service::open(MemStore::default(), vec![Box::new(super::super::sre::Sre)]).unwrap();
        s.records[0].settings.insert(
            "targets".into(),
            "https://one.local\nhttps://two.local\nhttps://three.local".into(),
        );
        s
    }
    #[test]
    fn bulk_authorizes_connected_boards_preserves_secrets_and_does_not_resume_uncertain() {
        let mut s = service();
        for board in ["https://one.local", "https://two.local"] {
            assert_eq!(
                api(
                    &mut s,
                    "PATCH",
                    &json!({"board":board,"safe_key":"SAFE","approval_key":"APPROVAL"})
                )
                .status,
                200
            );
        }
        record(&mut s.store, "https://two.local", 100, 90, true).unwrap();
        let response = api(&mut s, "PATCH", &json!({"all":true}));
        assert_eq!(response.status, 200);
        let public = response.json_body().to_string();
        assert!(!public.contains("SAFE") && !public.contains("APPROVAL"));
        assert!(authorized(&s, "https://one.local").is_some());
        assert!(authorized(&s, "https://two.local").is_none());
        assert!(authorized(&s, "https://three.local").is_none());
        assert_eq!(load(&s.store).unwrap()[0].safe_key, "SAFE");
        assert_eq!(
            api(
                &mut s,
                "PATCH",
                &json!({"board":"https://two.local","resume":true})
            )
            .status,
            200
        );
        assert!(authorized(&s, "https://two.local").is_some());
        assert_eq!(api(&mut s, "PATCH", &json!({"all":false})).status, 200);
        assert!(load(&s.store).unwrap().iter().all(|p| !p.enabled));
    }
    #[test]
    fn rejects_missing_credentials_unknown_boards_and_oversized_records_atomically() {
        let mut s = service();
        for body in [
            json!({"board":"https://one.local","enabled":true}),
            json!({"board":"https://stranger.local","safe_key":"s","approval_key":"a","enabled":true}),
            json!({"board":"https://one.local","safe_key":"s\r\nInjected: x"}),
        ] {
            assert_eq!(api(&mut s, "PATCH", &body).status, 422);
            assert!(load(&s.store).unwrap().is_empty());
        }
        let many = vec![
            Permission {
                board: "https://one.local".into(),
                safe_key: "s".repeat(256),
                approval_key: "a".repeat(256),
                ..Permission::default()
            };
            12
        ];
        assert!(save(&mut s.store, &many).is_err());
        assert!(load(&s.store).unwrap().is_empty());
    }
    #[test]
    fn removing_a_board_from_monitoring_revokes_authority() {
        let mut s = service();
        api(
            &mut s,
            "PATCH",
            &json!({"board":"https://one.local","safe_key":"s","approval_key":"a","enabled":true}),
        );
        assert!(authorized(&s, "https://one.local").is_some());
        s.records[0]
            .settings
            .insert("targets".into(), "https://two.local".into());
        assert!(authorized(&s, "https://one.local").is_none());
    }
}
