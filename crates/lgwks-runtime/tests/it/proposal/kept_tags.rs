//! The persisted tags the public API hashes are the bytes a release before the
//! rename wrote (ADR 0052: the crate's name changed, its stored formats did not).
//!
//! Each expected digest is computed outside Rust, by a BLAKE3 written from the
//! specification and checked on its official vectors, over the same
//! length-framed fields; a tag rewritten under the new name changes the digest
//! and fails here, wherever in the source the tag is spelled.

use std::error::Error;

use lgwks_runtime::effect::{EventId, InputIdentity};
use lgwks_runtime::script::{Scope, Tenant};
use lgwks_runtime::task::{DefinitionIdentity, Host, InputDigest};

/// A test's result type.
type TestResult = Result<(), Box<dyn Error>>;

/// The digest of a value of each built-in input schema, as a release minted it.
const INPUTS: [(&str, &str); 11] = [
    (
        "bool",
        "8f5ad11fce5e0e6ef498d8bc3d4525dd1b82ab81c25f309475d142cf2a7c832f",
    ),
    (
        "string",
        "47727c4de759e750cc6f7a29bb2b02382cab56b6329a5c74b56a08a41ca57322",
    ),
    (
        "u8",
        "6f76e53066da0aa0d628079e097f7c69c701099b1159298bdb391ac752f9055e",
    ),
    (
        "u16",
        "7eca6f72311d43063cfd36ebdf6d2bf83e70cd95151621e62697c515b5c95fce",
    ),
    (
        "u32",
        "0f9bdbc39927ccda97fc56bee2252c0c6782db3cc8f14c2f02596902c32e78b9",
    ),
    (
        "u64",
        "682f192948c6468e05f5b8d0def524c83aefd58b737c7e7e4fb13e5e848293a9",
    ),
    (
        "i8",
        "78803919cd7728506e7b4a19d5bb97b871b4d43924c15b449f0e6d6c691090f4",
    ),
    (
        "i16",
        "2431e04d594b02ac905a2c3674cf9f71e44fdfaddbe55403c96190f93243942c",
    ),
    (
        "i32",
        "c8b5f32a3e358169a25be7647130cb85365646fdb5d02a6e3de66bac4b3ee07b",
    ),
    (
        "i64",
        "e989fe5c0f5f0859257c524a8b4deed9d87aaf5ea3025d81fcfafdaeea743d09",
    ),
    (
        "event-id",
        "e0836af58e23378ef8da9e4b2f0d2be1bdf00388b320bb67cc9c2ce7d340628a",
    ),
];

/// The digest of `value` under its own schema, in hex.
fn minted<I: InputIdentity>(value: &I) -> String {
    InputDigest::of(value).to_hex()
}

/// Every built-in input schema hashes the bytes a release wrote: a stored
/// input digest from before the rename still names the same input.
#[test]
fn every_built_in_input_schema_digests_as_a_release_minted() {
    let now = [
        ("bool", minted(&true)),
        ("string", minted(&String::from("acme"))),
        ("u8", minted(&7_u8)),
        ("u16", minted(&7_u16)),
        ("u32", minted(&7_u32)),
        ("u64", minted(&7_u64)),
        ("i8", minted(&-7_i8)),
        ("i16", minted(&-7_i16)),
        ("i32", minted(&-7_i32)),
        ("i64", minted(&-7_i64)),
        ("event-id", minted(&EventId::new(42, true))),
    ];
    for ((schema, digest), (expected_schema, expected)) in now.into_iter().zip(INPUTS) {
        assert_eq!(schema, expected_schema, "the table and the draws align");
        assert_eq!(
            digest, expected,
            "the {schema} schema no longer digests as a release minted"
        );
    }
    assert_eq!(
        minted(&"acme"),
        minted(&String::from("acme")),
        "a borrowed and an owned string share the string schema"
    );
}

/// A declared definition, a host's undeclared default and a business key are
/// the digests a release recorded, so a run stored before the rename resumes.
#[test]
fn definitions_and_business_keys_digest_as_a_release_minted() -> TestResult {
    let declared = DefinitionIdentity::new("deploy", 3, lgwks_std::hash::blake3(b"plan"), 2)
        .with_codec("json");
    assert_eq!(
        declared.digest().to_hex(),
        "4d43a778a7c965eec1dc8ea579bc48e710a0dcab6082e6f1073b1adfdb38425c",
        "a declared definition no longer digests as a release minted"
    );
    let host = Host::builder("acme")?.build()?;
    assert_eq!(
        host.definition("deploy", 3, None, 2).digest().to_hex(),
        "68a51e9137b1768d2182e4ee3e152e79e6bb41b72af9895168faf52fd8a0e85a",
        "a host's undeclared, unversioned definition no longer digests as a release minted"
    );
    let scope = Scope::root(Tenant::new("acme")?);
    assert_eq!(
        scope.business_key("order", &String::from("7"))?.to_hex(),
        "c43f950d43b4c3de4ac4fea9da38c1bba4ce5cd8c02e062bceb61f70490bb7bf",
        "a business key no longer digests as a release minted"
    );
    Ok(())
}
