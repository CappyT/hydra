//! GoFile's obfuscated script in QuickJS. On Linux this file is a module of
//! `hydra-helper`: an engine in C that runs remote code has no place in the
//! launcher process.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::json;

/// Runs GoFile's generator with probe values and reads the secret from what
/// it hashes.
pub fn extract_website_token_secret(script: &str) -> Result<String, String> {
    use rquickjs::{Context as JsContext, Runtime};
    const PROBE_UA: &str = "HydraGofileUserAgent";
    const PROBE_LANGUAGE: &str = "HydraGofileLanguage";
    const PROBE_TOKEN: &str = "HydraGofileToken";
    let fail = |m: &str| m.to_string();
    let runtime = Runtime::new().map_err(|e| e.to_string())?;
    runtime.set_memory_limit(64 * 1024 * 1024);
    runtime.set_max_stack_size(1024 * 1024);
    // at most a second per call
    let deadline = std::sync::Arc::new(Mutex::new(Instant::now() + Duration::from_millis(1000)));
    let watch = deadline.clone();
    runtime.set_interrupt_handler(Some(Box::new(move || {
        Instant::now() > *watch.lock().unwrap_or_else(|e| e.into_inner())
    })));
    let context = JsContext::full(&runtime).map_err(|e| e.to_string())?;
    let prelude = format!(
        r#"var navigator = {{ userAgent: {ua}, language: {lang} }};
var appdata = {{}};
var console = {{ error: function () {{}}, log: function () {{}}, warn: function () {{}} }};
var window = {{ location: {{ hostname: "gofile.io", search: "" }}, navigator: navigator }};"#,
        ua = json!(PROBE_UA),
        lang = json!(PROBE_LANGUAGE),
    );
    let raw = context.with(|ctx| -> Result<String, String> {
        let js = |e: rquickjs::Error| {
            let detail = ctx
                .catch()
                .as_exception()
                .and_then(|x| x.message())
                .unwrap_or_default();
            format!("Gofile WT script failed: {e} {detail}")
        };
        ctx.eval::<(), _>(prelude.as_str()).map_err(js)?;
        ctx.eval::<(), _>(script).map_err(js)?;
        let is_function: bool = ctx.eval("typeof generateWT === 'function'").map_err(js)?;
        if !is_function {
            return Err(fail("Gofile WT generator was not found"));
        }
        *deadline.lock().unwrap_or_else(|e| e.into_inner()) =
            Instant::now() + Duration::from_millis(1000);
        ctx.eval::<(), _>(
            r#"var __hydraRawHashInput;
_sha256 = function (input) { __hydraRawHashInput = String(input); return "0".repeat(64); };"#,
        )
        .map_err(js)?;
        ctx.eval::<rquickjs::Value, _>(format!("generateWT({})", json!(PROBE_TOKEN)))
            .map_err(js)?;
        let raw: Option<String> = ctx
            .eval("typeof __hydraRawHashInput === 'string' ? __hydraRawHashInput : null")
            .map_err(js)?;
        raw.ok_or_else(|| fail("Gofile WT generator did not hash any input"))
    })?;
    let prefix = format!("{PROBE_UA}::{PROBE_LANGUAGE}::{PROBE_TOKEN}::");
    let Some(rest) = raw.strip_prefix(&prefix) else {
        return Err(fail("Gofile WT generator format is unsupported"));
    };
    // `${timeSlot}::${secret}`: everything after the time slot.
    let mut parts = rest.split("::");
    parts.next();
    let secret = parts.collect::<Vec<_>>().join("::").trim().to_string();
    if secret.is_empty() {
        return Err(fail("Gofile WT secret was empty"));
    }
    Ok(secret)
}
