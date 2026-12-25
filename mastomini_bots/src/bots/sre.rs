//! The SRE bot's read-only health checks and digest of every board's
//! `/.well-known/ops/health` (miniframework's `ops` feature; see
//! `microcontroller/miniframework/spec/OPS.md`).
//!
//! Checks default to every five minutes; saved schedules keep their own cadence.
//! The digest never changes a board. Independent alert channels handle paging. Approved maintenance
//! runs separately through sre_actions. Both feed policies use Rust for their
//! decisions and wording. Raw findings stay on the configured reporting paths.
//!
//! Each board's answer goes through `sre_findings` first: resets found by
//! the boot time moving, heap and Wi-Fi against the board's own usual, and
//! a rule per finding saying whether it is ignored, posted, or needs a
//! person. The posted status is that judgement, not the board's raw one.
//! A new crash, watchdog, brownout or RST reset also reads the board's
//! error log (`/.well-known/incidents`, `/api/v1/log`) for what came before.
//!
//! Findings whose rule says `issue` are filed in the household tracker
//! first (`sre_issues`), so the notice and the reply can name the issue.
//! Findings that need a person (notify, issue) also go out through
//! `crate::notify` (ntfy, email, DM): once each, before the digest is
//! posted, so a Mastodon outage does not hide them. The connection check
//! sends a test notice to every configured channel.
//!
//! Retries are safe: posts carry per-slot keys, and the remembered
//! digest statuses and findings move only once every post is out. Confirmation
//! and observation history advance independently, once per observation slot.

use super::sre_findings::{self, Action, Finding, Memory, Rules};
use crate::bot::{Bot, BotInfo, Run, RunError};
use crate::mastodon::{HttpRequest, NewStatus, Visibility};
use crate::schedule::Schedule;
use crate::settings::{schedule_from, schedule_settings, Kind, Setting, Settings};
use crate::text::fit;
use serde_json::Value;

#[path = "incidents.rs"]
mod incidents;
pub(crate) use incidents::maintenance;
pub struct Sre;

/// The boards in this household with miniframework's `ops` feature.
/// mastomini-bots itself may be added; the firmware resolves its own name
/// locally (mDNS does not answer itself) and serves on another task.
const TARGETS: &str = "https://mastomini.local
https://nanacoin.local
https://gamematcher.local
https://meritledger.local
https://housemetrics.local
https://ops.local
https://party.local";

/// Boards one run reads; each is one request, and a reply post at most.
const MAX_TARGETS: usize = 12;

/// What one board said.
#[derive(Debug, Clone, PartialEq)]
struct Board {
    /// `nanacoin.local`.
    name: String,
    build: String,
    /// `ok`, `warn`, `fail`, or `down` (no answer) / `none` (no health
    /// endpoint). After triage: the worst finding's action, not the board's
    /// own judgement.
    status: String,
    /// One line per posted finding (before triage: the board's own).
    problems: Vec<String>,
    heap_floor: Option<f64>,
    /// The health answer, for triage.
    health: Option<Value>,
    /// Failed first probe and the outcome of its single confirmation retry.
    probe: String,
}

impl Board {
    fn rank(&self) -> u8 {
        match self.status.as_str() {
            "ok" => 0,
            "none" => 1,
            "warn" => 2,
            "fail" => 3,
            _ => 4,
        }
    }

    /// One line for the reply: `nanacoin.local warn: heap.internal: …`.
    fn line(&self) -> String {
        if self.problems.is_empty() {
            format!("{} {}", self.name, self.status)
        } else {
            format!(
                "{} {}: {}",
                self.name,
                self.status,
                self.problems.join("; ")
            )
        }
    }
}

pub(crate) fn host(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.split('/').next().unwrap_or(rest).to_string()
}

pub(crate) fn targets(settings: &Settings) -> Vec<String> {
    settings
        .get("targets")
        .lines()
        .map(|l| l.trim().trim_end_matches('/'))
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .take(MAX_TARGETS)
        .map(String::from)
        .collect()
}

/// The housemetrics collector for heap trends: the setting, or else the
/// household's `housemetrics.local` when it is one of the boards; `off`
/// turns trends off.
fn collector(settings: &Settings) -> Option<String> {
    match settings.get("collector").trim() {
        "off" => None,
        "" => targets(settings)
            .into_iter()
            .find(|t| host(t) == "housemetrics.local"),
        url => Some(url.to_string()),
    }
}

/// Classify each attempt before shortening its diagnostics.
fn probe_stage(board: &Board) -> &'static str {
    let error = board.problems.join(" ").to_lowercase();
    if error.contains("dns") || error.contains("resolv") {
        "DNS"
    } else if error.contains("tls") || error.contains("certificate") {
        "TLS"
    } else if error.contains("timeout") || error.contains("timed out") {
        "timeout"
    } else if error.contains("http ") {
        "HTTP"
    } else {
        "transport"
    }
}
fn read(run: &mut Run<'_>, base: &str) -> Board {
    let started = std::time::Instant::now();
    let first = read_once(run, base);
    if first.status != "down" {
        return first;
    }
    let mut second = read_once(run, base);
    let stage = if second.status == "down" && probe_stage(&first) != probe_stage(&second) {
        "mixed"
    } else {
        probe_stage(&first)
    };
    second.probe = format!(
        "{stage} · {} ms · First: {}. Retry: {}",
        started.elapsed().as_millis(),
        first
            .problems
            .join("; ")
            .chars()
            .take(48)
            .collect::<String>(),
        if second.status == "down" {
            second
                .problems
                .join("; ")
                .chars()
                .take(64)
                .collect::<String>()
        } else if second.status == "none" {
            "missing health endpoint".into()
        } else {
            "health endpoint answered".into()
        }
    );
    if second.status == "down" {
        second.problems = vec![second.probe.clone()];
    }
    second
}

