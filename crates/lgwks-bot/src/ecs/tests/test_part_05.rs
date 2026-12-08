//! ECS bot unit tests, part 05: the quiet tick settles without the decision
//! step (#279).

use super::fixtures::RefusesU64;
use super::*;

// W3 (#1003): the owned change stamps against bevy's `Changed<Revision>`.
#[path = "sim_state.rs"]
mod sim_state;

/// A bot over one source that reports a revision, and the cells that move it.
fn rev_bot(
    value: &Rc<Cell<u64>>,
    rev: &Rc<Cell<u64>>,
    runs: &Rc<Cell<usize>>,
) -> Result<EcsBot, Box<dyn std::error::Error>> {
    Ok(EcsBot::builder("quiet-settle")
        .observe(rev_source(value, rev))
        .on(|_: &u64| true, CountU64(Rc::clone(runs)))
        .with_effects(test_effects()?)
        .build(&net_grants())?)
}

/// A tick that polled nothing, holds nothing and is not parked runs no step.
///
/// Requirement (#279, the quiet tick): both of the decision step's calls would
/// only write "nothing moved" and an empty plan; when they were a bevy schedule,
/// dispatching them was 282 ns of a 907 ns tick (`bench/bot-profile.md`). Every
/// run of the decision pass moves the change stamps' epoch, so a quiet tick that
/// leaves the epoch where it found it ran no step. The movement after the quiet
/// ticks is the other half: it must still fire exactly once, and a second quiet
/// stretch must settle again, because the change test compares against the
/// pass's own last run and the skipped runs wrote no revision for it to miss.
///
/// Named `fold_…` so the decision step's own test scope reaches it: every line
/// of `settle_quiet_tick` and the baseline handback in `fire_plan` is held here.
#[test]
fn fold_settles_a_quiet_tick_and_a_movement_after_it_still_fires() -> TestResult {
    let value = Rc::new(Cell::new(1_u64));
    let rev = Rc::new(Cell::new(1_u64));
    let runs = Rc::new(Cell::new(0_usize));
    let mut bot = rev_bot(&value, &rev, &runs)?;

    // The first tick reads the value and opens the work it owes; the second
    // settles it. After that the source holds still.
    assert_eq!(bot.tick()?, 1, "the first observation fires once");
    let _second = bot.tick()?;
    let settled = bot.state.revisions.epoch();
    for tick in 0..4 {
        assert_eq!(bot.tick()?, 0, "quiet tick {tick} fired");
    }
    assert_eq!(
        bot.state.revisions.epoch(),
        settled,
        "four quiet ticks must run no decision step: the change stamps' epoch moved"
    );

    // A movement takes the full path, fires once, and is quiet again after.
    value.set(2);
    rev.set(2);
    assert_eq!(bot.tick()?, 1, "a movement after skipped ticks fires once");
    for tick in 0..3 {
        assert_eq!(bot.tick()?, 0, "tick {tick} after the movement fired again");
    }
    assert_eq!(
        runs.get(),
        2,
        "one run per observation, none for quiet ticks"
    );

    // And a second movement, after a second quiet stretch, is still seen.
    value.set(3);
    rev.set(3);
    assert_eq!(bot.tick()?, 1, "a second movement fires once");
    assert_eq!(runs.get(), 3, "the action ran once per movement");
    Ok(())
}

/// A `Rev` source over `value` and `rev`, granted the network.
fn rev_source(value: &Rc<Cell<u64>>, rev: &Rc<Cell<u64>>) -> Rev {
    Rev {
        value: Rc::clone(value),
        rev: Rc::clone(rev),
        polls: Rc::new(Cell::new(0)),
        caps: vec![Cap::net()],
    }
}

/// One source moving among sources that hold still is a movement: the quiet
/// skip asks whether *any* chain moved, never whether all did.
///
/// Requirement (#279): a skipped decision step may hide nothing. Three chains,
/// so a skip that tested every flag, or tested none, would settle the tick in
/// which only the middle source moved and its action would never run.
#[test]
fn fold_quiet_skip_sees_one_mover_among_still_sources() -> TestResult {
    let cell = || Rc::new(Cell::new(1_u64));
    let (first, middle, last) = ((cell(), cell()), (cell(), cell()), (cell(), cell()));
    let runs = Rc::new(Cell::new(0_usize));
    let count = || CountU64(Rc::clone(&runs));
    let mut bot = EcsBot::builder("one-mover")
        .observe(rev_source(&first.0, &first.1))
        .on(|_: &u64| true, count())
        .observe(rev_source(&middle.0, &middle.1))
        .on(|_: &u64| true, count())
        .observe(rev_source(&last.0, &last.1))
        .on(|_: &u64| true, count())
        .with_effects(test_effects()?)
        .build(&net_grants())?;
    assert_eq!(bot.tick()?, 3, "each first observation fires once");
    for tick in 0..3 {
        assert_eq!(bot.tick()?, 0, "still tick {tick} fired");
    }
    middle.0.set(2);
    middle.1.set(2);
    assert_eq!(bot.tick()?, 1, "the one source that moved fires");
    assert_eq!(runs.get(), 4, "three first observations and one movement");
    Ok(())
}

