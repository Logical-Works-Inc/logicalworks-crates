//! `lgwks tls` driven through the shipped binary (ADR 0015).
//!
//! A harness operator checks from the shell that this build's agent clients
//! share rustls on aws-lc-rs: the human line, the `--json` object an agent reads and
//! the exit code all say so, and a stray argument is refused by name. A build
//! without `tls` refuses the command and names the feature to install.

use std::error::Error;

use crate::lgwks_scratch::{Scratch, run_lgwks};

/// What this test returns.
type TestResult = Result<(), Box<dyn Error>>;

#[cfg(feature = "tls")]
#[test]
fn lgwks_tls_installs_one_provider_and_says_so_to_a_person_and_an_agent() -> TestResult {
    let scratch = Scratch::fresh("tls")?;
    let agent = run_lgwks(scratch.dir(), &["tls", "--json"])?;
    assert_eq!(agent.code, Some(0), "stderr: {}", agent.stderr);
    assert_eq!(
        String::from_utf8(agent.stdout)?,
        "{\"provider\":\"aws-lc-rs\",\"installed\":true}\n"
    );
    let person = run_lgwks(scratch.dir(), &["tls"])?;
    assert_eq!(person.code, Some(0), "stderr: {}", person.stderr);
    assert_eq!(
        String::from_utf8(person.stdout)?,
        "tls: rustls on aws-lc-rs is this process's provider\n"
    );
    Ok(())
}

#[cfg(feature = "tls")]
#[test]
fn lgwks_tls_refuses_a_stray_argument_by_name() -> TestResult {
    let scratch = Scratch::fresh("tls-stray")?;
    let outcome = run_lgwks(scratch.dir(), &["tls", "--provider=ring"])?;
    assert_eq!(outcome.code, Some(2));
    assert!(outcome.stdout.is_empty(), "a refusal prints no verdict");
    assert!(
        outcome.stderr.contains("--provider=ring"),
        "the refusal names the argument: {}",
        outcome.stderr
    );
    Ok(())
}

/// Set only in a child of the next test: which provider was there first.
#[cfg(feature = "tls")]
const FIRST: &str = "LGWKS_TLS_FIRST";

#[cfg(feature = "tls")]
#[test]
fn sim_a_provider_with_a_weaker_offer_is_never_taken_for_ours() -> TestResult {
    // A dependency installs `ring` before the first agent client. It offers our nine
    // suites in our order and no post-quantum exchange, so a check of the suites alone
    // called it ours and every client ran on it (rustls 0.23.49, crypto/ring/mod.rs).
    // One process holds one provider, so each case is a child run of this test.
    use lgwks_deps::storefront::tls::{TlsError, install};
    use rustls::NamedGroup;

    if let Some(first) = std::env::var_os(FIRST) {
        let mut provider = rustls::crypto::aws_lc_rs::default_provider();
        match first.to_str() {
            Some("ours") => {}
            Some("classical") => provider
                .kx_groups
                .retain(|group| group.name() != NamedGroup::X25519MLKEM768),
            Some("classical first") => provider.kx_groups.reverse(),
            Some("no exchange") => provider.kx_groups.clear(),
            Some("fewer suites") => provider.cipher_suites.truncate(1),
            other => return Err(format!("no such case: {other:?}").into()),
        }
        let ours = first == "ours";
        assert!(provider.install_default().is_ok(), "installed first");
        for call in ["first", "second"] {
            let wanted = if ours {
                Ok(())
            } else {
                Err(TlsError::OtherProviderInstalled)
            };
            assert_eq!(install(), wanted, "{first:?}, {call} call");
        }
        return Ok(());
    }
    for first in [
        "ours",
        "classical",
        "classical first",
        "no exchange",
        "fewer suites",
    ] {
        let ran = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "lgwks_tls::sim_a_provider_with_a_weaker_offer_is_never_taken_for_ours",
            ])
            .env(FIRST, first)
            .output()?;
        let printed = String::from_utf8_lossy(&ran.stdout);
        assert!(ran.status.success(), "{first}: {printed}");
        assert!(
            printed.contains("1 passed"),
            "{first} ran no test: {printed}"
        );
    }
    Ok(())
}

#[cfg(not(feature = "tls"))]
#[test]
fn lgwks_tls_without_its_feature_names_the_feature_to_install() -> TestResult {
    let scratch = Scratch::fresh("tls-absent")?;
    let outcome = run_lgwks(scratch.dir(), &["tls", "--json"])?;
    assert_eq!(outcome.code, Some(2));
    assert!(
        outcome.stderr.contains("--features tls"),
        "the refusal names the feature: {}",
        outcome.stderr
    );
    Ok(())
}
