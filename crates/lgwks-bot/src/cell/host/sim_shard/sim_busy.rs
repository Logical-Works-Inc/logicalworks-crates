//! A flood of newcomers at a shard where every tenant has a command out (issue
//! #1270). No tenant is evictable, so the index is empty and each refusal could
//! look at every parked tenant; the shard looks once per that many refusals, so
//! the flood stays linear.

use std::sync::Arc;

use crate::cell::DynHost;
use crate::ecs::Response;

use super::{FLOOD, Kind, ReplySlot, ShardFailed, ask, host, post, require};

/// Tenants that hold nothing and have a command out.
const BUSY: usize = 20_000;

#[test]
fn sim_a_flood_at_a_shard_of_busy_tenants_looks_at_them_once_per_that_many_refusals()
-> Result<(), ShardFailed> {
    let host = host(BUSY)?;
    let slots: Vec<Arc<ReplySlot>> = (0..BUSY).map(|_| Arc::new(ReplySlot::new())).collect();
    for (at, slot) in slots.iter().enumerate() {
        post(&host, &format!("out-{at}"), Kind::Hold, slot)?;
        // The mailbox is bounded: let the worker catch up now and then.
        if at % 8 == 7 {
            ask(&host, "out-0", Kind::Touch)?;
        }
    }
    ask(&host, "out-0", Kind::Touch)?;
    for newcomer in 0..FLOOD {
        require(
            &host,
            ask(&host, &format!("late-{newcomer}"), Kind::Touch)?.status() == 503,
            "a newcomer was refused while every tenant had a command out",
        )?;
    }
    let counts = host.counts();
    require(
        &host,
        counts.refused == FLOOD && counts.evicted == 0 && counts.tenants == BUSY,
        "the flood was refused and no busy tenant was dropped",
    )?;
    // An answer files its tenant, and the next newcomer takes its place.
    let first = slots.first().ok_or(ShardFailed::Empty)?;
    post(&host, "out-0", Kind::Answer, first)?;
    first.wait_blocking()?;
    require(
        &host,
        ask(&host, "late-last", Kind::Touch)?.status() == 200 && host.counts().evicted == 1,
        "a newcomer replaced the one tenant whose command was answered",
    )
}

#[test]
fn a_reply_settled_outside_the_worker_frees_its_tenant_for_the_next_newcomer()
-> Result<(), ShardFailed> {
    // The pool settles a reply itself when it cuts an answer or refuses a
    // command (app/transition.rs); no message reaches the shard.
    let host = host(4)?;
    let slots: Vec<Arc<ReplySlot>> = (0..4).map(|_| Arc::new(ReplySlot::new())).collect();
    for (at, slot) in slots.iter().enumerate() {
        post(&host, &format!("out-{at}"), Kind::Hold, slot)?;
    }
    require(
        &host,
        ask(&host, "first", Kind::Touch)?.status() == 503,
        "a newcomer was refused while every tenant had a command out",
    )?;
    for (round, at) in [2_usize, 0, 3, 1].into_iter().enumerate() {
        let slot = slots.get(at).ok_or(ShardFailed::Empty)?;
        slot.complete(Response::new(502, b"cut".to_vec()));
        require(
            &host,
            ask(&host, &format!("next-{round}"), Kind::Bump)?.status() == 200,
            "a newcomer was refused though a tenant's reply had settled",
        )?;
    }
    let counts = host.counts();
    require(
        &host,
        counts.refused == 1 && counts.evicted == 4,
        "one refusal, then one eviction for each settled reply",
    )
}
