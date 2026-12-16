//! The instrumented worlds the authoring trials are measured against, driven the
//! way a solution drives them: through `Fetcher`, `Stage` and the `recovery`
//! `World`, awaited on the estate's own blocking driver, read back through the
//! public stats.
//!
//! The promises: a stage never reads an input nobody produced as zero; a refused
//! unit never enters the live set and never moves a counter; "no such unit" and
//! "a unit that has not run" are different answers; every id and index, down to
//! the largest a caller can name, either runs or is refused with its own number.
//! Every delay is configured to zero, so no test waits on a clock.

use std::future::Future;
use std::pin::Pin;
use std::task::Poll;
use std::time::Duration;

use ai_task_support::recovery::{Ledger, UnitError, World, at_rest, unit_step};
use ai_task_support::{Artifact, FetchError, Fetcher, Published, Stage, StageError, StageName};
use lgwks_runtime::rt::runtime::block_on;
use lgwks_runtime::script::{Scope, Tenant};

/// What a test fails with.
type TestResult = Result<(), String>;

/// A failure as the message a test fails with.
fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// A seeded Lehmer (MINSTD) stream, so every family below replays from its seed.
struct Minstd(u64);

impl Minstd {
    /// The next value in `1..2^31 - 1`.
    fn step(&mut self) -> Result<u64, String> {
        let product = self.0.wrapping_mul(48_271);
        self.0 = product
            .checked_rem(2_147_483_647)
            .ok_or("an empty modulus")?;
        if self.0 == 0 {
            self.0 = 1;
        }
        Ok(self.0)
    }

    /// A count below `bound`, which must not be zero.
    fn below(&mut self, bound: usize) -> Result<usize, String> {
        let wide = u64::try_from(bound).map_err(text)?;
        let drawn = self.step()?.checked_rem(wide).ok_or("an empty draw")?;
        usize::try_from(drawn).map_err(text)
    }
}

/// The four stages, in a fixed order.
const STAGES: [StageName; 4] = [
    StageName::FetchA,
    StageName::FetchB,
    StageName::Combine,
    StageName::Publish,
];

/// The words each of the four stages is called by in a message, in the same order.
const WORDS: [&str; 4] = ["fetch_a", "fetch_b", "combine", "publish"];

/// A delay no test outlives, for a body that must still be running when it is read.
const HOUR: Duration = Duration::from_secs(3_600);

/// A stage world in which no stage waits.
fn quick_stage(seed: u64) -> Stage {
    STAGES.into_iter().fold(Stage::new(seed), |stage, name| {
        stage.slow(name, Duration::ZERO)
    })
}

/// A unit world in which no unit waits.
fn quick_world(seed: u64, width: u32) -> World {
    (0..width).fold(World::new(seed, width), |world, index| {
        world.delay(index, Duration::ZERO)
    })
}

/// A root scope with no store behind it, for a unit that only needs to run.
fn scope() -> Result<Scope, String> {
    Ok(Scope::root(Tenant::new("sim-worlds").map_err(text)?))
}

/// What the stages are specified to answer, written from the contract alone: the
/// inputs a stage needs must have been produced by an earlier run, a failure
/// stores nothing, and a stored value stays.
#[derive(Default)]
struct Model {
    /// What `fetch_a` produced.
    first: Option<u64>,
    /// What `fetch_b` produced.
    second: Option<u64>,
    /// What `combine` produced.
    combined: Option<u64>,
}

impl Model {
    /// The value the contract gives `name`, or `None` for a refusal.
    fn run(&mut self, name: StageName, failing: &[StageName]) -> Option<u64> {
        if failing.contains(&name) {
            return None;
        }
        match name {
            StageName::FetchA => {
                self.first = Some(11);
                self.first
            }
            StageName::FetchB => {
                self.second = Some(22);
                self.second
            }
            StageName::Combine => {
                let sum = self.first?.saturating_add(self.second?);
                self.combined = Some(sum);
                self.combined
            }
            StageName::Publish => Some(self.combined?.saturating_mul(2)),
            _ => None,
        }
    }
}

