//! Current workspace DAG guard (AGENTS.md §2, docs/architecture.md).
//!
//! Runs `cargo metadata --no-deps` and asserts that every member crate depends
//! only on the internal crates the architecture allows, so a reverse or
//! cross-layer dependency fails `cargo test --workspace` before review.

use std::{
    collections::BTreeMap,
    error::Error,
    path::{Path, PathBuf},
    process::Command,
};

use serde::Deserialize;

/// Allowed internal (path) dependencies per member, mirroring AGENTS.md §2.
const EXPECTED_DAG: &[(&str, &[&str])] = &[
    ("vane-ai", &["vane-core", "vane-organizer"]),
    ("vane-alerts", &["vane-core", "vane-db", "vane-jobs"]),
    ("vane-cli", &["vane-core", "vane-library"]),
    ("vane-core", &[]),
    ("vane-drivers", &["vane-cloud", "vane-core"]),
    ("vane-cloud", &["vane-core", "vane-jobs"]),
    ("vane-jobs", &[]),
    ("vane-media", &["vane-core", "vane-library"]),
    ("vane-organizer", &["vane-cloud", "vane-core"]),
    ("vane-library", &["vane-cloud", "vane-core", "vane-jobs"]),
    (
        "vane-db",
        &[
            "vane-cloud",
            "vane-core",
            "vane-library",
            "vane-media",
            "vane-organizer",
        ],
    ),
    ("vane-proxy", &["vane-core", "vane-media"]),
    (
        "vane-library-adapter",
        &[
            "vane-cloud",
            "vane-core",
            "vane-db",
            "vane-drivers",
            "vane-jobs",
            "vane-library",
        ],
    ),
    (
        "vane-server",
        &[
            "vane-ai",
            "vane-alerts",
            "vane-cli",
            "vane-cloud",
            "vane-core",
            "vane-db",
            "vane-drivers",
            "vane-jobs",
            "vane-library",
            "vane-library-adapter",
            "vane-media",
            "vane-organizer",
            "vane-proxy",
        ],
    ),
];

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    #[serde(default)]
    dependencies: Vec<Dependency>,
}

#[derive(Deserialize)]
struct Dependency {
    name: String,
    /// Present only for path dependencies, i.e. workspace members.
    path: Option<String>,
}

/// `crates/<member>` → workspace root. Falls back to the current directory when
/// `CARGO_MANIFEST_DIR` is not set (e.g. the test binary is executed directly).
fn workspace_root() -> PathBuf {
    let manifest_dir = std::env::var_os("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf);
    root.unwrap_or(manifest_dir)
}

/// Collect the sorted internal dependency list of every workspace member.
fn load_internal_deps() -> Result<BTreeMap<String, Vec<String>>, Box<dyn Error>> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = Command::new(cargo)
        .args(["metadata", "--format-version", "1", "--no-deps"])
        .current_dir(workspace_root())
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "cargo metadata failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    let metadata: Metadata = serde_json::from_slice(&output.stdout)?;

    Ok(metadata
        .packages
        .into_iter()
        .map(|pkg| {
            // A crate may dev-depend on itself to toggle a `test-hooks` feature
            // for its integration tests; that is not an edge in the DAG.
            let self_name = pkg.name.clone();
            let mut deps: Vec<String> = pkg
                .dependencies
                .into_iter()
                .filter(|dep| dep.path.is_some() && dep.name != self_name)
                .map(|dep| dep.name)
                .collect();
            deps.sort_unstable();
            deps.dedup();
            (pkg.name, deps)
        })
        .collect())
}

#[test]
fn workspace_members_follow_the_declared_dag() {
    let actual = load_internal_deps().expect("cargo metadata must succeed");

    let expected: BTreeMap<&str, Vec<&str>> = EXPECTED_DAG
        .iter()
        .map(|(name, deps)| (*name, deps.to_vec()))
        .collect();

    assert_eq!(
        actual.len(),
        EXPECTED_DAG.len(),
        "workspace must match the reviewed dependency boundaries, found: {actual:?}"
    );

    for (name, allowed) in &expected {
        let got = actual
            .get(*name)
            .unwrap_or_else(|| panic!("crate `{name}` is missing from the workspace"));
        assert_eq!(
            got, allowed,
            "crate `{name}` violates the dependency DAG (AGENTS.md §2)"
        );
    }
}
