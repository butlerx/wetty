//! Takes the version from package.json, and checks that there is a built
//! browser client to embed.

use std::path::Path;

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let package = root.join("package.json");
    println!("cargo::rerun-if-changed={}", package.display());
    let version = std::fs::read(&package)
        .ok()
        .and_then(|json| serde_json::from_slice::<serde_json::Value>(&json).ok())
        .and_then(|json| Some(json.get("version")?.as_str()?.to_owned()))
        .expect("package.json at the repository root has a version");
    println!("cargo::rustc-env=WETTY_VERSION={version}");

    // Only release builds embed the client; debug builds read it from build/
    // when asked for a file, so they work without one.
    if std::env::var("PROFILE").is_ok_and(|profile| profile == "release") {
        let build = root.join("build");
        println!("cargo::rerun-if-changed={}", build.join("client").display());
        println!("cargo::rerun-if-changed={}", build.join("sw.js").display());
        for file in ["client/wetty.js", "client/wetty.css", "sw.js"] {
            assert!(
                build.join(file).is_file(),
                "build/{file} is missing: build the browser client first, with `mise run build:js`"
            );
        }
    }
}
