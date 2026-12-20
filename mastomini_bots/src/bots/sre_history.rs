//! Seven UTC days, last observation per day, at most twelve current boards.
//! One compact state value (at most 4 KiB), including a short event ring; no extra resident
//! cache. It uses the normal once-per-run persistence, even if posting fails.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const KEY: &str = "health_history";
const DAY_MS: u64 = 86_400_000;
const MAX_BYTES: usize = 4096;

#[derive(Default, Serialize, Deserialize)]
pub struct History {
    pub hosts: Vec<String>,
    pub days: Vec<Day>,
    #[serde(default)]
    pub events: Vec<Event>,
    /// Last successful probe per host, using the same ordering as `hosts`.
    #[serde(default)]
    pub last_ok: Vec<u64>,
}

#[derive(Serialize, Deserialize)]
pub struct Event {
    pub at_ms: u64,
    pub host: String,
    pub check: String,
    pub status: String,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_ok_ms: Option<u64>,
}

/// At most sixteen short events, sharing the existing 4 KiB history budget.
/// Consecutive identical states are not repeated; detail can change every probe.
pub fn event(
    state: &mut BTreeMap<String, String>,
    now: u64,
    host: &str,
    check: &str,
    status: &str,
    detail: &str,
) {
    if now == 0 {
        return;
    }
    let mut h = read(state, now);
    if h.events
        .iter()
        .rev()
        .find(|e| e.host == host && e.check == check)
        .is_some_and(|e| e.status == status && (status != "reset" || e.at_ms == now))
    {
        return;
    }
    let last_ok_ms = h
        .hosts
        .iter()
        .position(|h| h == host)
        .and_then(|i| h.last_ok.get(i))
        .copied()
        .filter(|t| *t > 0);
    h.events.push(Event {
        at_ms: now,
        host: host.chars().take(253).collect(),
        check: check.chars().take(64).collect(),
        status: status.chars().take(24).collect(),
        detail: detail.chars().take(160).collect(),
        last_ok_ms,
    });
    save(state, h);
}

pub fn checks(
    state: &mut BTreeMap<String, String>,
    now: u64,
    host: &str,
    health: &serde_json::Value,
) {
    let previous = read(state, now);
    for c in health["checks"].as_array().into_iter().flatten() {
        let Some(id) = c["id"].as_str() else {
            continue;
        };
        if matches!(id, "wifi.signal" | "probe.latency" | "reset") {
            continue;
        }
        let Some(status) = c["status"].as_str() else {
            continue;
        };
        let was_bad = previous
            .events
            .iter()
            .rev()
            .find(|e| e.host == host && e.check == id)
            .is_some_and(|e| e.status != "cleared");
        if status != "ok" || was_bad {
            event(
                state,
                now,
                host,
                id,
                if status == "ok" { "cleared" } else { status },
                c["summary"].as_str().unwrap_or(""),
            );
        }
    }
}

fn save(state: &mut BTreeMap<String, String>, mut history: History) {
    loop {
        let Ok(encoded) = serde_json::to_string(&history) else {
            return;
        };
        if history.events.len() <= 16 && encoded.len() <= MAX_BYTES {
            state.insert(KEY.into(), encoded);
            return;
        }
        if history.events.is_empty() {
            return;
        }
        history.events.remove(0);
    }
}

#[derive(Serialize, Deserialize)]
pub struct Day {
    pub day: u64,
    pub at_ms: u64,
    /// One byte per host: o=ok, w=warn, f=fail, d=down, n=no endpoint,
    /// -=not observed (e.g. a newly configured target).
    pub statuses: String,
}

pub fn read(state: &BTreeMap<String, String>, now: u64) -> History {
    let mut history: History = state
        .get(KEY)
        .filter(|s| s.len() <= MAX_BYTES)
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    if history.hosts.len() > 12
        || (!history.last_ok.is_empty() && history.last_ok.len() != history.hosts.len())
        || history.events.len() > 16
        || history.events.iter().any(|e| {
            e.host.chars().count() > 253
                || e.check.chars().count() > 64
                || e.status.chars().count() > 24
                || e.detail.chars().count() > 160
        })
        || history.hosts.iter().any(|h| h.is_empty() || h.len() > 253)
        || history.days.len() > 7
        || history.days.iter().any(|d| {
            d.statuses.len() != history.hosts.len()
                || !d.statuses.bytes().all(|b| b"owfdn-".contains(&b))
                || d.at_ms / DAY_MS != d.day
        })
        || history.days.windows(2).any(|d| d[0].day >= d[1].day)
    {
        return History::default();
    }
    let today = now / DAY_MS;
    history.days.retain(|d| d.day <= today && today - d.day < 7);
    history
        .events
        .retain(|e| e.at_ms <= now && now - e.at_ms < 7 * DAY_MS);
    history
}

