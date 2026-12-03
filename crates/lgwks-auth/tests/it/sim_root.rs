//! Seeded simulation of root signatures: defense in depth.
//!
//! Requirement (ADR 0098 decision 4): a root signature verifies only when the
//! ML-DSA-87, ECDSA-P384 and SLH-DSA-SHAKE-256s parts all verify, so a break
//! of lattices or of elliptic curves alone forges nothing. The SLH-DSA part is
//! the fixed-width tail of the encoding (FIPS 205 Table 2: 29,792 bytes).

use crate::support::{Outcome, TestError, check, entropy, flip};
use lgwks_auth::{RootSignature, RootSigningKey};

/// The root seed of this suite.
const ROOT: u64 = 0x524F_4F54_0000_0205;
/// SLH-DSA-SHAKE-256s signature width, FIPS 205 Table 2.
const SLH_DSA_BYTES: usize = 29_792;
/// Cases per run. SLH-DSA-256s signing is the slow step: under the CI profile
/// each case's two root signatures take about 67 s, and three cases held a
/// workspace slice past its 5-minute limit (run 47205348985).
const CASES: u64 = 1;

/// A root signature with its SLH-DSA tail swapped for another root's, or
/// with its composite head swapped, or with a flipped byte, is refused.
#[test]
fn sim_a_root_signature_needs_all_three_parts() -> Outcome {
    for n in 0..CASES {
        let mut stream = entropy(ROOT, n);
        let key = RootSigningKey::generate(&mut stream)?;
        let other = RootSigningKey::generate(&mut stream)?;
        let ours = key.sign(b"release", b"lgwks_auth", &mut stream)?;
        let theirs = other.sign(b"release", b"lgwks_auth", &mut stream)?;
        let public = key.verifying_key();
        public.verify(b"release", b"lgwks_auth", &ours)?;

        let ours_bytes = ours.to_bytes();
        let theirs_bytes = theirs.to_bytes();
        let ours_head = ours_bytes.len().saturating_sub(SLH_DSA_BYTES);
        let theirs_head = theirs_bytes.len().saturating_sub(SLH_DSA_BYTES);
        let pieces = (
            ours_bytes.get(..ours_head),
            ours_bytes.get(ours_head..),
            theirs_bytes.get(..theirs_head),
            theirs_bytes.get(theirs_head..),
        );
        let (Some(head), Some(tail), Some(their_head), Some(their_tail)) = pieces else {
            return Err(TestError::Check(format!(
                "seed {n}: a root signature too short"
            )));
        };
        for spliced in [[head, their_tail].concat(), [their_head, tail].concat()] {
            let refused = RootSignature::from_bytes(&spliced)
                .and_then(|forged| public.verify(b"release", b"lgwks_auth", &forged));
            check(refused.is_err(), || {
                format!("seed {n}: a spliced root signature verified")
            })?;
        }

        let bent = flip(&mut stream, &ours_bytes)?;
        let refused = RootSignature::from_bytes(&bent)
            .and_then(|forged| public.verify(b"release", b"lgwks_auth", &forged));
        check(refused.is_err(), || {
            format!("seed {n}: a flipped root signature verified")
        })?;
    }
    Ok(())
}
