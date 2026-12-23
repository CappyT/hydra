fn main() {
    // the release has the libraries of FFmpeg in a folder beside the program
    println!("cargo:rustc-link-arg-bins=-Wl,-rpath,$ORIGIN/lib:/opt/hydra-ffmpeg/lib");
    println!("cargo:rerun-if-changed=build.rs");
}
