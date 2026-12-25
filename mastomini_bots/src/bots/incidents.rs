//! Feed policy only. Raw samples, direct notices and issue filing stay independent.
use super::*;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

const KEY: &str = "sre_v2";
type State = BTreeMap<String, String>;
#[derive(Default, Copy, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
enum Probe {
    #[default]
    Unknown,
    Clean,
    Retry,
    Missing,
    Dns,
    Tls,
    Http,
    Timeout,
    Transport,
    Mixed,
}
impl Probe {
    fn from_board(b: &Board) -> Self {
        match b.status.as_str() {
            "none" => Self::Missing,
            "down" => match b.probe.split_whitespace().next() {
                Some("DNS") => Self::Dns,
                Some("TLS") => Self::Tls,
                Some("HTTP") => Self::Http,
                Some("timeout") => Self::Timeout,
                Some("mixed") => Self::Mixed,
                _ => Self::Transport,
            },
            "ok" | "warn" | "fail" if b.probe.is_empty() => Self::Clean,
            "ok" | "warn" | "fail" => Self::Retry,
            _ => Self::Unknown,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Clean => "answered",
            Self::Retry => "answered on retry",
            Self::Missing => "no health endpoint",
            Self::Dns => "DNS",
            Self::Tls => "TLS",
            Self::Http => "HTTP",
            Self::Timeout => "timeout",
            Self::Transport => "connection",
            Self::Mixed => "mixed errors",
            Self::Unknown => "unknown",
        }
    }
}
#[derive(Default, Serialize, Deserialize)]
struct Gate {
    #[serde(default)]
    probe: Probe,
    misses: u8,
    hits: u8,
    group: u64,
    until: u64,
    maintenance: u64,
}
impl Gate {
    fn explain(&self, slot: u64) -> String {
        let why = if self.maintenance > slot {
            "maintenance".into()
        } else if self.group != 0 && self.hits == 2 {
            "waiting for group recovery".into()
        } else if self.group != 0 {
            format!("incident open · {}/2 clean checks", self.hits)
        } else if self.misses > 0 && self.until > slot {
            "cooldown".into()
        } else if self.misses > 0 {
            format!("{}/3 missed checks", self.misses)
        } else if self.probe == Probe::Missing {
            "cannot verify health".into()
        } else {
            "quiet".into()
        };
        format!("{} · {why}", self.probe.label())
    }
}
#[derive(Default, Serialize, Deserialize)]
struct Feed {
    slot: u64,
    boards: BTreeMap<String, Gate>,
    threads: BTreeMap<u64, String>,
    digest: String,
    recent: Vec<(u64, String)>,
}
fn read_state(s: &State) -> Result<Feed, String> {
    s.get(KEY).map_or(Ok(Feed::default()), |v| {
        serde_json::from_str(v).map_err(|_| "Invalid incident state".into())
    })
}
fn write(s: &mut State, f: &Feed) {
    s.insert(KEY.into(), serde_json::to_string(f).unwrap());
}
pub(super) fn report(s: &State) -> Value {
    match read_state(s) {
        Ok(f) => {
            let reasons: BTreeMap<_, _> = f
                .boards
                .iter()
                .map(|(n, g)| (n, g.explain(f.slot)))
                .collect();
            json!({"boards":f.boards,"reasons":reasons,"recent":f.recent,"last_digest":f.digest})
        }
        Err(e) => json!({"error":e}),
    }
}
pub(crate) fn maintenance(s: &mut State, name: &str, until: u64) -> Result<(), String> {
    let mut feed = read_state(s)?;
    if !feed.boards.contains_key(name) && feed.boards.len() >= MAX_TARGETS {
        return Err("Wait for the next fleet check".into());
    }
    let g = feed.boards.entry(name.into()).or_default();
    g.maintenance = until;
    g.misses = 0;
    g.hits = 0;
    write(s, &feed);
    Ok(())
}
impl Feed {
    #[cfg(test)]
    fn observe(&mut self, slot: u64, samples: &[(&str, bool)]) {
        let samples: Vec<_> = samples
            .iter()
            .map(|&(n, miss)| (n, if miss { Probe::Timeout } else { Probe::Clean }))
            .collect();
        self.sample(slot, &samples, 300_000);
    }
    fn sample(&mut self, slot: u64, samples: &[(&str, Probe)], cadence: u64) {
        if self.slot >= slot {
            return;
        }
        let gap = slot - self.slot > cadence + cadence / 2;
        self.slot = slot;
        self.boards
            .retain(|n, _| samples.iter().any(|(h, _)| h == n));
        self.threads
            .retain(|k, _| self.boards.values().any(|v| v.group == *k));
        for (index, &(name, probe)) in samples.iter().enumerate() {
            if samples[..index].iter().any(|(other, _)| *other == name) {
                continue;
            }

            let g = self.boards.entry(name.into()).or_default();
            g.probe = probe;
            // Withdraw an unposted opening once its evidence has expired.
            // A delivered thread stays open until two clean samples arrive.
            if (gap
                || matches!(
                    probe,
                    Probe::Clean | Probe::Retry | Probe::Missing | Probe::Unknown
                ))
                && self.threads.get(&g.group).is_some_and(String::is_empty)
            {
                g.group = 0;
            }
            if gap {
                g.misses = 0;
                g.hits = 0;
            }
            if slot < g.maintenance {
                continue;
            }
            g.maintenance = 0;
            if matches!(probe, Probe::Missing | Probe::Unknown | Probe::Retry) {
                g.hits = 0;
                g.misses = 0;
            } else if probe != Probe::Clean {
                g.hits = 0;
                g.misses = (g.misses + 1).min(3);
                if g.misses == 3 && g.group == 0 && slot >= g.until {
                    g.group = slot;
                    self.threads.entry(slot).or_default();
                }
            } else {
                g.misses = 0;
                g.hits = (g.hits + 1).min(2);
                if g.group == 0 && g.hits == 2 && slot >= g.until {
                    g.until = 0;
                }
            }
        }
        self.threads
            .retain(|id, _| self.boards.values().any(|g| g.group == *id));
    }
    fn next(&self) -> Option<(u64, String, String)> {
        for (&id, parent) in &self.threads {
            let members: Vec<_> = self.boards.iter().filter(|(_, g)| g.group == id).collect();
            if members.is_empty() || members.iter().any(|(_, g)| g.maintenance > self.slot) {
                continue;
            }
            let names = members
                .iter()
                .map(|(n, _)| n.trim_end_matches(".local"))
                .collect::<Vec<_>>()
                .join(", ");
            if parent.is_empty() {
                // A delayed retry must not announce an old outage as current.
                if members.iter().any(|(_, g)| g.misses < 3) {
                    continue;
                }
                let latest = members[0].1.probe;
                let evidence = if members.iter().all(|(_, g)| g.probe == latest) {
                    latest.label()
                } else {
                    "mixed errors"
                };
                let scope = if members.len() > 1 { " together" } else { "" };
                return Some((
                    id,
                    parent.clone(),
                    format!("Unreachable from SRE at health endpoint after 3 checks{scope} (latest {evidence}): {names}."),
                ));
            }
            if members.iter().all(|(_, g)| g.hits >= 2) {
                return Some((
                    id,
                    parent.clone(),
                    format!(
                        "Reachability restored after {} min: {names}.",
                        (self.slot - id) / 60_000
                    ),
                ));
            }
        }
        None
    }
    fn sent(&mut self, id: u64, post: String) {
        let parent = self.threads.get_mut(&id).unwrap();
        if parent.is_empty() {
            *parent = post;
        } else {
            self.threads.remove(&id);
            for g in self.boards.values_mut().filter(|g| g.group == id) {
                g.group = 0;
                g.until = self.slot + 1_800_000;
            }
        }
    }
    fn record(&mut self, reason: String) {
        self.recent.retain(|(t, _)| *t != self.slot);
        self.recent.insert(0, (self.slot, reason));
        self.recent.truncate(6);
    }
}
fn persist(run: &mut Run<'_>, f: &Feed) -> Result<(), RunError> {
    write(&mut run.state, f);
    if run.checkpoint.is_some() {
        run.checkpoint()?;
    }
    Ok(())
}
pub(super) fn publish(run: &mut Run<'_>, boards: &[Board]) -> Result<String, RunError> {
    let mut f = read_state(&run.state).map_err(RunError::permanent)?;
    let samples = boards
        .iter()
        .map(|b| (b.name.as_str(), Probe::from_board(b)))
        .collect::<Vec<_>>();
    let cadence = match schedule_from(run.settings) {
        Schedule::Every { minutes } => u64::from(minutes) * 60_000,
        Schedule::Daily { .. } => 86_400_000,
        Schedule::Manual => 300_000,
    };
    f.sample(run.slot_ms, &samples, cadence);
    let mut actions = Vec::new();
    let visibility = Visibility::parse(run.settings.get("visibility"));
    while let Some((id, parent, text)) = f.next() {
        let kind = if parent.is_empty() {
            "opening"
        } else {
            "recovery"
        };
        f.record(format!("{kind} pending delivery"));
        persist(run, &f)?;
        let post = run.post_keyed(
            &NewStatus {
                text: fit(&text, 140),
                visibility,
                spoiler_text: None,
                in_reply_to_id: (!parent.is_empty()).then_some(parent),
            },
            &format!("incident:{id}:{kind}"),
        )?;
        f.sent(id, post.id);
        actions.push(kind);
        f.record(format!("Sent {kind}"));
        persist(run, &f)?;
    }
    let local = run.settings.tz("zone").local(run.slot_ms);
    let today = super::super::story::date(run);
    let due = (local.hour, local.minute) >= run.settings.time("digest_at") && f.digest != today;
    let mut pending = 0;
    let mut muted = 0;
    let mut offline = 0;
    let mut warning = 0;
    for b in boards {
        let g = &f.boards[&b.name];
        if g.maintenance > f.slot {
            muted += 1;
        } else if g.group > 0 {
            offline += 1;
        } else if g.misses > 0 {
            pending += 1;
        } else if b.rank() > 0 {
            warning += 1;
        }
    }
    if due {
        let text=format!("SRE daily · {} checked · {offline} open incidents · {warning} health alerts · {pending} unconfirmed · {muted} in maintenance.",boards.len());
        f.record("Daily digest pending delivery".into());
        persist(run, &f)?;
        let post = run.post_keyed(
            &NewStatus {
                text,
                visibility,
                spoiler_text: None,
                in_reply_to_id: None,
            },
            &format!("daily:{today}"),
        )?;
        run.state.insert("ops_digest_id".into(), post.id.clone());
        run.state
            .insert("last_digest_ms".into(), run.now_ms.to_string());
        let admin_due = super::super::sre_admin::due(run);
        weekly(run, boards, &post.id, visibility, 140, admin_due)?;
        f.digest = today;
        actions.push("daily digest");
    }
    let action = if actions.is_empty() {
        "Quiet · no confirmed change".into()
    } else {
        format!("Sent {}", actions.join(", "))
    };
    let reason = format!("{action} · {pending} pending · {offline} open · {muted} muted");
    f.record(reason.clone());
    write(&mut run.state, &f);
    Ok(reason)
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Fixed, independently labelled decision traces. Uppercase O/R mark the
    /// precise slots for an opening or reply. Every dot must remain quiet.
    #[test]
    fn ghost_paired_replay() {
        use Probe::*;
        let cases = [
            ("ddc", "..."),
            ("ddd", "..O"),
            ("ddrd", "...."),
            ("dddd", "..O."),
            ("ddmd", "...."),
            ("dmddd", "....O"),
            ("ddgd", "...."),
            ("ddgddd", ".....O"),
            ("dddcmc", "..O..."),
            ("dddcmcc", "..O...R"),
            ("dddcrc", "..O..."),
            ("dddcrcc", "..O...R"),
            ("dddcgc", "..O..."),
            ("dddcgcc", "..O...R"),
            ("dddcddc", "..O...."),
            ("dddcddcc", "..O....R"),
            ("dddccddddd", "..O.R....."),
            ("dddccdddddd", "..O.R.....O"),
            ("dtc", "..."),
            ("dth", "..O"),
            ("ddud", "...."),
            ("dduddd", ".....O"),
            ("dddcuc", "..O..."),
            ("dddcucc", "..O...R"),
        ];
        for (trace, expected) in cases {
            let mut f = Feed::default();
            let mut slot = 0;
            let mut actual = String::new();
            for ch in trace.chars() {
                slot += 300_000;
                if ch == 'g' {
                    slot += 300_000;
                    actual.push('.');
                    continue;
                }
                let probe = match ch {
                    'd' => Dns,
                    't' => Tls,
                    'h' => Http,
                    'c' => Clean,
                    'm' => Missing,
                    'r' => Retry,
                    'u' => Unknown,
                    _ => unreachable!(),
                };
                // Duplicate targets, scheduler retries and a reboot at every slot.
                for _ in 0..2 {
                    f.sample(slot, &[("shed", probe), ("shed", probe)], 300_000);
                }
                f = serde_json::from_str(&serde_json::to_string(&f).unwrap()).unwrap();
                if let Some((id, parent, _)) = f.next() {
                    actual.push(if parent.is_empty() {
                        'O'
                    } else {
                        assert_eq!(parent, "42");
                        'R'
                    });
                    f.sent(id, "42".into());
                } else {
                    actual.push('.');
                }
            }
            assert_eq!(actual, expected, "{trace}");
        }
    }
    #[test]
    fn failed_delivery_does_not_turn_into_stale_opening() {
        let mut f = Feed::default();
        for i in 1..=3 {
            f.observe(i * 300000, &[("a", true)]);
        }
        assert!(f.next().is_some());
        f.observe(4 * 300000, &[("a", false)]);
        assert!(f.next().is_none());
        assert!(f.threads.is_empty());
        assert_eq!(f.boards["a"].group, 0);
    }
    #[test]
    fn probe_evidence_from_http_answers() {
        let mut http = crate::mastodon::testing::Scripted::default();
        http.fail("DNS failed");
        http.fail("certificate rejected");
        http.answer(404, json!({}));
        http.answer(200, json!({}));
        http.answer(200, json!({"status":"warn","checks":[]}));
        http.fail("timeout");
        http.answer(200, json!({"status":"ok","checks":[]}));
        let settings = Settings::new(Sre.settings(), BTreeMap::new());
        let mut run = Run::new("sre", 1, 1, &settings, &mut http, "https://test", "K", None);
        for expected in [
            Probe::Mixed,
            Probe::Missing,
            Probe::Missing,
            Probe::Clean,
            Probe::Retry,
        ] {
            let board = read(&mut run, "https://shed.local");
            assert_eq!(Probe::from_board(&board), expected);
            if expected == Probe::Missing {
                let previous = BTreeMap::from([("s:shed.local".into(), "down".into())]);
                assert!(!headline(&[board], &previous).contains("restored"));
            }
        }
    }
    #[test]
    fn failed_and_uncertain_delivery_use_same_key_and_one_recovery() {
        use crate::mastodon::testing::Scripted;
        let s = Settings::new(
            Sre.settings(),
            BTreeMap::from([
                ("zone".into(), "utc".into()),
                ("digest_at".into(), "23:59".into()),
            ]),
        );
        let mut http = Scripted::default();
        http.fail("timeout");
        http.answer(200, json!({"id":"99","url":"u"}));
        http.answer(200, json!({"id":"100","url":"v"}));
        let mut run = Run::new("sre", 0, 0, &s, &mut http, "https://test", "key", None);
        for i in [1, 2, 3, 3, 4, 5, 6] {
            run.slot_ms = i * 300000;
            run.now_ms = run.slot_ms;
            let b = Board {
                name: "a.local".into(),
                status: if i < 4 { "down" } else { "ok" }.into(),
                health: None,
                heap_floor: None,
                build: String::new(),
                problems: vec![],
                probe: String::new(),
            };
            let output = publish(&mut run, &[b]);
            if output.is_err() {
                assert_eq!(i, 3);
            }
        }
        let calls = http.sent.lock().unwrap();
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[0].headers, calls[1].headers);
        assert_eq!(calls[0].body, calls[1].body);
        let recovery: Value = serde_json::from_slice(&calls[2].body).unwrap();
        assert_eq!(recovery["in_reply_to_id"], "99");
    }
    #[test]
    fn day_of_flapping_and_maintenance_are_quiet() {
        let mut f = Feed::default();
        for i in 1..=288 {
            f.observe(i * 300000, &[("a", i % 2 == 0)]);
            assert!(f.next().is_none());
        }
        f.boards.get_mut("a").unwrap().maintenance = 300 * 300000;
        for i in 289..=300 {
            f.observe(i * 300000, &[("a", i < 300)]);
            assert!(f.next().is_none());
        }
    }
    #[test]
    fn fleet_uses_one_thread_and_recovers_after_two_successes() {
        let mut f = Feed::default();
        let mut posts = vec![];
        for i in 1..=19 {
            let batch =
                ["a", "b", "c", "d", "e", "f", "g", "h"].map(|h| (h, !(12..=13).contains(&i)));
            f.observe(i * 300000, &batch);
            f.observe(i * 300000, &batch);
            f = serde_json::from_str(&serde_json::to_string(&f).unwrap()).unwrap();
            if let Some((id, parent, _)) = f.next() {
                assert_eq!(f.next().unwrap().0, id);
                posts.push((i, parent));
                f.sent(id, "42".into());
            }
        }
        assert_eq!(
            posts,
            [(3, String::new()), (13, "42".into()), (19, String::new())]
        );
    }
}
