//! A daily poll-driven civilization, with bounded durable memory.
use super::story;
use crate::{
    bot::{Bot, BotInfo, Run, RunError},
    schedule::Schedule,
    settings::{schedule_from, Setting, Settings},
};
use serde_json::json;

pub struct Shoebox;
const RULES: &str = include_str!("shoebox_rules.txt");
impl Bot for Shoebox {
    fn info(&self) -> BotInfo {
        BotInfo { id: "shoebox", name: "Civilization in a Shoebox", description: "Three tiny inhabitants build a civilization. Vote within seven days. Empty polls repeat without advancing the story. A victory or extinction starts a new game next day.", schedule: Schedule::Manual, grace_minutes: 720, default_instance: "https://mastomini.local", uses_llm: true, needs_mastodon: true }
    }
    fn settings(&self) -> Vec<Setting> {
        let mut settings = story::settings();
        settings.push(Setting::new("repeat_empty","Reopen empty polls",crate::settings::Kind::Toggle,"yes").help("Repeat the same question with no model call. Turn off to wait for manual reopening."));
        settings.push(Setting::new("quorum","Early close after 12 hours",crate::settings::Kind::Choice{options:vec![("off","Wait for expiry"),("two","Two votes"),("solo","Solo · one vote")]},"off").help("Mastomini only. Use an interval schedule to check more frequently. Applies to new polls."));
        settings
    }
    fn schedule(&self, s: &Settings) -> Schedule {
        schedule_from(s)
    }
    fn run(&self, run: &mut Run<'_>) -> Result<String, RunError> {
        let date = story::date(run);
        if run.state.contains_key("paused") && run.settings.yes("repeat_empty") {
            run.state.insert("reopen".into(), "yes".into());
        }
        if run.state.contains_key("paused") && !run.state.contains_key("reopen") {
            return Ok("Paused with no votes. Reopen this choice in Bot Manager.".into());
        }
        if run.state.get("date") == Some(&date)
            && run.state.get("ballot_quorum").is_none_or(|v| v == "0")
            && !run.state.contains_key("reopen")
        {
            return Ok("Today's shoebox turn is already posted".into());
        }
        let config = run.mastodon().call("GET", "/api/v2/instance", None, None)?;
        let limit = config["configuration"]["statuses"]["max_characters"]
            .as_u64()
            .unwrap_or(500) as usize;
        let (seconds, quorum) = policy(run, &config);
        if run.state.contains_key("reopen") {
            return reopen(run, seconds, quorum, limit);
        }
        let pending = if let Some(pending) = run.state.get("pending") {
            pending.clone()
        } else {
            let reset = run.state.get("ending").is_some_and(|x| x != "PLAY");
            let day = if reset {
                1
            } else {
                run.state
                    .get("day")
                    .and_then(|x| x.parse::<u32>().ok())
                    .unwrap_or(0)
                    + 1
            };
            let mut choice = "Found a civilization with exactly three inhabitants.".to_string();
            if !reset {
                if let Some(id) = run.state.get("post").cloned() {
                    let post = run.mastodon().call(
                        "GET",
                        &format!("/api/v1/statuses/{id}"),
                        None,
                        None,
                    )?;
                    let mut poll = post["poll"].clone();
                    let q = run
                        .state
                        .get("ballot_quorum")
                        .and_then(|x| x.parse::<u64>().ok())
                        .unwrap_or(0);
                    let start = run
                        .state
                        .get("ballot_ms")
                        .and_then(|t| t.parse::<u64>().ok())
                        .unwrap_or(run.now_ms);
                    if poll["expired"] == false
                        && q > 0
                        && poll["votes_count"].as_u64().unwrap_or(0) >= q
                        && run.now_ms.saturating_sub(start) >= 43_200_000
                        && config["configuration"]["polls"]["author_close"]
                            == "/api/v1/polls/{id}/close"
                        && poll["id"] == id
                        && id.bytes().all(|b| b.is_ascii_digit())
                    {
                        run.mastodon().call(
                            "POST",
                            &format!("/api/v1/polls/{id}/close"),
                            Some(&json!({})),
                            None,
                        )?;
                        poll = run.mastodon().call(
                            "GET",
                            &format!("/api/v1/polls/{id}"),
                            None,
                            None,
                        )?;
                    }
                    if poll["expired"].as_bool() != Some(true) {
                        return Ok("Waiting for the current poll to close".into());
                    }
                    let options = poll["options"]
                        .as_array()
                        .ok_or_else(|| story::invalid("Current poll has no options"))?;
                    let counts: Vec<u64> = options
                        .iter()
                        .map(|o| {
                            o["votes_count"]
                                .as_u64()
                                .ok_or_else(|| story::invalid("Poll vote counts are unavailable"))
                        })
                        .collect::<Result<_, _>>()?;
                    if counts.len() < 2 {
                        return Err(story::invalid("Incomplete ballot"));
                    }
                    if counts.iter().all(|&v| v == 0) {
                        let names = options
                            .iter()
                            .map(|o| o["title"].as_str())
                            .collect::<Option<Vec<_>>>()
                            .ok_or_else(|| story::invalid("Missing poll option"))?;
                        run.state.insert("paused".into(), json!(names).to_string());
                        if let Some(q) = post["content"].as_str() {
                            run.state.entry("question".into()).or_insert_with(|| {
                                crate::text::html_to_text(q).chars().take(500).collect()
                            });
                        }
                        if run.settings.yes("repeat_empty") {
                            run.state.insert("reopen".into(), "yes".into());
                            return reopen(run, seconds, quorum, limit);
                        }
                        return Ok("No votes. Paused until you reopen this choice.".into());
                    }
                    let winner = if let Some(i) = run
                        .state
                        .get("winner")
                        .and_then(|x| x.parse::<usize>().ok())
                        .filter(|&i| i < counts.len())
                    {
                        i
                    } else {
                        let i = choose(&counts)?;
                        run.state.insert("winner".into(), i.to_string());
                        save(run)?;
                        i
                    };
                    choice = options[winner]["title"]
                        .as_str()
                        .ok_or_else(|| story::invalid("Poll option has no title"))?
                        .to_string();
                    run.log(format!("Poll choice: {choice}; votes: {}", counts[winner]));
                }
            }
            let memory = if reset {
                ""
            } else {
                run.state.get("memory").map(String::as_str).unwrap_or("")
            };
            let input = format!("Day: {day}\nSelected action: {choice}\nCurrent game's condensed history:\n{memory}\nPost maximum: {limit} characters. Follow the rule book. Output only the required lines.");
            let output = story::generate(run, "game", RULES, &input)?;
            let turn = Turn::parse(&output)?;
            if day == 1 && turn.ending != "PLAY" {
                return Err(story::invalid("A new game must start with a poll"));
            }
            run.state.insert("pending_day".into(), day.to_string());
            run.state.insert("pending".into(), output.clone());
            output
        };
        let turn = Turn::parse(&pending)?;
        let day = run
            .state
            .get("pending_day")
            .cloned()
            .unwrap_or_else(|| "1".into());
        let text = day_text(&day, &turn.text);
        let status = story::status(run, &text, limit, None);
        let mut body = json!({"status": status.text, "visibility": run.settings.get("visibility")});
        if turn.ending == "PLAY" {
            body = ballot(run, &text, &turn.options, limit, seconds, quorum);
            run.state.insert("question".into(), text.clone());
        }
        let key = format!(
            "shoebox:{}:{day}",
            run.state
                .get("generation")
                .map(String::as_str)
                .unwrap_or("0")
        );
        let id = send_ballot(
            run,
            &key,
            body,
            if turn.ending == "PLAY" { quorum } else { 0 },
        )?;
        run.state.insert("post".into(), id);
        run.state.remove("winner");
        run.state.insert("memory".into(), turn.memory);
        run.state.insert("day".into(), day);
        run.state.insert("ending".into(), turn.ending.clone());
        if turn.ending != "PLAY" {
            let generation = run
                .state
                .get("generation")
                .and_then(|x| x.parse::<u64>().ok())
                .unwrap_or(0)
                + 1;
            run.state
                .insert("generation".into(), generation.to_string());
        }
        run.state.insert("date".into(), date);
        run.state.remove("pending");
        run.state.remove("pending_day");
        save(run)?;
        Ok(format!("Shoebox turn posted ({})", turn.ending))
    }
}

