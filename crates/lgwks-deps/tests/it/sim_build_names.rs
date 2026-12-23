//! The names a dependency build is kept under.
//!
//! Source: ADR 0127 point 4: `also-cache` is a cache key, which any job may choose, and the swap
//! keeps builds in folders named by those keys beside its own. Requirement proved, through the
//! committed scripts under bash: a build named for the job's own (`own`), for a path
//! (`x/y`), or by anything but a lowercase slug is refused before anything moves: a line break
//! splits the note that holds one name a line, and `Own` is the folder `own` on a macOS disk.

use crate::replay::Failure;
use crate::sim::Rng;
use crate::sim_build_swap::{ASIDE, KEEP, KEEP_TWO, keep_env};
use crate::swap_world::{World, lay_build, whole};

/// The seed of the builds' contents.
const SEED: u64 = 51_265_443;

/// Story: a job names its second build `own`, the folder the job's own build waits in, or a path
/// such as `x/y`, as a cache key may be; the step fails by name and moves nothing.
#[test]
fn sim_a_name_the_scripts_cannot_hold_apart_is_refused_before_anything_moves() -> Result<(), Failure>
{
    for name in [
        "",
        ".",
        "..",
        "own",
        "x/y",
        "../x",
        "a b",
        "a\nb",
        "tail\n",
        "Own",
        "Doc-Tests",
        "caf\u{e9}",
        "$(touch x)",
        "*",
    ] {
        for step in [KEEP, KEEP_TWO] {
            let world = World::new("names")?;
            let mut rng = Rng::new(SEED);
            lay_build(&world.target(), "job's own", &mut rng)?;
            world.hosted(ASIDE, &[("WORKSPACE", ".")])?;
            lay_build(&world.target(), "other", &mut rng)?;
            let before = whole(&world)?;
            let kept = world.hosted(step, &keep_env(name))?;
            assert!(!kept.ok, "{name:?} was kept apart: {}", kept.out);
            assert!(
                kept.out.contains(&format!("'{name}' cannot name")),
                "{name:?}: {}",
                kept.out
            );
            assert_eq!(whole(&world)?, before, "{name:?} moved something");
            world.finish()?;
        }
    }
    Ok(())
}
