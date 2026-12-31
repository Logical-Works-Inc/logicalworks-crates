//! Panics whose payload panics again as it is dropped, served over a real socket.
//!
//! | Test | What it pins |
//! |---|---|
//! | `an_endless_payload_costs_its_tenant_one_answer_and_no_neighbour_any` | the desk serves on, the close returns |
//! | `every_seeded_payload_chain_is_freed_once_or_kept_whole_by_the_close` | no loss, no double free |
//! | `a_tenant_state_that_raises_as_the_host_closes_does_not_fail_the_close` | the same at teardown |

use std::net::SocketAddr;
use std::panic::resume_unwind;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use lgwks_runtime::ecs::{Request, RequestFeed, Response};
use lgwks_std::seeded::Seeded;

use super::{TestResult, call_head, refused, serve_until};

/// Drops one chain may cost. A test that needs more has no bound to speak of.
const MOST_DROPS: u64 = 32;

/// The payloads a run raised and the ones it freed.
#[derive(Default)]
struct Tally {
    made: AtomicU64,
    dropped: AtomicU64,
}

impl Tally {
    /// How many were raised and never dropped, and how many were dropped.
    fn read(&self) -> (u64, u64) {
        let dropped = self.dropped.load(Ordering::SeqCst);
        let made = self.made.load(Ordering::SeqCst);
        (made.saturating_sub(dropped), dropped)
    }
}

/// A panic payload whose drop raises the next one, `links` times over.
struct Chain {
    links: u64,
    tally: Arc<Tally>,
}

impl Chain {
    fn new(links: u64, tally: &Arc<Tally>) -> Box<Self> {
        tally.made.fetch_add(1, Ordering::SeqCst);
        Box::new(Self {
            links,
            tally: Arc::clone(tally),
        })
    }
}

impl Drop for Chain {
    fn drop(&mut self) {
        self.tally.dropped.fetch_add(1, Ordering::SeqCst);
        if let Some(links) = self.links.checked_sub(1) {
            resume_unwind(Self::new(links, &self.tally));
        }
    }
}

/// A counter whose body, when it is a number, is the length of the chain to die with.
fn chained(tally: &Arc<Tally>) -> RequestFeed {
    let tally = Arc::clone(tally);
    RequestFeed::new(move |request: &Request<'_>, count: &mut u64| {
        let text = String::from_utf8_lossy(request.body());
        if let Ok(links) = text.parse::<u64>() {
            resume_unwind(Chain::new(links, &tally));
        }
        *count = count.saturating_add(1);
        Response::new(200, count.to_string().into_bytes())
    })
}

/// Post to `tenant` and require `status`, with `count` as the text of a `200`.
fn expect(
    addr: SocketAddr,
    tenant: &str,
    body: &str,
    status: u16,
    count: u64,
) -> Result<(), String> {
    let path = format!("/t/{tenant}/count");
    let (heard, _, text) = call_head(addr, "POST", &path, body.as_bytes())?;
    if heard != status || (status == 200 && text != count.to_string()) {
        return refused(format!(
            "{tenant} sent {body:?}: {heard} {text:?}, wanted {status} {count}"
        ));
    }
    Ok(())
}

/// Catches a desk that frees what a payload's drop raised and so never serves again, a
/// quarantine that such a panic slips past, and a close that drops the leftovers on its
/// caller or tries them for ever.
#[test]
fn an_endless_payload_costs_its_tenant_one_answer_and_no_neighbour_any() -> TestResult {
    let tally = Arc::new(Tally::default());
    let feed = chained(&tally);
    let endless = u64::MAX.to_string();
    // The quarantine's ceiling, as `lgwks_runtime` documents it for a tenant.
    let ceiling = 64_u64;
    serve_until(&feed, |addr| {
        for _ in 0..ceiling {
            expect(addr, "bad", &endless, 500, 0)?;
        }
        expect(addr, "bad", "", 503, 0)?;
        // Enough tenants to share the bad one's desk, whatever the core count.
        for round in 1..=2 {
            for tenant in 0..96 {
                expect(addr, &format!("good-{tenant}"), "", 200, round)?;
            }
        }
        Ok(())
    })?;
    assert_eq!(feed.counts().panicked, ceiling);
    drop(feed);
    let (kept, dropped) = tally.read();
    assert_eq!(kept, ceiling, "one of each chain is kept, never dropped");
    assert!(
        dropped <= ceiling * MOST_DROPS,
        "the close followed the chains for {dropped} drops"
    );
    Ok(())
}

