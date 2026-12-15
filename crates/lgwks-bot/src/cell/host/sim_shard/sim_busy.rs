//! A flood of newcomers at a shard where every tenant has a command out (issue
//! #1270). No tenant is evictable, so the index is empty and each refusal could
//! look at every parked tenant. The shard looks after a reply settled without
//! its answer reaching it (the flag), and the host counts each look (`swept`).

use std::sync::Arc;

use crate::cell::DynHost;
use crate::ecs::Response;

use super::{FLOOD, Kind, ReplySlot, ShardFailed, ask, host, post, require};

/// Tenants that hold nothing and have a command out.
const BUSY: usize = 20_000;

/// Newcomers after each settled reply: the first is admitted, the rest refused.
const FOLLOWERS: u64 = 5_000;

#[test]
fn sim_a_flood_at_a_shard_of_busy_tenants_looks_at_them_once_per_out_of_band_settle()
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
        counts.refused == FLOOD
            && counts.evicted == 0
            && counts.tenants == BUSY
            && counts.swept == 0,
        "the flood was refused, no busy tenant was dropped, none was looked at",
    )?;
    // An answer files its tenant, and the next newcomer takes its place: no
    // look at the parked tenants.
    let first = slots.first().ok_or(ShardFailed::Empty)?;
    post(&host, "out-0", Kind::Answer, first)?;
    first.wait_blocking()?;
    require(
        &host,
        ask(&host, "late-last", Kind::Bump)?.status() == 200
            && host.counts().evicted == 1
            && host.counts().swept == 0,
        "a newcomer replaced the one tenant whose command was answered, unlooked",
    )?;
    // A reply settled outside the worker costs one look, however many
    // newcomers follow: the first takes the freed tenant, the rest are refused.
    for (at, settled) in [(1_usize, 1_u64), (2, 2), (3, 3)] {
        let slot = slots.get(at).ok_or(ShardFailed::Empty)?;
        slot.complete(Response::new(502, b"cut".to_vec()));
        let name = |at: u64| format!("fresh-{settled}-{at}");
        require(
            &host,
            ask(&host, &name(0), Kind::Bump)?.status() == 200,
            "a newcomer took the tenant whose reply settled outside the worker",
        )?;
        for at in 1..FOLLOWERS {
            require(
                &host,
                ask(&host, &name(at), Kind::Bump)?.status() == 503,
                "a later newcomer was refused",
            )?;
        }
        require(
            &host,
            host.counts().swept == settled,
            "one look for each reply settled outside the worker",
        )?;
    }
    Ok(())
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
        counts.refused == 1 && counts.evicted == 4 && counts.swept == 4,
        "one refusal, then one eviction and one look for each settled reply",
    )
}
