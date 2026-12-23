//! Collections, pins and hidden games without an account.
//!
//! Upstream keeps them on the server. [`answer`] gives the server's answers from
//! the database, so every screen, desktop and Big Picture, works as it is. The
//! format of the stored collections is the one of the Electron fork.

use hydra_db::{Db, keys};
use serde_json::{Map, Value, json};

use crate::api::ApiError;
use crate::library_actions;

type Obj = Map<String, Value>;

fn refuse(status: u16, message: &str) -> ApiError {
    ApiError::Status {
        status,
        body: Some(json!({ "message": message })),
    }
}

fn storage(error: hydra_db::Error) -> ApiError {
    ApiError::Network(error.to_string())
}

fn name_of(collection: &Obj) -> &str {
    let name = collection.get("name").and_then(Value::as_str);
    name.unwrap_or_default()
}

/// The answer to a request of the signed-in API, or `None` when the fork has
/// no local one.
pub(crate) fn answer(
    db: &Db,
    method: &str,
    path: &str,
    body: &Value,
) -> Option<Result<Value, ApiError>> {
    if !crate::fork::ACCOUNTLESS {
        return None;
    }
    let parts: Vec<&str> = path.strip_prefix("/profile/games/")?.split('/').collect();
    match (method, parts.as_slice()) {
        ("get", ["collections"]) => Some(list(db)),
        ("post", ["collections"]) => Some(create(db, body)),
        ("put", ["collections", id]) => Some(rename(db, id, body)),
        ("delete", ["collections", id]) => Some(delete(db, id)),
        // the caller writes the record of each game
        ("put", ["collections", _, "order"]) | ("put", [_, _, "collection"]) => {
            Some(Ok(Value::Null))
        }
        ("put", [_, _, "pin"]) => Some(Ok(json!({ "pinnedDate": library_actions::now_iso() }))),
        ("put", [_, _, "unpin"]) => Some(Ok(Value::Null)),
        ("put" | "delete", [_, _, "conceal"]) => Some(Ok(json!({
            "isHiddenFromOthers": false,
            "isConcealed": method == "put",
        }))),
        _ => None,
    }
}

fn stored(db: &Db) -> Result<Vec<(String, Obj)>, ApiError> {
    db.entries::<Obj>(keys::GAME_COLLECTIONS).map_err(storage)
}

fn list(db: &Db) -> Result<Value, ApiError> {
    let games = db.entries::<Obj>(keys::GAMES).map_err(storage)?;
    let count = |id: &str| {
        let in_library = |game: &Obj| game.get("isDeleted") != Some(&Value::Bool(true));
        let has = |game: &Obj| {
            library_actions::collection_id_list(game.get("collectionIds"))
                .iter()
                .any(|own| own == id)
        };
        games
            .iter()
            .filter(|(_, game)| in_library(game) && has(game))
            .count()
    };
    let mut collections = stored(db)?;
    collections.sort_by_key(|(_, collection)| name_of(collection).to_lowercase());
    Ok(collections
        .iter()
        .map(|(id, collection)| {
            json!({ "id": id, "name": name_of(collection), "gamesCount": count(id) })
        })
        .collect())
}

/// The trimmed name, when no other collection has it.
fn free_name(db: &Db, body: &Value, own: Option<&str>) -> Result<String, ApiError> {
    let name = body.get("name").and_then(Value::as_str).unwrap_or_default();
    let name = name.trim();
    if name.is_empty() {
        return Err(refuse(400, "game/collection-name-required"));
    }
    let taken = stored(db)?.iter().any(|(id, collection)| {
        Some(id.as_str()) != own && name_of(collection).trim().to_lowercase() == name.to_lowercase()
    });
    match taken {
        true => Err(refuse(409, "game/collection-name-already-in-use")),
        false => Ok(name.to_string()),
    }
}

