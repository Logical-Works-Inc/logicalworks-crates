//! Deterministic simulation of the register-declared licence policy.
//!
//! The gate is a published crate that audits other repositories, so which
//! licences an external dependency may carry is each register's
//! `[policy] accepted_licenses`, never a set compiled into the gate. One seed
//! draws an accepted set and an SPDX expression *tree*: `OR` and `AND` groups,
//! `WITH` operands and parentheses, rendered with only the parentheses SPDX 2.3
//! Annex D.4.5 precedence needs plus a few redundant ones. The model judges the
//! tree, never the text: an `OR` group is met when one choice is met, an `AND`
//! group when every part is (#1181). The audit parses the text and must agree
//! operand for operand, in order. A register that declares no set is refused
//! once, whatever the licence. Two registers with different sets judge the same
//! edge each by its own set. The same seed replays to the same trace hash.

use crate::sim::{Trace, receipt};
use std::error::Error;

use lgwks_deps::contract::Contract;
use lgwks_deps::metadata::{self, DirectEdge};
use lgwks_deps::{Refusal, audit_direct};

use crate::sim;

use sim::Rng;

type TestResult = Result<(), Box<dyn Error>>;

/// Seeds per family.
const SEEDS: u64 = 256;

/// The deepest group the generator nests.
const DEPTH: u32 = 3;

/// Identifiers the generator draws from. `MIT` and `MIT-0` are both here
/// because one is a prefix of the other, and accepting `MIT` must not accept
/// `MIT-0`; `MPL-2.0` because it is the licence the estate's own `lgwks_runtime`
/// is published under, which the old compiled-in set refused for everyone.
const UNIVERSE: [&str; 10] = [
    "MIT",
    "MIT-0",
    "Apache-2.0",
    "MPL-2.0",
    "BSD-3-Clause",
    "GPL-3.0-only",
    "Zlib",
    "ISC",
    "0BSD",
    "Unlicense",
];

/// The one `WITH` operand drawn, and the accepted entry that admits it whole.
const EXCEPTION: (&str, &str) = ("Apache-2.0", "LLVM-exception");

/// The registry source the approval and the edge both name.
const REGISTRY: &str = "registry+https://github.com/rust-lang/crates.io-index";

/// A drawn expression, judged by [`model`] apart from any parser.
#[derive(Debug, Clone)]
enum Node {
    /// One licence identifier.
    Id(&'static str),
    /// `licence WITH exception`, one operand (Annex D.4.4).
    With(&'static str, &'static str),
    /// `a AND b ...`: every part must be met.
    All(Vec<Node>),
    /// `a OR b ...`: one choice must be met.
    Any(Vec<Node>),
}

/// The `app` → `engine` edge whose package declares `license`.
fn edge(license: &str) -> Result<DirectEdge, Box<dyn Error>> {
    let document = format!(
        r#"{{"packages":[{{"id":"app","name":"app","repository":null,"manifest_path":"/repo/Cargo.toml","dependencies":[{{"name":"engine","source":"{REGISTRY}","req":"1.0","kind":null,"rename":null,"optional":false,"uses_default_features":true,"features":[],"target":null,"path":null}}]}},{{"id":"lic-engine","name":"engine","license":"{license}","manifest_path":"/dep/Cargo.toml","dependencies":[]}}],"workspace_members":["app"]}}"#
    );
    metadata::parse(&document)?
        .pop()
        .ok_or_else(|| "the fixture edge must parse".into())
}

/// A register approving `engine` under `license`, with `accepted` as its
/// declared set or no declaration at all.
fn register(license: &str, accepted: Option<&[&str]>) -> Result<Contract, Box<dyn Error>> {
    let policy = match accepted {
        Some(set) => format!("accepted_licenses = \"{}\"\n", set.join(", ")),
        None => String::new(),
    };
    let text = format!(
        concat!(
            "[policy]\nschema = 2\nenforce = true\n{policy}\n",
            "[[approved]]\n",
            "crate = \"engine\"\ntier = \"boundary\"\nversion = \"1.0\"\nowner = \"app\"\n",
            "capability = \"engine.core\"\nlicense = \"{license}\"\nsource = \"registry\"\n",
            "allowed_consumers = \"app\"\nallowed_kinds = \"normal\"\n",
            "reason = \"The engine supplies a capability the standard library cannot express.\"\n",
            "approved_by = \"reviewer\"\napproved_on = \"2026-10-05\"\n",
            "review = \"tests/it/sim_license_policy.rs\"\n",
        ),
        policy = policy,
        license = license,
    );
    Ok(Contract::parse(&text)?)
}

/// A non-empty accepted set drawn from [`UNIVERSE`] and the whole
/// [`EXCEPTION`] term, in that order.
fn draw_accepted(rng: &mut Rng) -> Vec<&'static str> {
    // A mask over the ten identifiers and the exception term, never zero.
    let mask = rng.between(1, 0x7ff);
    let mut set: Vec<&'static str> = UNIVERSE
        .iter()
        .enumerate()
        .filter(|&(index, _)| mask & (1 << index) != 0)
        .map(|(_, name)| *name)
        .collect();
    if mask & (1 << UNIVERSE.len()) != 0 {
        set.push("Apache-2.0 WITH LLVM-exception");
    }
    set
}

