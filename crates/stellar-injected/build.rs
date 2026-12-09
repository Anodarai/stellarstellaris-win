// build.rs : the git hash the DLL logs at start (STELLAR_GIT_HASH), as the C++ build's kGitHash.
use std::process::Command;

fn main() {
    let hash = Command::new("git")
        .args(["rev-parse", "--short=10", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=STELLAR_GIT_HASH={hash}");
    println!("cargo:rerun-if-changed=../../.git/HEAD");
}