fn create(db: &Db, body: &Value) -> Result<Value, ApiError> {
    let name = free_name(db, body, None)?;
    let id = uuid::Uuid::new_v4().to_string();
    let record = json!({ "id": id, "name": name, "createdAt": library_actions::now_iso() });
    db.put_in(keys::GAME_COLLECTIONS, &id, &record)
        .map_err(storage)?;
    Ok(json!({ "id": id, "name": name, "gamesCount": 0 }))
}

fn rename(db: &Db, id: &str, body: &Value) -> Result<Value, ApiError> {
    let mut collection: Obj = db
        .get_in(keys::GAME_COLLECTIONS, id)
        .ok_or_else(|| refuse(404, "game/collection-not-found"))?;
    collection.insert("name".into(), json!(free_name(db, body, Some(id))?));
    db.put_in(keys::GAME_COLLECTIONS, id, &collection)
        .map_err(storage)?;
    Ok(Value::Null)
}

/// The games stay in the library.
fn delete(db: &Db, id: &str) -> Result<Value, ApiError> {
    db.delete_in(keys::GAME_COLLECTIONS, id).map_err(storage)?;
    for (key, game) in db.entries::<Obj>(keys::GAMES).map_err(storage)? {
        let ids = library_actions::collection_id_list(game.get("collectionIds"));
        if !ids.iter().any(|own| own == id) {
            continue;
        }
        library_actions::update_game_record(db, &key, |game| {
            let left: Vec<String> = ids.iter().filter(|own| *own != id).cloned().collect();
            game.insert("collectionIds".into(), json!(left));
            if let Some(positions) = game.get_mut("collectionPositions") {
                positions
                    .as_object_mut()
                    .map(|positions| positions.remove(id));
            }
        })
        .map_err(storage)?;
    }
    Ok(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collections_live_in_the_database() {
        let dir = std::env::temp_dir().join(format!("hydra-collections-{}", std::process::id()));
        let id = {
            let db = Db::open(dir.join("db")).unwrap();
            let ask = |method: &str, path: &str, body: Value| {
                answer(&db, method, &format!("/profile/games/{path}"), &body).unwrap()
            };
            let code = |result: Result<Value, ApiError>| match result.unwrap_err() {
                ApiError::Status { status, .. } => status,
                other => panic!("{other}"),
            };
            let made = ask("post", "collections", json!({"name": " RPG "})).unwrap();
            let id = made["id"].as_str().unwrap().to_string();
            assert_eq!(
                code(ask("post", "collections", json!({"name": "rpg"}))),
                409
            );
            assert_eq!(code(ask("post", "collections", json!({"name": "  "}))), 400);
            assert_eq!(
                code(ask("put", "collections/none", json!({"name": "x"}))),
                404
            );
            ask("post", "collections", json!({"name": "Action"})).unwrap();
            ask("put", &format!("collections/{id}"), json!({"name": "Role"})).unwrap();
            db.put_in(
                keys::GAMES,
                "steam:1",
                &json!({"collectionIds": [id, "x"], "collectionPositions": {&id: 3}}),
            )
            .unwrap();
            assert!(ask("put", "steam/1/pin", Value::Null).unwrap()["pinnedDate"].is_string());
            assert_eq!(
                ask("put", "steam/1/conceal", Value::Null).unwrap()["isConcealed"],
                true
            );
            // no local answer: the request needs a session
            assert!(answer(&db, "put", "/profile/games/steam/1/hide", &Value::Null).is_none());
            assert!(answer(&db, "get", "/profile/me", &Value::Null).is_none());
            id
        };
        let db = Db::open(dir.join("db")).unwrap();
        let list = answer(&db, "get", "/profile/games/collections", &Value::Null);
        let list = list.unwrap().unwrap();
        assert_eq!(list[0]["name"], "Action");
        assert_eq!(list[1], json!({"id": id, "name": "Role", "gamesCount": 1}));
        let path = format!("/profile/games/collections/{id}");
        answer(&db, "delete", &path, &Value::Null).unwrap().unwrap();
        let game: Value = db.get_in(keys::GAMES, "steam:1").unwrap();
        assert_eq!(
            game,
            json!({"collectionIds": ["x"], "collectionPositions": {}})
        );
        drop(db);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
