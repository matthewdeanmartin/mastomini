//! Mastodon REST API and the household admin API, over [`http`](crate::http)
//! types so the same code serves the desktop build and the board.

mod about;
mod accounts;
mod collections;
mod conversations;
pub mod diag;
pub mod entities;
mod filters;
mod household;
pub mod html;
mod instance;
mod lists;
mod misc;
mod moderation;
mod notification_groups;
mod oauth;
mod pages;
pub mod remote;
pub mod remote_search;
mod scheduled;
mod setup;
mod shoji;
mod social;
mod statuses;
pub mod time;
mod timelines;
mod trust;

use crate::domain::query::PageQuery;
use crate::domain::{Error, Principal, Service};
use crate::http::{self, Params, Request, Response};
use crate::store::Store;

/// Where the server is reachable, for URLs in responses, and what the
/// platform can report about itself.
#[derive(Debug, Clone)]
pub struct Ctx {
    /// `https://mastomini.local` or `http://127.0.0.1:8080`, no trailing slash.
    pub base_url: String,
    /// Heap, uptime, Wi-Fi and so on, for `/diag`. The board replaces this.
    pub platform: fn() -> diag::Platform,
    /// A monotonic clock, for the manually set time (`POST /clock`).
    pub uptime_ms: fn() -> u64,
    /// The HTTPS side, when this build serves it (`/ca`, `/trust`).
    pub tls: Option<crate::tls::Tls>,
}

impl Ctx {
    pub fn new(base_url: &str) -> Ctx {
        diag::host_uptime_ms();
        Ctx {
            base_url: base_url.trim_end_matches('/').to_string(),
            platform: diag::Platform::host,
            uptime_ms: diag::host_uptime_ms,
            tls: None,
        }
    }

    /// Host (and port), as used in `acct` URIs and `@user@host` mentions.
    pub fn host(&self) -> &str {
        self.base_url
            .split_once("://")
            .map_or(self.base_url.as_str(), |(_, h)| h)
    }
}

/// One request being handled.
pub(crate) struct Call<'a, S: Store> {
    pub svc: &'a mut Service<S>,
    pub ctx: &'a Ctx,
    pub req: &'a Request,
    pub params: Params,
    pub now: u64,
    /// Where `now` came from.
    pub clock: diag::Clock,
    pub principal: Option<Principal>,
}

pub(crate) type Reply = Result<Response, Response>;

pub(crate) fn fail(e: Error) -> Response {
    match e {
        Error::NotFound => Response::error(404, "Record not found"),
        Error::Unauthorized => Response::error(401, "The access token is invalid")
            .with_header("WWW-Authenticate", "Bearer error=\"invalid_token\""),
        Error::Forbidden(m) => Response::error(403, &m),
        Error::Invalid(m) => Response::error(422, &m),
        Error::TooMany(m) => Response::error(429, &m).with_header("Retry-After", "300"),
        Error::Unavailable(m) => Response::error(503, &m).with_header("Retry-After", "60"),
    }
}

