//! One durable UTC calendar-year ledger for scheduled, manual and test calls.
//! SRE is independent. A lost response leaves its reservation charged.
use crate::{
    mastodon::{HttpClient, HttpRequest, HttpResponse},
    service::Service,
    store::KvStore,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

const KEY: &str = "router.year";
const LIMIT: u64 = 2_900_000_000; // nanodollars
const UNIT: f64 = 1_000_000_000.;
const ENDPOINT: &str = "https://openrouter.ai/api/v1/chat/completions";

#[derive(Default, Deserialize, Serialize)]
struct Ledger {
    year: i64,
    used: u64,
    calls: u64,
    unsettled: u64,
}
impl Ledger {
    fn load(store: &impl KvStore, key: &str) -> Result<Self, String> {
        store.get(key)?.map_or(Ok(Self::default()), |v| {
            serde_json::from_str(&v).map_err(|_| "Invalid OpenRouter ledger".to_string())
        })
    }
    fn save(&self, store: &mut impl KvStore, key: &str) -> Result<(), String> {
        store.put(
            key,
            &serde_json::to_string(self).map_err(|e| e.to_string())?,
        )
    }
    fn reserve(&mut self, year: i64, amount: u64) -> Result<(), String> {
        if year < self.year {
            return Err("Clock predates the OpenRouter ledger".into());
        }
        if self.year < year {
            *self = Self {
                year,
                ..Default::default()
            };
        }
        if amount > LIMIT.saturating_sub(self.used) {
            return Err("Annual bot budget reached".into());
        }
        self.used = self.used.saturating_add(amount);
        self.calls += 1;
        self.unsettled += 1;
        Ok(())
    }
}
pub fn status(store: &impl KvStore) -> Value {
    let describe = |key| match Ledger::load(store, key) {
        Ok(l) => {
            json!({"year":l.year,"used_usd":l.used as f64/UNIT,"calls":l.calls,"unsettled":l.unsettled})
        }
        Err(_) => json!({"error":"Cannot read bot spending"}),
    };
    json!({"limit_usd":LIMIT as f64/UNIT,"hobby":describe(KEY)})
}

pub struct Meter<'a, S: KvStore> {
    pub service: &'a Arc<Mutex<Service<S>>>,
    pub http: &'a mut dyn HttpClient,
    pub now: u64,
}
impl<S: KvStore> Meter<'_, S> {
    fn update(&self, change: impl FnOnce(&mut Ledger) -> Result<(), String>) -> Result<(), String> {
        let mut svc = self.service.lock().unwrap_or_else(|e| e.into_inner());
        let key = KEY;
        let mut entry = Ledger::load(&svc.store, key)?;
        change(&mut entry)?;
        entry.save(&mut svc.store, key)
    }
}
#[derive(Deserialize)]
struct Billing {
    usage: Usage,
}
#[derive(Deserialize)]
struct Usage {
    cost: f64,
}

impl<S: KvStore> HttpClient for Meter<'_, S> {
    fn send_bounded(&mut self, req: &HttpRequest, limit: usize) -> Result<HttpResponse, String> {
        if req.url != ENDPOINT {
            return self.http.send_bounded(req, limit);
        }
        let result = self.send(req)?;
        if result.body.len() > limit {
            return Err("Response too large".into());
        }
        Ok(result)
    }
    fn send(&mut self, req: &HttpRequest) -> Result<HttpResponse, String> {
        if req.url != ENDPOINT {
            return self.http.send(req);
        }
        // Allow one input token per serialized byte plus framing, and the full completion.
        // The matching per-million provider ceilings live in openrouter::complete.
        let amount = (req.body.len() as u64 + 500) * 300
            + u64::from(crate::openrouter::MAX_TOKENS_LIMIT) * 1000
            + 100_000;
        let year = crate::tz::civil_from_days((self.now / 86_400_000) as i64).0;
        if let Err(message) = self.update(|ledger| ledger.reserve(year, amount)) {
            return Ok(HttpResponse::new(
                403,
                serde_json::to_vec(&json!({"error":{"message":message}})).unwrap(),
            ));
        }
        let response = self.http.send(req)?;
        if let Ok(bill) = serde_json::from_slice::<Billing>(&response.body) {
            if bill.usage.cost.is_finite() && bill.usage.cost >= 0. {
                let cost = (bill.usage.cost * UNIT).ceil() as u64;
                // If reconciliation fails, the full pre-charge stays on disk.
                let _ = self.update(|l| {
                    if l.year != year {
                        return Err("Year changed".into());
                    }
                    l.used = l.used.saturating_sub(amount).saturating_add(cost);
                    l.unsettled = l.unsettled.saturating_sub(1);
                    Ok(())
                });
            }
        }
        Ok(response)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{mastodon::testing::Scripted, store::MemStore};
    #[test]
    fn cap_precedes_send_and_survives_restart() {
        let mut store = MemStore::default();
        let mut l = Ledger::default();
        l.reserve(2026, LIMIT - 1).unwrap();
        l.save(&mut store, KEY).unwrap();
        let mut l = Ledger::load(&store, KEY).unwrap();
        assert!(l.reserve(2026, 2).is_err());
        assert!(l.reserve(2025, 1).is_err());
        l.reserve(2027, 42).unwrap();
        assert_eq!(l.used, 42);
    }
    #[test]
    fn settlement_and_unknown_charge() {
        let svc = Arc::new(Mutex::new(
            Service::open(MemStore::default(), vec![]).unwrap(),
        ));
        let mut http = Scripted::default();
        http.answer(200, json!({"usage":{"cost":0.000012}}));
        http.fail("timeout");
        http.answer(200, json!({"usage":{"cost":0.000012}}));
        let req = HttpRequest {
            method: "POST",
            url: ENDPOINT.into(),
            headers: vec![],
            body: vec![],
        };
        let mut meter = Meter {
            service: &svc,
            http: &mut http,
            now: 1_800_000_000_000,
        };
        meter.send(&req).unwrap();
        let status = || Ledger::load(&svc.lock().unwrap().store, KEY).unwrap();
        assert_eq!(status().used, 12000);
        assert!(meter.send(&req).is_err());
        assert!(status().used > 12000);
        assert_eq!(status().unsettled, 1);
        meter
            .update(|l| {
                l.used = LIMIT;
                Ok(())
            })
            .unwrap();
        assert_eq!(meter.send(&req).unwrap().status, 403);
        let req = HttpRequest {
            url: "https://test/api/v1/statuses".into(),
            ..req
        };
        assert_eq!(meter.send(&req).unwrap().status, 200);
        assert_eq!(status().used, LIMIT);
        assert_eq!(http.sent.lock().unwrap().len(), 3);
    }
}