fn read_once(run: &mut Run<'_>, base: &str) -> Board {
    let name = host(base);
    let req = HttpRequest {
        method: "GET",
        url: format!("{base}/.well-known/ops/health"),
        headers: vec![("Accept".into(), "application/json".into())],
        body: Vec::new(),
    };
    let board = |status: &str, problems: Vec<String>| Board {
        name: name.clone(),
        build: String::new(),
        status: status.into(),
        problems,
        heap_floor: None,
        health: None,
        probe: String::new(),
    };
    let started = std::time::Instant::now();
    let response = match run.http.send_bounded(&req, 8192) {
        Ok(r) => r,
        Err(e) => {
            return board(
                "down",
                vec![format!(
                    "{} ms: no answer ({e})",
                    started.elapsed().as_millis()
                )],
            )
        }
    };
    if response.status == 404 {
        return board(
            "none",
            vec!["no /.well-known/ops/health (ops feature off?)".into()],
        );
    }
    let mut health: Value = match serde_json::from_slice(&response.body) {
        Ok(v) if response.status == 200 => v,
        _ => {
            return board(
                "down",
                vec![format!(
                    "{} ms: HTTP {}{}",
                    started.elapsed().as_millis(),
                    response.status,
                    if response.status == 200 {
                        "; invalid health JSON"
                    } else {
                        ""
                    }
                )],
            )
        }
    };
    observe_latency(&mut health, started.elapsed().as_millis() as u64);
    let problems = health["checks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["status"].as_str().is_some_and(|s| s != "ok"))
        .map(|c| {
            format!(
                "{}: {}",
                c["id"].as_str().unwrap_or("?"),
                c["summary"].as_str().unwrap_or("")
            )
        })
        .collect();
    // An answer without a status we know is a board we can't vouch for.
    let Some(status) = health["status"]
        .as_str()
        .filter(|s| matches!(*s, "ok" | "warn" | "fail"))
    else {
        return board("none", vec!["unrecognized health status".into()]);
    };
    let mut result = board(status, problems);
    result.heap_floor = health["checks"]
        .as_array()
        .and_then(|checks| checks.iter().find(|c| c["id"] == "heap.internal"))
        .and_then(|c| c["limit"].as_f64())
        .filter(|v| v.is_finite() && *v > 0.0);
    result.health = Some(health.clone());
    result.build = health["build"]
        .as_str()
        .unwrap_or("")
        .chars()
        .take(128)
        .collect();
    result
}

/// Observer-side duration includes connection/TLS/body transfer, not just app CPU.
fn observe_latency(health: &mut Value, elapsed_ms: u64) {
    let status = if elapsed_ms >= 15_000 {
        "fail"
    } else if elapsed_ms >= 5_000 {
        "warn"
    } else {
        "ok"
    };
    if let Some(checks) = health["checks"].as_array_mut() {
        checks.push(serde_json::json!({
            "id": "probe.latency", "status": status,
            "summary": format!("Health response took {elapsed_ms} ms; check network and server load"),
            "value": elapsed_ms, "limit": 5000, "unit": "ms", "runbook": "network"
        }));
        if status == "fail" || (status == "warn" && health["status"] == "ok") {
            health["status"] = status.into();
        }
    }
}

/// What a board's error log says about the boot before this one. Bounded,
/// and never fails: an unreadable log is said so.
fn evidence(run: &mut Run<'_>, base: &str) -> String {
    let mut get = |path: &str, limit: usize| {
        let req = HttpRequest {
            method: "GET",
            url: format!("{base}{path}"),
            headers: vec![("Accept".into(), "application/json".into())],
            body: Vec::new(),
        };
        run.http
            .send_bounded(&req, limit)
            .ok()
            .filter(|r| r.status == 200)
            .and_then(|r| serde_json::from_slice::<Value>(&r.body).ok())
    };
    let incidents = get("/.well-known/incidents", 16 * 1024);
    let log = get("/api/v1/log?limit=0", 8 * 1024);
    format!(
        "{}. Error log: {base}/.well-known/incidents",
        sre_findings::evidence(incidents.as_ref(), log.as_ref())
    )
}

/// A finding that needs a person: fingerprint, level, line.
struct Notice {
    fp: String,
    level: u8,
    host: String,
    rule: &'static str,
    /// The finding's own text (with its evidence), for an issue body.
    text: String,
    /// The board reply line it appears as.
    problem: String,
    /// What happened, for a subject line.
    summary: String,
    line: String,
}

/// What [`judge`] decided.
struct Judged {
    memory: Memory,
    cleared: Vec<String>,
    notices: Vec<Notice>,
}

/// Judges every board: sets its status and lines from its findings, and
/// returns the new memory, the cleared conditions and the notices. Observation
/// history and confirmation survive failed posts; digest memory commits after posting.
fn judge(run: &mut Run<'_>, boards: &mut [Board], bases: &[String]) -> Judged {
    let rules = Rules::parse(run.settings.get("runbook_rules"));
    let old = Memory::read(&run.state);
    let mut confirmation = super::sre_confirm::Confirmation::read(&run.state);
    confirmation.retain(&boards.iter().map(|b| b.name.clone()).collect::<Vec<_>>());
    let mut memory = Memory {
        b: Vec::new(),
        o: old.o.clone(),
    };
    let mut found: Vec<(String, Vec<Finding>)> = Vec::new();
    for (board, base) in boards.iter_mut().zip(bases) {
        let was_down = run
            .state
            .get(&format!("s:{}", board.name))
            .map(String::as_str)
            == Some("down");
        if !board.probe.is_empty() {
            super::sre_history::event(
                &mut run.state,
                run.now_ms,
                &board.name,
                "reachability",
                if board.status == "down" {
                    "unreachable"
                } else if board.status == "none" {
                    "missing health endpoint"
                } else {
                    "retry succeeded"
                },
                &board.probe,
            );
        } else if board.health.is_some()
            && (was_down
                || super::sre_history::read(&run.state, run.now_ms)
                    .events
                    .iter()
                    .rev()
                    .find(|e| e.host == board.name && e.check == "reachability")
                    .is_some_and(|e| e.status != "restored"))
        {
            super::sre_history::event(
                &mut run.state,
                run.now_ms,
                &board.name,
                "reachability",
                "restored",
                "Health endpoint answered",
            );
        }
        let mut findings = match board.health.as_ref() {
            Some(health) => {
                super::sre_history::checks(&mut run.state, run.now_ms, &board.name, health);
                let t = sre_findings::triage(
                    &board.name,
                    health,
                    old.board(&board.name),
                    was_down,
                    run.now_ms,
                    &rules,
                );
                memory.b.push(t.memory);
                let mut findings = t.findings;
                if t.evidence {
                    let said = evidence(run, base);
                    if let Some(f) = findings.iter_mut().find(|f| f.event) {
                        f.text = format!("{}. {said}", f.text);
                    }
                }
                for f in findings.iter().filter(|f| f.event) {
                    super::sre_history::event(
                        &mut run.state,
                        run.now_ms,
                        &board.name,
                        f.rule,
                        "reset",
                        &f.text,
                    );
                }
                findings
            }
            None => {
                memory.b.extend(old.board(&board.name).cloned());
                let rule = if board.status == "none" {
                    "no-ops"
                } else {
                    "down"
                };
                vec![sre_findings::unreachable(
                    rule,
                    board.problems.join("; "),
                    &rules,
                )]
            }
        };
        confirmation.filter(
            &board.name,
            board.health.as_ref(),
            old.board(&board.name)
                .and_then(|m| sre_findings::median(&m.w)),
            &mut findings,
            &rules,
            run.slot_ms,
            run.now_ms,
            &mut run.state,
        );
        board.health = None;
        found.push((board.name.clone(), findings));
    }
    confirmation.write(&mut run.state);
    let mut cleared = sre_findings::track(&mut memory.o, &mut found, run.now_ms);
    // Loss of instrumentation cannot clear a previously observed condition.
    cleared.retain(|line| {
        boards.iter().any(|b| {
            !matches!(b.status.as_str(), "down" | "none")
                && line
                    .split_once(' ')
                    .is_some_and(|(name, _)| name == b.name.trim_end_matches(".local"))
        })
    });
    let mut notices = Vec::new();
    for (host, findings) in &found {
        // An event is one reset: the boot it started names it.
        let boot = memory.board(host).map_or(0, |b| b.t);
        for f in findings.iter().filter(|f| f.action >= Action::Notify) {
            notices.push(Notice {
                fp: if f.event {
                    format!("{host}|{}|{boot}", f.rule)
                } else {
                    format!("{host}|{}", f.rule)
                },
                level: f.action as u8,
                host: host.clone(),
                rule: f.rule,
                text: f.text.clone(),
                problem: f.line(),
                summary: format!("{host}: {}", f.text),
                line: format!("{host}: {}", f.line()),
            });
        }
    }
    for (board, (_, findings)) in boards.iter_mut().zip(found) {
        let worst = findings
            .iter()
            .map(|f| f.action)
            .max()
            .unwrap_or(Action::Ignore);
        if !matches!(board.status.as_str(), "down" | "none") {
            board.status = match worst {
                Action::Notify | Action::Issue => "fail",
                Action::Digest => "warn",
                Action::Ignore => "ok",
            }
            .into();
        }
        board.problems = findings
            .iter()
            .filter(|f| f.action > Action::Ignore)
            .map(Finding::line)
            .collect();
    }
    Judged {
        memory,
        cleared,
        notices,
    }
}

/// Files the `issue` findings and closes stale ones; each filed finding's
/// notice and reply line gain "Issue #12". Returns the closed issue ids.
fn issues(run: &mut Run<'_>, boards: &mut [Board], notices: &mut [Notice]) -> Vec<u64> {
    use super::sre_issues::{self, Filing};
    if !sre_issues::configured(run.settings) {
        return Vec::new();
    }
    let issue = Action::Issue as u8;
    let filings: Vec<Filing> = notices
        .iter()
        .filter(|n| n.level == issue)
        .map(|n| Filing::new(&n.host, n.rule, &n.text, Rules::todo(n.rule)))
        .collect();
    for (fp, result) in sre_issues::file(run, &filings) {
        let Ok(note) = result else { continue };
        for n in notices.iter_mut().filter(|n| {
            n.level == issue && format!("{}|{}", n.host, sre_issues::family(n.rule)) == fp
        }) {
            let filed = format!(" Issue {note}.");
            for b in boards.iter_mut().filter(|b| b.name == n.host) {
                for p in b.problems.iter_mut().filter(|p| **p == n.problem) {
                    p.push_str(&filed);
                }
            }
            n.line.push_str(&filed);
        }
    }
    let current: Vec<String> = notices
        .iter()
        .map(|n| format!("{}|{}", n.host, sre_issues::family(n.rule)))
        .collect();
    sre_issues::close_stale(run, &current)
}

/// Sends what is new, worse or due a reminder, in one message per run.
/// Remembered at once (the run's state is kept even if posting fails), so
/// a retried digest never notifies twice. Never fails the run.
fn notify(run: &mut Run<'_>, notices: &[Notice]) {
    use crate::notify::{deliver, quiet, Ledger, Message};
    if crate::notify::channels(run.settings).is_empty() {
        return;
    }
    let mut ledger = Ledger::read(&run.state);
    let current: Vec<(String, u8)> = notices.iter().map(|n| (n.fp.clone(), n.level)).collect();
    let renotify = run.settings.number("notify_renotify_days").max(0) as u32;
    let due = ledger.due(&current, run.now_ms, renotify);
    let cap = run.settings.number("notify_max_per_day").clamp(1, 24) as u8;
    if due.is_empty() || quiet(run.settings, run.now_ms) || !ledger.room(run.now_ms, cap) {
        // Forgotten fingerprints still have to stay forgotten.
        ledger.write(&mut run.state);
        return;
    }
    let sending: Vec<&Notice> = notices.iter().filter(|n| due.contains(&n.fp)).collect();
    let title = match sending.as_slice() {
        [one] => format!("[SRE] {}", fit(&one.summary, 90)),
        many => format!("[SRE] {} findings need you", many.len()),
    };
    let body = sending
        .iter()
        .map(|n| n.line.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    let issue = sending.iter().any(|n| n.level == Action::Issue as u8);
    let message = Message {
        title,
        body,
        priority: if issue { 3 } else { 4 },
    };
    match deliver(run, &message, &run.slot_ms.to_string()) {
        Ok(_) => {
            let sent: Vec<(String, u8)> = sending.iter().map(|n| (n.fp.clone(), n.level)).collect();
            ledger.mark(&sent, run.now_ms);
        }
        Err(e) => run.log(format!("Notification not delivered: {e}")),
    }
    ledger.write(&mut run.state);
}

/// `GET /api/v1/bots/sre/overview`: what the `/sre` page shows, from the
/// bot's memory only (no board is called). Secrets never appear: only
/// which channels are set up.
pub fn overview(
    settings: &Settings,
    state: &std::collections::BTreeMap<String, String>,
    record_bytes: usize,
) -> Value {
    use serde_json::json;
    const MIN: u64 = 60_000;
    let memory = Memory::read(state);
    let rules = Rules::parse(settings.get("runbook_rules"));
    let reset = |k: char| match k {
        'c' => "crash",
        'w' => "watchdog",
        'm' => "RST button",
        'g' => "hung, needed RST",
        'b' => "brownout",
        'p' => "power on (unplugged)",
        's' => "planned restart",
        _ => "other",
    };
    let boards: Vec<Value> = targets(settings)
        .iter()
        .map(|base| {
            let name = host(base);
            let mem = memory.board(&name);
            json!({
                "host": name,
                "url": base,
                "status": state.get(&format!("s:{name}")),
                "boot_ms": mem.filter(|m| m.t > 0).map(|m| u64::from(m.t) * MIN),
                "resets": mem.map(|m| m.r.iter().rev().map(|(at, k)| json!({"at_ms": u64::from(*at) * MIN, "kind": reset(*k)})).collect::<Vec<_>>()),
                "heap_kib": mem.and_then(|m| m.f.last()),
                "heap_usual_kib": mem.and_then(|m| sre_findings::median(&m.f)),
                "largest_kib": mem.and_then(|m| m.l.last()),
                "largest_usual_kib": mem.and_then(|m| sre_findings::median(&m.l)),
                "rssi": mem.and_then(|m| m.w.last()),
                "rssi_usual": mem.and_then(|m| sre_findings::median(&m.w)),
                "readings": mem.map_or(0, |m| m.f.len()),
            })
        })
        .collect();
    let findings: Vec<Value> = memory
        .o
        .iter()
        .map(|o| {
            json!({"host": o.h, "rule": o.r, "since_ms": u64::from(o.s) * MIN,
                "action": rules.action(&o.r).name(), "todo": Rules::todo(&o.r)})
        })
        .collect();
    let all_rules: Vec<Value> = sre_findings::RULES
        .iter()
        .map(|r| {
            json!({"id": r.id, "default": r.action.name(), "action": rules.action(r.id).name(), "todo": r.todo})
        })
        .collect();
    let log: Vec<String> = state
        .get(crate::notify::LOG)
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    json!({
        "boards": boards,
        "incidents": incidents::report(state),
        "events": super::sre_history::read(state, state.get("last_sample").and_then(|s|s.parse().ok()).unwrap_or(0)).events,
        "findings": findings,
        "observations": state.get("ops_observations").map(|s| s.lines().collect::<Vec<_>>()).unwrap_or_default(),
        "rules": all_rules,
        "notify": {"channels": crate::notify::channels(settings), "log": log},
        "record": {"bytes": record_bytes, "limit": crate::service::RECORD_MAX},
    })
}

/// The rule-written headline: counts, then what changed since last run.
fn headline(boards: &[Board], state: &std::collections::BTreeMap<String, String>) -> String {
    let count = |s: &str| boards.iter().filter(|b| b.status == s).count();
    let mut parts: Vec<String> = ["ok", "warn", "fail", "down", "none"]
        .iter()
        .map(|s| (s, count(s)))
        .filter(|(_, n)| *n > 0)
        .map(|(s, n)| match *s {
            "none" => format!("{n} without health"),
            s => format!("{n} {s}"),
        })
        .collect();
    let was = |b: &Board| state.get(&format!("s:{}", b.name)).cloned();
    let worse: Vec<&str> = boards
        .iter()
        .filter(|b| b.rank() > 0 && was(b).as_deref() != Some(&b.status))
        .map(|b| b.name.trim_end_matches(".local"))
        .collect();
    let better: Vec<&str> = boards
        .iter()
        .filter(|b| {
            matches!(b.status.as_str(), "warn" | "fail" | "ok") && was(b).as_deref() == Some("down")
        })
        .map(|b| b.name.trim_end_matches(".local"))
        .collect();
    if !worse.is_empty() {
        parts.push(format!("New: {}", worse.join(", ")));
    }
    if !better.is_empty() {
        parts.push(format!("Reachability restored: {}", better.join(", ")));
    }
    let cleared: Vec<&str> = boards
        .iter()
        .filter(|b| b.rank() == 0 && was(b).is_some_and(|s| matches!(s.as_str(), "warn" | "fail")))
        .map(|b| b.name.trim_end_matches(".local"))
        .collect();
    if !cleared.is_empty() {
        parts.push(format!("Health checks cleared: {}", cleared.join(", ")));
    }
    format!("SRE digest: {}.", parts.join(", "))
}

/// Same observation batch is evidence of correlation, not a proven cause or
/// precise outage time. In particular, a collector/network outage may hide
/// every healthy board at once. Never restart in response to this finding.
fn correlated(boards: &[Board]) -> Option<String> {
    let down: Vec<_> = boards
        .iter()
        .filter(|b| b.status == "down")
        .map(|b| b.name.as_str())
        .collect();
    (down.len() >= 2).then(|| format!("Shared observation: health checks failed together for {}. Check the observer and network first. Cause unknown. No restarts.", down.join(", ")))
}

impl Bot for Sre {
    fn info(&self) -> BotInfo {
        BotInfo {
            id: "sre",
            name: "SRE digest",
            description: "Health digests and optional heap trends. Maintenance uses a separate, opt-in approval flow.",
            schedule: Schedule::Manual,
            // A digest is still useful at lunchtime; by evening, skip it.
            grace_minutes: 240,
            default_instance: "https://mastomini.local",
            uses_llm: false,
            needs_mastodon: true,
        }
    }

    fn settings(&self) -> Vec<Setting> {
        let mut s = schedule_settings("every", "07:30", "us_eastern", "5");
        s.extend(crate::notify::settings());
        s.extend(super::sre_issues::settings());
        s.extend([
            Setting::new("targets", "Boards", Kind::LongText { placeholders: vec![] }, TARGETS)
                .help("One base URL per line. Each needs miniframework's ops feature; # starts a comment."),
            Setting::new("feed_policy","Posting policy",Kind::Choice{options:vec![("incidents","Incidents and daily digest"),("legacy","Every changed digest (legacy)")]},"incidents").help("Three missed checks open one thread. Two consecutive valid health responses without retries clear it. Wait 30 minutes before opening another. Legacy mode uses the all-clear and per-board reply settings."),
            Setting::new("digest_at","Daily digest time",Kind::Time,"07:30").help("First scheduled check at or after this local time."),
            Setting::new("post_when_ok", "Post when every board is ok", Kind::Toggle, "no")
                .help("A short all-clear proves the bot itself is alive."),
            Setting::new("admin_digest", "Weekly admin digest", Kind::Toggle, "no")
                .help("Adds counts and firmware drift once per UTC week (Monday boundary), on the first daily run. No names or report text."),
            Setting::new("admin_key", "Mastomini read-only admin key", Kind::Secret, "").optional()
                .help("Separate from the posting key. Requires an admin account with admin:read scope, on the same server."),
            Setting::new("expected_builds", "Verified firmware builds", Kind::LongText { placeholders: vec![] }, "").optional()
                .help("One host=build per line from boardsafe verified receipts. Missing or dev fingerprints are unknown."),
            Setting::new("collector", "Housemetrics trend source", Kind::Text, "").optional()
                .help("Empty: housemetrics.local, when it is in Boards. Another base URL to use that, or off. Reads at most four boards sequentially; estimates need fresh, continuous heap and uptime samples. No automatic actions."),
            Setting::new("ops_enabled", "Allow restarts after approval", Kind::Toggle, "no")
                .help("Requires this bot to be on, a successful dry run, and approval of the exact action. Starts off."),
            Setting::new("ops_board", "Board to restart", Kind::Text, "").optional()
                .help("For example https://housemetrics.local. Choose a monitored board that supports planned restarts. Leave blank for monitoring without restarts."),
            Setting::new("ops_safe_key", "Maintenance access key", Kind::Secret, "").optional()
                .help("From the target board's deployment configuration. Lets SRE inspect and prepare maintenance; a restart also needs your approval and the separate approval key."),
            Setting::new("ops_approval_key", "Restart approval key", Kind::Secret, "").optional()
                .help("From the same board's deployment configuration. Used after you approve a particular restart. Leave blank to prevent SRE from restarting boards."),
            Setting::new("ops_quiet_utc", "Restart quiet window (UTC)", Kind::Time, "02:00")
                .help("Thirty minutes starting here. The pending action shows its exact time before approval."),
            Setting::new("ops_admin_id", "Approval admin account ID", Kind::Text, "").optional()
                .help("Optional exact account ID on this bot's Mastodon server, not a display name. Reply to the displayed digest with approve and the pending action's code."),
            Setting::new("runbook_rules", "Rule overrides", Kind::LongText { placeholders: vec![] }, "").optional()
                .help("One rule = action per line (ignore, digest, notify, issue); # starts a comment. Rules: down, no-ops, reset.power, reset.planned, reset.fault, reset.fault.repeat, reset.manual, reset.hung, reset.hung.repeat, reset.brownout, reset.other, heap.low, heap.fragmented, heap.allocations, heap.learning, wifi.weak, probe.latency, check.fail, check.warn. Wi-Fi and latency warnings need two bad readings and two healthy readings to clear."),
            Setting::new("max_replies", "Most board replies per digest", Kind::Number { min: 0, max: MAX_TARGETS as i64 }, "5"),
            Setting::new(
                "visibility",
                "Who sees its posts",
                Kind::Choice {
                    options: vec![
                        ("private", "Followers only"),
                        ("unlisted", "Everyone, but not in public timelines"),
                        ("public", "Everyone"),
                    ],
                },
                "private",
            ),
        ]);
        s
    }

    fn schedule(&self, settings: &Settings) -> Schedule {
        schedule_from(settings)
    }

    fn ready(&self, settings: &Settings) -> Result<(), String> {
        if targets(settings).is_empty() {
            return Err("List at least one board".into());
        }
        Ok(())
    }

    fn check(&self, run: &mut Run<'_>) -> Result<String, RunError> {
        let acct = run.mastodon().verify_credentials()?;
        let boards: Vec<Board> = targets(run.settings).iter().map(|t| read(run, t)).collect();
        let lines: Vec<String> = boards
            .iter()
            .map(|b| format!("{} {}", b.name, b.status))
            .collect();
        let channels = crate::notify::channels(run.settings);
        let notices = if channels.is_empty() {
            "No notification channel set up.".to_string()
        } else {
            let test = crate::notify::Message {
                title: "[SRE] Test notice".into(),
                body: "The SRE bot can reach you here.".into(),
                priority: 3,
            };
            let key = format!("test:{}", run.now_ms);
            let results: Vec<String> = channels
                .iter()
                .map(|c| match crate::notify::send(run, c, &test, &key) {
                    Ok(()) => format!("{c} ok"),
                    Err(e) => format!("{c}: {e}"),
                })
                .collect();
            format!("Test notice: {}.", results.join(", "))
        };
        Ok(format!("Posts as {acct}. {}. {notices}", lines.join(", ")))
    }

    fn run(&self, run: &mut Run<'_>) -> Result<String, RunError> {
        let settings = run.settings;
        let bases = targets(settings);
        let mut boards: Vec<Board> = bases.iter().map(|t| read(run, t)).collect();
        let Judged {
            memory,
            cleared,
            mut notices,
        } = judge(run, &mut boards, &bases);
        let closed = issues(run, &mut boards, &mut notices);
        notify(run, &notices);
        super::sre_history::record(
            &mut run.state,
            run.now_ms,
            &boards
                .iter()
                .map(|b| (b.name.as_str(), b.status.as_str()))
                .collect::<Vec<_>>(),
        );
        let shared = correlated(&boards);
        if shared.is_some() {
            run.state.insert("shared_probe_failure".into(), "1".into());
        } else {
            run.state.remove("shared_probe_failure");
        }
        let mut observations = Vec::new();
        if !closed.is_empty() {
            let ids: Vec<String> = closed.iter().map(|id| format!("#{id}")).collect();
            observations.push(format!(
                "Closed as stale (not seen for {} days): issue {}.",
                settings.number("tracker_close_days"),
                ids.join(", ")
            ));
        }
        if !cleared.is_empty() {
            observations.push(format!(
                "Health changes since the last digest: {}.",
                cleared
                    .iter()
                    .map(|s| s
                        .replace("wifi.weak", "Wi-Fi warning cleared")
                        .replace("probe.latency", "latency returned to normal")
                        .replace(" down", " reachability restored"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if let Some(line) = &shared {
            observations.push(line.clone());
        } else if let Some(collector) = collector(settings) {
            let floors: Vec<_> = boards
                .iter()
                .filter(|b| b.status != "down")
                .filter_map(|b| b.heap_floor.map(|floor| (b.name.as_str(), floor)))
                .collect();
            match super::sre_trends::read(run.http, &collector, &floors, run.now_ms) {
                Ok(trends) => {
                    for t in &trends {
                        observations.push(format!("{}: heap falling {:.1} KiB/h; estimated {:.1} KiB warning threshold at {}. Forecast, not proof of a leak; automatic restarts require configured permission and a responsive board.", t.host, -t.bytes_per_hour / 1024.0, t.floor_bytes / 1024.0, crate::tz::iso(t.estimated_floor_ms)));
                    }
                    run.state.insert(
                        "heap_trends".into(),
                        serde_json::to_string(&trends).unwrap_or_default(),
                    );
                }
                Err(e) => {
                    run.state.remove("heap_trends");
                    observations.push(format!("Heap trends unavailable: {e}"));
                }
            }
        } else {
            run.state.remove("heap_trends");
        }
        if shared.is_some() {
            run.state.remove("heap_trends");
        }
        run.state
            .insert("ops_observations".into(), observations.join("\n"));
        boards.sort_by_key(|b| std::cmp::Reverse(b.rank()));
        run.state
            .insert("last_sample".into(), run.now_ms.to_string());
        if settings.get("feed_policy") == "incidents" {
            memory.write(&mut run.state);
            for b in &boards {
                run.state.insert(format!("s:{}", b.name), b.status.clone());
            }
            return incidents::publish(run, &boards);
        }
        let changed = boards
            .iter()
            .any(|b| run.state.get(&format!("s:{}", b.name)) != Some(&b.status));
        let all_ok = boards.iter().all(|b| b.rank() == 0);
        let admin_due = super::sre_admin::due(run);
        if all_ok
            && !changed
            && !settings.yes("post_when_ok")
            && !admin_due
            && observations.is_empty()
        {
            memory.write(&mut run.state);
            return Ok(format!("All {} boards ok; nothing posted", boards.len()));
        }

        // Frequent probes still notify new findings above. Repeat an unchanged
        // unhealthy digest at most hourly, rather than every five minutes.
        let recent_digest = run
            .state
            .get("last_digest_ms")
            .and_then(|s| s.parse::<u64>().ok())
            .is_some_and(|last| run.now_ms >= last && run.now_ms - last < 3_600_000);
        if !all_ok && !changed && recent_digest && !admin_due && observations.is_empty() {
            memory.write(&mut run.state);
            return Ok(format!(
                "{} boards checked; unchanged digest deferred",
                boards.len()
            ));
        }

        let limit = run.mastodon().max_characters().unwrap_or(500);
        let text = headline(&boards, &run.state);
        let visibility = Visibility::parse(settings.get("visibility"));
        let posted = run.post(&NewStatus {
            text: fit(&text, limit),
            visibility,
            spoiler_text: None,
            in_reply_to_id: None,
        })?;
        run.state.insert("ops_digest_id".into(), posted.id.clone());
        let max_replies = settings.number("max_replies").max(0) as usize;
        for (i, line) in observations.iter().enumerate() {
            run.post_keyed(
                &NewStatus {
                    text: fit(line, limit),
                    visibility,
                    spoiler_text: None,
                    in_reply_to_id: Some(posted.id.clone()),
                },
                &format!("{}:observation:{i}", run.slot_ms),
            )?;
        }
        for board in boards
            .iter()
            .filter(|b| b.rank() > 0 && !(shared.is_some() && b.status == "down"))
            .take(max_replies)
        {
            run.post_keyed(
                &NewStatus {
                    text: fit(&board.line(), limit),
                    visibility,
                    spoiler_text: None,
                    in_reply_to_id: Some(posted.id.clone()),
                },
                &format!("{}:{}", run.slot_ms, board.name),
            )?;
        }
        weekly(run, &boards, &posted.id, visibility, limit, admin_due)?;
        // Remembered only now: a failed reply retries with the same "New:"
        // and the same new crash.
        memory.write(&mut run.state);
        for b in &boards {
            run.state.insert(format!("s:{}", b.name), b.status.clone());
        }
        run.state
            .insert("last_digest_ms".into(), run.now_ms.to_string());
        Ok(format!("{} — {}", text, posted.url))
    }
}

fn weekly(
    run: &mut Run<'_>,
    boards: &[Board],
    parent_id: &str,
    visibility: Visibility,
    limit: usize,
    admin_due: bool,
) -> Result<(), RunError> {
    if admin_due {
        let week = super::sre_admin::week(run.slot_ms).to_string();
        if run.state.get("admin_pending_week") != Some(&week) {
            let counts = super::sre_admin::counts(run);
            let drift = super::sre_admin::drift(
                run.settings.get("expected_builds"),
                &boards
                    .iter()
                    .map(|b| (b.name.as_str(), b.build.as_str()))
                    .collect::<Vec<_>>(),
            );
            run.state.insert("admin_pending_counts".into(), counts);
            run.state.insert("admin_pending_drift".into(), drift);
            run.state
                .insert("admin_pending_parent".into(), parent_id.to_owned());
            run.state.insert("admin_pending_week".into(), week.clone());
        }
        let counts = run
            .state
            .get("admin_pending_counts")
            .cloned()
            .unwrap_or_default();
        let drift = run
            .state
            .get("admin_pending_drift")
            .cloned()
            .unwrap_or_default();
        let parent = run.state.get("admin_pending_parent").cloned();
        for (index, line) in [counts.as_str(), drift.as_str()].iter().enumerate() {
            run.post_keyed(
                &NewStatus {
                    text: fit(line, limit),
                    visibility,
                    spoiler_text: None,
                    in_reply_to_id: parent.clone(),
                },
                &format!("admin:{}:{index}", super::sre_admin::week(run.slot_ms)),
            )?;
        }
        run.state
            .insert("admin_digest".into(), format!("{counts}\n{drift}"));
        run.state.insert(
            "admin_week".into(),
            super::sre_admin::week(run.slot_ms).to_string(),
        );
        for key in [
            "admin_pending_counts",
            "admin_pending_drift",
            "admin_pending_parent",
            "admin_pending_week",
        ] {
            run.state.remove(key);
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mastodon::testing::Scripted;
    use serde_json::json;
    use std::collections::BTreeMap;

    fn settings(values: &[(&str, &str)]) -> Settings {
        let values: BTreeMap<String, String> = values
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        // These fixtures exercise the optional original digest policy.
        let mut values = values;
        values.insert("feed_policy".into(), "legacy".into());
        Settings::new(Sre.settings(), values)
    }

    fn health(status: &str, checks: Value) -> Value {
        json!({"schema": "miniframework.health/1", "status": status, "checks": checks})
    }

    #[test]
    fn unreachable_probe_retries_once_and_keeps_both_results() {
        let mut http = Scripted::default();
        http.fail("TLS timeout");
        http.answer(200, health("ok", json!([])));
        http.fail("connection refused");
        http.fail("connection refused again");
        let sent = http.sent.clone();
        let s = settings(&[]);
        let mut run = Run::new(
            "sre",
            1,
            1,
            &s,
            &mut http,
            "https://mastomini.local",
            "K",
            None,
        );
        let board = read(&mut run, "https://party.local");
        assert_eq!(board.status, "ok");
        assert!(board.probe.contains("TLS timeout"));
        assert!(board.probe.contains("Retry: health endpoint answered"));
        let board = read(&mut run, "https://party.local");
        assert_eq!(board.status, "down");
        assert!(board.probe.contains("Retry:"));
        assert!(board.probe.contains("connection refused again"));
        assert_eq!(sent.lock().unwrap().len(), 4);
    }

    #[test]
    fn judge_confirms_wifi_even_when_posting_memory_has_not_committed() {
        let mut http = Scripted::default();
        for rssi in [-80, -80, -80, -60, -60, -60] {
            http.answer(
                200,
                health(
                    "ok",
                    json!([{"id":"wifi.signal", "status":if rssi < -75 {"warn"} else {"ok"},
                "value":rssi,"limit":-75}]),
                ),
            );
        }
        let s = settings(&[("targets", "https://a.local")]);
        let mut run = Run::new(
            "sre",
            60_000,
            60_000,
            &s,
            &mut http,
            "https://mastomini.local",
            "K",
            None,
        );
        Memory {
            b: vec![sre_findings::BoardMem {
                h: "a.local".into(),
                w: vec![-60; 5],
                ..Default::default()
            }],
            o: vec![],
        }
        .write(&mut run.state);
        let bases = vec!["https://a.local".to_string()];
        for (slot, expected) in [
            (1, "ok"),
            (1, "ok"),
            (2, "warn"),
            (3, "warn"),
            (3, "warn"),
            (4, "ok"),
        ] {
            run.slot_ms = slot * 60_000;
            run.now_ms = run.slot_ms;
            let mut boards = vec![read(&mut run, &bases[0])];
            let _uncommitted = judge(&mut run, &mut boards, &bases);
            assert_eq!(boards[0].status, expected, "slot {slot}");
        }
        let history = super::super::sre_history::read(&run.state, run.now_ms);
        assert_eq!(
            history
                .events
                .iter()
                .filter(|e| e.status == "confirmed")
                .count(),
            1
        );
        assert_eq!(history.events.last().unwrap().status, "cleared");
    }

    #[test]
    fn restored_reachability_can_still_have_a_health_warning() {
        let mut http = Scripted::default();
        http.answer(200, health("warn", json!([])));
        let s = settings(&[]);
        let mut run = Run::new(
            "sre",
            1,
            1,
            &s,
            &mut http,
            "https://mastomini.local",
            "K",
            None,
        );
        let board = read(&mut run, "https://party.local");
        run.state.insert("s:party.local".into(), "down".into());
        let text = headline(&[board], &run.state);
        assert!(text.contains("1 warn"));
        assert!(text.contains("Reachability restored: party"));
        assert!(!text.contains("Health checks cleared"));
    }

    #[test]
    fn party_is_monitored_and_probe_latency_recovers() {
        assert!(targets(&settings(&[])).contains(&"https://party.local".to_string()));
        let mut slow = health("ok", json!([]));
        observe_latency(&mut slow, 15_000);
        assert_eq!(slow["status"], "fail");
        assert_eq!(slow["checks"][0]["id"], "probe.latency");
        let mut recovered = health("ok", json!([]));
        observe_latency(&mut recovered, 100);
        assert_eq!(recovered["status"], "ok");
        assert_eq!(recovered["checks"][0]["value"], 100);
        assert_eq!(recovered["checks"][0]["status"], "ok");
    }

    #[test]
    fn weekly_admin_retry_keeps_payloads_and_uses_a_separate_read_key() {
        let mut http = Scripted::default();
        let s = settings(&[
            ("targets", "https://board.local"),
            ("admin_digest", "yes"),
            ("admin_key", "READ-ONLY"),
            ("post_when_ok", "no"),
        ]);
        for first in [true, false] {
            http.answer(200, health("ok", json!([])));
            http.answer(
                200,
                json!({"configuration":{"statuses":{"max_characters":140}}}),
            );
            http.answer(200, json!({"id":"1", "url":"https://mastomini.local/1"}));
            if first {
                http.answer(
                    200,
                    json!({"schema":"mastomini.admin-digest/1",
                "unresolved_reports":2,"pending_approvals":0,"invites_expiring_7d":1}),
                );
            }
            http.answer(200, json!({"id":"2","url":"https://mastomini.local/2"}));
            http.answer(
                if first { 503 } else { 200 },
                json!({"id":"3","url":"https://mastomini.local/3"}),
            );
        }
        http.answer(200, health("ok", json!([])));
        let sent = http.sent.clone();
        let mut run = Run::new(
            "sre",
            1_790_000_000_000,
            1_790_000_000_000,
            &s,
            &mut http,
            "https://mastomini.local",
            "POST-KEY",
            None,
        );
        run.state.insert(
            "admin_local".into(),
            "Bots: 2 off, 1 last runs failed".into(),
        );
        assert!(Sre.run(&mut run).is_err());
        assert!(!run.state.contains_key("admin_week"));
        assert!(run.state.contains_key("admin_pending_counts"));
        assert!(Sre.run(&mut run).is_ok());
        assert!(run.state.contains_key("admin_week"));
        assert!(!run.state.contains_key("admin_pending_counts"));
        assert!(Sre.run(&mut run).unwrap().contains("nothing posted"));
        let sent = sent.lock().unwrap();
        let admin: Vec<_> = sent
            .iter()
            .filter(|r| r.url.ends_with("/admin/digest"))
            .collect();
        assert_eq!(admin.len(), 1);
        assert!(admin[0]
            .headers
            .iter()
            .any(|(k, v)| k == "Authorization" && v == "Bearer READ-ONLY"));
        let counts: Vec<_> = sent
            .iter()
            .filter(|r| String::from_utf8_lossy(&r.body).contains("Bots: 2 off"))
            .collect();
        assert_eq!(counts.len(), 2);
        assert_eq!(counts[0].body, counts[1].body);
        assert_eq!(counts[0].headers, counts[1].headers);
    }

    #[test]
    fn digest_posts_a_headline_and_one_reply_per_unhealthy_board() {
        let http = Scripted::default();
        http.answer(
            200,
            health(
                "ok",
                json!([{"id": "clock", "status": "ok", "summary": "Clock set"}]),
            ),
        );
        http.answer(
            200,
            health(
                "warn",
                json!([{"id": "store.entries", "status": "warn", "summary": "Store: 85% used", "runbook": "storage"}]),
            ),
        );
        http.fail("connection refused");
        http.fail("connection refused again");
        http.answer(
            200,
            json!({"configuration": {"statuses": {"max_characters": 140}}}),
        );
        http.answer(
            200,
            json!({"id": "10", "url": "https://mastomini.local/@sre/10"}),
        );
        http.answer(
            200,
            json!({"id": "11", "url": "https://mastomini.local/@sre/11"}),
        );
        http.answer(
            200,
            json!({"id": "12", "url": "https://mastomini.local/@sre/12"}),
        );
        let sent = http.sent.clone();
        let s = settings(&[(
            "targets",
            "https://mastomini.local\nhttps://nanacoin.local/\n# off for now\nhttps://gamematcher.local",
        )]);
        let mut http = http;
        let mut run = Run::new(
            "sre",
            1,
            1,
            &s,
            &mut http,
            "https://mastomini.local",
            "K",
            None,
        );
        run.state.insert("s:mastomini.local".into(), "fail".into());
        let summary = Sre.run(&mut run).unwrap();
        assert!(summary.contains("1 ok, 1 warn, 1 down"), "{summary}");
        assert!(summary.contains("New: gamematcher, nanacoin"), "{summary}");
        assert!(
            summary.contains("Health checks cleared: mastomini"),
            "{summary}"
        );

        let sent = sent.lock().unwrap();
        assert_eq!(
            sent[0].url,
            "https://mastomini.local/.well-known/ops/health"
        );
        assert_eq!(sent[1].url, "https://nanacoin.local/.well-known/ops/health");
        let bodies: Vec<Value> = sent[5..]
            .iter()
            .map(|r| serde_json::from_slice(&r.body).unwrap())
            .collect();
        assert_eq!(bodies[0]["visibility"], "private");
        // Worst first: the down board, then the warning, each under the headline.
        assert!(bodies[1]["status"]
            .as_str()
            .unwrap()
            .starts_with("gamematcher.local down"));
        assert!(bodies[2]["status"]
            .as_str()
            .unwrap()
            .contains("store.entries: Store: 85% used (runbook storage) (new)."));
        assert_eq!(bodies[2]["in_reply_to_id"], "10");
        assert!(bodies
            .iter()
            .all(|b| b["status"].as_str().unwrap().chars().count() <= 140));
        assert_eq!(run.state["s:gamematcher.local"], "down");
        assert_eq!(run.state["s:mastomini.local"], "ok");
    }

    #[test]
    fn a_quiet_all_clear_posts_nothing_when_asked() {
        let mut http = Scripted::default();
        http.answer(200, health("ok", json!([])));
        let s = settings(&[
            ("targets", "https://nanacoin.local"),
            ("post_when_ok", "no"),
        ]);
        let mut run = Run::new(
            "sre",
            1,
            1,
            &s,
            &mut http,
            "https://mastomini.local",
            "K",
            None,
        );
        run.state.insert("s:nanacoin.local".into(), "ok".into());
        assert_eq!(
            Sre.run(&mut run).unwrap(),
            "All 1 boards ok; nothing posted"
        );
    }

    #[test]
    fn housemetrics_in_boards_is_the_trend_source_by_default() {
        let with = settings(&[]);
        assert_eq!(
            collector(&with).as_deref(),
            Some("https://housemetrics.local")
        );
        let other = settings(&[("collector", "https://metrics.lan")]);
        assert_eq!(collector(&other).as_deref(), Some("https://metrics.lan"));
        assert_eq!(collector(&settings(&[("collector", "off")])), None);
        let without = settings(&[("targets", "https://nanacoin.local")]);
        assert_eq!(collector(&without), None);
    }

    #[test]
    fn a_board_without_the_feature_is_named_not_failed() {
        let mut http = Scripted::default();
        http.answer(404, json!({"error": "not_found"}));
        let s = settings(&[]);
        let mut run = Run::new(
            "sre",
            1,
            1,
            &s,
            &mut http,
            "https://mastomini.local",
            "K",
            None,
        );
        let board = read(&mut run, "https://minicloud.local");
        assert_eq!(
            (board.name.as_str(), board.status.as_str()),
            ("minicloud.local", "none")
        );
    }

    #[test]
    fn a_new_crash_is_posted_with_its_error_log_and_an_old_one_is_not() {
        let crashed = |uptime_ms: u64| {
            json!({"status": "warn", "uptime_ms": uptime_ms, "checks": [
                {"id": "reset", "status": "warn", "summary": "Last reset: crash", "runbook": "crash"}
            ]})
        };
        let http = Scripted::default();
        http.answer(200, crashed(3_600_000));
        http.answer(
            200,
            json!({"boot_id": 7, "reset_reason": "crash", "previous": {"boot_id": 6,
                "events": [{"kind": "allocation_failed", "code": 0, "count": 2, "bytes": 4096}], "counters": []}}),
        );
        http.answer(
            200,
            json!({"lines": [], "previous": "E (88) http: out of memory", "previous_reason": "crash"}),
        );
        http.answer(
            200,
            json!({"configuration": {"statuses": {"max_characters": 500}}}),
        );
        http.answer(200, json!({"id": "1", "url": "https://mastomini.local/1"}));
        http.answer(200, json!({"id": "2", "url": "https://mastomini.local/2"}));
        // The next day: same boot, so the crash is not news again.
        http.answer(200, crashed(3_600_000 + 86_400_000));
        http.answer(
            200,
            json!({"configuration": {"statuses": {"max_characters": 500}}}),
        );
        http.answer(200, json!({"id": "3", "url": "https://mastomini.local/3"}));
        let sent = http.sent.clone();
        let s = settings(&[
            ("targets", "https://gamematcher.local"),
            ("post_when_ok", "no"),
        ]);
        let mut http = http;
        let mut run = Run::new(
            "sre",
            1_790_000_000_000,
            1_790_000_000_000,
            &s,
            &mut http,
            "https://mastomini.local",
            "K",
            None,
        );
        let summary = Sre.run(&mut run).unwrap();
        assert!(summary.contains("1 warn"), "{summary}");
        {
            let sent = sent.lock().unwrap();
            assert_eq!(
                sent[1].url,
                "https://gamematcher.local/.well-known/incidents"
            );
            let reply: Value = serde_json::from_slice(&sent[5].body).unwrap();
            let text = reply["status"].as_str().unwrap();
            assert!(text.starts_with("gamematcher.local warn: crashed 60 min ago. Before the reset: allocation_failed x2 (4096 B); last log line \"E (88) http: out of memory\". Error log: https://gamematcher.local/.well-known/incidents. A software fault, not an unplug."), "{text}");
        }
        run.now_ms += 86_400_000;
        run.slot_ms += 86_400_000;
        let summary = Sre.run(&mut run).unwrap();
        assert!(
            summary.contains("1 ok, Health checks cleared: gamematcher"),
            "{summary}"
        );
        let sent = sent.lock().unwrap();
        assert_eq!(sent.len(), 9, "no second error-log read, no crash reply");
    }

    #[test]
    fn a_finding_that_needs_you_is_sent_once_even_when_the_digest_retries() {
        let http = Scripted::default();
        let unhealthy = || {
            health(
                "fail",
                json!([{"id": "ledger.storage", "status": "fail", "summary": "A journal write failed"}]),
            )
        };
        let config = || json!({"configuration": {"statuses": {"max_characters": 500}}});
        http.answer(200, unhealthy());
        http.answer(200, json!({"id": "n1"}));
        http.answer(200, config());
        http.answer(503, json!({"error": "busy"}));
        http.answer(200, unhealthy());
        http.answer(200, config());
        http.answer(200, json!({"id": "1", "url": "https://mastomini.local/1"}));
        http.answer(200, json!({"id": "2", "url": "https://mastomini.local/2"}));
        let sent = http.sent.clone();
        let s = settings(&[
            ("targets", "https://nanacoin.local"),
            ("notify_ntfy_topic", "house-sre"),
        ]);
        let mut http = http;
        let mut run = Run::new(
            "sre",
            1_790_000_000_000,
            1_790_000_000_000,
            &s,
            &mut http,
            "https://mastomini.local",
            "K",
            None,
        );
        assert!(Sre.run(&mut run).is_err(), "Mastodon was busy");
        assert!(Sre.run(&mut run).is_ok());
        let sent = sent.lock().unwrap();
        let pushes: Vec<_> = sent.iter().filter(|r| r.url.contains("ntfy.sh")).collect();
        assert_eq!(pushes.len(), 1);
        assert_eq!(
            sent[1].url, "https://ntfy.sh/house-sre",
            "before the digest"
        );
        let title = &pushes[0]
            .headers
            .iter()
            .find(|(k, _)| k == "Title")
            .unwrap()
            .1;
        assert_eq!(
            title,
            "[SRE] nanacoin.local: ledger.storage: A journal write failed"
        );
        assert!(run.state[crate::notify::LOG].contains("ntfy ok"));
    }

    #[test]
    fn frequent_probes_do_not_repeat_an_unchanged_failure_digest() {
        let mut http = Scripted::default();
        let unhealthy = || {
            health(
                "fail",
                json!([{"id": "delivery.mastodon", "status": "fail", "summary": "3 failed deliveries"}]),
            )
        };
        http.answer(200, unhealthy());
        http.answer(
            200,
            json!({"configuration": {"statuses": {"max_characters": 500}}}),
        );
        http.answer(200, json!({"id": "1", "url": "https://mastomini.local/1"}));
        http.answer(200, json!({"id": "2", "url": "https://mastomini.local/2"}));
        http.answer(200, unhealthy());
        let sent = http.sent.clone();
        let s = settings(&[("targets", "https://party.local")]);
        let mut run = Run::new(
            "sre",
            1_790_000_000_000,
            1_790_000_000_000,
            &s,
            &mut http,
            "https://mastomini.local",
            "K",
            None,
        );
        assert!(Sre.run(&mut run).is_ok());
        run.now_ms += 300_000;
        run.slot_ms += 300_000;
        assert!(Sre
            .run(&mut run)
            .unwrap()
            .contains("unchanged digest deferred"));
        assert_eq!(sent.lock().unwrap().len(), 5);
    }

    #[test]
    fn party_delivery_failure_alerts_before_a_broken_mastodon_digest() {
        let mut http = Scripted::default();
        http.answer(200, health("fail", json!([{"id": "delivery.mastodon", "status": "fail", "summary": "3 failed deliveries", "runbook": "party-delivery"}])));
        http.answer(200, json!({"id": "notice"}));
        http.answer(
            200,
            json!({"configuration": {"statuses": {"max_characters": 500}}}),
        );
        http.answer(503, json!({"error": "unavailable"}));
        let sent = http.sent.clone();
        let s = settings(&[
            ("targets", "https://party.local"),
            ("notify_ntfy_topic", "house-sre"),
        ]);
        let mut run = Run::new(
            "sre",
            1_790_000_000_000,
            1_790_000_000_000,
            &s,
            &mut http,
            "https://mastomini.local",
            "K",
            None,
        );
        assert!(Sre.run(&mut run).is_err());
        let sent = sent.lock().unwrap();
        assert_eq!(sent[0].url, "https://party.local/.well-known/ops/health");
        assert_eq!(sent[1].url, "https://ntfy.sh/house-sre");
        assert!(run.state[crate::notify::LOG].contains("ntfy ok"));
    }

    #[test]
    fn an_issue_finding_is_filed_before_the_digest_and_named_in_the_reply() {
        let http = Scripted::default();
        http.answer(
            200,
            json!({"status": "warn", "uptime_ms": 900_000_000u64, "checks": [
                {"id": "heap.allocations", "status": "warn", "summary": "3 failed allocations since boot", "value": 3}
            ]}),
        );
        http.answer(
            201,
            json!({"id": 12, "deduped": false, "reopened": false, "count": 1, "state": "open"}),
        );
        http.answer(200, json!({"total": 0, "issues": []}));
        http.answer(
            200,
            json!({"configuration": {"statuses": {"max_characters": 500}}}),
        );
        http.answer(200, json!({"id": "1", "url": "https://mastomini.local/1"}));
        http.answer(200, json!({"id": "2", "url": "https://mastomini.local/2"}));
        let sent = http.sent.clone();
        let s = settings(&[
            ("targets", "https://meritledger.local"),
            ("tracker_url", "https://ops.local"),
            ("tracker_token", "it_sre"),
        ]);
        let mut http = http;
        let mut run = Run::new(
            "sre",
            1_790_000_000_000,
            1_790_000_000_000,
            &s,
            &mut http,
            "https://mastomini.local",
            "K",
            None,
        );
        Sre.run(&mut run).unwrap();
        let sent = sent.lock().unwrap();
        assert_eq!(sent[1].url, "https://ops.local/api/v1/issues");
        let filed: Value = serde_json::from_slice(&sent[1].body).unwrap();
        assert_eq!(filed["fingerprint"], "meritledger.local|heap.allocations");
        assert_eq!(
            filed["labels"],
            json!(["sre", "board:meritledger", "runbook:heap.allocations"])
        );
        assert!(sent[2]
            .url
            .ends_with("/api/v1/issues?state=open&label=sre&limit=200"));
        let reply: Value = serde_json::from_slice(&sent[5].body).unwrap();
        let text = reply["status"].as_str().unwrap();
        assert!(
            text.contains("3 failed allocations since the last look"),
            "{text}"
        );
        assert!(
            text.ends_with("Issue #12 https://ops.local/issues/12."),
            "{text}"
        );
    }

    #[test]
    fn a_failed_post_keeps_the_old_statuses_for_the_retry() {
        let mut http = Scripted::default();
        http.answer(200, health("fail", json!([{"id": "ledger.storage", "status": "fail", "summary": "A journal write failed"}])));
        http.answer(
            200,
            json!({"configuration": {"statuses": {"max_characters": 140}}}),
        );
        http.answer(503, json!({"error": "busy"}));
        let s = settings(&[("targets", "https://nanacoin.local")]);
        let mut run = Run::new(
            "sre",
            1,
            1,
            &s,
            &mut http,
            "https://mastomini.local",
            "K",
            None,
        );
        assert!(Sre.run(&mut run).unwrap_err().retryable);
        assert!(!run.state.contains_key("s:nanacoin.local"));
        let history = super::super::sre_history::read(&run.state, run.now_ms);
        assert_eq!(history.hosts, ["nanacoin.local"]);
        assert_eq!(history.days[0].statuses, "f");
    }
}