/// One operand: an identifier, or one time in eight the `WITH` term.
fn draw_operand(rng: &mut Rng) -> Node {
    if rng.below(8) == 0 {
        return Node::With(EXCEPTION.0, EXCEPTION.1);
    }
    // `UNIVERSE` is a non-empty constant; an emptied one draws the exception
    // term rather than spinning on a table with nothing in it.
    match rng.pick(&UNIVERSE) {
        Some(id) => Node::Id(id),
        None => Node::With(EXCEPTION.0, EXCEPTION.1),
    }
}

/// A tree of at most `depth` nested groups of two or three parts each.
fn draw_node(rng: &mut Rng, depth: u32) -> Node {
    if depth == 0 || rng.below(3) == 0 {
        return draw_operand(rng);
    }
    let parts = (0..rng.between(2, 3))
        .map(|_| draw_node(rng, depth.saturating_sub(1)))
        .collect();
    if rng.coin() {
        Node::All(parts)
    } else {
        Node::Any(parts)
    }
}

/// `node` as SPDX text: an `OR` group inside an `AND` group is parenthesised,
/// because `AND` binds tighter (Annex D.4.5); any group is, one time in four,
/// parenthesised although it need not be.
fn render(rng: &mut Rng, node: &Node, inside_all: bool) -> String {
    let (parts, joiner, all) = match *node {
        Node::Id(id) => return id.to_owned(),
        Node::With(licence, exception) => return format!("{licence} WITH {exception}"),
        Node::All(ref parts) => (parts, " AND ", true),
        Node::Any(ref parts) => (parts, " OR ", false),
    };
    let text = parts
        .iter()
        .map(|part| render(rng, part, all))
        .collect::<Vec<_>>()
        .join(joiner);
    if (inside_all && !all) || rng.below(4) == 0 {
        format!("({text})")
    } else {
        text
    }
}

/// The operands that keep `node` from being met under `accepted`, in the
/// order written, and empty when it is met.
fn model(node: &Node, accepted: &[&str]) -> Vec<String> {
    match *node {
        Node::Id(id) => {
            if accepted.contains(&id) {
                Vec::new()
            } else {
                vec![id.to_owned()]
            }
        }
        Node::With(licence, exception) => {
            let whole = format!("{licence} WITH {exception}");
            if accepted.contains(&whole.as_str()) {
                return Vec::new();
            }
            let mut missing = Vec::new();
            if !accepted.contains(&licence) {
                missing.push(licence.to_owned());
            }
            missing.push(exception.to_owned());
            missing
        }
        Node::All(ref parts) => parts
            .iter()
            .flat_map(|part| model(part, accepted))
            .collect(),
        Node::Any(ref parts) => {
            let each = parts
                .iter()
                .map(|part| model(part, accepted))
                .collect::<Vec<_>>();
            if each.iter().any(Vec::is_empty) {
                Vec::new()
            } else {
                each.concat()
            }
        }
    }
}

