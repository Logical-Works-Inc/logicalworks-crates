//! Where this crate has the compiler refuse `unsafe`, held in place: the head of
//! `src/lib.rs`, and each test and example.

use std::path::{Path, PathBuf};
use std::process::Command;

type Outcome = Result<(), Box<dyn std::error::Error>>;

/// This crate's own folder.
fn crate_dir() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// A crate planted under the test's own `TMPDIR`, removed when dropped.
struct Planted(PathBuf);

impl Planted {
    fn new(name: &str) -> std::io::Result<Self> {
        let dir = std::env::temp_dir().join(format!("lwc-refusal-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        Ok(Self(dir))
    }

    /// Whether `tool` takes `lib` under the refusals at the head of the shipped
    /// `src/lib.rs`, and what it said.
    fn takes(&self, tool: &str, flags: &[&str], lib: &str) -> std::io::Result<(bool, String)> {
        let refusals: String = std::fs::read_to_string(crate_dir().join("src/lib.rs"))?
            .lines()
            .filter(|line| line.starts_with("#![") && line.contains("forbid(unsafe_code)"))
            .map(|line| format!("{line}\n"))
            .collect();
        std::fs::write(self.0.join("lib.rs"), format!("{refusals}{lib}"))?;
        let ran = Command::new(tool)
            .current_dir(&self.0)
            .args(["--edition=2024", "--crate-name=probe", "--crate-type=lib"])
            .args(flags)
            .arg("lib.rs")
            .output()?;
        let printed = [ran.stdout, ran.stderr].concat();
        let said = String::from_utf8_lossy(&printed);
        Ok((ran.status.success(), said.replace('-', "_")))
    }
}

impl Drop for Planted {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.0) {
            assert!(std::thread::panicking(), "the planted crate stays: {error}");
        }
    }
}

/// A doc example is code `cargo test` compiles and runs, and no spelling of one may
/// hold `unsafe`: not in any fence, under an `allow`, as `no_run`, or in an older edition.
#[test]
fn no_doc_example_holds_unsafe() -> Outcome {
    let planted = Planted::new("doc")?;
    let fenced =
        |tag: &str, body: &str| format!("/// ```{tag}\n/// {body}\n/// ```\npub fn f() {{}}\n");
    for example in [
        fenced("", "unsafe {}"),
        fenced("", "#![allow(unsafe_code)] unsafe {}"),
        fenced("", "#[allow(unsafe_code)] fn g() { unsafe {} }"),
        fenced("no_run", "unsafe {}"),
        fenced("edition2021", "#[no_mangle] pub fn exported() {}"),
        "/// ~~~rust\n/// unsafe {}\n/// ~~~\npub fn f() {}\n".to_owned(),
        "/// Example:\n///\n///     unsafe {}\npub fn f() {}\n".to_owned(),
        "pub mod m {\n//! ```\n//! unsafe {}\n//! ```\n}\n".to_owned(),
    ] {
        let (taken, said) = planted.takes("rustdoc", &["--test"], &example)?;
        assert!(!taken && said.contains("unsafe_code"), "{example} {said}");
    }
    let (taken, said) = planted.takes("rustdoc", &["--test"], &fenced("", "let _ = 1;"))?;
    assert!(taken, "a safe example is refused: {said}");
    Ok(())
}

/// Linux builds none of the admitted modules, so there the library refuses `unsafe` whole,
/// also from a macro whose own file says nothing of it.
#[cfg(target_os = "linux")]
#[test]
fn the_library_on_linux_holds_no_unsafe() -> Outcome {
    let planted = Planted::new("linux")?;
    for lib in [
        "macro_rules! lent { () => { pub fn f() { unsafe {} } } }\nlent!();\n",
        "#[allow(unsafe_code)]\npub fn f() { unsafe {} }\n",
        "#[unsafe(no_mangle)]\npub fn f() {}\n",
    ] {
        let (taken, said) = planted.takes("rustc", &["--emit=metadata"], lib)?;
        assert!(!taken && said.contains("unsafe_code"), "{lib} {said}");
    }
    let (taken, said) = planted.takes("rustc", &["--emit=metadata"], "pub fn f() {}\n")?;
    assert!(taken, "a safe library is refused: {said}");
    Ok(())
}

/// A test or example is a crate of its own, which the refusals of `src/lib.rs` never
/// reach, so the first line of code of each one forbids `unsafe` for the whole of it.
#[test]
fn every_test_and_example_forbids_unsafe() -> Outcome {
    let mut roots = Vec::new();
    for folder in ["tests", "examples"] {
        for entry in std::fs::read_dir(crate_dir().join(folder))? {
            let path = entry?.path();
            let nested = path.join("main.rs");
            if nested.is_file() {
                roots.push(nested);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                roots.push(path);
            }
        }
    }
    assert!(roots.len() > 8, "the roots were walked: {roots:?}");
    for root in roots {
        let text = std::fs::read_to_string(&root)?;
        let first = text
            .lines()
            .find(|line| !line.is_empty() && !line.starts_with("//"));
        assert_eq!(first, Some("#![forbid(unsafe_code)]"), "{}", root.display());
    }
    Ok(())
}