/// Every order a caller can run the four stages in, with every set of scripted
/// failures: each run answers what the contract says, a refusal names its own
/// stage, nothing is read as zero, and the counters match the calls made.
#[test]
fn sim_a_stage_never_publishes_a_number_no_earlier_stage_produced() -> TestResult {
    let mut dice = Minstd(0x57A6_E001);
    for case in 0..300_usize {
        let mut failing: Vec<StageName> = Vec::new();
        for name in STAGES {
            if dice.below(4)? == 0 {
                failing.push(name);
            }
        }
        let stage = quick_stage(dice.step()?).failing(failing.iter().copied());
        let calls = dice.below(14)?.saturating_add(1);
        let mut model = Model::default();
        let mut ran = [0_u32; 4];
        for call in 0..calls {
            let at = dice.below(STAGES.len())?;
            let name = *STAGES.get(at).ok_or("no such stage")?;
            let slot = ran.get_mut(at).ok_or("no such counter")?;
            *slot = slot.saturating_add(1);
            let answer = block_on(stage.run(name));
            let want = model.run(name, &failing);
            match (answer, want) {
                (Ok(artifact), Some(value)) => assert_eq!(
                    artifact.value(),
                    value,
                    "case {case} call {call}: {name} produced the wrong number"
                ),
                (Err(error), None) => {
                    assert_eq!(
                        error,
                        StageError::Stage { name },
                        "case {case} call {call}: the refusal named another stage"
                    );
                    assert_eq!(error.name(), name, "case {case} call {call}");
                    assert_eq!(
                        error.to_string(),
                        format!("stage {} failed", WORDS.get(at).ok_or("no such word")?),
                        "case {case} call {call}: the refusal reads differently"
                    );
                }
                (answer, want) => {
                    return Err(format!(
                        "case {case} call {call}: {name} answered {answer:?} where the contract says {want:?} (failing {failing:?})"
                    ));
                }
            }
        }
        let stats = stage.stats();
        assert_eq!(
            [stats.fetch_a, stats.fetch_b, stats.combine, stats.publish],
            ran,
            "case {case}: the run counters are not the calls made"
        );
        assert_eq!(
            stats.total(),
            u32::try_from(calls).map_err(text)?,
            "case {case}"
        );
        assert_eq!(stats.live, 0, "case {case}: a finished stage is still live");
        assert_eq!(
            stats.max_live, 1,
            "case {case}: one caller at a time was seen as more"
        );
        for (at, name) in STAGES.into_iter().enumerate() {
            assert_eq!(
                stats.runs(name),
                *ran.get(at).ok_or("no such counter")?,
                "case {case}: runs({name}) disagrees with the field"
            );
        }
    }
    Ok(())
}

/// A first call to `combine` or `publish` on a fresh world is refused by name; one
/// input of two is not a pair; the full chain then gives 11, 22, 33, 66; a clone
/// is the same world and a world with another seed is not.
#[test]
fn sim_the_chain_in_order_gives_eleven_twenty_two_thirty_three_sixty_six() -> TestResult {
    let stage = quick_stage(7);
    let combine = block_on(stage.run(StageName::Combine));
    assert_eq!(
        combine.err(),
        Some(StageError::Stage {
            name: StageName::Combine
        })
    );
    let publish = block_on(stage.run(StageName::Publish));
    assert_eq!(
        publish.err(),
        Some(StageError::Stage {
            name: StageName::Publish
        })
    );
    let first = block_on(stage.run(StageName::FetchA)).map_err(text)?;
    assert_eq!(first.value(), 11);
    let half = block_on(stage.run(StageName::Combine));
    assert_eq!(
        half.err(),
        Some(StageError::Stage {
            name: StageName::Combine
        }),
        "one input of two was read as the pair"
    );
    let second = block_on(stage.run(StageName::FetchB)).map_err(text)?;
    assert_eq!(second.value(), 22);
    let combined = block_on(stage.run(StageName::Combine)).map_err(text)?;
    assert_eq!(combined.value(), 33);
    let published = block_on(stage.run(StageName::Publish)).map_err(text)?;
    assert_eq!(published.value(), 66);
    let stats = stage.stats();
    assert_eq!(
        (
            stats.fetch_a,
            stats.fetch_b,
            stats.combine,
            stats.publish,
            stats.live,
            stats.max_live
        ),
        (1, 1, 3, 2, 0, 1),
        "the counters after the chain"
    );

    let alias = stage.clone();
    assert_eq!(
        block_on(alias.run(StageName::Publish))
            .map_err(text)?
            .value(),
        66
    );
    assert_eq!(stage.stats().publish, 3, "a clone kept its own counters");
    let apart = quick_stage(8);
    assert_eq!(
        block_on(apart.run(StageName::Publish)).err(),
        Some(StageError::Stage {
            name: StageName::Publish
        }),
        "a second world read the first one's combined value"
    );
    Ok(())
}