// Freeze the policy with the ballot so changing a setting never shortens an open vote.
fn policy(run: &Run<'_>, config: &serde_json::Value) -> (u64, u64) {
    let polls = &config["configuration"]["polls"];
    let seconds = polls["max_expiration"]
        .as_u64()
        .unwrap_or(604800)
        .min(604800);
    let quorum = if polls["author_close"] == "/api/v1/polls/{id}/close" && seconds > 43200 {
        match run.settings.get("quorum") {
            "solo" => 1,
            "two" => 2,
            _ => 0,
        }
    } else {
        0
    };
    (seconds, quorum)
}
fn save(run: &mut Run<'_>) -> Result<(), RunError> {
    if run.checkpoint.is_some() {
        run.checkpoint()?;
    }
    Ok(())
}
fn send_ballot(
    run: &mut Run<'_>,
    key: &str,
    body: serde_json::Value,
    quorum: u64,
) -> Result<String, RunError> {
    // Retain the exact payload through uncertain delivery, including any instance limits.
    let request = if let Some(raw) = run.state.get("ballot_request") {
        serde_json::from_str(raw).map_err(|_| story::invalid("Unreadable pending ballot"))?
    } else {
        let req = json!([key, body, quorum]);
        run.state.insert("ballot_request".into(), req.to_string());
        save(run)?;
        req
    };
    let posted = run.mastodon().call(
        "POST",
        "/api/v1/statuses",
        Some(&request[1]),
        request[0].as_str(),
    )?;
    let id = posted["id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| story::invalid("Posted turn has no id"))?;
    run.state.insert("ballot_ms".into(), run.now_ms.to_string());
    run.state
        .insert("ballot_quorum".into(), request[2].to_string());
    run.state.remove("ballot_request");
    Ok(id.to_owned())
}
fn ballot(
    run: &Run<'_>,
    text: &str,
    options: &[String],
    limit: usize,
    seconds: u64,
    quorum: u64,
) -> serde_json::Value {
    let rule = if quorum == 0 {
        "".into()
    } else {
        format!(" · Closes at {quorum}+ after 12h")
    };
    let status = story::status(run, text, limit.saturating_sub(rule.chars().count()), None);
    json!({"status":format!("{}{rule}",status.text),"visibility":run.settings.get("visibility"),"poll":{"options":options,"expires_in":seconds,"multiple":false,"hide_totals":false}})
}
fn reopen(run: &mut Run<'_>, seconds: u64, quorum: u64, limit: usize) -> Result<String, RunError> {
    let id = run
        .state
        .get("post")
        .cloned()
        .ok_or_else(|| story::invalid("Missing ballot"))?;
    let opts: Vec<String> = serde_json::from_str(&run.state["paused"])
        .map_err(|_| story::invalid("Invalid saved options"))?;
    let day = run
        .state
        .get("day")
        .ok_or_else(|| story::invalid("No saved turn"))?;
    let prompt = run
        .state
        .get("question")
        .cloned()
        .unwrap_or_else(|| format!("Day {day} · Reopened vote"));
    let mut body = ballot(run, &prompt, &opts, limit, seconds, quorum);
    body["in_reply_to_id"] = json!(id);
    let posted = send_ballot(run, &format!("shoebox:reopen:{id}"), body, quorum)?;
    run.state.insert("post".into(), posted);
    run.state.remove("paused");
    run.state.remove("reopen");
    save(run)?;
    Ok("Reopened the same choice without advancing the game".into())
}

fn day_text(day: &str, text: &str) -> String {
    let prefix = format!("Day {day}:");
    let mut body = text.trim();
    while let Some(rest) = body.strip_prefix(&prefix) {
        body = rest.trim_start();
    }
    format!("{prefix} {body}")
}

fn choose(counts: &[u64]) -> Result<usize, RunError> {
    let max = counts
        .iter()
        .max()
        .ok_or_else(|| story::invalid("Empty poll"))?;
    let tied: Vec<_> = counts
        .iter()
        .enumerate()
        .filter(|(_, n)| *n == max)
        .map(|(i, _)| i)
        .collect();
    if *max == 0 {
        return Err(story::invalid("No votes"));
    }
    loop {
        let mut bytes = [0; 4];
        getrandom::getrandom(&mut bytes)
            .map_err(|_| story::invalid("Random source unavailable"))?;
        let n = u32::from_le_bytes(bytes);
        let ceiling = u32::MAX - u32::MAX % tied.len() as u32;
        if n < ceiling {
            return Ok(tied[n as usize % tied.len()]);
        }
    }
}
struct Turn {
    ending: String,
    text: String,
    memory: String,
    options: Vec<String>,
}
impl Turn {
    fn parse(text: &str) -> Result<Self, RunError> {
        if serde_json::to_string(text).map_or(true, |s| s.len() > 1200) {
            return Err(story::invalid("Game turn is too large"));
        }
        let lines: Vec<_> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        let field = |index: usize, prefix: &str| -> Result<String, RunError> {
            lines
                .get(index)
                .and_then(|l| l.strip_prefix(prefix))
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
                .ok_or_else(|| story::invalid("Gemma returned an invalid shoebox turn"))
        };
        let ending = field(0, "RESULT: ")?;
        if !["PLAY", "WIN", "LOSS"].contains(&ending.as_str()) {
            return Err(story::invalid("Unknown game result"));
        }
        let text = field(1, "POST: ")?;
        let memory = field(2, "MEMORY: ")?;
        if serde_json::to_string(&memory).map_or(true, |s| s.len() > 600) {
            return Err(story::invalid("Game summary is too large"));
        }
        let mut options = Vec::new();
        if ending == "PLAY" {
            for line in lines.iter().skip(3) {
                let option = line.strip_prefix("OPTION: ").map(str::trim).unwrap_or("");
                if option.is_empty()
                    || option.chars().count() > 50
                    || options.iter().any(|x| x == option)
                {
                    return Err(story::invalid("Invalid or duplicate poll option"));
                }
                options.push(crate::text::defuse_mentions(option, &[]));
            }
            if !(2..=4).contains(&options.len()) {
                return Err(story::invalid("A turn needs two to four options"));
            }
        } else if lines.len() != 3 {
            return Err(story::invalid("A finished game cannot have options"));
        }
        Ok(Self {
            ending,
            text,
            memory,
            options,
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn day_prefix_appears_once() {
        assert_eq!(day_text("1", "Day 1: Day 1: Hello"), "Day 1: Hello");
        assert_eq!(day_text("2", "Hello"), "Day 2: Hello");
    }
    #[test]
    fn empty_weeks_repeat_without_a_model_or_a_new_turn() {
        use crate::mastodon::testing::Scripted;
        let settings = Settings::new(Shoebox.settings(), Default::default());
        let mut http = Scripted::default();
        let mut state = std::collections::BTreeMap::from([
            ("post".into(), "10".into()),
            ("day".into(), "3".into()),
            ("memory".into(), "a city".into()),
        ]);
        for i in 1..=2 {
            http.answer(
                200,
                json!({"configuration":{"polls":{"max_expiration":604800}}}),
            );
            http.answer(200,json!({"content":"Keep going?","poll":{"expired":true,"options":[{"title":"A","votes_count":0},{"title":"B","votes_count":0}]}}));
            http.answer(200, json!({"id":(10+i).to_string()}));
            let mut run = Run::new(
                "shoebox",
                i * 604800000,
                i * 604800000,
                &settings,
                &mut http,
                "https://test",
                "key",
                None,
            );
            run.state = state;
            Shoebox.run(&mut run).unwrap();
            state = run.state;
            assert_eq!(state["memory"], "a city");
            assert_eq!(state["day"], "3");
            let sent = http.sent.lock().unwrap();
            let body: serde_json::Value =
                serde_json::from_slice(&sent.last().unwrap().body).unwrap();
            assert_eq!(body["status"], "Keep going?");
            assert_eq!(body["poll"]["expires_in"], 604800);
            assert_eq!(body["poll"]["options"], json!(["A", "B"]));
            assert_eq!(body["in_reply_to_id"], (9 + i).to_string());
        }
    }
    #[test]
    fn quorum_closes_then_rereads_before_using_the_result() {
        use crate::mastodon::testing::Scripted;
        let settings = Settings::new(Shoebox.settings(), Default::default());
        let mut http = Scripted::default();
        let config = json!({"configuration":{"polls":{"author_close":"/api/v1/polls/{id}/close"}}});
        for _ in 0..2 {
            http.answer(200, config.clone());
            http.answer(
                200,
                json!({"poll":{"expired":false,"votes_count":2,"id":"17"}}),
            );
        }
        http.answer(200, json!({"expired":true}));
        http.answer(200,json!({"expired":true,"options":[{"title":"A","votes_count":1},{"title":"B","votes_count":2}]}));
        let mut run = Run::new(
            "shoebox",
            1000,
            1000,
            &settings,
            &mut http,
            "https://test",
            "key",
            None,
        );
        run.state.insert("post".into(), "17".into());
        run.state.insert("ballot_quorum".into(), "2".into());
        run.state.insert("ballot_ms".into(), "0".into());
        assert!(Shoebox.run(&mut run).unwrap().contains("Waiting"));
        run.now_ms = 43_200_000;
        // Missing model fails after the winner was saved. No generation can change its identity.
        assert!(Shoebox.run(&mut run).is_err());
        assert_eq!(run.state["winner"], "1");
        let sent = http.sent.lock().unwrap();
        assert!(sent[4].url.ends_with("/polls/17/close"));
        assert!(sent[5].url.ends_with("/polls/17"));
    }
    #[test]
    fn votes_and_abstentions() {
        for _ in 0..100 {
            assert_eq!(choose(&[0, 7, 1]).unwrap(), 1);
            assert!(choose(&[0, 0, 0]).is_err());
            assert_ne!(choose(&[4, 1, 4]).unwrap(), 1);
        }
        assert!(choose(&[]).is_err());
    }
    #[test]
    fn model_output_is_validated() {
        assert!(Turn::parse("RESULT: PLAY\nPOST: Three citizens arrive.\nMEMORY: Population 3.\nOPTION: Build shelter\nOPTION: Elect a mayor").is_ok());
        assert!(
            Turn::parse("RESULT: PLAY\nPOST: Hi\nMEMORY: 3\nOPTION: Same\nOPTION: Same").is_err()
        );
        assert!(Turn::parse("RESULT: WIN\nPOST: Victory!\nMEMORY: A thriving city.").is_ok());
    }
    #[test]
    fn retries_reuse_generated_turn_and_closed_poll_advances() {
        use crate::{mastodon::testing::Scripted, openrouter::Config};
        let bot = Shoebox;
        let settings = Settings::new(bot.settings(), Default::default());
        let config = Config {
            key: "test".into(),
            model: String::new(),
        };
        let mut http = Scripted::default();
        let answer = "RESULT: PLAY\nPOST: Three citizens elect a crumb.\nMEMORY: Population 3; crumb mayor.\nOPTION: Farm\nOPTION: Build";
        http.answer(
            200,
            json!({"configuration":{"statuses":{"max_characters":140}}}),
        );
        http.answer(200, json!({"choices":[{"message":{"content":answer}}]}));
        http.fail("timeout");
        let mut run = Run::new(
            "shoebox",
            1800000000000,
            1800000000000,
            &settings,
            &mut http,
            "https://test",
            "key",
            Some(&config),
        );
        assert!(bot.run(&mut run).is_err());
        let state = run.state.clone();
        drop(run);
        http.answer(
            200,
            json!({"configuration":{"statuses":{"max_characters":140}}}),
        );
        http.answer(200, json!({"id":"10"}));
        let mut run = Run::new(
            "shoebox",
            1800000000000,
            1800000000000,
            &settings,
            &mut http,
            "https://test",
            "key",
            Some(&config),
        );
        run.state = state;
        bot.run(&mut run).unwrap();
        assert_eq!(run.state["day"], "1");
        assert!(!run.state.contains_key("pending"));
        bot.run(&mut run).unwrap(); // same date: no network or extra post
        let state = run.state.clone();
        drop(run);
        let sent = http.sent.lock().unwrap();
        let first = &sent[2];
        let retry = &sent[4];
        assert_eq!(first.body, retry.body);
        assert_eq!(first.headers, retry.headers);
        let body: serde_json::Value = serde_json::from_slice(&retry.body).unwrap();
        assert_eq!(body["poll"]["options"], json!(["Farm", "Build"]));
        drop(sent);
        http.answer(
            200,
            json!({"configuration":{"statuses":{"max_characters":140}}}),
        );
        http.answer(200, json!({"poll":{"expired":true,"options":[{"title":"Farm","votes_count":2},{"title":"Build","votes_count":0}]}}));
        http.answer(200, json!({"choices":[{"message":{"content":answer}}]}));
        http.answer(200, json!({"id":"11"}));
        let mut run = Run::new(
            "shoebox",
            1800086400000,
            1800086400000,
            &settings,
            &mut http,
            "https://test",
            "key",
            Some(&config),
        );
        run.state = state;
        bot.run(&mut run).unwrap();
        assert_eq!(run.state["day"], "2");
        let sent = http.sent.lock().unwrap();
        let prompt: serde_json::Value = serde_json::from_slice(&sent[7].body).unwrap();
        assert!(prompt["messages"][1]["content"]
            .as_str()
            .unwrap()
            .contains("Selected action: Farm"));
    }
}
