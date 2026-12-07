//! ADR 0110 through the public API: direct unless asked, and the environment's
//! proxy refused beside an address rule, at every seeded rule (#1169). The
//! routing model itself is `http::proxy::sim_proxy`, which reads a fake
//! environment; this file sets no process variable.

#![cfg(feature = "http")]

use lgwks_std::http::{Client, Error, Options, Proxy};
use lgwks_std::seeded::Seeded;

#[test]
/// The default is `Off`: no ambient variable decides where a request goes.
fn sim_http_proxy_is_off_by_default() {
    assert_eq!(Proxy::default(), Proxy::Off);
    assert!(Client::new(Options::default()).is_ok());
    assert!(Client::new(Options::default().proxy(Proxy::Off)).is_ok());
}

#[test]
/// `Environment` beside an address rule or a lookup is refused when the
/// client is built: a proxy resolves the target, so no rule could judge it.
/// Seeded rules, so the refusal is about the pairing, never one rule's answer.
fn sim_http_proxy_beside_an_address_rule_is_refused() -> Result<(), lgwks_std::seeded::DrawError> {
    for seed in 0..64_u64 {
        let mut state = Seeded::from_seed(seed);
        let allow_loopback = state.index(2)? == 0;
        let options = Options::default()
            .proxy(Proxy::Environment)
            .address_rule(move |address| address.is_loopback() == allow_loopback);
        let refused = Client::new(options);
        assert!(
            matches!(refused, Err(Error::ProxyBypassesAddressRule)),
            "seed {seed}: {refused:?}"
        );
    }
    let text = Error::ProxyBypassesAddressRule.to_string();
    assert!(text.contains("address rule"), "{text}");
    Ok(())
}
