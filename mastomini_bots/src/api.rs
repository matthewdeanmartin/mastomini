//! The admin site's JSON API (`/api/v1/...`), the admin app (`/app/`) and
//! the household CA (`/ca`), over [`http`](crate::http) types so the desktop
//! build and the board share it.
//!
//! One admin, one password (set on the first visit). Everything but
//! `status`, `version`, `setup`, `login`, `/ca` and the app itself needs a
//! session. API keys for Mastodon go in, never come back out.

use crate::http::{Request, Response, BODY_LIMIT};
use crate::service::{ConfigUpdate, JobKind, OpenRouterUpdate, RunRecord, Service};
use crate::store::KvStore;
use crate::tz::iso;
use serde::Serialize;
use serde_json::{json, Value};

/// Facts only the platform knows, for `/api/v1/diag`.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Platform {
    pub target: &'static str,
    pub uptime_ms: u64,
    pub heap_internal_free: Option<u64>,
    pub heap_internal_min_free: Option<u64>,
    pub psram_free: Option<u64>,
    pub wifi_rssi: Option<i32>,
    pub reset_reason: Option<&'static str>,
    pub ip: Option<String>,
}

/// The HTTPS side, when this build serves it.
#[derive(Debug, Clone)]
pub struct Tls {
    pub ca_der: Vec<u8>,
    pub ca_pem: String,
    /// `certificate.json` from scripts/certs.sh.
    pub info: Value,
}

pub struct Ctx {
    pub platform: fn() -> Platform,
    pub tls: Option<Tls>,
}

fn build() -> Value {
    json!({
        "name": "mastomini-bots",
        "version": env!("CARGO_PKG_VERSION"),
        "commit": Some(env!("MASTOBOTS_COMMIT")).filter(|c| !c.is_empty()),
        "dirty": env!("MASTOBOTS_DIRTY") == "1",
        "built_at": env!("MASTOBOTS_BUILT_MS").parse::<u64>().ok().map(iso),
    })
}

fn record(r: &Option<RunRecord>) -> Value {
    r.as_ref().map_or(Value::Null, |r| {
        json!({
            "slot_at": iso(r.slot_ms),
            "started_at": iso(r.started_ms),
            "finished_at": iso(r.finished_ms),
            "manual": r.manual,
            "ok": r.ok,
            "summary": r.summary,
        })
    })
}

fn bot_json<S: KvStore>(svc: &Service<S>, i: usize, now: Option<u64>) -> Value {
    let info = &svc.infos[i];
    let rec = &svc.records[i];
    let rt = &svc.runtime[i];
    json!({
        "id": info.id,
        "name": info.name,
        "description": info.description,
        "instructions_url": format!("/bots/{}", info.id),
        "profile_error": svc.profile_runtime[i].error,
        "profile_published": !svc.profiles[i].signature.is_empty(),
        "schedule": svc.schedule(i).describe(),
        "uses_llm": info.uses_llm,
        "needs_mastodon": info.needs_mastodon,
        "ready": svc.configured(i),
        "settings": svc.settings(i).public(),
        "grace_minutes": info.grace_minutes,
        "enabled": rec.config.enabled,
        "instance": rec.config.instance,
        "key_set": !rec.config.token.is_empty(),
        "running": rt.running,
        "paused_ballot": info.id=="shoebox" && rec.state.contains_key("paused"),
        "queued": rt.manual_requested || rt.check_requested || rt.model_check_requested,
        "next_run_at": now.and_then(|n| svc.next_run(i, n)).map(iso),
        "retrying": rt.retry_at.is_some(),
        "last_run": record(&rec.last_run),
        "last_check": record(&rec.last_check),
        "runs": rec.runs,
        "failures": rec.failures,
    })
}

/// The device's OpenRouter settings; the key only says whether it is set.
fn openrouter_json<S: KvStore>(svc: &Service<S>) -> Value {
    json!({
        "key_set": !svc.openrouter.key.is_empty(),
        "model": svc.openrouter.model,
        "default_model": crate::openrouter::DEFAULT_MODEL,
        "annual_budget":crate::spending::status(&svc.store),
        "used_by": svc.infos.iter().filter(|i| i.uses_llm).map(|i| i.id).collect::<Vec<_>>(),
    })
}

fn find<S: KvStore>(svc: &Service<S>, id: &str) -> Result<usize, Response> {
    svc.index(id)
        .ok_or_else(|| Response::error(404, "No such bot"))
}

fn str_field<'v>(body: &'v Value, name: &str) -> &'v str {
    body[name].as_str().unwrap_or("")
}

