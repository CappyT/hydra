//! Writes the records of a JSON file into a new database, for the screenshots
//! of `tools/dev/screens.sh`:
//!
//!   cargo run -p hydra-db --example sample_profile -- <user data> <records.json>
//!
//! The file is `{ "<sublevel>": { "<key>": <value> } }`. The sublevel "" holds
//! the keys without a sublevel.

use hydra_db::Db;
use serde_json::{Map, Value};

fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(user_data), Some(records)) = (args.next(), args.next()) else {
        panic!("usage: sample_profile <user data> <records.json>");
    };
    let text = std::fs::read_to_string(&records).expect("cannot read the records");
    let sublevels: Map<String, Value> = serde_json::from_str(&text).expect("the records");
    let target = std::path::Path::new(&user_data).join("hydra-db");
    assert!(!target.exists(), "{} exists already", target.display());
    let db = Db::open(&target).expect("cannot open the database");
    for (sublevel, entries) in &sublevels {
        for (key, value) in entries.as_object().expect("an object for each sublevel") {
            match sublevel.as_str() {
                "" => db.put(key, value),
                _ => db.put_in(sublevel, key, value),
            }
            .expect("cannot write a record");
        }
    }
}
