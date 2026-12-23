//! clippy ignores a wrong path in `clippy.toml` without a message. Each function
//! here expects the lint: with `-D warnings` the check fails when one of them
//! does not trigger it.

#![cfg(target_os = "linux")]
#![deny(unfulfilled_lint_expectations)]

use std::io::Result;
use std::os::unix::process::CommandExt;
use std::process::Command;

#[expect(clippy::disallowed_methods)]
pub fn std_spawn() -> Result<std::process::Child> {
    Command::new("x").spawn()
}

#[expect(clippy::disallowed_methods)]
pub fn std_output() -> Result<std::process::Output> {
    Command::new("x").output()
}

#[expect(clippy::disallowed_methods)]
pub fn std_status() -> Result<std::process::ExitStatus> {
    Command::new("x").status()
}

#[expect(clippy::disallowed_methods)]
pub fn std_exec() -> std::io::Error {
    Command::new("x").exec()
}

#[expect(clippy::disallowed_methods)]
pub fn tokio_spawn() -> Result<tokio::process::Child> {
    tokio::process::Command::new("x").spawn()
}

#[expect(clippy::disallowed_methods)]
pub async fn tokio_output() -> Result<std::process::Output> {
    tokio::process::Command::new("x").output().await
}

#[expect(clippy::disallowed_methods)]
pub async fn tokio_status() -> Result<std::process::ExitStatus> {
    tokio::process::Command::new("x").status().await
}

#[expect(clippy::disallowed_methods)]
pub fn desktop(cx: &gpui::App) {
    cx.open_url("x");
}
