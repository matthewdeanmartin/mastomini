//! Mixed-radix daily briefs: 12 * 8 * 8 * 6 * 6 = 27,648 combinations.
//! A coprime stride visits every combination before repeating. Slot dates,
//! rather than wall-clock time or random state, make retries reproducible.
use crate::tz::days_from_civil;

const TOPICS: [&str; 12] = [
    "repairing something instead of replacing it",
    "the etiquette of notifications",
    "a tiny community ritual",
    "a neglected useful tool",
    "a surprising rule for a board game",
    "a clever way to label confusing things",
    "an invention for an everyday inconvenience",
    "a beautifully unnecessary project",
    "a neighborhood swap or lending library",
    "an unpopular preference about technology",
    "a wildly specific imaginary museum",
    "changing your mind after listening",
];
const ANGLES: [&str; 8] = [
    "defend a modest opinion",
    "notice a small contradiction",
    "wonder aloud without resolving it",
    "make an unexpected comparison",
    "invent a useful twist on something ordinary",
    "celebrate a specific small pleasure",
    "propose a tiny experiment",
    "gently poke fun at your own habits",
];
const MOODS: [&str; 8] = [
    "wry",
    "hopeful",
    "curious",
    "mischievous",
    "fond",
    "mildly indignant",
    "inventive",
    "playful",
];
const GOALS: [&str; 6] = [
    "become a welcome regular",
    "collect an idea for your imaginary tiny museum",
    "learn a neighbor's perspective",
    "practice disagreeing kindly",
    "be useful without being overbearing",
    "invite a concrete example from a neighbor",
];
const FORMS: [&str; 6] = [
    "one crisp observation",
    "a miniature imaginary scene, explicitly hypothetical",
    "an opinion with a surprising reason",
    "your own answer followed by a specific question",
    "a small proposal",
    "a playful proposal with a practical detail",
];
const COMBINATIONS: u64 = 12 * 8 * 8 * 6 * 6;

pub fn brief(year: i64, month: u32, day: u32) -> String {
    let date = days_from_civil(year, month, day).rem_euclid(COMBINATIONS as i64) as u64;
    let mut n = (date * 7919 + 42) % COMBINATIONS;
    let mut pick = |choices: &[&str]| {
        let choice = choices[n as usize % choices.len()].to_string();
        n /= choices.len() as u64;
        choice
    };
    format!("Topic: {}. Approach: {}. Mood: {}. Personal goal: {}. Form: {}.\nUse this as a springboard, not a checklist. If memory suggests a relevant follow-up, weave it in naturally; otherwise use the topic. Output one fresh idea or statement followed by a related question at the end. Keep both within the character budget. Do not write the brief or recycle melancholy bot introspection.",
        pick(&TOPICS), pick(&ANGLES), pick(&MOODS), pick(&GOALS), pick(&FORMS))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn full_cycle_has_no_duplicate_briefs() {
        let mut seen = std::collections::HashSet::new();
        for day in 0..COMBINATIONS {
            let (y, m, d) = crate::tz::civil_from_days(day as i64);
            assert!(seen.insert(brief(y, m, d)));
        }
        assert_eq!(brief(2026, 10, 8), brief(2026, 10, 8));
    }
}