/// `GET /metrics` (public): machine health as one InfluxDB line, for
/// housemetrics to scrape. Field names match miniframework boards. Machine
/// facts only; nothing about bots, accounts or posts.
fn metrics(ctx: &Ctx, req: &Request, now: Option<u64>) -> Response {
    let p = (ctx.platform)();
    let mut fields = vec![format!("uptime_s={}", p.uptime_ms / 1000)];
    for (name, value) in [
        ("heap_internal_free", p.heap_internal_free.map(|v| v as i64)),
        (
            "heap_internal_min",
            p.heap_internal_min_free.map(|v| v as i64),
        ),
        ("heap_psram_free", p.psram_free.map(|v| v as i64)),
        ("rssi", p.wifi_rssi.map(i64::from)),
    ] {
        if let Some(v) = value {
            fields.push(format!("{name}={v}"));
        }
    }
    let host: String = req
        .header("Host")
        .unwrap_or("unknown")
        .chars()
        .filter(|c| !matches!(c, ',' | '=' | ' ' | '\\'))
        .collect();
    let mut line = format!(
        "board,app=mastomini-bots,target={},host={host} {}",
        p.target,
        fields.join(",")
    );
    if let Some(ms) = now {
        // Nanoseconds, InfluxDB's default precision.
        line.push_str(&format!(" {ms}000000"));
    }
    line.push('\n');
    Response::new(200, "text/plain; charset=utf-8", line).with_header("Cache-Control", "no-store")
}