/// The fetch world: every id returns three times itself up to the largest, a
/// configured id fails with its own number, and the counters say how many began
/// before and after the first failure was seen.
#[test]
fn sim_fetches_return_three_times_the_id_and_a_failure_names_its_id() -> TestResult {
    let mut dice = Minstd(0xFE7C_0001);
    for case in 0..120_usize {
        let bad = u32::try_from(dice.step()? % 1000).map_err(text)?;
        let fetcher = Fetcher::new(dice.step()?)
            .uniform_delay(Duration::ZERO)
            .failing([bad]);
        let mut ids: Vec<u32> = Vec::new();
        for _ in 0..dice.below(10)?.saturating_add(2) {
            ids.push(u32::try_from(dice.step()? % 1000).map_err(text)?);
        }
        ids.push(u32::MAX);
        ids.push(bad);
        ids.push(0);
        let (mut good, mut failed_runs, mut after_failure) = (0_u64, 0_u64, 0_u64);
        let mut seen_failure = false;
        for id in &ids {
            if seen_failure {
                after_failure = after_failure.saturating_add(1);
            }
            let answer = block_on(fetcher.fetch(*id));
            if *id == bad {
                assert_eq!(answer, Err(FetchError::Failed { id: *id }), "case {case}");
                assert_eq!(
                    answer.err().map(FetchError::id),
                    Some(*id),
                    "case {case}: the failure named another id"
                );
                failed_runs = failed_runs.saturating_add(1);
                seen_failure = true;
            } else {
                assert_eq!(
                    answer,
                    Ok(u64::from(*id).saturating_mul(3)),
                    "case {case}: id {id} did not return three times itself"
                );
                good = good.saturating_add(1);
            }
        }
        let stats = fetcher.stats();
        assert_eq!(
            stats.started,
            u64::try_from(ids.len()).map_err(text)?,
            "case {case}"
        );
        assert_eq!(stats.completed, good, "case {case}");
        assert_eq!(stats.failed, failed_runs, "case {case}");
        assert_eq!(
            stats.started_after_first_failure, after_failure,
            "case {case}"
        );
        assert_eq!((stats.live, stats.max_live), (0, 1), "case {case}");
    }
    Ok(())
}

/// A unit index at or past the world's width is refused with its own number
/// before it can enter the live set, count a body, or touch the ledger; a unit
/// inside the width that has not run reads `Some(0)` where the missing one reads
/// `None`; and the largest index a caller can name is never a panic.
#[test]
fn sim_a_unit_that_does_not_exist_is_refused_untouched_and_is_not_a_unit_that_has_not_run()
-> TestResult {
    let mut dice = Minstd(0x0C17_0001);
    for case in 0..80_usize {
        let width = u32::try_from(dice.below(7)?).map_err(text)?;
        let world = quick_world(dice.step()?, width);
        let scope = scope()?;
        assert_eq!(world.width(), width, "case {case}");
        let past = [
            width,
            width.saturating_add(1),
            width.saturating_add(1000),
            2_147_483_647,
            u32::MAX - 1,
            u32::MAX,
        ];
        for index in past {
            let answer = block_on(world.unit(&scope, index));
            assert_eq!(
                answer,
                Err(UnitError::Unit { index }),
                "case {case}: index {index} of {width} was not refused with its own number"
            );
            assert_eq!(
                answer.err().map(UnitError::index),
                Some(index),
                "case {case}"
            );
            assert_eq!(
                world.stats().runs(index),
                None,
                "case {case}: no such unit {index} read as one that exists"
            );
        }
        let stats = world.stats();
        assert_eq!(
            stats.max_live(),
            0,
            "case {case}: a refused unit entered the live set"
        );
        assert_eq!(stats.live(), 0, "case {case}");
        assert_eq!(
            stats.body_runs().len(),
            usize::try_from(width).map_err(text)?,
            "case {case}"
        );
        assert_eq!(
            stats.total_runs(),
            0,
            "case {case}: a refusal counted a body"
        );
        assert_eq!(
            world.ledger().applies(),
            0,
            "case {case}: a refusal touched the ledger"
        );
        for index in 0..width {
            assert_eq!(
                stats.runs(index),
                Some(0),
                "case {case}: a unit that has not run did not read Some(0)"
            );
        }
        assert!(
            at_rest(&world),
            "case {case}: a refused world is not at rest"
        );
    }
    Ok(())
}