pub fn record(state: &mut BTreeMap<String, String>, now: u64, boards: &[(&str, &str)]) {
    if now == 0 || boards.len() > 12 || boards.iter().any(|(h, _)| h.is_empty() || h.len() > 253) {
        return;
    }
    let mut history = read(state, now);
    let hosts: Vec<String> = boards.iter().map(|(h, _)| h.to_string()).collect();
    // Carry observations by host, not by position, when targets are reordered.
    for day in &mut history.days {
        day.statuses = hosts
            .iter()
            .map(|h| {
                history
                    .hosts
                    .iter()
                    .position(|old| old == h)
                    .map_or('-', |i| day.statuses.as_bytes()[i] as char)
            })
            .collect();
    }
    history.last_ok = boards
        .iter()
        .map(|(host, status)| {
            if *status != "down" {
                now
            } else {
                history
                    .hosts
                    .iter()
                    .position(|h| h == host)
                    .and_then(|i| history.last_ok.get(i))
                    .copied()
                    .unwrap_or(0)
            }
        })
        .collect();
    history.hosts = hosts;
    let today = now / DAY_MS;
    history.days.retain(|d| d.day != today);
    history.days.push(Day {
        day: today,
        at_ms: now,
        statuses: boards
            .iter()
            .map(|(_, s)| match *s {
                "ok" => 'o',
                "warn" => 'w',
                "fail" => 'f',
                "down" => 'd',
                "none" => 'n',
                _ => 'f',
            })
            .collect(),
    });
    save(state, history);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_share_the_old_budget_preserve_daily_history_and_expire() {
        let mut state = BTreeMap::new();
        record(&mut state, DAY_MS, &[("a.local", "ok")]);
        for i in 0..40 {
            event(
                &mut state,
                DAY_MS + i,
                "a.local",
                "probe.latency",
                if i % 2 == 0 { "pending" } else { "cleared" },
                &"é".repeat(300),
            );
        }
        let h = read(&state, DAY_MS + 40);
        assert!(state[KEY].len() <= MAX_BYTES);
        assert!(!h.events.is_empty());
        assert!(h.events.len() <= 16);
        assert_eq!(h.events.last().unwrap().at_ms, DAY_MS + 39);
        assert_eq!(h.days[0].statuses, "o");
        assert!(read(&state, 8 * DAY_MS + 40).events.is_empty());
    }

    #[test]
    fn separate_checks_and_old_history_are_preserved() {
        let mut state = BTreeMap::new();
        state.insert(KEY.into(), r#"{"hosts":[],"days":[]}"#.into());
        let bad = serde_json::json!({"checks":[{"id":"delivery.mail","status":"fail","summary":"queue stalled"},
            {"id":"probe.latency","status":"warn","value":6000}]});
        checks(&mut state, DAY_MS, "party.local", &bad);
        checks(&mut state, DAY_MS + 1, "party.local", &bad);
        assert_eq!(read(&state, DAY_MS + 1).events.len(), 1);
        checks(
            &mut state,
            DAY_MS + 2,
            "party.local",
            &serde_json::json!({"checks":[{"id":"delivery.mail","status":"ok"}]}),
        );
        let h = read(&state, DAY_MS + 2);
        assert_eq!(h.events.len(), 2);
        assert_eq!(h.events[1].check, "delivery.mail");
        assert_eq!(h.events[1].status, "cleared");
    }

    #[test]
    fn previous_success_survives_down_samples_and_target_reordering() {
        let mut state = BTreeMap::new();
        record(&mut state, DAY_MS, &[("a", "ok"), ("b", "warn")]);
        record(&mut state, DAY_MS + 100, &[("b", "ok"), ("a", "down")]);
        event(
            &mut state,
            DAY_MS + 101,
            "a",
            "reachability",
            "unreachable",
            "Both attempts timed out",
        );
        let h = read(&state, DAY_MS + 101);
        assert_eq!(h.events[0].last_ok_ms, Some(DAY_MS));
        assert_eq!(h.last_ok, vec![DAY_MS + 100, DAY_MS]);
    }

    #[test]
    fn seven_days_survive_serialization_and_repeat_runs_replace_one_day() {
        let mut state = BTreeMap::new();
        for day in 1..=10 {
            record(&mut state, day * DAY_MS, &[("a.local", "warn")]);
        }
        record(&mut state, 10 * DAY_MS + 1, &[("a.local", "ok")]);
        let reopened = serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        let history = read(&reopened, 10 * DAY_MS + 2);
        assert_eq!(history.days.len(), 7);
        assert_eq!(history.days[0].day, 4);
        assert_eq!(history.days[6].statuses, "o");
        assert!(read(&state, 17 * DAY_MS).days.is_empty());
    }

    #[test]
    fn changing_targets_never_relabels_old_observations() {
        let mut state = BTreeMap::new();
        record(&mut state, DAY_MS, &[("a", "fail"), ("b", "warn")]);
        record(
            &mut state,
            2 * DAY_MS,
            &[("b", "ok"), ("c", "none"), ("a", "down")],
        );
        let h = read(&state, 2 * DAY_MS);
        assert_eq!(h.days[0].statuses, "w-f");
        assert_eq!(h.days[1].statuses, "ond");
    }

    #[test]
    fn maximum_history_fits_budget_and_invalid_state_is_not_trusted() {
        let mut state = BTreeMap::new();
        let hosts: Vec<String> = (0..12)
            .map(|i| format!("{i:02}{}", "a".repeat(251)))
            .collect();
        let boards: Vec<_> = hosts.iter().map(|h| (h.as_str(), "ok")).collect();
        for day in 20000..20010 {
            record(&mut state, day * DAY_MS, &boards);
        }
        assert!(state[KEY].len() <= MAX_BYTES);
        assert_eq!(read(&state, 20009 * DAY_MS).days.len(), 7);
        state.insert(
            KEY.into(),
            r#"{"hosts":["a"],"days":[{"day":1,"at_ms":86400000,"statuses":"oo"}]}"#.into(),
        );
        assert!(read(&state, DAY_MS).days.is_empty());
    }
}
