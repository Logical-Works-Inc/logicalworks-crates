//! The Rust release job against a Windows checkout, a rebuilt image, a registry
//! that answers 502 once, and a channel file in an order nobody expected.

use std::fs;

use crate::ci_two_speed::step_body;
use crate::sim::Rng;
use crate::sim_rust_release_bump::{HERE, read_step};
use crate::sim_rust_release_bump_hostile::{bump_to, files, pinned_tree, releases};
use crate::toolchain_box::{Scratch, TestResult, read};

#[test]
fn sim_a_cut_bump_retried_after_the_image_was_rebuilt_leaves_one_image() -> TestResult {
    // The write of the Dockerfile fails. Debian rebuilds `rust:<new>-trixie` overnight,
    // and the agent retries with the digest it reads today. One image, or a refusal.
    let (old, new) = releases()?;
    let (tree, _) = pinned_tree("stories-rebuilt", &old)?;
    let jam = tree.root.join(".github/ci-image/Dockerfile.lgwks-scratch");
    fs::create_dir(&jam)?;
    assert_eq!(bump_to(&tree.root, &new, 'a')?, Some(2));
    fs::remove_dir(&jam)?;
    let again = bump_to(&tree.root, &new, 'b')?;
    let named = format!("rust:{new}-trixie@sha256:");
    let mut images = Vec::new();
    for (rel, bytes) in files(&tree.root)? {
        let text = String::from_utf8(bytes)?;
        for (at, _) in text.match_indices(&named) {
            let digest: String = text.chars().skip(at + named.len()).take(8).collect();
            images.push((rel.clone(), digest));
        }
    }
    let one = images.iter().all(|image| image.1 == "bbbbbbbb");
    assert!(
        again == Some(2) || (again == Some(0) && one && images.len() >= 2),
        "the retry exits {again:?} over two images of one release: {images:?}"
    );
    tree.finish()
}

#[test]
fn sim_a_windows_checkout_moves_every_pin_or_none() -> TestResult {
    // No .gitattributes: a clone with core.autocrlf on has CRLF in every file.
    let (old, new) = releases()?;
    let (tree, _) = pinned_tree("stories-crlf", &old)?;
    for (rel, bytes) in files(&tree.root)? {
        let text = String::from_utf8(bytes)?.replace("\r\n", "\n");
        fs::write(tree.root.join(rel), text.replace('\n', "\r\n"))?;
    }
    let before = files(&tree.root)?;
    let code = bump_to(&tree.root, &new, 'a')?;
    let after = files(&tree.root)?;
    let mut left = Vec::new();
    for (rel, bytes) in &after {
        if String::from_utf8(bytes.clone())?.contains(&old) {
            left.push(rel);
        }
    }
    assert!(
        (code == Some(2) && after == before) || (code == Some(0) && left.is_empty()),
        "exit {code:?}, still on {old}: {left:?}"
    );
    tree.finish()
}

#[test]
fn sim_a_502_on_opening_the_pull_request_is_healed_the_next_day() -> TestResult {
    // The push lands, `gh pr create` meets a 502. Tomorrow's fresh runner writes the
    // same bump again. With no person and no agent, it must still end up queued.
    let scratch = Scratch::new("rust-release-502")?;
    scratch.logging_bin(
        "gh",
        "case \"$1 $2\" in\n'api '*) echo none ;;\n'pr create') [ -e ../up ] || exit 1; echo https://github.test/pull/7 ;;\nesac\n",
    )?;
    let quiet = [
        ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_AUTHOR_NAME", "seed"),
        ("GIT_AUTHOR_EMAIL", "seed@test.invalid"),
        ("GIT_COMMITTER_NAME", "seed"),
        ("GIT_COMMITTER_EMAIL", "seed@test.invalid"),
    ];
    let seeded = scratch.run(
        "set -e\ngit init -q --bare -b main origin.git\ngit clone -q origin.git seed\ncd seed\necho old > pin\ngit add pin\ngit commit -qm seed\ngit push -q origin HEAD:main\n",
        &quiet,
    )?;
    assert_eq!(seeded.code, Some(0), "{}", seeded.stderr);
    let step = step_body(
        &read(".github/workflows/rust-release.yml")?,
        "Open the pull request and queue it",
    )?;
    let day = |name: &str, date: &str| {
        let body = format!(
            "git clone -q origin.git {name}\ncd {name}\necho new > pin\ngit add pin\n{step}"
        );
        let mut env = quiet.to_vec();
        env.extend(HERE);
        env.extend([
            ("GH_TOKEN", "token"),
            ("GIT_AUTHOR_DATE", date),
            ("GIT_COMMITTER_DATE", date),
        ]);
        scratch.run(&body, &env)
    };
    let first = day("monday", "1800000000 +0000")?;
    assert_eq!(first.code, Some(1), "{}", first.stderr);
    scratch.put("up", "")?;
    let second = day("tuesday", "1800086400 +0000")?;
    let queued = second.with_head("gh", &["pr", "merge"]).len();
    assert!(
        second.code == Some(0) && queued == 1,
        "the next day exits {:?} with {queued} merge requests: {}",
        second.code,
        second.stderr
    );
    scratch.finish()
}

#[test]
fn sim_the_release_is_read_from_its_own_table_in_any_order() -> TestResult {
    // The real channel file lists hundreds of tables, many with a `version` of their
    // own, in an order rustup may change any day.
    let decoys = [
        "pkg.cargo",
        "pkg.rust-std",
        "pkg.rust-docs",
        "pkg.rustc",
        "pkg.rust.target.x86_64-unknown-linux-gnu",
        "pkg.rust-src",
    ];
    let digest = format!("sha256:{}", "d".repeat(64));
    for seed in 0..40_u64 {
        let mut rng = Rng::new(seed);
        let mut tables: Vec<String> = decoys
            .iter()
            .map(|name| {
                let minor = rng.between(1, 99);
                format!("[{name}]\nversion = \"9.{minor}.0 (dead 2026-01-01)\"\n")
            })
            .collect();
        let real = format!("1.999.{}", rng.between(0, 9));
        let at = usize::try_from(rng.between(0, 6))?;
        tables.insert(
            at,
            format!("[pkg.rust]\nversion = \"{real} (beef 2026-01-01)\"\n"),
        );
        let ran = read_step(
            "rust-release-order",
            &tables.concat(),
            &format!("echo {digest}\n"),
        )?;
        assert_eq!(
            ran.output,
            format!("version={real}\ndigest={digest}\n"),
            "seed {seed}: {}",
            ran.stderr
        );
    }
    Ok(())
}
