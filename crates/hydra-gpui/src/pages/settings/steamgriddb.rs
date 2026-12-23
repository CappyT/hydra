//! The SteamGridDB key of the Integrations tab. The artwork picker uses it. The
//! artwork proxy of Hydra needs an account.

use gpui::{
    AnyElement, App, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render,
    StatefulInteractiveElement, Styled, Window, div, prelude::*, px, svg,
};
use gpui_elements::editable_text::{EditableTextState, TextChanged};
use serde_json::{Map, Value, json};

use super::group_title;
use crate::app::{self, tr, trans_part};
use crate::assets::icon;
use crate::components::text_field::{FieldTheme, password_field, text_state};
use crate::components::{ButtonTheme, button, toast};
use crate::services::checkout::open_external;
use crate::services::prefs;
use crate::theme::{self, hex};
use crate::ui_thread;

const KEY_PAGE: &str = "https://www.steamgriddb.com/profile/preferences/api";

fn key_patch(key: Option<&str>) -> Map<String, Value> {
    Map::from_iter([(
        hydra_core::steamgriddb::KEY_PREFERENCE.to_string(),
        json!(key),
    )])
}

/// Stores a key that SteamGridDB accepts. Big Picture saves with it too.
pub fn save_key(key: String, done: impl FnOnce(bool, &mut App) + Send + 'static) {
    ui_thread::spawn(
        "steamgriddb-key",
        move || {
            let client = hydra_store::http_client();
            let valid = hydra_core::steamgriddb::is_valid(&client, &key);
            (valid.unwrap_or(false), key)
        },
        move |(valid, key), cx| {
            if valid {
                prefs::update(key_patch(Some(key.trim())), cx);
            }
            done(valid, cx);
        },
    );
}

pub fn remove_key(cx: &mut App) {
    prefs::update(key_patch(None), cx);
}

pub fn stored_key() -> String {
    hydra_core::steamgriddb::api_key(&app::db()).unwrap_or_default()
}

struct KeyPanel {
    key: Entity<EditableTextState>,
    visible: bool,
    busy: bool,
    _sub: gpui::Subscription,
}

impl KeyPanel {
    fn new(cx: &mut Context<Self>) -> Self {
        let key = text_state(cx);
        key.update(cx, |field, cx| field.emplace(&stored_key(), cx));
        let sub = cx.subscribe(&key, |_, _, _: &TextChanged, cx| cx.notify());
        Self {
            key,
            visible: false,
            busy: false,
            _sub: sub,
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        self.busy = true;
        let panel = cx.entity().downgrade();
        let key = self.key.read(cx).as_str().to_string();
        save_key(key, move |valid, cx| {
            let _ = panel.update(cx, |panel, cx| {
                panel.busy = false;
                cx.notify();
            });
            match valid {
                true => toast::success(tr("settings.steamgriddb_key_saved"), cx),
                false => toast::error(tr("settings.steamgriddb_invalid_api_key"), cx),
            }
        });
        cx.notify();
    }

    fn remove(&mut self, cx: &mut Context<Self>) {
        remove_key(cx);
        self.key.update(cx, |field, cx| field.emplace("", cx));
        toast::success(tr("settings.steamgriddb_key_removed"), cx);
        cx.notify();
    }
}

impl Render for KeyPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let stored = !stored_key().is_empty();
        let typed = self.key.read(cx).as_str();
        let (length, empty) = (typed.chars().count(), typed.trim().is_empty());
        let hint = tr("settings.steamgriddb_api_key_hint").to_string();
        let panel = cx.entity().downgrade();
        div()
            .pt(px(12.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .map(super::group_box)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(group_title(tr("settings.steamgriddb")))
                    .when(stored, |row| {
                        row.child(
                            svg()
                                .path(icon("check-circle-fill"))
                                .size(px(16.))
                                .text_color(hex(theme::MUTED)),
                        )
                    }),
            )
            .child(
                div()
                    .text_color(hex(theme::BODY))
                    .child(tr("settings.steamgriddb_description")),
            )
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        password_field(
                            "steamgriddb-key",
                            &self.key,
                            length,
                            self.visible,
                            tr("settings.steamgriddb_api_key"),
                            FieldTheme::Primary,
                            move |_, cx| {
                                let _ = panel.update(cx, |panel, cx| {
                                    panel.visible = !panel.visible;
                                    cx.notify();
                                });
                            },
                        )
                        .flex_1(),
                    )
                    .when(stored, |row| {
                        row.child(
                            button("steamgriddb-remove", ButtonTheme::Outline)
                                .flex_none()
                                .label(tr("settings.steamgriddb_remove"))
                                .disabled(self.busy)
                                .on_click(cx.listener(|panel, _, _, cx| panel.remove(cx))),
                        )
                    })
                    .child(
                        button("steamgriddb-save", ButtonTheme::Primary)
                            .flex_none()
                            .label(tr("settings.steamgriddb_save"))
                            .disabled(self.busy || empty)
                            .on_click(cx.listener(|panel, _, _, cx| panel.save(cx))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .text_size(px(11.67))
                    .text_color(hex(theme::BODY))
                    .child(trans_part(&hint, 0))
                    .child(
                        div()
                            .id("steamgriddb-hint")
                            .underline()
                            .cursor_pointer()
                            .on_click(|_, _, _| open_external(KEY_PAGE))
                            .child(trans_part(&hint, 1)),
                    )
                    .child(trans_part(&hint, 2)),
            )
    }
}

pub(super) fn panel(window: &mut Window, cx: &mut App) -> AnyElement {
    window
        .use_keyed_state("settings-steamgriddb", cx, |_, cx| KeyPanel::new(cx))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_artwork_search_finds_the_stored_key() {
        let dir = std::env::temp_dir().join(format!("hydra-grid-key-{}", std::process::id()));
        let db = hydra_db::Db::open(dir.join("db")).unwrap();
        for (key, expected) in [(Some("abc"), Some("abc".to_string())), (None, None)] {
            db.put(hydra_db::keys::USER_PREFERENCES, &key_patch(key))
                .unwrap();
            assert_eq!(hydra_core::steamgriddb::api_key(&db), expected);
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
