//! Rebuild the aquarium from seed + local slot date. No saved board or
//! Mastodon history participates in the simulation.
use crate::bot::{Bot, BotInfo, Run, RunError};
use crate::bots::good_morning::visibility_setting;
use crate::mastodon::{NewStatus, Visibility};
use crate::schedule::Schedule;
use crate::settings::{schedule_from, schedule_settings, Kind, Setting, Settings};
use crate::tz::{civil_from_days, days_from_civil};

pub struct FishTank;

pub(crate) fn epoch(text: &str) -> Result<i64, String> {
    let bad = || "Start date must be a real YYYY-MM-DD date between 1970 and 9999".to_string();
    if text.len() != 10
        || text.as_bytes().iter().enumerate().any(|(i, b)| {
            if i == 4 || i == 7 {
                *b != b'-'
            } else {
                !b.is_ascii_digit()
            }
        })
    {
        return Err(bad());
    }
    let parts: Vec<_> = text.split('-').collect();
    let y = parts[0].parse::<i64>().map_err(|_| bad())?;
    let m = parts[1].parse::<u32>().map_err(|_| bad())?;
    let d = parts[2].parse::<u32>().map_err(|_| bad())?;
    if !(1970..=9999).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return Err(bad());
    }
    let date = days_from_civil(y, m, d);
    if civil_from_days(date) != (y, m, d) {
        return Err(bad());
    }
    Ok(date)
}

impl Bot for FishTank {
    fn info(&self) -> BotInfo {
        BotInfo {
            id: "fishtank", name: "Fishtank",
            description: "A daily aquarium: fish swim forward from a fixed seed and start date, with no history reads.",
            schedule: Schedule::Manual, grace_minutes: 120,
            default_instance: "https://mastomini.local", uses_llm: false, needs_mastodon: true,
        }
    }
    fn settings(&self) -> Vec<Setting> {
        let mut s = schedule_settings("daily", "10:00", "us_eastern", "1440");
        s.extend([
            Setting::new("seed", "Tank seed", Kind::Number { min: 0, max: u32::MAX as i64 }, "42")
                .help("Keep seed and start date fixed for continuity. Changing either starts a different tank."),
            Setting::new("epoch", "Start date (YYYY-MM-DD)", Kind::Text, "2026-10-08")
                .help("Local date in the selected zone. Start date posts iteration 1; 36 days later posts iteration 37."),
            Setting::new("residents","Residents", Kind::Choice{options:vec![("8","Eight (original)"),("6","Six"),("4","Four (open water)")]},"8").help("Preview before saving. The next unpublished day starts the new population. Keep seed and start date fixed."),
            visibility_setting(),
        ]);
        s
    }
    fn ready(&self, settings: &Settings) -> Result<(), String> {
        epoch(settings.get("epoch")).map(|_| ())
    }
    fn schedule(&self, settings: &Settings) -> Schedule {
        schedule_from(settings)
    }
    fn run(&self, run: &mut Run<'_>) -> Result<String, RunError> {
        let start = epoch(run.settings.get("epoch")).map_err(RunError::permanent)?;
        let local = run.settings.tz("zone").local(run.slot_ms);
        let elapsed = days_from_civil(local.year, local.month, local.day) - start;
        if elapsed < 0 {
            return Ok("The tank has not started yet".into());
        }
        // Bound replay work even if a broken clock supplies a far-future date.
        if elapsed > 100_000 {
            return Err(RunError::permanent("Tank replay exceeds 100,000 days"));
        }
        let iteration = elapsed as u32 + 1;
        let seed = run.settings.number("seed") as u32;
        let mut plan = Plan::read(run.settings, &run.state);
        let residents = run.settings.number("residents") as usize;
        if plan.last >= iteration {
            return Ok("This tank day was already posted".into());
        }
        if plan.change(iteration, residents)? {
            run.state
                .insert("tank_v2".into(), serde_json::to_string(&plan).unwrap());
            if run.checkpoint.is_some() {
                run.checkpoint()?;
            }
        }
        let tank = plan.replay(iteration);
        let text = tank.render(seed, iteration);
        let limit = run.mastodon().max_characters()?;
        if text.chars().count() > limit {
            return Err(RunError::permanent(
                "The server's character limit is too small for this tank",
            ));
        }
        let posted = run.post_keyed(
            &NewStatus {
                text,
                visibility: Visibility::parse(run.settings.get("visibility")),
                spoiler_text: None,
                in_reply_to_id: None,
            },
            &format!("tank:{seed}:{start}:{iteration}"),
        )?;
        plan.last = iteration;
        run.state
            .insert("tank_v2".into(), serde_json::to_string(&plan).unwrap());
        Ok(format!("Posted tank day {iteration}: {}", posted.url))
    }
}

