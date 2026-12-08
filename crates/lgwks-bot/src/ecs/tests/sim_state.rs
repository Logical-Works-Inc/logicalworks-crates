//! W3 (#1003): the owned change stamps answer the decision pass exactly what
//! bevy's `Changed<Revision>` answered it.
//!
//! The oracle is bevy itself, run the way the substrate ran it: two chained
//! exclusive systems on a single-threaded schedule, the fold bumping `Revision`
//! and the decision pass iterating a kept `QueryState`. 2,048 seeded runs of
//! 64 ticks mix the four kinds of tick the bot has: a tick that skips the
//! schedule (`settle_quiet_tick`), a parked tick, a quiet tick whose decision
//! pass returns before its query, and a tick that bumps and queries. Every
//! query's answer is compared, the first one included.

#![cfg(test)]

use lgwks_deps::bevy_ecs::{
    self,
    prelude::{Changed, Component, Entity, Resource, World},
    query::QueryState,
    schedule::{IntoScheduleConfigs, Schedule, SingleThreadedExecutor},
};
use lgwks_std::seeded::Seeded;

use crate::ecs::state::Revisions;

/// The oracle's revision, as `resources::Revision` was.
#[derive(Component)]
struct Rev(u64);

/// The oracle's source index, as `resources::SourceId::chain` was.
#[derive(Component)]
struct Idx(usize);

/// What the oracle's next schedule run does, and what its query answered.
#[derive(Resource, Default)]
struct Script {
    /// The source entities, in chain order.
    order: Vec<Entity>,
    /// The chains the fold bumps on this run.
    bump: Vec<usize>,
    /// Whether the decision pass reaches its query on this run.
    query: bool,
    /// What the query answered, one flag per chain.
    moving: Vec<bool>,
    /// Whether the query reported anything at all on this run.
    answered: bool,
    /// The kept query, built on the first query as `fire_plan` built it.
    movers: Option<QueryState<&'static Idx, Changed<Rev>>>,
}

/// The fold: bump `Rev` on the scripted chains.
fn fold(world: &mut World) {
    let (order, bump) = {
        let mut script = world.resource_mut::<Script>();
        (script.order.clone(), std::mem::take(&mut script.bump))
    };
    for chain in bump {
        if let Some(entity) = order.get(chain).copied()
            && let Some(mut revision) = world.get_mut::<Rev>(entity)
        {
            revision.0 = revision.0.wrapping_add(1);
        }
    }
}

/// The decision pass: return early, or iterate the kept query.
fn decide(world: &mut World) {
    let (query, count, kept) = {
        let mut script = world.resource_mut::<Script>();
        script.answered = false;
        (script.query, script.order.len(), script.movers.take())
    };
    if !query {
        world.resource_mut::<Script>().movers = kept;
        return;
    }
    let mut moving = vec![false; count];
    let mut movers = match kept {
        Some(movers) => movers,
        None => world.query_filtered::<&Idx, Changed<Rev>>(),
    };
    for id in movers.iter(world) {
        if let Some(flag) = moving.get_mut(id.0) {
            *flag = true;
        }
    }
    let mut script = world.resource_mut::<Script>();
    script.moving = moving;
    script.answered = true;
    script.movers = Some(movers);
}

/// Where the stamps and bevy first disagreed, or why a run could not be drawn.
#[derive(Debug)]
enum Mismatch {
    /// The seeded stream refused a draw.
    Draw(lgwks_std::seeded::DrawError),
    /// The chain count did not fit a `usize`.
    Count(std::num::TryFromIntError),
    /// The two answered a query differently.
    Moving {
        /// The run.
        seed: u64,
        /// The tick of the run.
        tick: u32,
        /// What bevy's `Changed<Rev>` reported, or `None` if it did not query.
        bevy: Option<Vec<bool>>,
        /// What the stamps reported.
        stamps: Vec<bool>,
    },
    /// The two hold a different revision for one chain.
    Revision {
        /// The run.
        seed: u64,
        /// The tick of the run.
        tick: u32,
        /// The chain.
        chain: usize,
        /// Bevy's revision, if the entity was found.
        bevy: Option<u64>,
        /// The stamps' revision.
        stamps: u64,
    },
}

