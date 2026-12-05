//! Enforces the 1000-line limit per source file (clippy's `too_many_lines` covers functions).

use std::path::{Path, PathBuf};

const LIMIT: usize = 1000;

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn no_source_file_exceeds_limit() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = vec![root.join("build.rs")];
    rust_files(&root.join("src"), &mut files);
    rust_files(&root.join("tests"), &mut files);
    assert!(files.len() > 5, "source files not found: {files:?}");

    let over: Vec<String> = files
        .iter()
        .filter_map(|path| {
            let lines = std::fs::read_to_string(path).unwrap().lines().count();
            (lines > LIMIT).then(|| format!("{} - {lines} lines (limit {LIMIT})", path.display()))
        })
        .collect();
    assert!(
        over.is_empty(),
        "files over the size limit:\n{}",
        over.join("\n")
    );
}
