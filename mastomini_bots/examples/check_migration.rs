//! Offline validation against a private JSON KV backup; never prints values.
use mastobots::{record_store, store::MemStore};
fn main() -> Result<(), String> {
    let path = std::env::args()
        .nth(1)
        .ok_or("Pass a private JSON KV backup")?;
    let data = std::fs::read(path).map_err(|_| "Could not read private backup")?;
    let map = serde_json::from_slice(&data).map_err(|_| "Invalid private backup")?;
    let mut store = MemStore { map };
    let bots: Vec<_> = store
        .map
        .keys()
        .filter_map(|k| k.strip_prefix("b.").map(str::to_string))
        .collect();
    for id in &bots {
        let before = record_store::load(&store, id)?.ok_or("Missing record")?;
        record_store::migrate(&mut store, id)?;
        let after = record_store::load(&store, id)?.ok_or("Missing migrated record")?;
        if before != after {
            return Err("Migration changed a record".into());
        }
        let (config, history) = record_store::sizes(&after);
        println!("{id}: complete record preserved; configuration {config} B, history {history} B");
    }
    println!(
        "{} bot records verified; credentials, flags, schedules and memory unchanged",
        bots.len()
    );
    Ok(())
}