impl std::fmt::Display for Mismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::Draw(ref error) => write!(f, "the seeded stream refused a draw: {error}"),
            Self::Count(ref error) => write!(f, "the chain count did not fit: {error}"),
            Self::Moving {
                seed,
                tick,
                ref bevy,
                ref stamps,
            } => write!(
                f,
                "seed {seed} tick {tick}: bevy's Changed<Rev> reported {bevy:?}, the stamps {stamps:?}"
            ),
            Self::Revision {
                seed,
                tick,
                chain,
                ref bevy,
                stamps,
            } => write!(
                f,
                "seed {seed} tick {tick} chain {chain}: bevy holds revision {bevy:?}, the stamps {stamps}"
            ),
        }
    }
}

impl std::error::Error for Mismatch {}

impl From<lgwks_std::seeded::DrawError> for Mismatch {
    fn from(error: lgwks_std::seeded::DrawError) -> Self {
        Self::Draw(error)
    }
}

/// One seeded run; `Err` names the first tick where the two disagree.
fn one_run(seed: u64) -> Result<(), Mismatch> {
    let draw = |state: &mut Seeded, below: u64| state.below(below);
    let mut state = Seeded::from_seed(seed ^ 0x0003_0003_c4a1_9e5d);
    let count = usize::try_from(draw(&mut state, 8)?.saturating_add(1)).map_err(Mismatch::Count)?;
    let mut world = World::new();
    let order: Vec<Entity> = (0..count)
        .map(|chain| world.spawn((Idx(chain), Rev(0))).id())
        .collect();
    world.insert_resource(Script {
        order,
        ..Script::default()
    });
    let mut schedule = Schedule::default();
    schedule.set_executor(SingleThreadedExecutor::default());
    schedule.add_systems((fold, decide).chain());

    let mut owned = Revisions::new(count);
    let mut moving = vec![false; count];
    for tick in 0..64 {
        let kind = draw(&mut state, 4)?;
        match kind {
            // The schedule is skipped: nothing polled, query built, nothing held.
            0 if owned.queried() => continue,
            // Parked, or quiet with the query built: the pass runs and returns.
            1 | 0 => {
                world.resource_mut::<Script>().query = false;
                schedule.run(&mut world);
                owned.ran();
            }
            2 if owned.queried() => {
                world.resource_mut::<Script>().query = false;
                schedule.run(&mut world);
                owned.ran();
            }
            // The fold bumps a subset and the pass queries.
            _ => {
                let mut bumped = Vec::new();
                for chain in 0..count {
                    if draw(&mut state, 3)? == 0 {
                        bumped.push(chain);
                        owned.bump(chain);
                    }
                }
                {
                    let mut script = world.resource_mut::<Script>();
                    script.bump = bumped;
                    script.query = true;
                }
                schedule.run(&mut world);
                owned.movers(&mut moving);
                let script = world.resource::<Script>();
                if !script.answered || script.moving != moving {
                    lgwks_std::trace::debug!(
                        seed,
                        tick,
                        "sim_state: the stamps and bevy answered differently"
                    );
                    return Err(Mismatch::Moving {
                        seed,
                        tick,
                        bevy: script.answered.then(|| script.moving.clone()),
                        stamps: moving,
                    });
                }
            }
        }
        for chain in 0..count {
            let bevy = world
                .resource::<Script>()
                .order
                .get(chain)
                .and_then(|entity| world.get::<Rev>(*entity))
                .map(|revision| revision.0);
            let stamps = owned.value(chain);
            if bevy != Some(stamps) {
                lgwks_std::trace::debug!(
                    seed,
                    tick,
                    chain,
                    "sim_state: a revision differs from bevy's"
                );
                return Err(Mismatch::Revision {
                    seed,
                    tick,
                    chain,
                    bevy,
                    stamps,
                });
            }
        }
    }
    Ok(())
}

#[test]
fn sim_tick_state_change_stamps_match_bevy_change_detection() -> Result<(), Mismatch> {
    for seed in 0..2_048 {
        one_run(seed)?;
    }
    Ok(())
}
