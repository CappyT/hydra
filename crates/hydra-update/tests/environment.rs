//! Alone in its file: it changes the environment of its process.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use hydra_update::Config;

#[test]
fn the_environment_changes_neither_feed_nor_key() {
    let before = Config::built().unwrap();
    let foreign = STANDARD.encode([7; 32]);
    let variables = [
        ("HYDRA_UPDATE_FEED_URL", "http://127.0.0.1:9"),
        ("HYDRA_UPDATE_RELEASES_URL", "http://127.0.0.1:9"),
        ("HYDRA_UPDATE_RELEASES_FEED", "http://127.0.0.1:9"),
        ("HYDRA_UPDATE_PUBLIC_KEY", foreign.as_str()),
        ("HYDRA_UPDATE_SPARE_PUBLIC_KEY", foreign.as_str()),
    ];
    for (name, value) in variables {
        // SAFETY: the only test of this process, so no other thread reads them.
        unsafe { std::env::set_var(name, value) };
    }
    let after = Config::built().unwrap();
    assert_eq!(after.feed_url.as_deref(), Some(hydra_update::FEED_URL));
    assert_eq!(after.public_keys, before.public_keys);
    assert_eq!(after.releases_feed, None);
}