#[derive(serde::Serialize, serde::Deserialize, Default, Clone)]
struct Plan {
    seed: u32,
    start: String,
    last: u32,
    changes: Vec<(u32, usize)>,
}
impl Plan {
    fn read(s: &Settings, state: &std::collections::BTreeMap<String, String>) -> Self {
        let seed = s.number("seed") as u32;
        let start = s.get("epoch").to_owned();
        state
            .get("tank_v2")
            .and_then(|v| serde_json::from_str::<Self>(v).ok())
            .filter(|p| p.seed == seed && p.start == start)
            .unwrap_or(Self {
                seed,
                start,
                ..Default::default()
            })
    }
    fn change(&mut self, day: u32, n: usize) -> Result<bool, RunError> {
        if self.changes.last().is_some_and(|(d, _)| day <= *d)
            || self.changes.last().map_or(8, |(_, c)| *c) == n
        {
            return Ok(false);
        }
        if self.changes.len() >= 32 || !matches!(n, 4 | 6 | 8) {
            return Err(RunError::permanent(
                "Tank rule history full or invalid. Start a new seed.",
            ));
        }
        self.changes.push((day, n));
        Ok(true)
    }
    fn replay(&self, day: u32) -> Tank {
        let mut tank = Tank::new(self.seed);
        let mut changes = self.changes.iter().peekable();
        let mut n = 8;
        for i in 1..=day {
            if let Some(&(_, count)) = changes.next_if(|(d, _)| *d == i) {
                tank.resize(count);
                n = count;
            }
            if n == 8 {
                tank.step()
            } else {
                tank.advance(true)
            }
        }
        tank
    }
}
impl Tank {
    fn resize(&mut self, n: usize) {
        let roster = ['🦈', '🐟', '🐠', '🦐', '🐙', '🐡', '🐋', '🦀'];
        let mut keep = Vec::new();
        for c in &roster[..n] {
            if let Some((pos, _)) = self.occupants().into_iter().find(|(_, k)| k == c) {
                keep.push(pos);
            }
        }
        for (pos, c) in self.occupants() {
            if keep.len() < n && small(c) && !keep.contains(&pos) {
                keep.push(pos);
            }
        }
        for ((x, y), _) in self.occupants() {
            if !keep.contains(&(x, y)) {
                self.cells[y][x] = if y == 0 { AIR } else { WATER };
            }
        }
        for c in roster {
            if self.occupants().len() >= n {
                break;
            }
            if !self.cells.iter().flatten().any(|&k| k == c) {
                if let Some(cell) = self
                    .cells
                    .iter_mut()
                    .skip(1)
                    .flatten()
                    .find(|k| !creature(**k))
                {
                    *cell = c;
                }
            }
        }
    }
}
pub fn preview(
    s: &Settings,
    state: &std::collections::BTreeMap<String, String>,
    now: u64,
) -> Result<serde_json::Value, String> {
    let p = Plan::read(s, state);
    let local = s.tz("zone").local(now);
    let day =
        (days_from_civil(local.year, local.month, local.day) - epoch(&p.start)? + 1).max(1) as u32;
    let day = day.max(p.last.saturating_add(1));
    if day > 2500 {
        return Err("Tank too old for an interactive preview".into());
    }
    let prior = p.replay(day - 1);
    let mut frames = vec![];
    for n in [4, 6, 8] {
        let mut t = prior.clone();
        if t.occupants().len() != n {
            t.resize(n);
        }
        t.advance(n != 8);
        frames.push(serde_json::json!({"residents":n,"frame":t.render(p.seed,day)}));
    }
    Ok(serde_json::json!({"day":day,"frames":frames}))
}

// Only visible cells persist between turns. Randomness is derived from the grid.
const WIDTH: usize = 8;
const HEIGHT: usize = 5;
const AIR: char = '　';
const WATER: char = '🟦';
const FRESH: char = '🫧';
const FADED: char = '🔹';
const DIRECTIONS: [(i32, i32); 4] = [(1, 0), (0, 1), (-1, 0), (0, -1)];
type Pos = (usize, usize);