/// Catches a payload set aside and then forgotten or freed twice, when short, long and
/// endless chains die at many desks at once and pile up for the close.
#[test]
fn every_seeded_payload_chain_is_freed_once_or_kept_whole_by_the_close() -> TestResult {
    for seed in 0..3_u64 {
        let mut draw = Seeded::from_seed(seed);
        let tally = Arc::new(Tally::default());
        let feed = chained(&tally);
        let (mut plans, mut endless, mut links_of_the_rest, mut booms) = (Vec::new(), 0, 0, 0);
        for _tenant in 0..16 {
            let mut plan = Vec::new();
            for _step in 0..6 {
                let links = match draw.below(6)? {
                    0 => Some(u64::MAX),
                    1 => Some(12),
                    2 => Some(draw.below(4)?),
                    _ => None,
                };
                match links {
                    Some(u64::MAX) => endless += 1,
                    Some(finite) => links_of_the_rest += finite + 1,
                    None => {}
                }
                booms += u64::from(links.is_some());
                plan.push(links);
            }
            plans.push(plan);
        }
        serve_until(&feed, |addr| {
            std::thread::scope(|scope| {
                let clients: Vec<_> = plans
                    .iter()
                    .enumerate()
                    .map(|(at, plan)| {
                        scope.spawn(move || -> Result<(), String> {
                            let tenant = format!("tenant-{at}");
                            let mut count = 0;
                            for &links in plan {
                                match links {
                                    Some(links) => {
                                        expect(addr, &tenant, &links.to_string(), 500, 0)?;
                                    }
                                    None => {
                                        count += 1;
                                        expect(addr, &tenant, "", 200, count)?;
                                    }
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
        drop(feed);
        let (kept, dropped) = tally.read();
        assert_eq!(kept, endless, "seed {seed}: a payload that ends was kept");
        assert!(
            (links_of_the_rest..=links_of_the_rest + endless * MOST_DROPS).contains(&dropped),
            "seed {seed}: {dropped} drops for {links_of_the_rest} finite links, {endless} endless"
        );
    }
    Ok(())
}

/// A tenant's state that dies with a chain. The log's checkpoint copies are inert, so
/// only the live state raises, when the host lets go of it.
#[derive(Default)]
struct Parting(Option<Box<Chain>>);

impl Clone for Parting {
    fn clone(&self) -> Self {
        Self(None)
    }
}

impl PartialEq for Parting {
    fn eq(&self, other: &Self) -> bool {
        self.0.is_none() && other.0.is_none()
    }
}

impl Drop for Parting {
    fn drop(&mut self) {
        if let Some(chain) = self.0.take() {
            resume_unwind(chain);
        }
    }
}

/// Catches a close that fails, hangs, counts a crash or strands a payload because the
/// chain starts in a tenant's state as its finished desk lets go.
#[test]
fn a_tenant_state_that_raises_as_the_host_closes_does_not_fail_the_close() -> TestResult {
    // Links in the state's payload, and how many are never dropped.
    for (links, stays) in [(0, 0), (1, 0), (12, 0), (u64::MAX, 1)] {
        let tally = Arc::new(Tally::default());
        let armed = Arc::clone(&tally);
        let feed = RequestFeed::new(move |_request: &Request<'_>, state: &mut Parting| {
            state.0 = Some(Chain::new(links, &armed));
            Response::new(200, b"1".to_vec())
        });
        serve_until(&feed, |addr| expect(addr, "leaving", "", 200, 1))?;
        assert_eq!(feed.counts().panicked, 0, "links {links}");
        drop(feed);
        let (kept, dropped) = tally.read();
        assert_eq!(kept, stays, "links {links}");
        assert!(
            (1..=MOST_DROPS).contains(&dropped),
            "links {links}: {dropped} drops"
        );
    }
    Ok(())
}
