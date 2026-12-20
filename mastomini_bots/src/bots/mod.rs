//! Every bot on this device. To add one:
//!
//! 1. Write `src/bots/<name>.rs` with a type that implements
//!    [`Bot`](crate::bot::Bot) (copy `good_morning.rs`; `llm.rs` for one
//!    that writes with a model).
//! 2. Add `mod <name>;` and an entry in [`all`] below.
//! 3. `make test`, then `make firmware` and flash. Its server, API key, on/off
//!    and its own settings are chosen on the admin site; a new bot starts off.
//!
//! A type can be listed more than once with different ids: each is a
//! separate bot with its own settings, schedule and memory.
//!
//! Every user-facing reply must start with `@recipient `, including each
//! continuation. `in_reply_to_id` alone does not send a mention notification.
//! Use `crate::text::addressed_reply` to reserve room before fitting text.

use crate::bot::Bot;

pub mod booster;
mod daily_prompt;
pub mod feeds;
pub mod fishtank;
pub mod good_morning;
pub mod llm;
pub mod lost_things;
pub mod mars_rover;
pub mod nana_news;
pub mod shoebox;
pub mod sre;
pub mod sre_actions;
pub mod sre_admin;
mod sre_confirm;
pub mod sre_findings;
pub mod sre_history;
pub mod sre_issues;
pub mod sre_permissions;
pub mod sre_trends;
mod story;
pub mod trader;
mod us_holidays;

pub fn all() -> Vec<Box<dyn Bot>> {
    vec![
        Box::new(good_morning::GoodMorning),
        Box::new(fishtank::FishTank),
        Box::new(mars_rover::MarsRover),
        Box::new(shoebox::Shoebox),
        Box::new(lost_things::LostThings),
        // One bot type, two configured instances with their own settings.
        Box::new(llm::LlmBot {
            id: "llm_reply",
            name: "LLM replies",
            mode: "reply",
        }),
        Box::new(llm::LlmBot {
            id: "llm_post",
            name: "LLM posts",
            mode: "post",
        }),
        Box::new(nana_news::NanaNews),
        Box::new(sre::Sre),
        Box::new(feeds::Feeds),
        Box::new(booster::Booster),
        // Six traders: each its own NanaCoin bot member, key and strategy.
        Box::new(trader::Trader {
            id: "trader_1",
            name: "Trader 1",
        }),
        Box::new(trader::Trader {
            id: "trader_2",
            name: "Trader 2",
        }),
        Box::new(trader::Trader {
            id: "trader_3",
            name: "Trader 3",
        }),
        Box::new(trader::Trader {
            id: "trader_4",
            name: "Trader 4",
        }),
        Box::new(trader::Trader {
            id: "trader_5",
            name: "Trader 5",
        }),
        Box::new(trader::Trader {
            id: "trader_6",
            name: "Trader 6",
        }),
    ]
}

#[cfg(test)]
mod tests {
    use crate::bot::valid_id;

    #[test]
    fn every_bot_is_well_formed() {
        let bots = super::all();
        let mut ids = Vec::new();
        for bot in &bots {
            let info = bot.info();
            assert!(valid_id(info.id), "bad id {:?}", info.id);
            assert!(!ids.contains(&info.id), "duplicate id {:?}", info.id);
            info.schedule.check().unwrap();
            // Every default value is one its own setting accepts.
            let specs = bot.settings();
            for spec in &specs {
                spec.check(spec.default)
                    .unwrap_or_else(|e| panic!("{}: {e}", info.id));
            }
            let settings = crate::settings::Settings::new(specs, Default::default());
            bot.schedule(&settings).check().unwrap();
            ids.push(info.id);
        }
    }
}
