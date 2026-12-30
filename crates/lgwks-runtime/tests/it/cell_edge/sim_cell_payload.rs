//! A storm of handler panics, served over a real socket.
//!
//! | Test | What it pins |
//! |---|---|
//! | `every_seeded_panic_storm_costs_one_worker_each_and_no_state` | each panic is counted once, tenants keep their counts, the close returns |

use lgwks_runtime::ecs::RequestFeed;
use lgwks_std::seeded::Seeded;

use super::{TestResult, call_head, counter, refused, serve_until};

/// Catches a replaced worker that loses a tenant's count, a crash counted twice
/// or missed while many desks die at once, and a close that does not return.
#[test]
fn every_seeded_panic_storm_costs_one_worker_each_and_no_state() -> TestResult {
    for seed in 0..4_u64 {
        let mut draw = Seeded::from_seed(seed);
        let mut plans = Vec::new();
        let mut booms = 0_u64;
        for _tenant in 0..12 {
            let mut plan = Vec::new();
            for _step in 0..8 {
                let boom = draw.below(3)? == 0;
                booms += u64::from(boom);
                plan.push(boom);
            }
            plans.push(plan);
        }
        let feed = RequestFeed::new(counter);
        serve_until(&feed, move |addr| {
            std::thread::scope(|scope| {
                let clients: Vec<_> = plans
                    .iter()
                    .enumerate()
                    .map(|(at, plan)| {
                        scope.spawn(move || -> Result<(), String> {
                            let path = format!("/t/tenant-{at}/count");
                            let mut count = 0_u64;
                            for &boom in plan {
                                let body: &[u8] = if boom { b"boom" } else { b"" };
                                count += u64::from(!boom);
                                let (status, _, text) = call_head(addr, "POST", &path, body)?;
                                let lost = !boom && text != count.to_string();
                                if status != if boom { 500 } else { 200 } || lost {
                                    return refused(format!(
                                        "{path} at {count} answered {status} {text:?}"
                                    ));
                                }
                            }
                            Ok(())
                        })
                    })
                    .collect();
                for client in clients {
                    match client.join() {
                        Ok(journey) => journey?,
                        Err(_panicked) => return refused(String::from("a client panicked")),
                    }
                }
                Ok(())
            })
        })?;
        assert_eq!(feed.counts().panicked, booms, "seed {seed}");
    }
    Ok(())
}
