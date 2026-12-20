//! Small, local Mastomini views. Authentication and writes stay on the
//! existing OAuth and Mastodon routes. No bearer tokens in these documents.
use super::{fail, Call, Reply};
use crate::domain::query::{Entry, PageQuery};
use crate::domain::{filter_context_bit, Error, ReactionKind};
use crate::http::Response;
use crate::store::Store;
use serde_json::{json, Value};

const LIMIT: usize = 12;
fn link(label: &str, target: &str) -> Value {
    json!({"kind":"link","method":"GET","target":target,"label":label})
}
fn text(label: &str, value: &str) -> Value {
    json!({"kind":"text","label":label,"value":value})
}
fn submit(label: &str, target: &str, next: &str) -> Value {
    json!({"kind":"submit","label":label,"method":"POST","target":target,"next":next})
}
fn render(heading: &str, user: &str, nav: Vec<Value>, controls: Vec<Value>) -> Reply {
    Ok(Response::ok(
        json!({"schema":"shoji.ui/1","heading":heading,"account":user,
        "navigation":nav,"controls":controls}),
    )
    .with_header("Cache-Control", "private, no-store"))
}
pub(super) fn screen<S: Store>(c: &Call<'_, S>) -> Reply {
    let page = c.params.text("page").unwrap_or("home");
    if c.req.bearer().is_none() && page == "home" {
        return render(
            "TownSquare",
            "",
            vec![link("About", "?page=home")],
            vec![
                text("Household", &c.svc.state.server.title),
                text(
                    "Sign in",
                    "Authorize TownSquare in Shoji to read your Mastomini timeline.",
                ),
            ],
        );
    }
    let viewer = c.user_scoped("read:statuses")?;
    let user = &c
        .svc
        .state
        .account(viewer)
        .ok_or_else(|| fail(Error::Unauthorized))?
        .rec
        .username;
    let mut nav = vec![link("Home", "?page=home"), link("Local", "?page=local")];
    let allowed = |s| c.principal.as_ref().is_some_and(|p| p.allows(s));
    if allowed("read:bookmarks") {
        nav.push(link("Bookmarks", "?page=saved"));
    }
    if allowed("write:statuses") {
        nav.push(link("Write…", "?page=compose"));
    }
    let mut fields = Vec::new();
    let context =
        filter_context_bit(if page == "local" { "public" } else { "home" }).unwrap_or_default();
    let heading = match page {
        "home" | "local" | "saved" => {
            let query = PageQuery {
                limit: LIMIT,
                max_id: c.params.u64("max_id"),
                ..Default::default()
            };
            let (title, entries) = match page {
                "local" => ("Local timeline", c.svc.public(viewer, &query)),
                "saved" => {
                    c.user_scoped("read:bookmarks")?;
                    (
                        "Bookmarks",
                        c.svc
                            .reactions_of(viewer, ReactionKind::Bookmark, &query)
                            .into_iter()
                            .map(|(id, status)| (id, Entry::Status(status)))
                            .collect(),
                    )
                }
                _ => ("Home timeline", c.svc.home(viewer, &query)),
            };
            for (_, entry) in &entries {
                if matches!(entry, Entry::Remote(_)) {
                    continue;
                }
                let id = entry.status_id();
                let Some(s) = c.svc.visible(Some(viewer), id) else {
                    continue;
                };
                if !c.svc.filter_matches(viewer, context, s).is_empty() {
                    continue;
                }
                let Some(author) = c.svc.state.account(s.rec.author) else {
                    continue;
                };
                let (body, cw) = c.svc.readable_text(Some(viewer), s);
                let preview = if !cw.is_empty() {
                    format!("Content warning · {cw}")
                } else if s.rec.sensitive {
                    "Sensitive post".into()
                } else {
                    body.chars()
                        .take(140)
                        .map(|ch| if ch.is_whitespace() { ' ' } else { ch })
                        .collect()
                };
                let prefix = if matches!(entry, Entry::Boost { .. }) {
                    "Boost · "
                } else {
                    ""
                };
                fields.push(json!({"kind":"row","label":format!("{prefix}@{}   ·   {}",author.rec.username,s.rec.visibility.as_str()),"value":preview,
                    "time":crate::ids::millis(id)/1000,"method":"GET","target":format!("?page=post&id={id}")}));
            }
            if fields.is_empty() {
                fields.push(text("", "No local posts to display on this page."));
            }
            if entries.len() == LIMIT {
                fields.push(link(
                    "Older…",
                    &format!("?page={page}&max_id={}", entries[LIMIT - 1].0),
                ));
            }
            title
        }
        "post" | "reveal" | "reply" => {
            let id = c.id(c.params.text("id").unwrap_or(""))?;
            let s = c
                .svc
                .visible(Some(viewer), id)
                .ok_or_else(|| fail(Error::NotFound))?;
            let author = c
                .svc
                .state
                .account(s.rec.author)
                .ok_or_else(|| fail(Error::NotFound))?;
            let (body, cw) = c.svc.readable_text(Some(viewer), s);
            fields.push(text("Author", &format!("@{}", author.rec.username)));
            fields.push(text("Audience", s.rec.visibility.as_str()));
            fields.push(json!({"kind":"date","label":"Posted","time":crate::ids::millis(id)/1000}));
            if !cw.is_empty() {
                fields.push(text("Content warning", &cw));
            }
            if page == "post" && (s.rec.sensitive || !cw.is_empty()) {
                fields.push(link("Reveal post", &format!("?page=reveal&id={id}")));
            } else if page == "reply" {
                c.user_scoped("write:statuses")?;
                fields.push(json!({"kind":"multiline","label":"Reply","name":"status","value":format!("@{} ",author.rec.username)}));
                fields.push(
                    json!({"kind":"constant","name":"in_reply_to_id","value":id.to_string()}),
                );
                fields.push(json!({"kind":"constant","name":"visibility","value":s.rec.visibility.as_str()}));
                fields.push(submit("Send reply", "/api/v1/statuses", "?page=home"));
            } else {
                fields.push(text("", &body));
                let next = format!("?page=post&id={id}");
                if allowed("write:statuses") {
                    fields.push(link("Reply…", &format!("?page=reply&id={id}")));
                }
                for (scope, bit, on, off, label, undo) in [
                    (
                        "write:favourites",
                        s.favourited,
                        "favourite",
                        "unfavourite",
                        "Favourite",
                        "Remove favourite",
                    ),
                    (
                        "write:bookmarks",
                        s.bookmarked,
                        "bookmark",
                        "unbookmark",
                        "Bookmark",
                        "Remove bookmark",
                    ),
                ] {
                    if allowed(scope) {
                        let active = bit & (1 << viewer) != 0;
                        let action = if active { off } else { on };
                        fields.push(submit(
                            if active { undo } else { label },
                            &format!("/api/v1/statuses/{id}/{action}"),
                            &next,
                        ));
                    }
                }
            }
            "Post"
        }
        "compose" => {
            c.user_scoped("write:statuses")?;
            fields.push(json!({"kind":"multiline","label":"Message","name":"status"}));
            fields
                .push(json!({"kind":"text_input","label":"Content warning","name":"spoiler_text"}));
            fields.push(json!({"kind":"choice","label":"Audience","name":"visibility","options":["private","unlisted","public","direct"],"value":"private"}));
            fields.push(text(
                "",
                "Private posts go to followers. Direct messages require a mention.",
            ));
            fields.push(submit("Publish", "/api/v1/statuses", "?page=home"));
            "Write a post"
        }
        _ => return Err(fail(Error::NotFound)),
    };
    render(heading, user, nav, fields)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::testkit::Server;
    #[test]
    fn guest_and_scoped_views() {
        let mut s = Server::provisioned();
        let root = "/api/v1/shoji";
        let guest = s.get(root, None).json_body();
        assert_eq!(guest["schema"], "shoji.ui/1");
        assert_eq!(guest["account"], "");
        assert_eq!(s.get("/api/v1/shoji?page=local", None).status, 401);
        let token = s.login("alice", "alicepw", "read write follow");
        let other = s.add_member(&token, "bob");
        let post = s
            .send_json(
                "POST",
                "/api/v1/statuses",
                Some(&token),
                &json!({"status":"Hidden text","visibility":"private","spoiler_text":"Warning"}),
            )
            .json_body();
        let id = post["id"].as_str().unwrap();
        let path = format!("{root}?page=post&id={id}");
        assert_eq!(s.get(&path, Some(&other)).status, 404);
        let home = s.get(root, Some(&token)).json_body();
        assert!(!home.to_string().contains("Hidden text"));
        let detail = s.get(&path, Some(&token)).json_body();
        assert!(!detail.to_string().contains("Hidden text"));
        let reveal = s
            .get(&format!("{root}?page=reveal&id={id}"), Some(&token))
            .json_body();
        assert!(reveal.to_string().contains("Hidden text"));
        assert!(reveal.to_string().contains("Bookmark"));
        let read = s.login("alice", "alicepw", "read");
        assert_eq!(s.get("/api/v1/shoji?page=compose", Some(&read)).status, 403);
        let form = s
            .get("/api/v1/shoji?page=compose", Some(&token))
            .json_body();
        assert!(form.to_string().contains("/api/v1/statuses"));
    }
}
