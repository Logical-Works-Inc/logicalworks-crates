//! The array grammar RustSec's advisories use, against what the format says it
//! means: `rustsec/advisory-db` writes commas inside one item as AND.

use std::path::Path;

use super::parse_advisory;
use crate::advisories::AdvisoryError;

/// Catches the fail-open the split-on-comma parser shipped with, where `>= 1.0.1`
/// alone read every later version as patched.
#[test]
fn sim_parse_weird_bytes_a_comma_inside_one_requirement_is_a_conjunction()
-> Result<(), AdvisoryError> {
    let content = r#"```toml
[advisory]
id = "RUSTSEC-2026-0003"
package = "vuln"

[versions]
patched = [">= 1.0.1, < 1.1.0", ">= 1.1.3"]
unaffected = ['< 0.5, >= 0.1']
```
"#;
    let path = Path::new("crates/vuln/RUSTSEC-2026-0003.md");
    let advisory = parse_advisory(path, content)?;
    assert_eq!(
        advisory.patched(),
        &[">= 1.0.1, < 1.1.0".to_owned(), ">= 1.1.3".to_owned()],
        "two alternatives, never three"
    );
    assert_eq!(
        advisory.unaffected(),
        &["< 0.5, >= 0.1".to_owned()],
        "a single-quoted conjunction stays one item"
    );
    Ok(())
}

/// An escaped quote does not end a basic string, so the comma after it stays
/// inside the same requirement.
#[test]
fn sim_parse_an_escaped_quote_does_not_split_the_item() -> Result<(), AdvisoryError> {
    let content = r#"```toml
[advisory]
id = "RUSTSEC-2026-0004"
package = "vuln"

[versions]
patched = ["a\"b, c", "d"]
```
"#;
    let path = Path::new("crates/vuln/RUSTSEC-2026-0004.md");
    let advisory = parse_advisory(path, content)?;
    assert_eq!(
        advisory.patched(),
        &["a\\\"b, c".to_owned(), "d".to_owned()],
        "the escaped quote keeps one item"
    );
    Ok(())
}

/// A hash inside a quoted string starts no comment, so the requirement keeps
/// its trailing half.
#[test]
fn sim_parse_a_hash_inside_quotes_is_not_a_comment() -> Result<(), AdvisoryError> {
    let content = r#"```toml
[advisory]
id = "RUSTSEC-2026-0005"
package = "vuln"

[versions]
patched = [">= 1.0 # not a comment, still one req"]
```
"#;
    let path = Path::new("crates/vuln/RUSTSEC-2026-0005.md");
    let advisory = parse_advisory(path, content)?;
    assert_eq!(
        advisory.patched(),
        &[">= 1.0 # not a comment, still one req".to_owned()],
        "the hash stays data"
    );
    Ok(())
}

/// A closing bracket inside a quoted item ends no array, so the items after it
/// still parse as items.
#[test]
fn sim_parse_a_bracket_inside_quotes_does_not_end_the_array() -> Result<(), AdvisoryError> {
    let content = r#"```toml
[advisory]
id = "RUSTSEC-2026-0006"
package = "vuln"

[versions]
patched = ["a]b", "c"]
```
"#;
    let path = Path::new("crates/vuln/RUSTSEC-2026-0006.md");
    let advisory = parse_advisory(path, content)?;
    assert_eq!(
        advisory.patched(),
        &["a]b".to_owned(), "c".to_owned()],
        "the bracket stays data"
    );
    Ok(())
}
