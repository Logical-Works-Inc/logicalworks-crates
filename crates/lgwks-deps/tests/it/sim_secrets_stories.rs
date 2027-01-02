//! Stranger things than the family beside this file, through the same binary.
//! Every credential is made up and put together at run time.

use std::collections::BTreeSet;

use crate::sim_secrets_family::{TestResult, judge, repository};

/// Xorshift, so a failure replays from its seed.
struct Draw(u64);

impl Draw {
    fn below(&mut self, bound: usize) -> Result<usize, std::num::TryFromIntError> {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        match self.0.checked_rem(u64::try_from(bound)?) {
            Some(at) => usize::try_from(at),
            None => Ok(0),
        }
    }

    fn word(&mut self, from: &[&str], at_most: usize) -> Result<String, std::num::TryFromIntError> {
        let mut word = String::new();
        for _ in 0..=self.below(at_most)? {
            if let Some(&piece) = from.get(self.below(from.len())?) {
                word.push_str(piece);
            }
        }
        Ok(word)
    }
}

/// A person pastes a login of any script into a form, a shell history or a piped
/// `echo`, and whatever comes next is glued on with no respect for base64.
#[test]
fn sim_a_login_followed_by_anything_a_form_or_echo_adds_is_found() -> TestResult {
    let user = ["a", "Z", "7", ".", ">", "~", "?", "é", "鍵", "-"];
    let password = ["b", "Q", "0", ":", ">", "~", "?", "ü", "ß", " ", "\t"];
    let after = [
        "+", "++", "+Accept", "+9", "/", "/a/b", "+/+", "&k=v", "%26", "%0A", "%0D%0A", "\\n",
        "+%C3%A9", ",", ";", "\"}", "==", "\u{e9}", "\u{200b}", "\r",
    ];
    let ends = ["", "\n", "\r\n", "\0"];
    let mut draw = Draw(0x7889_5eac);
    let mut lines = Vec::new();
    while lines.len() < 1500 {
        let end = match ends.get(draw.below(ends.len())?) {
            Some(&end) => end,
            None => "",
        };
        let pair = format!(
            "{}u:pw{}{end}",
            draw.word(&user, 4)?,
            draw.word(&password, 6)?
        );
        let token = lgwks_std::encoding::base64::encode(&pair);
        // A form that drops the padding before it glues the next word on.
        let token = match draw.below(2)? {
            0 => token.trim_end_matches('=').to_owned(),
            _ => token,
        };
        let blank = draw.word(&[" ", "+", "\t", "%20", "\\t"], 3)?;
        let tail = draw.word(&after, 3)?;
        lines.push(format!("Basic{blank}{token}{tail}"));
    }
    let scratch = repository("secrets-tails", &[("f.txt", lines.join("\n"))])?;
    let (code, said) = judge(scratch.path(), &[])?;
    assert_eq!(code, Some(1), "{said}");
    let named: BTreeSet<&str> = said.split("; ").collect();
    let passed: Vec<&String> = (1..)
        .zip(&lines)
        .filter(|&(number, _)| {
            let finding = format!("f.txt:{number}: a Basic login");
            !named.iter().any(|said| said.ends_with(&finding))
        })
        .map(|(_, line)| line)
        .take(12)
        .collect();
    assert!(passed.is_empty(), "these logins pass: {passed:#?}");
    Ok(())
}

/// An agent makes files whose names are line breaks and fake `path:number` pairs,
/// holding binary junk and no final newline. One misread record would swallow or
/// invent every finding after it.
#[test]
fn hostile_names_and_bytes_never_swallow_the_findings_after_them() -> TestResult {
    let value = "Xy12".repeat(9);
    let token = format!("ghp_{value}");
    let text = format!("{token}\0\0tail\r\nclean\n\0{token}\r{token}\n{token}");
    let names = [
        ("\n", "\\n"),
        ("\n\n7", "\\n\\n7"),
        ("a\n1\nb", "a\\n1\\nb"),
        ("c:1: a GitHub token; d", "c:1: a GitHub token; d"),
        ("zz-last", "zz-last"),
    ];
    let files = names.map(|(name, _)| (name, text.clone()));
    let scratch = repository("secrets-records", &files)?;
    let (code, said) = judge(scratch.path(), &[])?;
    assert_eq!(code, Some(1), "{said}");
    for (name, shown) in names {
        for number in [1, 3, 4] {
            let finding = format!("{shown}:{number}: a GitHub token");
            assert!(said.contains(&finding), "{name:?}:{number}: {said}");
        }
        assert!(!said.contains(&format!("{shown}:2: ")), "{said}");
    }
    assert!(!said.contains(&value), "{said}");
    Ok(())
}
