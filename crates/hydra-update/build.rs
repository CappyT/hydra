// The updater's keys are build-time configuration, like hydra-core's API URLs:
// from the environment, else from the repository's `.env`.
// Both empty means no key: the updater stays off.

use std::path::Path;

include!("../../tools/build-support/dotenv.rs");

const KEYS: &[&str] = &[
    // base64 Ed25519 public keys (tools/release/new-keys.sh); every update must
    // be signed by one of them
    "HYDRA_UPDATE_PUBLIC_KEY",
    // the key that signs the release that replaces a lost or leaked main key
    "HYDRA_UPDATE_SPARE_PUBLIC_KEY",
];

fn main() {
    emit_build_env(Path::new(env!("CARGO_MANIFEST_DIR")), KEYS);
}
