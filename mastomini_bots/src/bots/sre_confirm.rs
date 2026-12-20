//! Small per-board confirmation state, independent of successful digest posting.
//! Two observations open/clear transient warnings. Same-slot retries never count twice.
use super::sre_findings::{Finding, Rules};
use super::sre_history;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

const KEY: &str = "sre_confirmation";
const MAX_BYTES: usize = 2048;

/// state (0 normal, 1 pending, 2 open, 3 clearing), last slot, Wi-Fi clear threshold.
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
struct Gate(i64, u64, i16);

impl Gate {
    fn observe(&mut self, bad: bool, clear: bool, slot: u64) {
        if self.1 == slot {
            return;
        }
        self.1 = slot;
        self.0 = match (self.0, bad, clear) {
            (0, true, _) => 1,
            (1, true, _) => 2,
            (1, false, _) => 0,
            (2, _, true) => 3,
            (3, _, true) => 0,
            (3, _, false) => 2,
            (s, _, _) => s,
        };
    }
}

#[derive(Default, Serialize, Deserialize)]
pub struct Confirmation(Vec<(u64, [Gate; 2])>);

impl Confirmation {
    pub fn read(state: &BTreeMap<String, String>) -> Self {
        state
            .get(KEY)
            .filter(|s| s.len() <= MAX_BYTES)
            .and_then(|s| serde_json::from_str::<Self>(s).ok())
            .filter(|s| {
                s.0.len() <= 12
                    && s.0
                        .iter()
                        .all(|(_, g)| g.iter().all(|g| (0..=3).contains(&g.0)))
            })
            .unwrap_or_default()
    }

    pub fn write(self, state: &mut BTreeMap<String, String>) {
        let text = serde_json::to_string(&self).unwrap_or_default();
        if text.len() <= MAX_BYTES {
            state.insert(KEY.into(), text);
        }
    }

    pub fn retain(&mut self, hosts: &[String]) {
        self.0.retain(|(id, _)| hosts.iter().any(|h| key(h) == *id));
    }

    #[allow(clippy::too_many_arguments)]
    pub fn filter(
        &mut self,
        host: &str,
        health: Option<&Value>,
        usual: Option<i16>,
        findings: &mut Vec<Finding>,
        rules: &Rules,
        slot: u64,
        now: u64,
        state: &mut BTreeMap<String, String>,
    ) {
        let id = key(host);
        let i = match self.0.iter().position(|(h, _)| *h == id) {
            Some(i) => i,
            None if self.0.len() < 12 => {
                self.0.push((id, [Gate::default(); 2]));
                self.0.len() - 1
            }
            None => return,
        };
        for (index, rule, check) in [
            (0, "wifi.weak", "wifi.signal"),
            (1, "probe.latency", "probe.latency"),
        ] {
            let gate = &mut self.0[i].1[index];
            let reading = health
                .and_then(|h| h["checks"].as_array())
                .and_then(|checks| checks.iter().find(|c| c["id"] == check));
            let value = reading.and_then(|c| c["value"].as_f64());
            let wifi_limit = reading.and_then(|c| c["limit"].as_f64()).unwrap_or(-75.0);
            let candidate = findings.iter().find(|f| f.rule == rule).cloned();
            findings.retain(|f| f.rule != rule);
            let Some(value) = value else {
                // Missing data is not recovery or a second confirming observation.
                if gate.1 != slot {
                    gate.0 = match gate.0 {
                        1 => 0,
                        3 => 2,
                        s => s,
                    };
                    gate.1 = slot;
                }
                if gate.0 >= 2 {
                    findings.push(Finding {
                        rule,
                        action: rules.action(rule),
                        text: format!("{check}: no current reading; waiting to confirm recovery"),
                        event: false,
                        age: String::new(),
                    });
                }
                continue;
            };
            if index == 0 && gate.0 == 0 {
                gate.2 = usual.unwrap_or(-69).saturating_sub(3);
            }
            let bad = if index == 0 {
                if gate.0 == 0 {
                    candidate.is_some()
                } else {
                    value < wifi_limit && value < f64::from(gate.2.saturating_sub(3))
                }
            } else {
                value >= 5000.0
            };
            let clear = if index == 0 {
                value >= wifi_limit + 3.0 || value >= f64::from(gate.2)
            } else {
                value < 4000.0
            };
            let previous = gate.0;
            gate.observe(bad, clear, slot);
            let detail = if index == 0 {
                format!("Wi-Fi {value:.0} dBm")
            } else {
                format!("Health request {value:.0} ms including connection and TLS")
            };
            if previous != gate.0 {
                let status = match gate.0 {
                    1 => "pending",
                    2 => "confirmed",
                    3 => "clearing",
                    _ => "cleared",
                };
                sre_history::event(state, now, host, check, status, &detail);
            }
            if gate.0 >= 2 {
                let text = if gate.0 == 3 {
                    format!("{detail}; first healthy reading, waiting for one more")
                } else {
                    format!("{detail}; warning confirmed on repeated readings")
                };
                findings.push(Finding {
                    rule,
                    action: rules.action(rule),
                    text,
                    event: false,
                    age: String::new(),
                });
            }
        }
    }
}