impl<S: Store> Call<'_, S> {
    /// The signed-in user's slot, with a scope check: reads need `read`,
    /// everything else `write`.
    pub fn user(&self) -> Result<u8, Response> {
        let needed = if self.req.method == "GET" {
            "read"
        } else {
            "write"
        };
        self.user_scoped(needed)
    }

    pub fn authenticated_user(&self) -> Result<u8, Response> {
        let principal = self
            .principal
            .as_ref()
            .ok_or_else(|| fail(Error::Unauthorized))?;
        let slot = principal
            .slot
            .ok_or_else(|| Response::error(422, "This method requires an authenticated user"))?;
        if principal.disabled {
            return Err(Response::error(403, "Your login is currently disabled"));
        }
        Ok(slot)
    }

    pub fn user_scoped(&self, needed: &str) -> Result<u8, Response> {
        let slot = self.authenticated_user()?;
        let principal = self.principal.as_ref().unwrap();
        if !principal.allows(needed) && !(needed == "read" && principal.allows("profile")) {
            return Err(Response::error(
                403,
                "This action is outside the authorized scopes",
            ));
        }
        Ok(slot)
    }

    pub fn id(&self, text: &str) -> Result<u64, Response> {
        crate::ids::parse(text).ok_or_else(|| fail(Error::NotFound))
    }

    pub fn page_query(&self) -> PageQuery {
        let p = &self.params;
        PageQuery {
            max_id: p.u64("max_id"),
            since_id: p.u64("since_id"),
            min_id: p.u64("min_id"),
            limit: p.u64("limit").unwrap_or(0) as usize,
        }
    }

    /// Where this client reached the server: `https://mastomini.local` over
    /// HTTPS, `http://192.168.1.161` over HTTP. URLs a client calls next (the
    /// OAuth endpoints, the next page) use it, so an app stays on the scheme
    /// and name it chose: an HTTPS app told to sign in over HTTP refuses.
    /// Identities (account and post URLs) keep the configured `base_url`.
    pub fn origin(&self) -> String {
        let scheme = if self.req.secure { "https" } else { "http" };
        // The client's own Host header, echoed back to that client only; a
        // name, an IP (v6 in brackets) and a port, nothing else.
        let host = self
            .req
            .header("Host")
            .map(str::trim)
            .filter(|h| {
                !h.is_empty()
                    && h.len() <= 255
                    && h.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b".-:[]".contains(&b))
            })
            .unwrap_or_else(|| self.ctx.host());
        format!("{scheme}://{host}")
    }

    /// Mastodon's `Link` header for a page with the given first/last ids.
    pub fn link(&self, ids: &[u64], limit: usize) -> Option<String> {
        let (first, last) = (ids.first()?, ids.last()?);
        let base = format!("{}{}", self.origin(), self.req.path);
        let keep: Vec<String> = self
            .req
            .query
            .split('&')
            .filter(|kv| {
                let k = kv.split('=').next().unwrap_or("");
                !kv.is_empty() && !matches!(k, "max_id" | "min_id" | "since_id" | "limit")
            })
            .map(str::to_string)
            .collect();
        let extra = if keep.is_empty() {
            String::new()
        } else {
            format!("&{}", keep.join("&"))
        };
        let mut links = Vec::new();
        if ids.len() >= limit {
            links.push(format!(
                "<{base}?max_id={last}&limit={limit}{extra}>; rel=\"next\""
            ));
        }
        links.push(format!(
            "<{base}?min_id={first}&limit={limit}{extra}>; rel=\"prev\""
        ));
        Some(links.join(", "))
    }

    pub fn paged(&self, body: serde_json::Value, ids: &[u64], limit: usize) -> Response {
        let response = Response::ok(body);
        match self.link(ids, limit) {
            Some(link) => response.with_header("Link", &link),
            None => response,
        }
    }
}

pub fn cors(path: &str) -> bool {
    path.starts_with("/api/")
        || path.starts_with("/oauth/token")
        || path.starts_with("/oauth/revoke")
        || path.starts_with("/.well-known/")
        || path.starts_with("/nodeinfo/")
}

/// Handle one request. `now_ms` is `None` while the clock is not yet valid:
/// reads still work, writes return 503 (spec/05 "Time").
pub fn handle<S: Store>(
    svc: &mut Service<S>,
    ctx: &Ctx,
    req: &Request,
    now_ms: Option<u64>,
) -> Response {
    let started = std::time::Instant::now();
    *svc.state.rendered_accounts.get_mut() = Some(Default::default());
    let mut response = if req.method == "OPTIONS" && cors(&req.path) {
        Response::new(200, "text/plain", Vec::new())
            .with_header(
                "Access-Control-Allow-Methods",
                "GET, POST, PUT, PATCH, DELETE, OPTIONS",
            )
            .with_header(
                "Access-Control-Allow-Headers",
                "Authorization, Content-Type, Idempotency-Key, If-None-Match, Cache-Control",
            )
            .with_header("Access-Control-Max-Age", "86400")
    } else {
        let response = dispatch(svc, ctx, req, now_ms);
        // The caller's direct-message key never outlives the request.
        svc.close_session();
        response
    };
    svc.state.rendered_accounts.get_mut().take();
    if cors(&req.path) {
        response = response
            .with_header("Access-Control-Allow-Origin", "*")
            .with_header(
                "Access-Control-Expose-Headers",
                "Link, X-RateLimit-Reset, Server-Timing, ETag",
            );
    }
    // Everything else requires an explicit opt-in before it can be stored.
    if !response
        .headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("Cache-Control"))
    {
        response = response.with_header("Cache-Control", "no-store");
    }
    response.with_header(
        "Server-Timing",
        &format!("app;dur={:.3}", started.elapsed().as_secs_f64() * 1000.0),
    )
}

