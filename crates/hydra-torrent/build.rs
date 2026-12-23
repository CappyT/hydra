//! Links the libtorrent bridge and copies its shared library next to the
//! binaries. Linux: bridge/build, from tools/package/build-torrent-bridge.sh.
//! Windows: the committed bridge/prebuilt.
use std::path::PathBuf;

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let prebuilt = manifest.join("bridge/prebuilt");
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let (lib_dir, shared) = match target_os.as_str() {
        "windows" => (
            prebuilt.join("x64-windows-static/lib"),
            prebuilt.join("x64-windows-static/bin/hydra_torrent_bridge.dll"),
        ),
        "linux" => (
            manifest.join("bridge/build/x64-linux/lib"),
            manifest.join("bridge/build/x64-linux/lib/libhydra_torrent_bridge.so"),
        ),
        other => panic!("no prebuilt torrent bridge for {other}"),
    };
    println!("cargo:rustc-link-search=native={}", lib_dir.display());
    println!("cargo:rerun-if-changed={}", shared.display());
    // Only a warning: `cargo check` and clippy need no library.
    if target_os == "linux" && !shared.exists() {
        println!(
            "cargo:warning=the torrent bridge is missing, linking will fail: run tools/package/build-torrent-bridge.sh"
        );
    }
    if target_os == "linux" {
        println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN");
    }
    // target/<profile>: the parent of OUT_DIR's `build` folder, in both
    // layouts (target/<profile>/build/<pkg>-<hash>/out and
    // target/<profile>/build/<pkg>/<hash>/out).
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let build_dir = out
        .ancestors()
        .find(|dir| dir.file_name().is_some_and(|name| name == "build"));
    if let Some(profile_dir) = build_dir.and_then(|dir| dir.parent()) {
        let name = shared.file_name().unwrap();
        for dir in [profile_dir.to_path_buf(), profile_dir.join("deps")] {
            let _ = std::fs::copy(&shared, dir.join(name));
        }
    }
}