/// A unit inside the width returns three times its index and counts one body; a
/// scripted failure is the same error as a refusal and counts none; clones share
/// every counter; a wide world still answers its last unit and refuses the first
/// one past it.
#[test]
fn sim_units_inside_the_width_run_once_and_failures_count_no_body() -> TestResult {
    let scope = scope()?;
    let world = quick_world(3, 5).failing([1, 3]);
    let alias = world.clone();
    for index in 0..5_u32 {
        let answer = block_on(alias.unit(&scope, index));
        if index == 1 || index == 3 {
            assert_eq!(
                answer,
                Err(UnitError::Unit { index }),
                "unit {index} was scripted to fail"
            );
            assert_eq!(
                answer.err().map(|error| error.to_string()),
                Some(format!("unit {index} failed"))
            );
        } else {
            assert_eq!(
                answer,
                Ok(u64::from(index).saturating_mul(3)),
                "unit {index}"
            );
        }
    }
    let stats = world.stats();
    assert_eq!(
        stats.body_runs(),
        &[1, 0, 1, 0, 1],
        "bodies counted: failures count none, successes count one, through the clone"
    );
    assert_eq!(stats.total_runs(), 3);
    assert_eq!((stats.live(), stats.max_live()), (0, 1));
    assert_eq!(stats.runs(5), None);
    assert_eq!(stats.runs(u32::MAX), None);
    assert!(at_rest(&world));
    assert_eq!(
        world.ledger().applies(),
        0,
        "running a unit applied the effect"
    );

    let wide = World::new(9, 100_000).delay(99_999, Duration::ZERO);
    assert_eq!(block_on(wide.unit(&scope, 99_999)), Ok(299_997));
    assert_eq!(
        block_on(wide.unit(&scope, 100_000)),
        Err(UnitError::Unit { index: 100_000 }),
        "the first index past a wide world was not refused"
    );
    let stats = wide.stats();
    assert_eq!(stats.runs(99_999), Some(1));
    assert_eq!(stats.runs(100_000), None);
    assert_eq!(stats.runs(0), Some(0));
    assert_eq!(stats.total_runs(), 1);
    assert_eq!(
        unit_step(99_999),
        "unit-99999",
        "the durable step name moved"
    );
    Ok(())
}

/// The effect ledger counts every apply, duplicates included, and a clone is the
/// same ledger.
#[test]
fn sim_the_ledger_counts_duplicates_and_a_clone_is_the_same_ledger() {
    let ledger = Ledger::new();
    let alias = ledger.clone();
    assert!(!ledger.applied("effect"));
    ledger.apply("effect");
    alias.apply("effect");
    alias.apply("other");
    assert_eq!(
        (
            ledger.applies(),
            ledger.distinct(),
            ledger.applied("effect"),
            alias.applied("other")
        ),
        (3, 2, true, true)
    );
    assert!(!ledger.applied("Effect"), "a name matched another spelling");
}

/// Poll `future` once on the estate's driver and say whether it is still pending.
fn pends<F: Future>(future: &mut Pin<Box<F>>) -> bool {
    block_on(std::future::poll_fn(|context| {
        Poll::Ready(future.as_mut().poll(context).is_pending())
    }))
}

