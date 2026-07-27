//! End-to-end smoke tests.
//!
//! Each `tests/cases/<name>.frey` program is compiled with the `frey` binary
//! (provided to integration tests via `CARGO_BIN_EXE_frey`), run, and its
//! stdout compared against the golden `tests/cases/<name>.out`. A case passes
//! only if it compiles, exits 0, and reproduces its golden output.
//!
//! Adding a case: drop `<name>.frey` + `<name>.out` in `tests/cases/` and add
//! a `smoke!(<name>);` line below (the identifier must match the file stem).
//! Regenerate a golden file with:
//!     frey tests/cases/<name>.frey -o out.exe && ./out.exe > tests/cases/<name>.out

use std::path::{Path, PathBuf};
use std::process::Command;

/// Absolute path to the freshly-built `frey` compiler under test.
const FREY: &str = env!("CARGO_BIN_EXE_frey");

fn cases_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("cases")
}

/// Normalize line endings so golden files (stored with `\n`) compare equal to
/// program output, which may be `\r\n` on Windows under C stdio text mode.
fn normalize(s: &[u8]) -> String {
    String::from_utf8_lossy(s).replace("\r\n", "\n")
}

/// Compile `<name>.frey`, run it, and diff stdout against `<name>.out`.
fn run_case(name: &str) -> Result<(), String> {
    let src = cases_dir().join(format!("{name}.frey"));
    let golden = cases_dir().join(format!("{name}.out"));

    let mut exe = std::env::temp_dir();
    exe.push(format!("frey_smoke_{name}{}", std::env::consts::EXE_SUFFIX));

    // --- compile ---
    let compiled = Command::new(FREY)
        .arg(&src)
        .arg("-o")
        .arg(&exe)
        .output()
        .map_err(|e| format!("could not spawn frey ({FREY}): {e}"))?;
    if !compiled.status.success() {
        return Err(format!(
            "compilation failed (exit {:?})\nstdout:\n{}\nstderr:\n{}",
            compiled.status.code(),
            normalize(&compiled.stdout),
            normalize(&compiled.stderr),
        ));
    }

    // --- run ---
    let ran = Command::new(&exe)
        .output()
        .map_err(|e| format!("could not run compiled program: {e}"))?;
    let _ = std::fs::remove_file(&exe);

    if !ran.status.success() {
        return Err(format!(
            "program exited with {:?}\nstdout:\n{}\nstderr:\n{}",
            ran.status.code(),
            normalize(&ran.stdout),
            normalize(&ran.stderr),
        ));
    }

    // --- compare ---
    let actual = normalize(&ran.stdout);
    let expected = std::fs::read_to_string(&golden)
        .map_err(|e| format!("missing golden file {}: {e}", golden.display()))?
        .replace("\r\n", "\n");

    if actual != expected {
        return Err(format!(
            "stdout did not match {}\n--- expected ---\n{expected}--- actual ---\n{actual}",
            golden.display()
        ));
    }
    Ok(())
}

/// Declares one `#[test]` per case so `cargo test <name>` runs it in isolation.
macro_rules! smoke {
    ($name:ident) => {
        #[test]
        fn $name() {
            if let Err(e) = run_case(stringify!($name)) {
                panic!("{e}");
            }
        }
    };
}

smoke!(arithmetic);
smoke!(comparisons);
smoke!(casts);
smoke!(structs);
smoke!(enums_match);
smoke!(control_flow);
smoke!(functions);
smoke!(closures_iter);
smoke!(defer);
smoke!(arrays_tuples);
smoke!(pointers);
smoke!(collections);
smoke!(comptime);
smoke!(shadowing);
smoke!(strings);
smoke!(compound_assign);
smoke!(for_loop);
smoke!(string_format);
smoke!(hex_escape);
smoke!(forward_generic);

/// Guards against a `.frey` case being added without a matching `smoke!` line:
/// every `tests/cases/*.frey` must have a golden `.out` sibling, and the count
/// of declared cases must equal the number of `.frey` files.
#[test]
fn every_case_is_registered() {
    let declared = [
        "arithmetic",
        "comparisons",
        "casts",
        "structs",
        "enums_match",
        "control_flow",
        "functions",
        "closures_iter",
        "defer",
        "arrays_tuples",
        "pointers",
        "collections",
        "comptime",
        "shadowing",
        "strings",
        "compound_assign",
        "for_loop",
        "string_format",
        "hex_escape",
        "forward_generic",
    ];

    let mut on_disk: Vec<String> = std::fs::read_dir(cases_dir())
        .expect("tests/cases must exist")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "frey"))
        .map(|p| p.file_stem().unwrap().to_string_lossy().into_owned())
        .collect();
    on_disk.sort();

    let mut declared_sorted = declared.map(str::to_owned).to_vec();
    declared_sorted.sort();

    assert_eq!(
        declared_sorted, on_disk,
        "tests/cases/*.frey files and the smoke!(...) declarations are out of sync \
         (add a smoke!(name) line for any new case, or remove the stale file)"
    );

    for name in declared {
        let golden = cases_dir().join(format!("{name}.out"));
        assert!(
            golden.exists(),
            "missing golden output file: {}",
            golden.display()
        );
    }
}