fn creature(c: char) -> bool {
    matches!(c, '🐟' | '🐠' | '🐡' | '🦐' | '🦈' | '🐋' | '🐙' | '🦀')
}
fn small(c: char) -> bool {
    matches!(c, '🐟' | '🐠' | '🐡' | '🦐')
}
fn random(rng: &mut u64, n: usize) -> usize {
    *rng = rng
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    ((*rng >> 32) as usize) % n
}
fn distance(a: Pos, b: Pos) -> i32 {
    a.0.abs_diff(b.0) as i32 + a.1.abs_diff(b.1) as i32
}
fn neighbor(p: Pos, d: (i32, i32)) -> Option<Pos> {
    let (x, y) = (p.0 as i32 + d.0, p.1 as i32 + d.1);
    ((0..WIDTH as i32).contains(&x) && (0..HEIGHT as i32).contains(&y))
        .then_some((x as usize, y as usize))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Tank {
    cells: [[char; WIDTH]; HEIGHT],
}
impl Tank {
    fn new(seed: u32) -> Self {
        let mut tank = Self {
            cells: [[WATER; WIDTH]; HEIGHT],
        };
        tank.cells[0] = [AIR; WIDTH];
        let mut rng = u64::from(seed);
        for fish in ['🐟', '🐠', '🐡', '🦐', '🦈', '🐋', '🐙', '🦀'] {
            loop {
                let (x, y) = (random(&mut rng, WIDTH), random(&mut rng, HEIGHT - 1) + 1);
                if tank.cells[y][x] == WATER {
                    tank.cells[y][x] = fish;
                    break;
                }
            }
        }
        tank
    }
    fn occupants(&self) -> Vec<(Pos, char)> {
        self.cells
            .iter()
            .enumerate()
            .flat_map(|(y, row)| {
                row.iter()
                    .enumerate()
                    .filter_map(move |(x, &c)| creature(c).then_some(((x, y), c)))
            })
            .collect()
    }
    fn step(&mut self) {
        self.advance(false)
    }
    fn advance(&mut self, open: bool) {
        let before = self.clone();
        let mut rng = 14695981039346656037u64;
        for c in before.cells.iter().flatten() {
            rng = (rng ^ u64::from(*c as u32)).wrapping_mul(1099511628211);
        }
        for c in self.cells.iter_mut().flatten() {
            *c = match *c {
                FRESH => FADED,
                FADED => WATER,
                c => c,
            };
        }
        // Temporary work list: a creature gets one turn, and newborns wait.
        let mut actors = before.occupants();
        for i in (1..actors.len()).rev() {
            let j = random(&mut rng, i + 1);
            actors.swap(i, j);
        }
        let mut eaten = Vec::new();
        let mut births = 0;
        for (start, kind) in actors {
            if eaten.contains(&start) {
                continue;
            }
            let mut pos = start;
            let nearest = before
                .occupants()
                .into_iter()
                .filter(|(p, c)| {
                    *p != start
                        && if kind == '🐋' {
                            *c == '🐙'
                        } else {
                            small(*c)
                        }
                })
                .map(|(p, _)| p)
                .min_by_key(|p| distance(start, *p));
            let shark = before
                .occupants()
                .into_iter()
                .find(|(_, c)| *c == '🦈')
                .map(|(p, _)| p);
            // Choose a motivation for this swim. Nothing is stored off-board.
            let (target, flee) = if small(kind) {
                match random(&mut rng, 3) {
                    0 => (shark, true),
                    1 => (nearest, false),
                    _ => (Some(([1, 4, 6][random(&mut rng, 3)], HEIGHT - 1)), false),
                }
            } else if kind == '🐋' && random(&mut rng, 2) == 0 {
                // At the surface, the breathing motivation becomes a dive.
                let y = if start.1 == 0 || random(&mut rng, 4) == 0 {
                    HEIGHT - 1
                } else {
                    0
                };
                (Some((start.0, y)), false)
            } else if matches!(kind, '🦀' | '🐙') && random(&mut rng, 4) != 0 {
                let x = if start.0 < WIDTH / 2 { WIDTH - 1 } else { 0 };
                (Some((x, HEIGHT - 1)), false)
            } else {
                (nearest, false)
            };
            // Bubbles suggest a heading; overwritten trails lose that hint.
            let mut heading = DIRECTIONS.into_iter().find(|&(dx, dy)| {
                neighbor(start, (-dx, -dy)).is_some_and(|(x, y)| before.cells[y][x] == FRESH)
            });
            let speed = if start.1 == 0 {
                1
            } else {
                match kind {
                    '🦈' => 3,
                    '🐠' | '🐋' => 2,
                    _ => 1,
                }
            };
            let mut visited = vec![start];
            for _ in 0..speed {
                let biased = random(&mut rng, 5) != 0;
                let mut choices = Vec::new();
                for d in DIRECTIONS {
                    let Some(next) = neighbor(pos, d) else {
                        continue;
                    };
                    if (next.1 == 0 && !matches!(kind, '🐟' | '🐠' | '🐡' | '🦈' | '🐋'))
                        || (pos.1 == 0 && d != (0, 1))
                        || visited.contains(&next)
                    {
                        continue;
                    }
                    let occupant = self.cells[next.1][next.0];
                    if creature(occupant) && !(kind == '🦈' && small(occupant)) {
                        continue;
                    }
                    let mut score = random(&mut rng, 4) as i32;
                    if open {
                        if small(occupant)
                            && self.cells.iter().flatten().filter(|&&c| small(c)).count() <= 1
                        {
                            continue;
                        }
                        if matches!(occupant, FRESH | FADED) {
                            score -= 38;
                        }
                        for d2 in DIRECTIONS {
                            if let Some((x, y)) = neighbor(next, d2) {
                                if (x, y) != pos && creature(self.cells[y][x]) {
                                    score -= 7;
                                }
                            }
                        }
                    }
                    if biased {
                        let target = if kind == '🦈' {
                            self.occupants()
                                .into_iter()
                                .filter(|(_, c)| small(*c))
                                .map(|(p, _)| p)
                                .min_by_key(|p| distance(pos, *p))
                        } else {
                            target
                        };
                        if let Some(t) = target {
                            let change = distance(pos, t) - distance(next, t);
                            score += if flee { -change * 12 } else { change * 12 };
                        }
                        if heading == Some(d) {
                            score += 5;
                        }
                        // Encourage leaving side walls instead of perimeter laps.
                        if (pos.0 == 0 && d.0 == 1) || (pos.0 == WIDTH - 1 && d.0 == -1) {
                            score += 6;
                        }
                    }
                    choices.push((score, next, d));
                }
                let Some((_, next, d)) = choices.into_iter().max_by_key(|c| c.0) else {
                    break;
                };
                if kind == '🦈' && small(self.cells[next.1][next.0]) {
                    eaten.push(next);
                    births += 1;
                }
                self.cells[pos.1][pos.0] = if pos.1 == 0 { AIR } else { FRESH };
                self.cells[next.1][next.0] = kind;
                pos = next;
                visited.push(pos);
                heading = Some(d);
                if pos.1 == 0 {
                    break;
                }
            }
        }
        for _ in 0..births {
            let parents: Vec<_> = self
                .occupants()
                .into_iter()
                .filter(|(_, c)| small(*c))
                .collect();
            // The smaller rosters protect their final small resident.
            let (parent, kind) = parents[random(&mut rng, parents.len())];
            let mut empty = Vec::new();
            for (y, row) in self.cells.iter().enumerate().skip(1) {
                for (x, &cell) in row.iter().enumerate() {
                    if !creature(cell) {
                        empty.push((distance(parent, (x, y)), random(&mut rng, 100), (x, y)));
                    }
                }
            }
            let (_, _, (x, y)) = empty.into_iter().min().expect("tank has free cells");
            self.cells[y][x] = kind;
        }
    }
    fn render(&self, seed: u32, day: u32) -> String {
        let mut text = format!(
            "Tank day {day} · seed {seed}
"
        );
        for row in self.cells {
            text.push('🟫');
            text.extend(row);
            text.push_str(
                "🟫
",
            );
        }
        text.push_str("🟫🪨🌿🪨🪨🌿🪨🌿🪨🟫");
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn open_water_replays_and_keeps_visible_trails() {
        let mut clear = vec![];
        let (mut trails, mut moving) = (0, 0);
        for seed in 1..=30 {
            let mut p = Plan {
                seed,
                ..Default::default()
            };
            p.change(1, 4).unwrap();
            let mut t = p.replay(0);
            t.resize(4);
            for day in 1..=90 {
                let prev = t.occupants();
                t.advance(true);
                assert_eq!(t.occupants().len(), 4);
                assert!(t.render(seed, day).chars().count() <= 140);
                for ((x, y), kind) in prev {
                    if y > 0 && t.cells[y][x] != kind {
                        moving += 1;
                        trails += usize::from(t.cells[y][x] == FRESH);
                    }
                }
                clear.push(
                    t.cells
                        .iter()
                        .skip(1)
                        .flatten()
                        .filter(|&&c| c == WATER)
                        .count(),
                );
            }
            assert_eq!(p.replay(90), t);
            for (d, n) in [(91, 6), (93, 8), (94, 4)] {
                p.change(d, n).unwrap();
                assert_eq!(p.replay(d).occupants().len(), n);
            }
        }
        clear.sort_unstable();
        println!(
            "Visible trails {trails}/{moving}, median clear water {}/32",
            clear[clear.len() / 2]
        );
        assert!(trails * 4 >= moving * 3 && clear[clear.len() / 2] >= 16);
    }
    #[test]
    fn open_air_row_only_allows_jumpers_and_they_return_to_water() {
        let mut tank = Tank::new(42);
        assert_eq!(tank.cells[0], [AIR; WIDTH]);
        assert_eq!(
            tank.render(42, 0).lines().nth(1).unwrap(),
            format!("🟫{}🟫", AIR.to_string().repeat(WIDTH))
        );
        let mut jumped = false;
        for _ in 0..300 {
            tank.step();
            for c in tank.cells[0] {
                assert!(matches!(c, AIR | '🐟' | '🐠' | '🐡' | '🦈' | '🐋'));
                jumped |= creature(c);
            }
        }
        assert!(jumped);
        for kind in ['🐟', '🐠', '🐡', '🦈', '🐋'] {
            let mut tank = Tank {
                cells: [[WATER; WIDTH]; HEIGHT],
            };
            tank.cells[0] = [AIR; WIDTH];
            tank.cells[0][3] = kind;
            tank.step();
            assert_eq!(tank.cells[0][3], AIR);
            assert_eq!(tank.cells[1][3], kind);
        }
    }
    #[test]
    fn visible_grid_is_all_the_state_and_trails_expire() {
        let mut live = Tank::new(42);
        for day in 1..=50 {
            live.step();
            let post = live.render(42, day);
            let mut restored = Tank {
                cells: [[WATER; WIDTH]; HEIGHT],
            };
            for (y, row) in post.lines().skip(1).take(HEIGHT).enumerate() {
                for (x, c) in row.chars().skip(1).take(WIDTH).enumerate() {
                    restored.cells[y][x] = c;
                }
            }
            assert_eq!(restored, live);
            restored.step();
            let mut next = live.clone();
            next.step();
            assert_eq!(restored, next);
        }
        let mut empty = Tank {
            cells: [[WATER; WIDTH]; HEIGHT],
        };
        empty.cells[1][1] = FRESH;
        empty.step();
        assert_eq!(empty.cells[1][1], FADED);
        empty.step();
        assert_eq!(empty.cells[1][1], WATER);
    }

    #[test]
    fn different_speeds_leave_visible_paths() {
        for (kind, speed) in [('🐟', 1), ('🐠', 2), ('🦈', 3)] {
            let mut tank = Tank {
                cells: [[WATER; WIDTH]; HEIGHT],
            };
            tank.cells[3][3] = kind;
            tank.step();
            assert_eq!(tank.occupants().len(), 1);
            assert_eq!(
                tank.cells.iter().flatten().filter(|&&c| c == FRESH).count(),
                speed
            );
            assert_ne!(tank.cells[3][3], kind);
        }
    }

    #[test]
    fn predation_replenishes_population_and_edges_are_not_traps() {
        let mut reproduced = false;
        let mut surfaced_then_dived = false;
        let mut left_side = false;
        let mut crab_bottom = 0;
        let mut crab_total = 0;
        for seed in 0..32 {
            let mut tank = Tank::new(seed);
            for _ in 0..100 {
                let before = tank.occupants();
                tank.step();
                let after = tank.occupants();
                assert_eq!(after.len(), 8, "seed {seed}");
                assert_eq!(after.iter().filter(|(_, c)| small(*c)).count(), 4);
                for c in ['🦈', '🐋', '🐙', '🦀'] {
                    assert_eq!(after.iter().filter(|(_, k)| *k == c).count(), 1);
                }
                reproduced |= ['🐟', '🐠', '🐡', '🦐']
                    .iter()
                    .any(|c| after.iter().filter(|(_, k)| k == c).count() > 1);
                let old_whale = before.iter().find(|(_, c)| *c == '🐋').unwrap().0;
                let new_whale = after.iter().find(|(_, c)| *c == '🐋').unwrap().0;
                surfaced_then_dived |= old_whale.1 == 0 && new_whale.1 > 0;
                left_side |= (old_whale.0 == 0 || old_whale.0 == WIDTH - 1)
                    && (1..WIDTH - 1).contains(&new_whale.0);
                let old_crab = before.iter().find(|(_, c)| *c == '🦀').unwrap().0;
                let new_crab = after.iter().find(|(_, c)| *c == '🦀').unwrap().0;
                if old_crab.1 == HEIGHT - 1 {
                    crab_total += 1;
                    crab_bottom += usize::from(new_crab.1 == HEIGHT - 1);
                }
                assert!(tank.render(seed, 100001).chars().count() <= 140);
            }
        }
        assert!(reproduced);
        assert!(surfaced_then_dived);
        assert!(left_side);
        assert!(crab_bottom * 100 / crab_total > 65);
    }

    #[test]
    fn replay_matches_uninterrupted_simulation_and_preserves_fish() {
        let mut live = Tank::new(42);
        for day in 1..=100 {
            live.step();
            let mut replay = Tank::new(42);
            for _ in 0..day {
                replay.step();
            }
            assert_eq!(replay, live);
            assert_eq!(live.occupants().len(), 8);
            assert_eq!(
                live.occupants().iter().filter(|(_, c)| small(*c)).count(),
                4
            );
            assert!(live.render(42, day).chars().count() <= 140);
        }
        assert_ne!(Tank::new(42), Tank::new(43));
    }
    #[test]
    fn dates_are_real_and_day_37_is_36_days_after_epoch() {
        assert!(epoch("2026-02-29").is_err());
        assert!(epoch("2024-02-29").is_ok());
        assert!(epoch("2026-13-01").is_err());
        assert_eq!(
            epoch("2026-11-13").unwrap() - epoch("2026-10-08").unwrap() + 1,
            37
        );
    }

    #[test]
    fn posting_replays_day_37_ignores_saved_state_and_uses_slot_on_late_retry() {
        use crate::mastodon::testing::Scripted;
        use serde_json::{json, Value};
        let settings = Settings::new(FishTank.settings(), [("zone".into(), "utc".into())].into());
        let slot = epoch("2026-11-13").unwrap() as u64 * 86_400_000 + 36_000_000;
        let mut requests = Vec::new();
        for now in [slot, slot + 86_400_000] {
            let mut http = Scripted::default();
            http.answer(
                200,
                json!({"configuration": {"statuses": {"max_characters": 140}}}),
            );
            http.answer(200, json!({"id": "p1", "url": "u"}));
            let mut run = Run::new(
                "fishtank",
                slot,
                now,
                &settings,
                &mut http,
                "https://mastomini.local",
                "K",
                None,
            );
            run.state
                .insert("old_board".into(), "deliberately wrong".into());
            assert_eq!(FishTank.run(&mut run).unwrap(), "Posted tank day 37: u");
            let sent = http.sent.lock().unwrap();
            assert_eq!(sent.len(), 2);
            assert!(sent[0].url.ends_with("/api/v2/instance"));
            assert_eq!(sent[1].method, "POST");
            let body: Value = serde_json::from_slice(&sent[1].body).unwrap();
            assert!(body["status"]
                .as_str()
                .unwrap()
                .starts_with("Tank day 37 · seed 42"));
            requests.push((sent[1].body.clone(), sent[1].headers.clone()));
        }
        assert_eq!(requests[0], requests[1]);
    }

    #[test]
    fn before_start_does_not_fetch_or_post() {
        use crate::mastodon::testing::Scripted;
        let settings = Settings::new(FishTank.settings(), [("zone".into(), "utc".into())].into());
        let mut http = Scripted::default();
        let mut run = Run::new(
            "fishtank",
            0,
            0,
            &settings,
            &mut http,
            "https://mastomini.local",
            "K",
            None,
        );
        assert_eq!(
            FishTank.run(&mut run).unwrap(),
            "The tank has not started yet"
        );
        assert!(http.sent.lock().unwrap().is_empty());
    }
}
