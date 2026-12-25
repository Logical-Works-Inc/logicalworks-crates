//! unlogged-err-return evidence: the log has to carry the error (#699).
//!
//! What makes a log evidence for a return, and the lines that stay reported.
//!
//! The issue's own example leads: `eprintln!("zero"); return Err(e);` emits a
//! word and says nothing about the error, so it is not evidence (#699). A log
//! that names the error — a format capture, a field, an argument — is, and so is
//! a log carrying context of its own beyond a bare message, which is how a
//! refusal is announced with the frame it happened at. An error carrying no
//! value has nothing to name, so the log on the path is the whole signal. A name
//! the error does not carry is not the error, and a mention inside a longer word
//! (`errors`) is not a mention of `e`.
//!
//! What a log names is read from its arguments and format captures alone. The
//! macro path (`tracing::error!`) and the prose of the message name nothing, a
//! literal beside the message is not context, a label is not the value it
//! labels, a doubled brace is text, a macro that only ends like a log macro
//! (`my_info!`, `catalog::emit!`) is not one, and a log stays run for every later
//! statement of its block, whatever sits between it and the return. Each row is
//! one source and the lines the rule must report on it. The argument and field
//! syntax is `tracing`'s (`tracing::field`) and the captures are the implicit
//! named arguments of Rust RFC 2795 (`std::fmt`).

#![cfg(feature = "scan")]

use lgwks_ast::scan::{Hit, Rule, ScanError, scan_source, scan_source_with};

/// Propagates a failure with `?` rather than aborting the run.
type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Scans one fixture string.
fn scan(text: &str) -> Result<Vec<Hit>, ScanError> {
    scan_source(text, "test.rs")
}

/// Lines the unlogged-error rule reports, ascending.
fn unlogged_lines(hits: &[Hit]) -> Vec<usize> {
    hits.iter()
        .filter(|hit| hit.rule() == "unlogged-err-return")
        .map(|hit| hit.line())
        .collect()
}

/// Every fixture and the lines it must report.
const EVIDENCE_CASES: [(&str, &[usize]); 23] = [
    (
        "fn f(x: bool) -> Result<(), E> {\n    if x {\n        let e = E::Flat;\n        eprintln!(\"zero\");\n        return Err(e);\n    }\n    Ok(())\n}\n",
        &[5],
    ),
    (
        "fn f(x: bool) -> Result<(), E> {\n    if x {\n        let e = E::Flat;\n        tracing::error!(\"failed: {e}\");\n        return Err(e);\n    }\n    Ok(())\n}\n",
        &[],
    ),
    (
        "fn f(x: bool) -> Result<(), E> {\n    if x {\n        let e = E::Flat;\n        tracing::error!(%e, \"failed\");\n        return Err(e);\n    }\n    Ok(())\n}\n",
        &[],
    ),
    (
        "fn f() -> Result<(), E> {\n    eprintln!(\"zero\");\n    return Err(E::Flat);\n}\n",
        &[],
    ),
    (
        "fn f() -> Result<(), E> {\n    let other = 1_u32;\n    eprintln!(\"saw {other}\");\n    let e = E::Flat;\n    return Err(e);\n}\n",
        &[5],
    ),
    (
        "fn f() -> Result<(), E> {\n    let e = E::Flat;\n    eprintln!(\"no errors today\");\n    return Err(e);\n}\n",
        &[4],
    ),
    (
        "fn f(index: u64) -> Result<(), E> {\n    let cause = E::Flat;\n    tracing::debug!(index, \"the frame did not decode\");\n    return Err(cause);\n}\n",
        &[],
    ),
    (
        "fn f() -> Result<(), E> {\n    let e = E::Flat;\n    tracing::error!(%e, \"failed\");\n    drop(1_u32);\n    return Err(e);\n}\n",
        &[],
    ),
    (
        "fn f(x: bool) -> Result<(), E> {\n    let e = E::Flat;\n    tracing::error!(%e, \"failed\");\n    if x {\n        step();\n    }\n    return Err(e);\n}\n",
        &[],
    ),
    (
        "fn f() -> Result<(), E> {\n    let error = E::Flat;\n    tracing::error!(\"request failed\");\n    return Err(error);\n}\n",
        &[4],
    ),
    (
        "fn f() -> Result<(), E> {\n    let file = E::Flat;\n    warn!(\"could not read the file\");\n    return Err(file);\n}\n",
        &[4],
    ),
    (
        "fn f() -> Result<(), E> {\n    let e = E::Flat;\n    eprintln!(\"failed {}\", 0);\n    return Err(e);\n}\n",
        &[4],
    ),
    (
        "fn f() -> Result<(), E> {\n    let e = E::Flat;\n    eprintln!(\"failed {}\", true);\n    return Err(e);\n}\n",
        &[4],
    ),
    (
        "fn f() -> Result<(), E> {\n    let error = E::Flat;\n    tracing::error!(error = \"boom\");\n    return Err(error);\n}\n",
        &[4],
    ),
    (
        "fn f() -> Result<(), E> {\n    let cause = E::Flat;\n    tracing::error!(error = ?cause);\n    return Err(cause);\n}\n",
        &[],
    ),
    (
        "fn f() -> Result<(), E> {\n    my_info!(\"x\");\n    return Err(E::Flat);\n}\n",
        &[3],
    ),
    (
        "fn f() -> Result<(), E> {\n    catalog::emit!(\"x\");\n    return Err(E::Flat);\n}\n",
        &[3],
    ),
    (
        "fn f() -> Result<(), E> {\n    let e = E::Flat;\n    eprintln!(\"{{e}}\");\n    return Err(e);\n}\n",
        &[4],
    ),
    (
        "fn f() -> Result<(), E> {\n    let e = E::Flat;\n    tracing::event!(Level::ERROR, \"x\");\n    return Err(e);\n}\n",
        &[4],
    ),
    (
        "fn f() -> Result<(), E> {\n    let e = E::Flat;\n    log::warn!(\"failed {}\", e.kind());\n    return Err(e);\n}\n",
        &[],
    ),
    (
        "fn f() -> Result<(), E> {\n    let e = E::Flat;\n    eprintln!(\"{}\", format!(\"{e}\"));\n    return Err(e);\n}\n",
        &[],
    ),
    (
        "fn f(header: &[u8; 4]) -> Result<(), E> {\n    tracing::warn!(found = header[0], \"refused\");\n    return Err(E::Version { found: header[0] });\n}\n",
        &[],
    ),
    (
        "fn f() -> Result<(), E> {\n    let e = E::Flat;\n    tracing::warn!(found = count(), \"refused\");\n    return Err(e);\n}\n",
        &[4],
    ),
];

