//! A tenant with an effect out keeps its place, as one with a command out does
//! (#816, ADR 0134): its answer would find a full shard otherwise, and be lost.

use std::sync::{Arc, Mutex};

use super::super::CellHost;
use super::{HeldCell, Kind, ShardFailed, ask, require};
use crate::cell::{Delivery, DynHost, EffectRunner, Outbox, ReplyRunner, ReplySlot};
use crate::clock::Clock;
use crate::ecs::Response;

/// Parks one effect's slot for each message of the tenant `asker`.
#[derive(Default)]
struct ParkRunner(Mutex<Vec<Arc<ReplySlot>>>);

impl EffectRunner for ParkRunner {
    fn run(&self, outbox: &mut Outbox) -> Delivery {
        if outbox.tenant() == "asker"
            && let Ok(mut out) = self.0.lock()
        {
            out.push(outbox.park());
        }
        ReplyRunner.run(outbox)
    }
}

#[test]
fn a_default_tenant_with_an_effect_out_keeps_its_place_until_it_is_answered()
-> Result<(), ShardFailed> {
    let runner = Arc::new(ParkRunner::default());
    let erased: Arc<dyn EffectRunner> = Arc::<ParkRunner>::clone(&runner);
    let host = CellHost::start_under(HeldCell, erased, 1, 64, 1, Clock::wall())?;
    require(
        &host,
        ask(&host, "asker", Kind::Touch)?.status() == 200,
        "the asker was admitted and answered",
    )?;
    require(
        &host,
        ask(&host, "newcomer", Kind::Touch)?.status() == 503,
        "a newcomer took the place of a tenant with an effect out",
    )?;
    let out = match runner.0.lock() {
        Ok(mut out) => core::mem::take(&mut *out),
        Err(_) => Vec::new(),
    };
    require(&host, out.len() == 1, "one effect was out")?;
    for slot in out {
        slot.complete(Response::new(503, Vec::new()));
    }
    require(
        &host,
        ask(&host, "newcomer", Kind::Touch)?.status() == 200 && host.counts().evicted == 1,
        "the newcomer took the place once the effect was answered",
    )
}