/// A finished transition hands its value back as the chain's baseline, so a
/// source that holds still fires once and never again.
///
/// Requirement (#279, `fire_plan`'s handover): `Holds` reports no revision, so
/// every poll compares against the value the chain holds. A transition that
/// dropped the value instead of handing it back would leave no baseline, read
/// every poll as a movement and fire on every tick (`bench/` saw 896,000 effects
/// where 17,920 were owed). The admission rule is the other half (`admit.rs`,
/// `plan_admissions`): a chain opens a transition only when its source moved
/// *and* a value stands in its slot, so the handed-back value alone opens none.
#[test]
fn fold_hands_back_and_admit_opens_nothing_for_a_held_value() -> TestResult {
    let runs = Rc::new(Cell::new(0));
    let mut bot = EcsBot::builder("handback")
        .observe(Holds::new(200))
        .on(|value: &u16| *value == 200, Count(Rc::clone(&runs)))
        .with_effects(test_effects()?)
        .build(&net_grants())?;
    assert_eq!(bot.tick()?, 1, "the first observation fires");
    for tick in 0..4 {
        assert_eq!(bot.tick()?, 0, "held tick {tick} fired again");
    }
    assert_eq!(runs.get(), 1, "a value that holds still fires once");
    Ok(())
}

/// A parked tick runs nothing, not even a retry its held transition owes.
///
/// Requirement (`work::parked`, T06): a domain failure in any poll parks the
/// tick, which then commits nothing and fires nothing. The decision pass skips
/// its walk when the tick is parked *or* quiet; this tick is parked and not quiet
/// (the second chain holds a transition whose retry is due), so a pass that
/// skipped only when both held would walk it and retry while parked.
#[test]
fn fold_a_parked_tick_retries_no_held_transition() -> TestResult {
    let attempts = Rc::new(Cell::new(0));
    let runs = Rc::new(Cell::new(0));
    let (value, rev) = (Rc::new(Cell::new(1_u64)), Rc::new(Cell::new(1_u64)));
    let mut bot = EcsBot::builder("parked-retry")
        .with_retry_policy(RetryPolicy::new(8, Duration::ZERO, Duration::MAX))
        .observe(Script::new(vec![7]))
        .on(|_: &u16| true, Count(Rc::clone(&runs)))
        .observe(rev_source(&value, &rev))
        .on(|_: &u64| true, RefusesU64(Rc::clone(&attempts)))
        .with_effects(test_effects()?)
        .build(&net_grants())?;
    refused(bot.tick(), |fired| format!("the first tick fired {fired}"))?;
    assert_eq!(
        attempts.get(),
        1,
        "the first tick attempted the refusing action"
    );
    refused(bot.tick(), |fired| format!("the parked tick fired {fired}"))?;
    assert_eq!(
        attempts.get(),
        1,
        "a tick parked by a refused poll retried a held transition"
    );
    assert_eq!(
        runs.get(),
        1,
        "the scripted chain ran once, on its one value"
    );
    Ok(())
}

/// A chain holding a transition is walked on every tick, even when no source
/// moves and every other chain is idle: the quiet skip needs *all* chains free
/// of a transition.
///
/// Requirement (#279, ADR 0006): work outlives the change filter. Both sources
/// report a revision, so after the first tick nothing is polled and every tick
/// asks the quiet skip. The second chain's action never delivers, with no
/// backoff, so its retry is due on every tick; a skip that settled while any
/// one chain was idle would stop retrying after the first tick.
#[test]
fn fold_quiet_skip_never_settles_while_a_transition_is_held() -> TestResult {
    let attempts = Rc::new(Cell::new(0));
    let runs = Rc::new(Cell::new(0_usize));
    let cell = || Rc::new(Cell::new(1_u64));
    let (idle, held) = ((cell(), cell()), (cell(), cell()));
    let mut bot = EcsBot::builder("held-transition")
        .with_retry_policy(RetryPolicy::new(8, Duration::ZERO, Duration::MAX))
        .observe(rev_source(&idle.0, &idle.1))
        .on(|_: &u64| true, CountU64(Rc::clone(&runs)))
        .observe(rev_source(&held.0, &held.1))
        .on(|_: &u64| true, RefusesU64(Rc::clone(&attempts)))
        .with_effects(test_effects()?)
        .build(&net_grants())?;
    for tick in 1..=4 {
        refused(bot.tick(), |fired| format!("tick {tick} fired {fired}"))?;
    }
    assert_eq!(
        runs.get(),
        1,
        "the delivering chain ran once, on its movement"
    );
    assert_eq!(
        attempts.get(),
        4,
        "the held transition was retried on every tick while the sources held still"
    );
    Ok(())
}