/// The licence refusal an audit reported, if any, as its rejected list.
fn rejected_by(refusals: &[Refusal]) -> Result<Option<Vec<String>>, Box<dyn Error>> {
    refusals.iter().try_fold(None, |_, refusal| match *refusal {
        Refusal::LicenseNotAccepted { ref rejected, .. } => Ok(Some(rejected.clone())),
        ref other @ (Refusal::ForeignWorkspaceMember { .. }
        | Refusal::UnregisteredEdge { .. }
        | Refusal::ConsumerNotAllowed { .. }
        | Refusal::RequirementDrift { .. }
        | Refusal::SourceDrift { .. }
        | Refusal::OriginDrift { .. }
        | Refusal::KindNotAllowed { .. }
        | Refusal::FeatureDrift { .. }
        | Refusal::DefaultFeaturesDrift { .. }
        | Refusal::OptionalityDrift { .. }
        | Refusal::TargetDrift { .. }
        | Refusal::UnusedApproval { .. }
        | Refusal::FrozenSurfaceTier { .. }
        | Refusal::LicensePolicyUndeclared { .. }
        | Refusal::SchemaMigration { .. }
        | Refusal::RetireMissing { .. }
        | Refusal::RetireInvalid { .. }
        | Refusal::RetireExpired { .. }
        | Refusal::VendorTierConflict { .. }
        | Refusal::UnknownSurface { .. }
        | Refusal::AdoptionModeRefusals { .. }
        | Refusal::DeferredAdmitted { .. }
        | Refusal::MissingLifecycle { .. }
        | Refusal::PatchExpired { .. }
        | Refusal::ProviderBlocked { .. }
        | Refusal::LedgerUnreadable { .. }
        | Refusal::DependencyOverride { .. }
        | _) => Err(format!("an unrelated refusal: {other}").into()),
    })
}

/// What `expression` reports under `accepted`: `None` when admitted.
fn judged(expression: &str, accepted: &[&str]) -> Result<Option<Vec<String>>, Box<dyn Error>> {
    rejected_by(&audit_direct(
        &[edge(expression)?],
        &register(expression, Some(accepted))?,
    ))
}

/// One seed's scenario: the verdict and the trace hash.
fn scenario(seed: u64) -> Result<(bool, u64), Box<dyn Error>> {
    let mut rng = Rng::new(seed);
    let accepted = draw_accepted(&mut rng);
    let tree = draw_node(&mut rng, DEPTH);
    let expression = render(&mut rng, &tree, false);
    let expected = model(&tree, &accepted);
    let got = judged(&expression, &accepted)?;
    let agrees = if expected.is_empty() {
        got.is_none()
    } else {
        got.as_ref() == Some(&expected)
    };
    let verdict: Result<(), Box<dyn Error>> = if agrees {
        Ok(())
    } else {
        Err(format!(
            "seed {seed:#x}: {expression:?} under {accepted:?} reported {got:?}, model {expected:?}"
        )
        .into())
    };
    verdict?;
    let mut trace = Trace::new();
    trace.record(&format!("{accepted:?}"));
    trace.record(&expression);
    trace.record(&format!("{expected:?}"));
    Ok((expected.is_empty(), receipt(&trace)?))
}

#[test]
/// Every drawn expression tree is refused exactly on the operands that keep
/// it from being met, in the order written, and admitted when one choice of
/// every `OR` it needs is accepted (#1181).
fn the_register_set_decides_every_seeded_expression() -> TestResult {
    let mut refused = 0_u32;
    let mut admitted = 0_u32;
    for index in 0..SEEDS {
        let seed = 0x11ce_05e0_0000_0000 ^ index.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        if scenario(seed)?.0 {
            admitted += 1;
        } else {
            refused += 1;
        }
    }
    assert!(
        refused > 16 && admitted > 16,
        "the family must reach both verdicts: {refused} refused, {admitted} admitted"
    );
    Ok(())
}

#[test]
/// The expressions larry#435 met and the cases #1181 names, under
/// `accepted_licenses = "MIT, Apache-2.0"`: one accepted choice admits an
/// `OR`; an `AND` needs both sides.
fn the_issue_expressions_are_judged_by_their_choices() -> TestResult {
    let accepted = ["MIT", "Apache-2.0"];
    for admitted in [
        "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT",
        "Apache-2.0 OR ISC OR MIT",
        "GPL-3.0-only OR MIT",
        "(ISC AND Zlib) OR (MIT AND Apache-2.0)",
        "((GPL-3.0-only OR (MIT)))",
    ] {
        assert_eq!(judged(admitted, &accepted)?, None, "{admitted:?}");
    }
    for (refused, names) in [
        ("GPL-3.0-only AND MIT", vec!["GPL-3.0-only"]),
        ("ISC AND (MIT OR Apache-2.0)", vec!["ISC"]),
        ("ISC OR Zlib", vec!["ISC", "Zlib"]),
        ("Apache-2.0 WITH LLVM-exception", vec!["LLVM-exception"]),
        ("MIT AND ISC OR Zlib", vec!["ISC", "Zlib"]),
        ("GPL-2.0+ OR ISC", vec!["GPL-2.0+", "ISC"]),
    ] {
        let names = names.into_iter().map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(judged(refused, &accepted)?, Some(names), "{refused:?}");
    }
    Ok(())
}

