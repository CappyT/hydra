//! RetroAchievements without a Hydra account: the user name and the Web API key
//! are stored in the preferences, and RetroAchievements itself checks them.

use reqwest::StatusCode;
use reqwest::blocking::Client;
use serde_json::{Map, Value, json};

pub use crate::ra_sync::{RA_API, client};

const KEY: &str = "retroAchievementsWebApiKey";
const USERNAME: &str = "retroAchievementsUsername";

/// The integration, in the shape of the Hydra API.
pub fn integration(preferences: &Map<String, Value>) -> Value {
    let text = |key: &str| preferences.get(key).and_then(Value::as_str);
    match (text(USERNAME), text(KEY)) {
        (Some(username), Some(key)) if !username.is_empty() && !key.is_empty() => json!({
            "connected": true,
            "username": username,
            "retroAchievementsAccountStatus": "active",
        }),
        _ => json!({ "connected": false }),
    }
}

/// The preferences to store when RetroAchievements accepts the key, else the
/// error code of the Hydra API (`hydra_core::integrations::ra_error_key`).
pub fn connect(
    http: &Client,
    base: &str,
    username: &str,
    key: &str,
) -> Result<Map<String, Value>, &'static str> {
    let (username, key) = (username.trim(), key.trim());
    if username.is_empty() || key.is_empty() {
        return Err("profile/retroachievements-missing-credentials");
    }
    // a failed request says nothing about the key
    let failed = |error: reqwest::Error| {
        // the URL carries the key
        let error = error.without_url();
        log::error!("RetroAchievements key check: {error}");
        "retroachievements-validation-failed"
    };
    let invalid = "profile/retroachievements-invalid-web-api-key";
    let url = reqwest::Url::parse_with_params(
        &format!("{base}/API_GetUserProfile.php"),
        [("u", username), ("y", key)],
    )
    .map_err(|_| "retroachievements-validation-failed")?;
    let answer = http.get(url).send().map_err(failed)?;
    if matches!(
        answer.status(),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
    ) {
        return Err(invalid);
    }
    let answer = answer.error_for_status().map_err(failed)?;
    let profile: Value =
        hydra_http::json(answer).map_err(|_| "retroachievements-validation-failed")?;
    if !profile["User"].is_string() {
        return Err(invalid);
    }
    Ok(Map::from_iter([
        (KEY.into(), json!(key)),
        (USERNAME.into(), json!(username)),
    ]))
}

/// The preferences without the account.
pub fn disconnected() -> Map<String, Value> {
    Map::from_iter([(KEY.into(), Value::Null), (USERNAME.into(), Value::Null)])
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread::JoinHandle;

    use super::*;

    /// Serves one recorded answer. The handle gives the request line.
    fn server(status: &'static str, body: &'static str) -> (String, JoinHandle<String>) {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/API", listener.local_addr().unwrap());
        let served = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buffer = [0; 1024];
            while !request.windows(4).any(|end| end == b"\r\n\r\n") {
                let read = stream.read(&mut buffer).unwrap();
                assert!(read > 0);
                request.extend_from_slice(&buffer[..read]);
            }
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(head.as_bytes()).unwrap();
            let request = String::from_utf8(request).unwrap();
            request.lines().next().unwrap().to_string()
        });
        (base, served)
    }

    #[test]
    fn the_own_key_connects_without_a_hydra_account() {
        let (base, served) = server(
            "200 OK",
            r#"{"User":"MaxMilyin","ULID":"00003EMFWR7XB8SDPEHB3K56ZQ","UserPic":"/UserPic/MaxMilyin.png","TotalPoints":399597,"ID":16446}"#,
        );
        let stored = connect(&client(), &base, " MaxMilyin ", " secret ").unwrap();
        assert_eq!(
            served.join().unwrap(),
            "GET /API/API_GetUserProfile.php?u=MaxMilyin&y=secret HTTP/1.1"
        );
        assert_eq!(stored[KEY], "secret");
        let status = integration(&stored);
        assert_eq!(status["connected"], true);
        assert_eq!(status["username"], "MaxMilyin");
        assert_eq!(integration(&disconnected())["connected"], false);
        assert_eq!(integration(&Map::new())["connected"], false);
    }

    #[test]
    fn a_refused_key_is_not_a_failed_request() {
        let invalid = Err("profile/retroachievements-invalid-web-api-key");
        let failed = Err("retroachievements-validation-failed");
        for (status, body, expected) in [
            (
                "401 Unauthorized",
                r#"{"message":"Unauthenticated."}"#,
                &invalid,
            ),
            ("200 OK", "[]", &invalid),
            ("503 Service Unavailable", "", &failed),
            ("200 OK", "<html>", &failed),
        ] {
            let (base, served) = server(status, body);
            assert_eq!(&connect(&client(), &base, "a", "b"), expected, "{status}");
            served.join().unwrap();
        }
        assert_eq!(
            connect(&client(), "http://127.0.0.1:1", "a", " "),
            Err("profile/retroachievements-missing-credentials")
        );
    }
}
