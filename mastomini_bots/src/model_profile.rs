//! Household evaluation 2026-12. Stored overrides remain intact under the preset.
use crate::settings::{Kind, Setting, Settings};
use std::sync::OnceLock;

pub const SMALL: &str = "google/gemma-4-26b-a4b-it";
pub const LARGE: &str = "google/gemma-4-31b-it";
const ITEM: &str = "mistralai/mistral-small-3.2-24b-instruct";
const POLICY: &str = "tested_models";

pub fn model(id: &str) -> Option<&'static str> {
    match id {
        "booster" => Some(LARGE),
        "llm_reply" | "llm_post" | "lost_things" | "shoebox" => Some(SMALL),
        _ => None,
    }
}
pub fn fields(id: &str, specs: &mut Vec<Setting>) {
    let Some(selected) = model(id) else { return };
    if !specs.iter().any(|s| s.key == "model") {
        specs.push(
            Setting::new("model", "Custom model", Kind::Text, "")
                .optional()
                .help("Turn off tested models to use this value. Blank uses the device default."),
        );
    }
    let label = if id == "lost_things" {
        "Use tested models (Mistral Small and Gemma 4)"
    } else if selected == SMALL {
        "Use tested models (Gemma 4 26B A4B)"
    } else {
        "Use tested models (Gemma 4 31B)"
    };
    let help=match id{
 "lost_things"=>"Mistral Small 3.2 invents objects. Gemma 4 26B judges claims. Turn off for one custom model.",
 "llm_reply"|"llm_post"=>"Use 26B for writing and 31B for memory. Turn off to restore the saved model fields below.",
 _=>"Uses the tested model and shorter task instructions. Turn off to restore custom model settings.",
 };
    let at = specs.iter().position(|s| s.key == "model").unwrap();
    specs.insert(
        at,
        Setting::new(POLICY, label, Kind::Toggle, "yes").help(help),
    );
}
pub fn resolve(id: &str, mut settings: Settings) -> Settings {
    if settings.yes(POLICY) {
        if let Some(value) = model(id) {
            settings.for_job("model", value);
            if matches!(id, "llm_reply" | "llm_post") {
                settings.for_job("memory_model", LARGE);
            }
        }
    }
    settings
}

pub fn story_model<'a>(settings: &'a Settings, task: &str, default: &'a str) -> &'a str {
    if settings.yes(POLICY) && task == "item" {
        return ITEM;
    }
    match settings.get("model") {
        "" => default,
        other => other,
    }
}

pub fn instructions(settings: &Settings, task: &str, base: &str) -> String {
    if !settings.yes(POLICY) {
        return base.into();
    }
    static RULES: OnceLock<serde_json::Value> = OnceLock::new();
    let rules = RULES.get_or_init(|| {
        serde_json::from_str(include_str!("bot_prompts.json")).expect("bundled bot prompts")
    });
    format!("{base}\n{}", rules[task].as_str().expect("known prompt"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bots, service::Service, store::MemStore};
    #[test]
    fn selects_all_jobs_and_restores_custom_fields() {
        let mut svc = Service::open(MemStore::default(), bots::all()).unwrap();
        let mut selected = 0;
        for i in 0..svc.infos.len() {
            let id = svc.infos[i].id;
            let s = svc.settings(i);
            if !svc.infos[i].uses_llm {
                assert!(!s.is_set(POLICY));
                continue;
            }
            selected += 1;
            svc.records[i]
                .settings
                .insert("model".into(), "custom/earlier".into());
            let job = resolve(id, svc.settings(i));
            assert_eq!(job.get("model"), model(id).unwrap());
            if id == "lost_things" {
                assert_eq!(story_model(&job, "item", ""), ITEM);
                assert_eq!(story_model(&job, "claim", ""), SMALL);
                assert_eq!(story_model(&svc.settings(i), "item", ""), ITEM);
            }
            if id.starts_with("llm_") {
                assert_eq!(job.get("memory_model"), LARGE);
            }
            svc.records[i].settings.insert(POLICY.into(), "no".into());
            assert_eq!(resolve(id, svc.settings(i)).get("model"), "custom/earlier");
            if id == "lost_things" {
                assert_eq!(story_model(&svc.settings(i), "item", ""), "custom/earlier");
            }
        }
        assert_eq!(selected, 5);
        for k in [
            "game", "item", "claim", "memory", "reply", "post", "booster",
        ] {
            let mut s = Settings::default();
            s.for_job(POLICY, "yes");
            assert!(instructions(&s, k, "task").starts_with("task\n"));
        }
    }
}