/// Two units are walked away from mid-sleep: while they are in flight the world
/// counts them live and not at rest, with no body run; once their futures are
/// dropped it counts them out exactly once, keeps the high-water mark, and still
/// has run no body.
#[test]
fn sim_a_unit_in_flight_is_live_and_a_dropped_one_is_counted_out() -> TestResult {
    let scope = scope()?;
    let world = World::new(5, 3)
        .delay(0, HOUR)
        .delay(1, HOUR)
        .delay(2, HOUR);
    {
        let mut first = Box::pin(world.unit(&scope, 0));
        let mut second = Box::pin(world.unit(&scope, 1));
        assert!(
            pends(&mut first) && pends(&mut second),
            "an hour-long unit finished at once"
        );
        let busy = world.stats();
        assert_eq!(
            (busy.live(), busy.max_live(), busy.total_runs()),
            (2, 2, 0),
            "two units asleep: live, never more than two, no body run"
        );
        assert!(
            !at_rest(&world),
            "a world with two units in flight was at rest"
        );
    }
    let rested = world.stats();
    assert_eq!(
        (rested.live(), rested.max_live(), rested.total_runs()),
        (0, 2, 0),
        "dropped units counted out once, the mark kept, and no body ever ran"
    );
    assert!(
        at_rest(&world),
        "a world with every unit dropped was not at rest"
    );
    assert_eq!(rested.runs(0), Some(0));
    assert_eq!(rested.runs(2), Some(0));
    Ok(())
}

/// The fetch world and the stage world count a walked-away call the same way: in
/// while it sleeps, out when it is dropped, and the call itself counted as begun.
#[test]
fn sim_a_fetch_and_a_stage_in_flight_are_live_and_counted_out_when_dropped() {
    let fetcher = Fetcher::new(3).uniform_delay(HOUR);
    let stage = Stage::new(3).slow(StageName::Combine, HOUR);
    {
        let mut fetching = Box::pin(fetcher.fetch(4));
        let mut running = Box::pin(stage.run(StageName::Combine));
        assert!(
            pends(&mut fetching) && pends(&mut running),
            "an hour-long call finished at once"
        );
        assert_eq!(fetch_counts(&fetcher), (1, 1, 1, 0, 0), "a fetch asleep");
        let stages = stage.stats();
        assert_eq!(
            (stages.live, stages.max_live, stages.combine, stages.total()),
            (1, 1, 1, 1),
            "a stage asleep"
        );
    }
    assert_eq!(
        fetch_counts(&fetcher),
        (0, 1, 1, 0, 0),
        "a dropped fetch is counted out and never completes"
    );
    let stages = stage.stats();
    assert_eq!(
        (stages.live, stages.max_live, stages.combine),
        (0, 1, 1),
        "a dropped stage"
    );
}

/// A fetch world's counts as one tuple: live, peak live, started, completed, failed.
fn fetch_counts(fetcher: &Fetcher) -> (u32, u32, u64, u64, u64) {
    let fetches = fetcher.stats();
    (
        fetches.live,
        fetches.max_live,
        fetches.started,
        fetches.completed,
        fetches.failed,
    )
}

/// A ledger is the world's own: an effect applied through one clone of the world is
/// the effect every clone reads, and the world's stage and unit words are fixed.
#[test]
fn sim_a_worlds_ledger_and_words_are_the_same_for_every_clone() {
    let world = World::new(1, 1);
    let alias = world.clone();
    alias.ledger().apply("charge");
    assert!(
        world.ledger().applied("charge"),
        "a clone applied to another ledger"
    );
    assert_eq!(
        (world.ledger().applies(), world.ledger().distinct()),
        (1, 1)
    );
    for (name, word) in STAGES.into_iter().zip(WORDS) {
        assert_eq!(name.as_str(), word);
        assert_eq!(name.to_string(), word);
    }
    assert_eq!(
        FetchError::Failed { id: 7 }.to_string(),
        "fetch id 7 failed"
    );
    assert_eq!(Artifact::new(9).value(), 9);
    assert_eq!(Published::new(5).value(), 5);
    assert_eq!(Published::from(Artifact::new(66)).value(), 66);
}