/// Handle one request. `now` is wall-clock ms once SNTP has set it;
/// `mono_ms` is time since boot (sessions and lockouts use it, so signing
/// in works before the clock is set).
pub fn handle<S: KvStore>(
    svc: &mut Service<S>,
    ctx: &Ctx,
    req: &Request,
    now: Option<u64>,
    mono_ms: u64,
) -> Response {
    if req.body.len() > BODY_LIMIT {
        return Response::error(413, "Request body is too large");
    }
    if req.path == "/api/v1/scheduler/jobs" {
        return crate::scheduler::receive(svc, req);
    }
    let seg = req.segments();
    let method = req.method.as_str();
    match (method, seg.as_slice()) {
        ("GET", ["status"]) => {
            return Response::new(
                200,
                "text/html; charset=utf-8",
                include_str!("../../shared/status.html"),
            )
            .with_header("Cache-Control", "no-store")
        }
        ("GET", ["api", "mastomini", "v1", "public-status"]) => {
            return Response::ok(svc.monitor.public(now)).with_header("Cache-Control", "no-store")
        }
        (_, ["bots"]) => return crate::profiles::page(svc, req, None),
        (_, ["bots", id]) => return crate::profiles::page(svc, req, Some(id)),
        ("GET", []) => return Response::redirect("/app/"),
        ("GET" | "HEAD", ["app", ..]) => return crate::web::serve(req),
        ("GET", ["favicon.ico"]) => return Response::new(204, "image/x-icon", Vec::new()),
        ("GET", ["ca" | "ca.pem"]) => {
            return match &ctx.tls {
                Some(tls) if seg[0] == "ca" => {
                    Response::new(200, "application/x-x509-ca-cert", tls.ca_der.clone())
                        .with_header(
                            "Content-Disposition",
                            "attachment; filename=\"household-ca.der\"",
                        )
                }
                Some(tls) => Response::new(200, "application/x-pem-file", tls.ca_pem.clone())
                    .with_header(
                        "Content-Disposition",
                        "attachment; filename=\"household-ca.pem\"",
                    ),
                None => Response::error(404, "This build serves plain HTTP only"),
            }
            .public_cache(req, 0)
        }
        ("GET", ["metrics"]) => return metrics(ctx, req, now),
        (_, ["api", "v1", ..]) => {}
        _ => return Response::error(404, "Not found"),
    }
    let rest = &seg[2..];
    let signed_in = req.bearer().is_some_and(|t| svc.sessions.valid(t, mono_ms));
    // Public.
    match (method, rest) {
        ("GET", ["version"]) => return Response::ok(build()).public_cache(req, 60),
        ("GET", ["status"]) => {
            return Response::ok(json!({
                "setup_needed": svc.verifier.is_none(),
                "signed_in": signed_in,
                "secure": req.secure,
                "https": ctx.tls.as_ref().map(|t| &t.info),
                "clock": now.map(iso),
                "build": build(),
            }))
        }
        ("POST", ["setup"]) => {
            if svc.verifier.is_some() {
                return Response::error(409, "The admin password is already set; sign in");
            }
            let body = match req.json() {
                Ok(b) => b,
                Err(r) => return r,
            };
            return match svc.set_password(str_field(&body, "password")) {
                Ok(()) => {
                    svc.activity.add(now, None, "info", "Admin password set");
                    Response::ok(json!({ "token": svc.sessions.start(mono_ms) }))
                }
                Err(e) => Response::error(422, &e),
            };
        }
        ("POST", ["login"]) => {
            let body = match req.json() {
                Ok(b) => b,
                Err(r) => return r,
            };
            if svc.sessions.locked(mono_ms) {
                return Response::error(429, "Too many wrong passwords; wait a minute")
                    .with_header("Retry-After", "60");
            }
            let ok = svc
                .verifier
                .as_ref()
                .is_some_and(|v| v.check(str_field(&body, "password")));
            if !ok {
                svc.sessions.failed(mono_ms);
                return Response::error(401, "Wrong password");
            }
            return Response::ok(json!({ "token": svc.sessions.start(mono_ms) }));
        }
        _ => {}
    }
    if !signed_in {
        return Response::error(401, "Sign in first").with_header("WWW-Authenticate", "Bearer");
    }
    if rest == ["integrations", "nanacoin", "setup"] {
        return match method {
            "GET" => Response::ok(crate::enrollment::status(svc)),
            "POST" => match req.json().and_then(|body| {
                serde_json::from_value(body)
                    .map_err(|_| Response::error(422, "Invalid setup request"))
            }) {
                Ok(input) => match crate::enrollment::start(svc, input) {
                    Ok(()) => Response::json(202, &crate::enrollment::status(svc)),
                    Err(error) => Response::error(422, &error),
                },
                Err(error) => error,
            },
            _ => Response::error(405, "Use GET or POST"),
        };
    }
    if method == "GET" && rest == ["scheduler"] {
        return Response::ok(
            json!({"instance": svc.scheduler.instance, "key_set": !svc.scheduler.token.is_empty(),
            "jobs": svc.scheduler.jobs, "retry_at": svc.scheduler.retry_at}),
        );
    }
    let body = match req.json() {
        Ok(b) => b,
        Err(r) => return r,
    };
    let result: Result<Response, Response> = (|| match (method, rest) {
        ("GET" | "PATCH", ["bots", "sre", "actions", "boards"]) => {
            Ok(crate::bots::sre_permissions::api(svc, method, &body))
        }
        ("GET", ["bots", "sre", "actions"])
        | ("POST", ["bots", "sre", "actions", "propose" | "approve" | "cancel"]) => {
            Ok(crate::bots::sre_actions::api(svc, req, &body, now))
        }
        ("GET", ["bots", "sre", "admin-digest"]) => {
            let i = find(svc, "sre")?;
            Ok(Response::ok(
                json!({"summary": svc.records[i].state.get("admin_digest"),
                "utc_week": svc.records[i].state.get("admin_week")}),
            ))
        }
        ("GET", ["bots", "fishtank", "preview"]) => {
            let i = find(svc, "fishtank")?;
            let now = now.ok_or_else(|| Response::error(503, "Clock not set"))?;
            let view = crate::bots::fishtank::preview(&svc.settings(i), &svc.records[i].state, now)
                .map_err(|e| Response::error(422, &e))?;
            Ok(Response::ok(view).with_header("Cache-Control", "no-store"))
        }
        ("POST", ["bots", "sre", "maintenance"]) => {
            let i = find(svc, "sre")?;
            let now = now.ok_or_else(|| Response::error(503, "Clock not set"))?;
            let host = str_field(&body, "host");
            let minutes = body["minutes"]
                .as_u64()
                .filter(|v| matches!(v, 0 | 30 | 60 | 120))
                .ok_or_else(|| Response::error(422, "Choose 0, 30, 60 or 120 minutes"))?;
            if svc.runtime[i].running {
                return Err(Response::error(409, "Wait for the current check"));
            }
            if !crate::bots::sre::targets(&svc.settings(i))
                .iter()
                .any(|base| crate::bots::sre::host(base) == host)
            {
                return Err(Response::error(404, "Unknown board"));
            }
            let previous = svc.records[i].state.clone();
            let until = if minutes > 0 {
                now + minutes * 60000
            } else {
                0
            };
            crate::bots::sre::maintenance(&mut svc.records[i].state, host, until)
                .map_err(|e| Response::error(409, &e))?;
            if let Err(e) = svc.save(i) {
                svc.records[i].state = previous;
                return Err(Response::error(503, &e));
            }
            Ok(Response::ok(json!({"until":until})))
        }
        ("GET", ["bots", "sre", "overview"]) => {
            let i = find(svc, "sre")?;
            let mut body = crate::bots::sre::overview(
                &svc.settings(i),
                &svc.records[i].state,
                svc.record_bytes(i),
            );
            let (config, history) = crate::record_store::sizes(&svc.records[i]);
            body["record"]["config_bytes"] = json!(config);
            body["record"]["config_limit"] = json!(crate::record_store::CONFIG_MAX);
            body["record"]["history_bytes"] = json!(history);
            body["record"]["history_limit"] = json!(crate::record_store::HISTORY_MAX);
            body["record"]["version"] = json!(2);
            Ok(Response::ok(body).with_header("Cache-Control", "no-store"))
        }
        ("GET", ["bots", "sre", "history"]) => {
            let i = find(svc, "sre")?;
            let now = now.ok_or_else(|| Response::error(503, "Clock is not set"))?;
            Ok(Response::new(
                200,
                "application/json",
                serde_json::to_vec(&crate::bots::sre_history::read(&svc.records[i].state, now))
                    .map_err(|_| Response::error(500, "Could not encode history"))?,
            )
            .with_header("Cache-Control", "no-store"))
        }
        ("GET", ["device", "public-origin"]) => {
            Ok(Response::ok(json!({"origin":svc.public_origin})))
        }
        ("PUT", ["device", "public-origin"]) => {
            svc.set_public_origin(str_field(&body, "origin"))
                .map_err(|e| Response::error(422, &e))?;
            Ok(Response::ok(json!({"origin":svc.public_origin})))
        }
        ("POST", ["bots", id, "profile"]) => {
            let i = find(svc, id)?;
            let config = &svc.records[i].config;
            if config.instance.is_empty() || config.token.is_empty() {
                return Err(Response::error(422, "Choose a server and API key first"));
            }
            svc.profile_runtime[i].requested = true;
            Ok(Response::json(202, &bot_json(svc, i, now)))
        }
        ("GET", ["device", "light"]) => Ok(Response::ok(json!({"phrase": svc.led_phrase}))),
        ("PUT", ["device", "light"]) => {
            let phrase = body["phrase"]
                .as_str()
                .ok_or_else(|| Response::error(422, "phrase must be text"))?;
            svc.set_led_phrase(phrase)
                .map_err(|e| Response::error(422, &e))?;
            Ok(Response::ok(json!({"phrase": svc.led_phrase})))
        }
        ("POST", ["logout"]) => {
            if let Some(t) = req.bearer() {
                svc.sessions.end(t);
            }
            Ok(Response::ok(json!({})))
        }
        ("POST", ["password"]) => {
            let current_ok = svc
                .verifier
                .as_ref()
                .is_some_and(|v| v.check(str_field(&body, "current")));
            if !current_ok {
                return Err(Response::error(403, "The current password is wrong"));
            }
            svc.set_password(str_field(&body, "new"))
                .map_err(|e| Response::error(422, &e))?;
            svc.activity.add(
                now,
                None,
                "info",
                "Admin password changed; every session signed out",
            );
            Ok(Response::ok(json!({})))
        }
        ("GET", ["bots"]) => Ok(Response::ok(Value::Array(
            (0..svc.infos.len())
                .map(|i| bot_json(svc, i, now))
                .collect(),
        ))),
        ("GET", ["bots", id]) => Ok(Response::ok(bot_json(svc, find(svc, id)?, now))),
        ("PUT" | "PATCH", ["bots", id]) => {
            if svc.enrollment.is_busy() && svc.enrollment.rows.iter().any(|row| row.id == *id) {
                return Err(Response::error(409, "Wait for account setup to finish"));
            }
            let i = find(svc, id)?;
            let update: ConfigUpdate = serde_json::from_value(body.clone())
                .map_err(|e| Response::error(400, &format!("Bad settings: {e}")))?;
            svc.configure(i, update, now)
                .map_err(|e| Response::error(422, &e))?;
            Ok(Response::ok(bot_json(svc, i, now)))
        }
        ("POST", ["bots", "shoebox", "reopen"]) => {
            let i = find(svc, "shoebox")?;
            if now.is_none()
                || svc.enrollment.is_busy()
                || svc.runtime[i].running
                || svc.runtime[i].manual_requested
                || !svc.records[i].state.contains_key("paused")
                || svc.records[i].state.contains_key("reopen")
            {
                return Err(Response::error(
                    409,
                    "Wait for a paused ballot and an idle bot",
                ));
            }
            svc.request(i, JobKind::Manual, now)
                .map_err(|e| Response::error(422, &e))?;
            svc.records[i].state.insert("reopen".into(), "yes".into());
            Ok(Response::json(202, &bot_json(svc, i, now)))
        }
        ("POST", ["bots", id, action @ ("run" | "check" | "check-model")]) => {
            if svc.enrollment.is_busy() && svc.enrollment.rows.iter().any(|row| row.id == *id) {
                return Err(Response::error(409, "Wait for account setup to finish"));
            }
            let i = find(svc, id)?;
            let kind = if *action == "run" {
                JobKind::Manual
            } else if *action == "check-model" {
                JobKind::ModelCheck
            } else {
                JobKind::Check
            };
            if now.is_none() {
                return Err(Response::error(
                    503,
                    "The clock is not set yet; try again shortly",
                ));
            }
            svc.request(i, kind, now)
                .map_err(|e| Response::error(422, &e))?;
            Ok(Response::json(202, &bot_json(svc, i, now)))
        }
        ("GET", ["activity"]) => {
            let since = req
                .query_param("since")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            let limit = req
                .query_param("limit")
                .and_then(|s| s.parse().ok())
                .unwrap_or(50usize)
                .min(200);
            Ok(Response::ok(json!(svc.activity.recent(since, limit))))
        }
        ("GET", ["integrations", "openrouter"]) => Ok(Response::ok(openrouter_json(svc))),
        ("PUT" | "PATCH", ["integrations", "openrouter"]) => {
            let update: OpenRouterUpdate = serde_json::from_value(body.clone())
                .map_err(|e| Response::error(400, &format!("Bad settings: {e}")))?;
            svc.set_openrouter(update)
                .map_err(|e| Response::error(422, &e))?;
            Ok(Response::ok(openrouter_json(svc)))
        }
        ("GET", ["diag"]) => Ok(Response::ok(json!({
            "platform": (ctx.platform)(),
            "clock": now.map(iso),
            "build": build(),
        }))),
        _ => Err(Response::error(404, "Not found")),
    })();
    result.unwrap_or_else(|r| r)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::MemStore;

    const NOW: u64 = 1_790_000_000_000;

    fn server() -> (Service<MemStore>, Ctx) {
        let svc = Service::open(MemStore::default(), crate::bots::all()).unwrap();
        let ctx = Ctx {
            platform: || Platform {
                target: "test",
                ..Default::default()
            },
            tls: None,
        };
        (svc, ctx)
    }

    fn call(s: &mut (Service<MemStore>, Ctx), req: Request) -> Response {
        handle(&mut s.0, &s.1, &req, Some(NOW), 1000)
    }

    fn authed(method: &str, url: &str, token: &str) -> Request {
        Request::new(method, url).with_header("Authorization", &format!("Bearer {token}"))
    }

    #[test]
    fn sre_history_is_private_and_expires_without_a_new_run() {
        let mut s = server();
        let path = "/api/v1/bots/sre/history";
        assert_eq!(call(&mut s, Request::new("GET", path)).status, 401);
        let i = s.0.index("sre").unwrap();
        crate::bots::sre_history::record(
            &mut s.0.records[i].state,
            NOW,
            &[("board.local", "down")],
        );
        let token = s.0.sessions.start(1000);
        let request = authed("GET", path, &token);
        let response = call(&mut s, request.clone());
        assert_eq!(response.status, 200);
        assert_eq!(response.json_body()["days"][0]["statuses"], "d");
        assert_eq!(response.header("Cache-Control"), Some("no-store"));
        let response = handle(&mut s.0, &s.1, &request, Some(NOW + 7 * 86_400_000), 1000);
        assert_eq!(response.json_body()["days"], json!([]));
        assert_eq!(handle(&mut s.0, &s.1, &request, None, 1000).status, 503);
    }

    #[test]
    fn sre_overview_is_private_and_never_shows_secrets() {
        let mut s = server();
        let path = "/api/v1/bots/sre/overview";
        assert_eq!(call(&mut s, Request::new("GET", path)).status, 401);
        let i = s.0.index("sre").unwrap();
        s.0.records[i]
            .settings
            .insert("notify_ntfy_topic".into(), "SECRET-TOPIC".into());
        s.0.records[i]
            .settings
            .insert("runbook_rules".into(), "heap.low = digest".into());
        s.0.records[i]
            .state
            .insert("s:nanacoin.local".into(), "fail".into());
        let token = s.0.sessions.start(1000);
        let response = call(&mut s, authed("GET", path, &token));
        assert_eq!(response.status, 200);
        assert_eq!(response.header("Cache-Control"), Some("no-store"));
        let body = response.json_body();
        assert!(!body.to_string().contains("SECRET-TOPIC"));
        assert_eq!(body["notify"]["channels"], json!(["ntfy"]));
        assert_eq!(body["record"]["limit"], crate::service::RECORD_MAX);
        assert_eq!(body["record"]["version"], 2);
        assert_eq!(
            body["record"]["config_limit"],
            crate::record_store::CONFIG_MAX
        );
        assert_eq!(
            body["record"]["history_limit"],
            crate::record_store::HISTORY_MAX
        );
        let nanacoin = body["boards"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["host"] == "nanacoin.local")
            .unwrap();
        assert_eq!(nanacoin["status"], "fail");
        let heap = body["rules"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == "heap.low")
            .unwrap();
        assert_eq!(
            (&heap["default"], &heap["action"]),
            (&json!("notify"), &json!("digest"))
        );
    }

    #[test]
    fn sre_actions_require_an_admin_session() {
        let mut s = server();
        for (method, path) in [
            ("GET", "/api/v1/bots/sre/actions"),
            ("GET", "/api/v1/bots/sre/actions/boards"),
            ("PATCH", "/api/v1/bots/sre/actions/boards"),
            ("POST", "/api/v1/bots/sre/actions/propose"),
            ("POST", "/api/v1/bots/sre/actions/approve"),
            ("POST", "/api/v1/bots/sre/actions/cancel"),
        ] {
            assert_eq!(call(&mut s, Request::new(method, path)).status, 401);
        }
        let token = s.0.sessions.start(1000);
        let response = call(&mut s, authed("GET", "/api/v1/bots/sre/actions", &token));
        assert_eq!(response.status, 200);
        assert_eq!(response.header("Cache-Control"), Some("no-store"));
        assert!(response.json_body()["pending"].is_null());
    }

    #[test]
    fn light_setting_requires_session_validates_and_persists() {
        let mut s = server();
        let path = "/api/v1/device/light";
        for method in ["GET", "PUT"] {
            assert_eq!(call(&mut s, Request::new(method, path)).status, 401);
        }
        let token = s.0.sessions.start(1000);
        let r = call(&mut s, authed("GET", path, &token));
        assert_eq!(r.json_body()["phrase"], crate::board_status::DEFAULT_PHRASE);
        assert_eq!(r.header("Cache-Control"), Some("no-store"));
        for body in [
            json!({}),
            json!({"phrase": 123}),
            json!({"phrase": ""}),
            json!({"phrase": "#"}),
            json!({"phrase": "A".repeat(81)}),
        ] {
            assert_eq!(
                call(&mut s, authed("PUT", path, &token).with_json(&body)).status,
                422
            );
        }
        let r = call(
            &mut s,
            authed("PUT", path, &token).with_json(&json!({"phrase": "  Hello bots!  "})),
        );
        assert_eq!(r.status, 200);
        assert_eq!(r.json_body()["phrase"], "Hello bots!");
        let restarted = Service::open(s.0.store.clone(), crate::bots::all()).unwrap();
        assert_eq!(restarted.led_phrase, "Hello bots!");
        s.0.sessions.end(&token);
        assert_eq!(
            call(
                &mut s,
                authed("GET", path, &token).with_header("If-None-Match", "*")
            )
            .status,
            401
        );
    }

    #[test]
    fn metrics_are_public_influx() {
        let mut s = server();
        let r = call(
            &mut s,
            Request::new("GET", "/metrics").with_header("Host", "bots.local"),
        );
        assert_eq!(r.status, 200);
        assert!(r.header("Content-Type").unwrap().starts_with("text/plain"));
        let text = String::from_utf8(r.body.clone()).unwrap();
        let mut parts = text.trim_end().split(' ');
        assert!(parts
            .next()
            .unwrap()
            .starts_with("board,app=mastomini-bots,target="));
        assert!(parts.next().unwrap().starts_with("uptime_s="));
        assert!(text.contains("host=bots.local"));
        assert!(!text.contains("bot "), "machine facts only");
    }

    #[test]
    fn cache_policy_and_certificate_rotation() {
        let mut s = server();
        let version = call(&mut s, Request::new("GET", "/api/v1/version"));
        assert_eq!(
            version.header("Cache-Control"),
            Some("public, max-age=60, must-revalidate")
        );
        let cached = call(
            &mut s,
            Request::new("GET", "/api/v1/version").with_header(
                "If-None-Match",
                &format!("W/{}", version.header("ETag").unwrap()),
            ),
        );
        assert_eq!(cached.status, 304);
        assert!(cached.body.is_empty());
        s.1.tls = Some(Tls {
            ca_der: b"old".to_vec(),
            ca_pem: "old pem".into(),
            info: json!({}),
        });
        for path in ["/ca", "/ca.pem"] {
            let first = call(&mut s, Request::new("GET", path));
            assert_eq!(
                first.header("Cache-Control"),
                Some("public, max-age=0, must-revalidate")
            );
            let req = Request::new("GET", path)
                .with_header("If-None-Match", first.header("ETag").unwrap());
            assert_eq!(call(&mut s, req.clone()).status, 304);
            let tls = s.1.tls.as_mut().unwrap();
            if path == "/ca" {
                tls.ca_der = b"new".to_vec();
            } else {
                tls.ca_pem = "new pem".into();
            }
            assert_eq!(call(&mut s, req).status, 200);
        }
        for path in [
            "/api/v1/status",
            "/api/v1/bots",
            "/api/v1/scheduler",
            "/api/v1/activity",
        ] {
            let r = call(
                &mut s,
                Request::new("GET", path).with_header("If-None-Match", "*"),
            );
            assert_ne!(r.status, 304);
            assert_eq!(r.header("Cache-Control"), Some("no-store"));
            assert!(r.header("ETag").is_none());
        }
        let token = s.0.sessions.start(1000);
        for path in ["/api/v1/bots", "/api/v1/scheduler"] {
            let r = call(
                &mut s,
                authed("GET", path, &token).with_header("If-None-Match", "*"),
            );
            assert_eq!(r.status, 200);
            assert_eq!(r.header("Cache-Control"), Some("no-store"));
        }
    }

    #[test]
    fn first_visit_sets_the_password_then_sign_in() {
        let mut s = server();
        let status = call(&mut s, Request::new("GET", "/api/v1/status")).json_body();
        assert_eq!(status["setup_needed"], true);
        let r = call(
            &mut s,
            Request::new("POST", "/api/v1/setup").with_json(&json!({"password": "abc"})),
        );
        assert_eq!(r.status, 422);
        let r = call(
            &mut s,
            Request::new("POST", "/api/v1/setup").with_json(&json!({"password": "1234"})),
        );
        let token = r.json_body()["token"].as_str().unwrap().to_string();
        assert_eq!(
            call(&mut s, authed("GET", "/api/v1/bots", &token)).status,
            200
        );
        // Setup happens once.
        let r = call(
            &mut s,
            Request::new("POST", "/api/v1/setup").with_json(&json!({"password": "hijacker!"})),
        );
        assert_eq!(r.status, 409);
        assert_eq!(
            call(&mut s, Request::new("GET", "/api/v1/bots")).status,
            401
        );
        let r = call(
            &mut s,
            Request::new("POST", "/api/v1/login").with_json(&json!({"password": "wrong one"})),
        );
        assert_eq!(r.status, 401);
        let r = call(
            &mut s,
            Request::new("POST", "/api/v1/login").with_json(&json!({"password": "1234"})),
        );
        assert_eq!(r.status, 200);
        call(&mut s, authed("POST", "/api/v1/logout", &token));
        assert_eq!(
            call(&mut s, authed("GET", "/api/v1/bots", &token)).status,
            401
        );
    }

    #[test]
    fn configure_a_bot_without_ever_seeing_its_key_again() {
        let mut s = server();
        let r = call(
            &mut s,
            Request::new("POST", "/api/v1/setup").with_json(&json!({"password": "long enough"})),
        );
        let token = r.json_body()["token"].as_str().unwrap().to_string();
        let bots = call(&mut s, authed("GET", "/api/v1/bots", &token)).json_body();
        assert_eq!(bots[0]["id"], "good_morning");
        assert_eq!(bots[0]["schedule"], "Every day at 07:30 US Eastern");
        assert_eq!(bots[0]["instance"], "https://mastomini.local");
        let r = call(
            &mut s,
            authed("PUT", "/api/v1/bots/good_morning", &token)
                .with_json(&json!({"token": "SECRET-KEY", "enabled": true})),
        );
        assert_eq!(r.status, 200, "{:?}", r.json_body());
        let text = String::from_utf8_lossy(&r.body).to_string();
        assert!(!text.contains("SECRET-KEY"));
        assert_eq!(r.json_body()["key_set"], true);
        assert!(r.json_body()["next_run_at"].is_string());
        let r = call(
            &mut s,
            authed("PUT", "/api/v1/bots/good_morning", &token)
                .with_json(&json!({"settings": {"time": "06:45", "zone": "us_pacific"}})),
        );
        assert_eq!(r.status, 200, "{:?}", r.json_body());
        assert_eq!(r.json_body()["schedule"], "Every day at 06:45 US Pacific");
        let settings = r.json_body()["settings"].clone();
        let time = settings
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["key"] == "time")
            .unwrap();
        assert_eq!(time["value"], "06:45");
        assert_eq!(time["kind"], "times");
        let r = call(
            &mut s,
            authed("PUT", "/api/v1/bots/good_morning", &token)
                .with_json(&json!({"settings": {"time": "7 o'clock"}})),
        );
        assert_eq!(r.status, 422);
        let r = call(
            &mut s,
            authed("POST", "/api/v1/bots/good_morning/run", &token),
        );
        assert_eq!(r.status, 202);
        assert_eq!(r.json_body()["queued"], true);
        let activity = call(&mut s, authed("GET", "/api/v1/activity?limit=2", &token)).json_body();
        assert_eq!(activity[0]["text"], "Run requested");
        assert_eq!(
            call(&mut s, authed("GET", "/api/v1/bots/nope", &token)).status,
            404
        );
        let r = call(
            &mut s,
            authed("PUT", "/api/v1/bots/good_morning", &token)
                .with_json(&json!({"instance": "ftp://x"})),
        );
        assert_eq!(r.status, 422);
    }

    #[test]
    fn the_openrouter_key_goes_in_and_never_out() {
        let mut s = server();
        let r = call(
            &mut s,
            Request::new("POST", "/api/v1/setup").with_json(&json!({"password": "long enough"})),
        );
        let token = r.json_body()["token"].as_str().unwrap().to_string();
        let path = "/api/v1/integrations/openrouter";
        assert_eq!(call(&mut s, Request::new("GET", path)).status, 401);
        let v = call(&mut s, authed("GET", path, &token)).json_body();
        assert_eq!(v["key_set"], false);
        assert_eq!(v["default_model"], "google/gemma-4-31b-it");
        assert_eq!(
            v["used_by"],
            json!(["shoebox", "lost_things", "llm_reply", "llm_post", "booster"])
        );
        let r = call(
            &mut s,
            authed("PUT", path, &token)
                .with_json(&json!({"key": "sk-or-secret", "model": "google/gemma-4-31b-it"})),
        );
        assert_eq!(r.status, 200);
        assert!(!String::from_utf8_lossy(&r.body).contains("sk-or-secret"));
        assert_eq!(r.json_body()["key_set"], true);
        assert_eq!(s.0.openrouter.key, "sk-or-secret");
        let r = call(
            &mut s,
            authed("PUT", path, &token).with_json(&json!({"model": "has space"})),
        );
        assert_eq!(r.status, 422);
        // The LLM bot's settings form: templates with their variables.
        let bots = call(&mut s, authed("GET", "/api/v1/bots", &token)).json_body();
        let llm = bots
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["id"] == "llm_reply")
            .unwrap();
        assert_eq!(llm["uses_llm"], true);
        assert_eq!(llm["schedule"], "Every 5 minutes");
        let prompt = llm["settings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["key"] == "reply_prompt")
            .unwrap();
        assert_eq!(prompt["kind"], "long_text");
        assert!(prompt["placeholders"]
            .as_array()
            .unwrap()
            .contains(&json!("conversation")));
    }

    #[test]
    fn public_pages() {
        let mut s = server();
        assert_eq!(call(&mut s, Request::new("GET", "/status")).status, 200);
        let status = call(
            &mut s,
            Request::new("GET", "/api/mastomini/v1/public-status"),
        );
        assert_eq!(status.status, 200);
        assert_eq!(status.json_body()["state"], "unknown");
        assert_eq!(
            call(&mut s, Request::new("GET", "/")).header("Location"),
            Some("/app/")
        );
        assert_eq!(call(&mut s, Request::new("GET", "/ca")).status, 404);
        let v = call(&mut s, Request::new("GET", "/api/v1/version")).json_body();
        assert_eq!(v["name"], "mastomini-bots");
        assert_eq!(call(&mut s, Request::new("GET", "/etc/passwd")).status, 404);
    }
}

