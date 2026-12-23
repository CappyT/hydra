//! SteamGridDB with the user's own key. Upstream's proxy of it needs a Hydra
//! account.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use hydra_db::{Db, keys};
use reqwest::blocking::Client;
use serde_json::Value;

use crate::api::ApiError;

const BASE: &str = "https://www.steamgriddb.com/api/v2";
const TIMEOUT: Duration = Duration::from_secs(10);
/// The preference that holds the key, as in the Electron fork.
pub const KEY_PREFERENCE: &str = "steamGridDbApiKey";

/// SteamGridDB ids of games that are not on Steam, by game key.
static RESOLVED: Mutex<Option<HashMap<String, i64>>> = Mutex::new(None);

pub fn api_key(db: &Db) -> Option<String> {
    let preferences: Value = db.get(keys::USER_PREFERENCES)?;
    let key = preferences.get(KEY_PREFERENCE)?.as_str()?.trim();
    (!key.is_empty()).then(|| key.to_string())
}

fn get(
    client: &Client,
    key: &str,
    path: &[&str],
    query: &[(&str, String)],
) -> Result<(u16, Value), ApiError> {
    let network = |error: String| ApiError::Network(error);
    let mut url = reqwest::Url::parse(BASE).map_err(|e| network(e.to_string()))?;
    if let Ok(mut segments) = url.path_segments_mut() {
        // each part is escaped: a title can hold a slash
        segments.extend(path);
    }
    url.query_pairs_mut().extend_pairs(query);
    let response = client
        .get(url)
        .timeout(TIMEOUT)
        .bearer_auth(key)
        .send()
        .map_err(|e| network(e.without_url().to_string()))?;
    let status = response.status().as_u16();
    Ok((status, hydra_http::json(response).unwrap_or(Value::Null)))
}

/// `steam/<app id>`, or `game/<id>` of the first game with the stored title.
fn target(
    db: &Db,
    client: &Client,
    key: &str,
    shop: &str,
    object_id: &str,
) -> Result<Option<(&'static str, String)>, ApiError> {
    if shop == "steam" {
        return Ok(Some(("steam", object_id.to_string())));
    }
    let game_key = keys::game(shop, object_id);
    let mut resolved = RESOLVED.lock().unwrap_or_else(|e| e.into_inner());
    let resolved = resolved.get_or_insert_default();
    if let Some(id) = resolved.get(&game_key) {
        return Ok(Some(("game", id.to_string())));
    }
    let game: Option<Value> = db.get_in(keys::GAMES, &game_key);
    let title = game.as_ref().and_then(|game| game.get("title")?.as_str());
    let Some(title) = title.map(str::trim).filter(|title| !title.is_empty()) else {
        return Ok(None);
    };
    let (_, found) = get(client, key, &["search", "autocomplete", title], &[])?;
    let id = found.pointer("/data/0/id").and_then(Value::as_i64);
    Ok(id.map(|id| {
        resolved.insert(game_key, id);
        ("game", id.to_string())
    }))
}

/// One page of artwork, in the shape of the Hydra API: `{"data": [...]}`.
pub(crate) fn page(
    db: &Db,
    client: &Client,
    shop: &str,
    object_id: &str,
    kind: &str,
    query: &[(&str, String)],
) -> Result<Value, ApiError> {
    let Some(key) = api_key(db) else {
        return Ok(Value::Null);
    };
    let Some((by, id)) = target(db, client, &key, shop, object_id)? else {
        return Ok(Value::Null);
    };
    // the page size of SteamGridDB is fixed
    let query: Vec<_> = query
        .iter()
        .filter(|(name, _)| *name != "limit")
        .cloned()
        .collect();
    let (status, body) = get(client, &key, &[kind, by, &id], &query)?;
    match status {
        200..300 => Ok(body),
        404 => Ok(Value::Null),
        // the picker shows its own message; the body can repeat the request
        status => Err(ApiError::Status { status, body: None }),
    }
}

/// Whether SteamGridDB accepts the key.
pub fn is_valid(client: &Client, key: &str) -> Result<bool, ApiError> {
    let key = key.trim();
    if key.is_empty() {
        return Ok(false);
    }
    // A cached answer comes back for any key, so the address is new each time.
    let probe = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_millis());
    let query = [("page", "0".to_string()), ("probe", probe.to_string())];
    let (status, _) = get(client, key, &["grids", "steam", "440"], &query)?;
    Ok((200..300).contains(&status))
}