fn dispatch<S: Store>(
    svc: &mut Service<S>,
    ctx: &Ctx,
    req: &Request,
    now_ms: Option<u64>,
) -> Response {
    let reading = matches!(req.method.as_str(), "GET" | "HEAD");
    // Without a synced clock, a time an admin set by hand (RAM only).
    let (now_ms, clock) = match (now_ms, svc.state.clock_anchor) {
        (Some(now), _) => (Some(now), diag::Clock::Synced),
        (None, Some((wall, at))) => (
            Some(wall + (ctx.uptime_ms)().saturating_sub(at)),
            diag::Clock::Manual,
        ),
        (None, None) => (None, diag::Clock::Unset),
    };
    let now = match now_ms {
        Some(now) => now,
        None if reading || req.path == "/api/mastomini/v1/clock" => svc.last_id() >> 16,
        None if req.path.starts_with("/setup") => return setup::clock_not_set(),
        None => {
            return fail(Error::Unavailable(
                "The server clock is not set yet; try again shortly".into(),
            ))
        }
    };
    if req.body.len() > http::body_limit(&req.path) {
        return Response::error(413, "Request body is too large");
    }
    // Public probes must not run maintenance, parse authentication, or scan state.
    if req.method == "GET" && req.path == "/status" {
        return Response::new(
            200,
            "text/html; charset=utf-8",
            include_str!("../../../shared/status.html"),
        )
        .with_header("Cache-Control", "no-store");
    }
    if req.method == "GET" && req.path == "/api/mastomini/v1/public-status" {
        return Response::ok(serde_json::json!({
            "mode":"local",
            "state":if svc.latched().is_none() && clock != diag::Clock::Unset {"operational"} else {"outage"},
            "checked_at":(clock != diag::Clock::Unset).then_some(now), "days":[], "events":[]
        })).with_header("Cache-Control", "no-store");
    }
    svc.tick(now);
    let params = match Params::parse(req) {
        Ok(p) => p,
        Err(e) => return Response::error(400, &e),
    };
    let principal = req.bearer().and_then(|t| svc.principal(t, now));
    if let (Some(slot), Some(token)) = (principal.as_ref().and_then(|p| p.slot), req.bearer()) {
        svc.open_session(slot, token);
    }
    let mut call = Call {
        svc,
        ctx,
        req,
        params,
        now,
        clock,
        principal,
    };
    let segments = req.segments();
    let result = route(&mut call, &segments);
    match result {
        Some(Ok(r)) | Some(Err(r)) => r,
        None => Response::error(404, "Record not found"),
    }
}

