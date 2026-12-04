//! Build provenance without wall-clock timestamps or network access.
use std::{env, path::PathBuf, process::Command};

fn git(root: &std::path::Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn valid_revision(value: &str) -> bool {
    let sha = value.strip_suffix("-dirty").unwrap_or(value);
    value == "unknown"
        || ((7..=40).contains(&sha.len()) && sha.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn main() {
    println!("cargo:rerun-if-env-changed=VANE_BUILD_REVISION");
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default()).join("../..");
    for path in [
        "crates",
        "Cargo.toml",
        "Cargo.lock",
        "web/src",
        "web/dist",
        "web/package.json",
        "web/package-lock.json",
        "Dockerfile",
        "docs",
        "docker-compose.yml",
        ".env.example",
        "README.md",
    ] {
        let path = root.join(path);
        if path.exists() {
            println!("cargo:rerun-if-changed={}", path.display());
        }
    }
    for path in ["HEAD", "index", "packed-refs", "refs"] {
        if let Some(path) = git(&root, &["rev-parse", "--git-path", path]) {
            let path = PathBuf::from(path);
            let path = if path.is_absolute() {
                path
            } else {
                root.join(path)
            };
            if path.exists() {
                println!("cargo:rerun-if-changed={}", path.display());
            }
        }
    }
    let revision = match env::var("VANE_BUILD_REVISION") {
        Ok(value) if valid_revision(&value) => value,
        Ok(_) => {
            // Never echo an invalid override: it could contain a secret.
            println!("cargo:warning=invalid VANE_BUILD_REVISION; reporting unknown");
            "unknown".into()
        }
        Err(_) => git(&root, &["rev-parse", "HEAD"])
            .filter(|s| valid_revision(s))
            .map(|mut sha| {
                if git(
                    &root,
                    &["status", "--porcelain", "--untracked-files=normal"],
                )
                .is_none_or(|s| !s.is_empty())
                {
                    sha.push_str("-dirty");
                }
                sha
            })
            .unwrap_or_else(|| "unknown".into()),
    };
    println!("cargo:rustc-env=VANE_BUILD_REVISION={revision}");
}