#[cfg(test)]
mod public_profile_tests {
    use super::*;
    use crate::store::MemStore;
    #[test]
    fn instructions_are_public_but_profile_controls_require_authentication() {
        let mut svc = Service::open(MemStore::default(), crate::bots::all()).unwrap();
        let ctx = Ctx {
            platform: Platform::default,
            tls: None,
        };
        for path in [
            "/bots",
            "/bots/shoebox",
            "/bots/lost_things",
            "/bots/trader_6",
        ] {
            assert_eq!(
                handle(&mut svc, &ctx, &Request::new("GET", path), Some(1000), 1000).status,
                200
            );
        }
        for (method, path) in [
            ("PUT", "/api/v1/device/public-origin"),
            ("POST", "/api/v1/bots/shoebox/profile"),
        ] {
            assert_eq!(
                handle(
                    &mut svc,
                    &ctx,
                    &Request::new(method, path),
                    Some(1000),
                    1000
                )
                .status,
                401
            );
        }
        let token = svc.sessions.start(1000);
        let request = Request::new("PUT", "/api/v1/device/public-origin")
            .with_header("Authorization", &format!("Bearer {token}"))
            .with_json(&json!({"origin":"https://my-bots.local/"}));
        assert_eq!(
            handle(&mut svc, &ctx, &request, Some(1000), 1000).status,
            200
        );
        let restarted = Service::open(svc.store.clone(), crate::bots::all()).unwrap();
        assert_eq!(restarted.public_origin, "https://my-bots.local");
        let i = svc.index("shoebox").unwrap();
        svc.records[i].config.token = "secret".into();
        let request = Request::new("POST", "/api/v1/bots/shoebox/profile")
            .with_header("Authorization", &format!("Bearer {token}"));
        let result = handle(&mut svc, &ctx, &request, Some(1000), 1000);
        assert_eq!(result.status, 202);
        assert!(svc.profile_runtime[i].requested);
        assert!(!String::from_utf8_lossy(&result.body).contains("secret"));
    }
}