fn route<S: Store>(c: &mut Call<'_, S>, seg: &[&str]) -> Option<Reply> {
    let method = c.req.method.as_str();
    if let Some(reply) = scheduled::route(c, method, seg) {
        return Some(reply);
    }
    if let Some(reply) = social::route(c, method, seg) {
        return Some(reply);
    }
    Some(match (method, seg) {
        (
            _,
            [".well-known", ..]
            | ["nodeinfo", ..]
            | ["api", "v1", "instance", ..]
            | ["api", "v2", "instance"],
        )
        | (_, ["api", "v1", "custom_emojis"]) => return instance::route(c, method, seg),
        (_, ["oauth", ..]) | (_, ["api", "v1", "apps", ..]) => return oauth::route(c, method, seg),
        ("GET", ["api", "v1", "shoji"]) => shoji::screen(c),
        (_, ["app", ..]) => Ok(crate::web::serve(c.req)),
        (_, ["ca" | "ca.pem" | "trust"]) => return trust::route(c, method, seg),
        (_, [] | ["setup", ..]) => return setup::route(c, method, seg),
        (_, ["about" | "terms-of-service" | "terms" | "privacy-policy"]) => {
            return about::route(c, method, seg)
        }
        (_, ["api", "v1", "accounts", _, "collections" | "in_collections"])
        | (_, ["api", "v1", "collections", ..]) => return collections::route(c, method, seg),
        (_, ["api", "v1", "accounts", _, "lists"]) => return lists::route(c, method, seg),
        (_, ["api", "v1", "accounts", ..]) => {
            return remote::accounts_route(c, method, &seg[3..])
                .or_else(|| accounts::route(c, method, seg))
        }
        (_, ["api", "v1" | "v2", "admin", ..])
        | (_, ["api", "v1", "blocks" | "mutes" | "reports"]) => {
            return moderation::route(c, method, seg)
        }
        (_, ["api", "v1", "statuses", ..]) => {
            return remote::statuses_route(c, method, &seg[3..])
                .or_else(|| statuses::route(c, method, seg))
        }
        (_, ["api", "v1", "conversations", ..]) => return conversations::route(c, method, seg),
        (_, ["api", "v1", "polls", ..]) => return statuses::polls(c, method, seg),
        (_, ["api", "v1" | "v2", "filters", ..]) => return filters::route(c, method, seg),
        (_, ["api", "v1", "lists", ..])
        | (_, ["api", "v1", "follow_requests", ..])
        | (_, ["api", "v1", "timelines", "list", _]) => return lists::route(c, method, seg),
        (_, ["api", "mastomini", "v1", ..]) => {
            return diag::route(c, method, &seg[3..])
                .or_else(|| household::route(c, method, &seg[3..]))
                .or_else(|| remote::route(c, method, &seg[3..]))
        }
        (
            "GET",
            ["avatars", "original", "missing.png"] | ["headers", "original", "missing.png"],
        ) => Ok(Response::new(200, "image/png", MISSING_PNG).public_cache(c.req, 604800)),
        ("GET", ["avatars", file]) => Ok(avatar(c, file)),
        ("GET", ["media", "remote", file]) => Ok(remote::media(c, file)),
        // The `url`s of posts, profiles and hashtags: plain pages.
        (_, ["web", "signin" | "signout"] | ["tags", _]) => return pages::route(c, method, seg),
        (_, [first, ..]) if first.starts_with('@') || first.starts_with("%40") => {
            return pages::route(c, method, seg)
        }
        // Browsers ask for these at the root of every site.
        ("GET", ["favicon.ico"]) => {
            Ok(Response::new(200, "image/x-icon", FAVICON).public_cache(c.req, 604800))
        }
        ("GET", ["apple-touch-icon.png" | "apple-touch-icon-precomposed.png"]) => {
            Ok(Response::new(200, "image/png", TOUCH_ICON).public_cache(c.req, 604800))
        }
        _ => return timelines::route(c, method, seg).or_else(|| misc::route(c, method, seg)),
    })
}

/// `/avatars/<account id>.png`: the member's generated avatar. Ids are never
/// reused and usernames never change, so it can be cached for a long time.
fn avatar<S: Store>(c: &Call<'_, S>, file: &str) -> Response {
    let account = file
        .strip_suffix(".png")
        .and_then(crate::ids::parse)
        .and_then(|id| c.svc.state.account_by_id(id));
    match account {
        Some(a) => Response::new(
            200,
            "image/png",
            crate::avatar::png(a.rec.id, &a.rec.username),
        )
        .public_cache(c.req, 604800),
        None => Response::error(404, "Record not found"),
    }
}

/// The mammoth, 16 and 32 px (3.8 KiB), and 180 px for iOS home screens
/// (64 colours, 6.6 KiB). Cut down from favicon.io's set: the web manifest
/// and 192/512 px icons only matter for installable apps, which browsers
/// allow over HTTPS only.
static FAVICON: &[u8] = include_bytes!("../../assets/favicon.ico");
static TOUCH_ICON: &[u8] = include_bytes!("../../assets/apple-touch-icon.png");

/// The default header: a 48×48 grey PNG.
static MISSING_PNG: &[u8] = include_bytes!("../../assets/missing.png");

#[cfg(test)]
pub(crate) mod testkit;
#[cfg(test)]
mod tests;