#[test]
/// A declared licence that is not SPDX is refused whole, fail-closed: a
/// lower-case operator, a dangling one, an open group, a chained or grouped
/// `WITH`, and nesting deeper than the parser's bound.
fn a_malformed_declared_expression_is_refused_whole() -> TestResult {
    let accepted = ["MIT", "Apache-2.0"];
    let deep = format!("{}MIT{}", "(".repeat(200), ")".repeat(200));
    for malformed in [
        "MIT or Apache-2.0",
        "MIT OR",
        "AND MIT",
        "(MIT OR Apache-2.0",
        "MIT OR Apache-2.0)",
        "Apache-2.0 WITH LLVM-exception WITH Other",
        "(MIT) WITH LLVM-exception",
        "MIT WITH",
        "MIT Apache-2.0",
        "()",
        deep.as_str(),
    ] {
        let reported = rejected_by(&audit_direct(
            &[edge(malformed)?],
            &register("MIT", Some(&accepted))?,
        ))?;
        assert_eq!(reported, Some(vec![malformed.to_owned()]), "{malformed:?}");
    }
    Ok(())
}

#[test]
/// A register with no `accepted_licenses` is one typed refusal, whatever the
/// licence: no set compiled into the gate stands in for the register's.
fn an_undeclared_policy_is_refused_for_every_seeded_licence() -> TestResult {
    for index in 0..SEEDS {
        let mut rng = Rng::new(0x0dec_1a7e ^ index.wrapping_mul(0x2545_f491_4f6c_dd1d));
        let tree = draw_node(&mut rng, DEPTH);
        let expression = render(&mut rng, &tree, false);
        let refusals = audit_direct(&[edge(&expression)?], &register(&expression, None)?);
        assert_eq!(
            refusals,
            vec![Refusal::LicensePolicyUndeclared { approvals: 1 }],
            "{expression:?} under an undeclared policy"
        );
    }
    Ok(())
}

#[test]
/// Two registers over one edge: each judges it by its own set and neither
/// leaks into the other, interleaved in one order and then the reverse.
fn two_registers_judge_one_edge_each_by_its_own_set() -> TestResult {
    for index in 0..SEEDS {
        let mut rng = Rng::new(0x7e4a_0002 ^ index.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let first = draw_accepted(&mut rng);
        let second = draw_accepted(&mut rng);
        let tree = draw_node(&mut rng, DEPTH);
        let expression = render(&mut rng, &tree, false);
        let edge = edge(&expression)?;
        let tenants = [
            (register(&expression, Some(&first))?, model(&tree, &first)),
            (register(&expression, Some(&second))?, model(&tree, &second)),
        ];
        for order in [[0_usize, 1], [1, 0]] {
            for tenant in order {
                let (ref contract, ref expected) =
                    *tenants.get(tenant).ok_or("tenant index out of range")?;
                let got = rejected_by(&audit_direct(std::slice::from_ref(&edge), contract))?;
                let expected = (!expected.is_empty()).then(|| expected.clone());
                assert_eq!(got, expected, "tenant {tenant} on {expression:?}");
            }
        }
    }
    Ok(())
}

#[test]
/// The estate's own `lgwks_runtime` is published under MPL-2.0: a register that
/// accepts MPL-2.0 admits it, and one that does not refuses it by name.
fn an_mpl_dependency_is_the_registers_decision() -> TestResult {
    let accepting = register("MPL-2.0", Some(&["MIT", "Apache-2.0", "MPL-2.0"]))?;
    let refusing = register("MPL-2.0", Some(&["MIT", "Apache-2.0"]))?;
    assert!(audit_direct(&[edge("MPL-2.0")?], &accepting).is_empty());
    assert_eq!(
        rejected_by(&audit_direct(&[edge("MPL-2.0")?], &refusing))?,
        Some(vec!["MPL-2.0".to_owned()])
    );
    Ok(())
}

#[test]
/// The same seed replays to the same trace; distinct seeds diverge.
fn the_same_seed_replays_and_distinct_seeds_diverge() -> TestResult {
    let mut hashes = std::collections::BTreeSet::new();
    for index in 0..SEEDS {
        let seed = 0x5eed_0003 ^ index.wrapping_mul(0x2545_f491_4f6c_dd1d);
        let first = scenario(seed)?;
        assert_eq!(
            first,
            scenario(seed)?,
            "seed {seed:#x} replayed differently"
        );
        hashes.insert(first.1);
    }
    assert!(
        hashes.len() > 64,
        "{SEEDS} seeds gave {} traces",
        hashes.len()
    );
    Ok(())
}
