//! The closed estate list (#701), held to its sentence from the outside.
//!
//! `is_estate_crate` admits an edge by provenance only when its name is one of
//! the substrate crates this repository publishes, in either spelling Cargo
//! folds. A prefix rule or a case fold would admit `lgwks_stdx` or `LGWKS_STD`,
//! which nobody published.

use crate::estate::is_estate_crate;

/// The published crates, in both spellings Cargo folds.
const MEMBERS: [&str; 10] = [
    "lgwks_std",
    "lgwks_runtime",
    "lgwks_ast",
    "lgwks_deps",
    "lgwks_macros",
    "lgwks-std",
    "lgwks-runtime",
    "lgwks-ast",
    "lgwks-deps",
    "lgwks-macros",
];

#[test]
fn only_the_published_names_are_estate_crates() {
    for name in MEMBERS {
        assert!(is_estate_crate(name), "{name} is published here");
        for borrowed in [
            name.to_ascii_uppercase(),
            format!("{name}x"),
            format!("{name}_"),
            format!("{name}_std"),
            format!("{name}-extra"),
            format!("{name}2"),
            format!("x{name}"),
            format!(" {name}"),
        ] {
            assert!(
                !is_estate_crate(&borrowed),
                "{borrowed:?} borrows {name} without being it"
            );
        }
    }
    for stranger in [
        "",
        "lgwks",
        "lgwks_",
        "lgwks-",
        "lgwks_std_",
        "tokio",
        "std",
    ] {
        assert!(!is_estate_crate(stranger), "{stranger:?} is not ours");
    }
}