fn key(host: &str) -> u64 {
    let hash = Sha256::digest(host.as_bytes());
    u64::from_le_bytes(hash[..8].try_into().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn warnings_survive_reload_baseline_drift_missing_data_and_hysteresis() {
        let rules = Rules::parse("");
        let mut state = BTreeMap::new();
        let mut tick = |slot, wifi: Option<i16>, latency: u32, usual, expected: usize| {
            let mut confirmation = Confirmation::read(&state);
            let health = wifi.map(|v| {
                json!({"checks":[
                {"id":"wifi.signal","value":v}, {"id":"probe.latency","value":latency}]})
            });
            let mut findings = Vec::new();
            if wifi.is_some_and(|v| v < -75 && v < usual - 6) {
                findings.push(Finding {
                    rule: "wifi.weak",
                    action: rules.action("wifi.weak"),
                    text: String::new(),
                    event: false,
                    age: String::new(),
                });
            }
            // Concrete failures are never filtered/delayed.
            findings.push(Finding {
                rule: "heap.allocations",
                action: rules.action("heap.allocations"),
                text: "2 allocations failed".into(),
                event: false,
                age: String::new(),
            });
            confirmation.filter(
                "a.local",
                health.as_ref(),
                Some(usual),
                &mut findings,
                &rules,
                slot,
                slot * 60_000,
                &mut state,
            );
            assert_eq!(findings.len(), expected + 1, "slot {slot}");
            assert_eq!(findings[0].rule, "heap.allocations");
            confirmation.write(&mut state);
        };
        tick(1, Some(-80), 6000, -60, 0);
        tick(1, Some(-80), 6000, -60, 0); // Posting retry is not a second sample.
        tick(2, Some(-80), 6000, -60, 2);
        tick(3, Some(-80), 4500, -80, 2); // Baseline learning must not clear a real warning.
        tick(4, Some(-70), 100, -80, 2);
        tick(5, None, 0, -80, 2); // No answer is not recovery.
        tick(6, Some(-70), 100, -80, 2);
        tick(7, Some(-70), 100, -80, 0);
        let history = sre_history::read(&state, 7 * 60_000);
        assert!(history
            .events
            .iter()
            .any(|e| e.check == "wifi.signal" && e.status == "confirmed"));
        assert!(history
            .events
            .iter()
            .any(|e| e.check == "probe.latency" && e.status == "cleared"));
    }
    #[test]
    fn two_readings_and_distinct_slots_in_both_directions() {
        let mut g = Gate::default();
        for (slot, bad, clear, expected) in [
            (1, true, false, 1),
            (1, true, false, 1),
            (2, false, true, 0),
            (3, true, false, 1),
            (4, true, false, 2),
            (5, false, false, 2),
            (6, false, true, 3),
            (6, false, true, 3),
            (7, true, false, 2),
            (8, false, true, 3),
            (9, false, true, 0),
        ] {
            g.observe(bad, clear, slot);
            assert_eq!(g.0, expected);
        }
    }
    #[test]
    fn twelve_long_hosts_fit_without_storing_the_names_twice() {
        let c = Confirmation(
            (0..12)
                .map(|i| {
                    (
                        key(&format!("{i}{}", "x".repeat(250))),
                        [Gate(3, u64::MAX, -128); 2],
                    )
                })
                .collect(),
        );
        let mut state = BTreeMap::new();
        c.write(&mut state);
        assert!(state[KEY].len() <= MAX_BYTES);
        assert_eq!(Confirmation::read(&state).0.len(), 12);
    }
}
