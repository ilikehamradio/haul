//! Records which commit Haul is built from, for the self-update check
//! (see `selfupdate.rs`). Empty when it cannot be told (e.g. a source
//! tarball): the check is then skipped.

use std::path::Path;
use std::process::Command;

fn git(root: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git").arg("-C").arg(root).args(args).output().ok()?;
    let s = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (out.status.success() && !s.is_empty()).then_some(s)
}

fn main() {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let root = Path::new(&manifest).join("../..").canonicalize().unwrap_or_else(|_| Path::new(&manifest).join("../.."));

    // The checkout's commit; in CI containers git may refuse the checkout
    // (owned by another user), so fall back to the commit CI reports.
    let commit = git(&root, &["rev-parse", "HEAD"])
        .or_else(|| std::env::var("GITHUB_SHA").ok().filter(|s| !s.is_empty()))
        .unwrap_or_default();
    println!("cargo:rustc-env=HAUL_COMMIT={commit}");
    // Built by CI (packages, AppImage) or from a local checkout (install.sh).
    let ci = std::env::var("GITHUB_ACTIONS").is_ok_and(|v| v == "true");
    println!("cargo:rustc-env=HAUL_BUILT_BY_CI={}", if ci { "1" } else { "" });
    // Haul updates itself by building a fresh clone in a temp dir; that
    // build must still point at the checkout it belongs to.
    let source_dir = std::env::var("HAUL_SOURCE_DIR").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| root.display().to_string());
    println!("cargo:rustc-env=HAUL_SOURCE_DIR={source_dir}");

    // Rebuild when the checked-out commit changes. Only existing paths: a
    // missing one would make cargo rerun this on every build.
    let watch = |p: std::path::PathBuf| {
        if p.exists() {
            println!("cargo:rerun-if-changed={}", p.display());
        }
    };
    if let Some(dir) = git(&root, &["rev-parse", "--absolute-git-dir"]) {
        watch(Path::new(&dir).join("HEAD"));
    }
    if let Some(common) = git(&root, &["rev-parse", "--path-format=absolute", "--git-common-dir"]) {
        watch(Path::new(&common).join("refs/heads"));
        watch(Path::new(&common).join("packed-refs"));
    }
    println!("cargo:rerun-if-env-changed=GITHUB_SHA");
    println!("cargo:rerun-if-env-changed=GITHUB_ACTIONS");
    println!("cargo:rerun-if-env-changed=HAUL_SOURCE_DIR");
    println!("cargo:rerun-if-changed=build.rs");
}