#[test]
fn the_log_must_carry_the_error() -> TestResult {
    for (source, expected) in EVIDENCE_CASES {
        let hits = scan(source)?;
        assert_eq!(unlogged_lines(&hits), expected, "{source:?} -> {hits:?}");
    }
    Ok(())
}

/// Failures not spelled `return Err(..)`, and the lines the raise rule reports.
const RAISE_CASES: [(&str, &[usize]); 22] = [
    // Each of two values a `cfg` chooses between is an ending.
    (
        "fn f() -> Result<(), E> {\n    #[cfg(unix)]\n    {\n        Err(E::A)\n    }\n    #[cfg(not(unix))]\n    {\n        Err(E::B)\n    }\n}\n",
        &[4, 8],
    ),
    // Two arms on one line are two sites, and one log excuses only its own.
    (
        "fn f(x: bool) -> Result<(), E> {\n    match x { true => { error!(\"a\"); Err(E::A) } false => Err(E::B) }\n}\n",
        &[2],
    ),
    // A closure logs before the failure it ends in.
    (
        "fn f() -> Result<(), E> {\n    step().map_err(|cause| {\n        error!(%cause, \"no step\");\n        E::Step { cause }\n    })\n}\n",
        &[],
    ),
    // So does each branch of one, and a branch that does not is found.
    (
        "fn f() -> Result<(), E> {\n    step().map_err(|cause| if cause.is_empty() {\n        E::Empty\n    } else {\n        error!(%cause);\n        E::Step(cause)\n    })?;\n    Ok(())\n}\n",
        &[3],
    ),
    // `return Err(..)` belongs to the other rule.
    ("fn f() -> Result<(), E> {\n    return Err(E::A);\n}\n", &[]),
    // An `Err(..)` that is no function's value is not handed to a caller.
    (
        "fn f() {\n    let held = Err(E::A);\n    keep(Err(E::B), || Err(E::C));\n    drop(held);\n}\n",
        &[],
    ),
    // A `const fn` cannot log, and a function inside one can.
    (
        "const fn f() -> Result<(), E> {\n    fn g() -> Result<(), E> {\n        Err(E::A)\n    }\n    Err(E::B)\n}\n",
        &[3],
    ),
    // Test code owes no log.
    (
        "#[test]\nfn t() -> Result<(), E> {\n    Err(E::A)\n}\n",
        &[],
    ),
    // A method's tail is a function's.
    (
        "impl T {\n    async fn f(&self) -> Result<(), E> {\n        Err(E::A)\n    }\n}\n",
        &[3],
    ),
    // A constructor by its usual name builds the failure, called or handed over.
    (
        "fn f() -> Result<(), E> {\n    a().map_err(|e| io::Error::new(K::Other, e))?;\n    a().map_err(io::Error::other)?;\n    a().map_err(|e| Error::msg(e))?;\n    a().map_err(|e| anyhow!(\"no {e}\"))?;\n    a().map_err(|e| eyre::eyre!(e))\n}\n",
        &[2, 3, 4, 5, 6],
    ),
    // A box holds what it is given: a failure built here, or a callee's.
    (
        "fn f() -> Result<(), E> {\n    a().map_err(|e| Box::new(E::Io(e)))?;\n    a().map_err(|e| Box::new(refused(e)))?;\n    a().map_err(Box::new)?;\n    a().map_err(|e| Box::<dyn Error>::from(e))?;\n    a().map_err(|e| wire::new(e))\n}\n",
        &[2],
    ),
    // A method on a failure built here does not make it a callee's.
    (
        "fn f() -> Result<(), E> {\n    a().map_err(|e| E::new(e).at(1))?;\n    a().map_err(|e| e.at(1))\n}\n",
        &[2],
    ),
    // A log excuses these as it does any other.
    (
        "fn f() -> Result<(), E> {\n    a().map_err(|e| {\n        error!(%e);\n        io::Error::other(e)\n    })\n}\n",
        &[],
    ),
    // What a tail loop or a labelled block breaks with is what it ends in.
    (
        "fn f(x: bool) -> Result<(), E> {\n    'out: loop {\n        loop {\n            if x {\n                break Err(E::Inner);\n            }\n            break 'out Err(E::A);\n        }\n        keep(|| loop { break Err(E::B); });\n        break if x { Ok(()) } else { Err(E::C) };\n    }\n}\n",
        &[7, 10],
    ),
    (
        "fn f(x: bool) -> Result<(), E> {\n    'all: {\n        if x {\n            break 'all Err(E::A);\n        }\n        loop {\n            break;\n        }\n        Ok(())\n    }\n}\n",
        &[4],
    ),
    // A `return` in a `.map_err(..)` closure is another of its endings.
    (
        "fn f() -> Result<(), E> {\n    a().map_err(|e| {\n        if e.is_empty() {\n            return E::Empty;\n        }\n        let held = || return E::Held;\n        refused(e, held)\n    })\n}\n",
        &[4],
    ),
    // What only touches the value hands the failure on.
    (
        "fn f() -> Result<(), E> {\n    a().map_err(|e| E::Io(e)).map(|x| x)?;\n    a().map_err(E::Io).and_then(b).map_err(refused)?;\n    fetch().map_err(E::Io).await?;\n    Err(E::A).map_err(refused)\n}\n",
        &[2, 3, 4, 5],
    ),
    // What takes the failure away, or may log it, does not.
    (
        "fn f() -> Result<(), E> {\n    a().map_err(E::Io).ok();\n    a().map_err(E::Io).inspect_err(|e| error!(%e))?;\n    a().map_err(E::Io).or_else(retry)\n}\n",
        &[],
    ),
    // A value in parentheses is the same value, after `break` too.
    (
        "fn f() -> Result<(), E> {\n    loop {\n        break (Err(E::A));\n    }\n}\nfn g() -> Result<(), E> {\n    'a: loop {\n        break 'a (Err(E::A)).map_err(refused);\n    }\n}\nfn h() -> Result<(), E> {\n    loop {\n        break (Err(E::A))?;\n    }\n}\nfn i() -> Result<(), E> {\n    loop {\n        break (Ok(()), Err(E::A)).0;\n    }\n}\nfn j() -> Result<(), E> {\n    (a().map_err(E::Io)).map(drop)\n}\n",
        &[3, 8, 13, 22],
    ),
    // A label is the nearest one's by that name, and no `break` leaves a closure.
    (
        "fn f() -> Result<(), E> {\n    'a: loop {\n        'a: loop {\n            break 'a Err(E::Inner);\n        }\n        keep(|| 'a: loop { break 'a Err(E::Held); });\n        break 'a Err(E::A);\n    }\n}\nfn g() -> Result<(), E> {\n    'a: {\n        'a: while x() {\n            break 'a;\n        }\n        break 'a Err(E::B);\n    }\n}\n",
        &[7, 15],
    ),
    // A log that sees the failure before the call that wraps it evidences it.
    (
        "fn f() -> Result<(), E> {\n    a().inspect_err(|e| error!(%e, \"x\")).map_err(E::Io)?;\n    a().inspect_err(|e| { error!(\"no {e}\"); }).map(drop).map_err(|cause| E::Step { cause })?;\n    a().inspect_err(|e| error!(\"no {e:?}\")).await.map_err(|cause| E::Step { cause })\n}\n",
        &[],
    ),
    // One that says nothing of it does not, nor one that may not run, nor one
    // before a call that can fail by itself, nor a function that may not log.
    (
        "fn f() -> Result<(), E> {\n    a().inspect_err(|e| error!(\"no\")).map_err(|cause| E::Step { cause })?;\n    a().inspect_err(|e| { if x() { error!(%e); } }).map_err(E::Io)?;\n    a().inspect_err(|e| error!(%e)).and_then(b).map_err(E::Io)?;\n    a().inspect_err(note).map_err(E::Io)?;\n    a().inspect(|v| error!(%v)).map_err(E::Io)?;\n    a().inspect_err(|e| { if x() { return; } error!(%e); }).map_err(E::Io)\n}\n",
        &[2, 3, 4, 5, 6, 7],
    ),
];

/// Every row reports exactly the failures the function makes itself.
#[test]
fn a_raised_failure_is_read_where_it_is_made() -> TestResult {
    let mut wrong = Vec::new();
    for (source, lines) in RAISE_CASES {
        let hits = scan_source_with(source, "test.rs", &[Rule::UnloggedRaise])?;
        let found: Vec<usize> = hits.iter().map(Hit::line).collect();
        if found != lines {
            wrong.push(format!("{found:?}, not {lines:?}: {source}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}
