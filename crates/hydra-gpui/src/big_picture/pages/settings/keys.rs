//! The user's own keys in the Integrations tab: RetroAchievements and
//! SteamGridDB. Both work without a Hydra account.

use std::time::Instant;

use gpui::{
    AnyElement, App, IntoElement, ParentElement, SharedString, Styled, Window, div, prelude::*, px,
};
use hydra_core::integrations::ra_error_key;
use hydra_emulators::ra_account;

use super::integrations::settings_toast;
use super::section::{settings_section, text};
use crate::app::tr;
use crate::big_picture::components::button::{Button, Variant};
use crate::big_picture::components::checkbox::Checkbox;
use crate::big_picture::components::control_list::note;
use crate::big_picture::components::input::{Input, InputExtras, InputField, InputState};
use crate::big_picture::components::modal::{Modal, ModalMotion, layer_portal};
use crate::big_picture::components::{exact, toast};
use crate::big_picture::modals::confirmation;
use crate::big_picture::nav::{self, Handler, elements::Group};
use crate::big_picture::theme;
use crate::pages::settings::steamgriddb;
use crate::services::prefs;

const RA_REGION: &str = "integrations-retroachievements-region";
const GRID_REGION: &str = "integrations-steamgriddb-region";
const CONFIRM_REGION: &str = "integrations-retroachievements-disconnect-region";
const CONFIRM_ACTIONS: &str = "integrations-retroachievements-disconnect-actions";
const CONFIRM_CANCEL: &str = "integrations-retroachievements-disconnect-cancel";

/// The fields while the tab is mounted.
pub struct KeysState {
    username: InputState,
    ra_key: InputState,
    grid_key: InputState,
    busy: bool,
    disconnect: ModalMotion,
    delete_achievements: bool,
}

impl KeysState {
    pub fn new(cx: &mut App) -> Self {
        let grid_key = InputState::new_in(cx);
        grid_key.set_value(&steamgriddb::stored_key(), cx);
        Self {
            username: InputState::new_in(cx),
            ra_key: InputState::new_in(cx),
            grid_key,
            busy: false,
            disconnect: ModalMotion::new(),
            delete_achievements: true,
        }
    }
}

fn t(key: &str) -> SharedString {
    exact(&tr(&format!("settings.{key}")))
}

fn with_state(cx: &mut App, f: impl FnOnce(&mut KeysState, &mut App)) {
    if let Some(root) = crate::big_picture::root() {
        root.update(cx, |root, cx| {
            if let Some(state) = &mut root.pages.settings.keys {
                f(state, cx);
            }
            cx.notify();
        });
    }
}

fn finish(ok: bool, title: SharedString, cx: &mut App) {
    with_state(cx, |state, _| state.busy = false);
    match ok {
        true => toast::show_success(title, settings_toast(), cx),
        false => toast::show_error(title, settings_toast(), cx),
    }
}

fn connect(username: String, key: String, cx: &mut App) {
    with_state(cx, |state, _| state.busy = true);
    crate::ui_thread::spawn(
        "bp-ra-connect",
        move || {
            let client = ra_account::client();
            ra_account::connect(&client, ra_account::RA_API, &username, &key)
        },
        |result, cx| match result {
            Ok(patch) => {
                prefs::update(patch, cx);
                // the key does not stay in the field
                with_state(cx, |state, cx| state.ra_key.set_value("", cx));
                finish(true, t("retroachievements_account_linked"), cx);
            }
            Err(code) => finish(false, t(ra_error_key(Some(code))), cx),
        },
    );
}

fn close_disconnect(cx: &mut App) {
    with_state(cx, |state, _| {
        state.disconnect.set_visible(false, Instant::now())
    });
}

fn disconnect(delete_achievements: bool, cx: &mut App) {
    close_disconnect(cx);
    with_state(cx, |state, _| state.busy = true);
    crate::ui_thread::spawn(
        "bp-ra-disconnect",
        move || {
            if delete_achievements {
                hydra_emulators::ra_sync::reset_local_achievements(false);
            }
        },
        |(), cx| {
            prefs::update(ra_account::disconnected(), cx);
            finish(true, t("retroachievements_account_unlinked"), cx);
        },
    );
}

fn save_grid_key(key: String, cx: &mut App) {
    with_state(cx, |state, _| state.busy = true);
    steamgriddb::save_key(key, |valid, cx| {
        let title = match valid {
            true => "steamgriddb_key_saved",
            false => "steamgriddb_invalid_api_key",
        };
        finish(valid, t(title), cx);
    });
}

fn field(
    state: &InputState,
    focus_id: &'static str,
    label: SharedString,
    secret: bool,
    window: &Window,
    cx: &App,
) -> AnyElement {
    InputField {
        input: Input {
            state,
            focus_id,
            placeholder: label.clone(),
            icon_left: None,
            navigation_overrides: None,
            collapsed: false,
        },
        extras: InputExtras {
            label: Some(label),
            masked: secret.then(|| state.value(cx).chars().count()),
            ..Default::default()
        },
    }
    .render(window)
}

fn column(region: &'static str) -> gpui::Div {
    div()
        .relative()
        .flex()
        .flex_col()
        .items_start()
        .gap(px(theme::spacing(4.)))
        .w_full()
        .child(nav::elements::region_probe(region))
}

fn retro_achievements(state: &KeysState, window: &mut Window, cx: &App) -> AnyElement {
    let account = ra_account::integration(&prefs::get());
    let content = Group::vertical(RA_REGION).scope(|| {
        if let Some(username) = account["username"].as_str() {
            return column(RA_REGION)
                .child(note(
                    format!("{username} - {}", t("retroachievements_status_active")).into(),
                ))
                .child(
                    Button::new(
                        "integrations-retroachievements-disconnect",
                        t("retroachievements_disconnect"),
                    )
                    .variant(Variant::Danger)
                    .loading(state.busy)
                    .on_click(Handler::new(|_, cx| {
                        with_state(cx, |state, _| {
                            state.delete_achievements = true;
                            state.disconnect.set_visible(true, Instant::now());
                        })
                    }))
                    .render(window),
                )
                .into_any_element();
        }
        let (username, key) = (state.username.value(cx), state.ra_key.value(cx));
        let ready = !username.trim().is_empty() && !key.trim().is_empty();
        column(RA_REGION)
            .child(field(
                &state.username,
                "integrations-retroachievements-username",
                t("retroachievements_username"),
                false,
                window,
                cx,
            ))
            .child(field(
                &state.ra_key,
                "integrations-retroachievements-web-api-key",
                t("retroachievements_web_api_key"),
                true,
                window,
                cx,
            ))
            .child(
                Button::new(
                    "integrations-retroachievements-connect",
                    t("retroachievements_connect"),
                )
                .loading(state.busy)
                .disabled(!ready)
                .on_click(Handler::new(move |_, cx| {
                    connect(username.clone(), key.clone(), cx)
                }))
                .render(window),
            )
            .into_any_element()
    });
    settings_section(
        &tr("settings.retroachievements"),
        text(&tr("settings.retroachievements_description")),
        Some(content),
    )
}

fn steam_grid_db(state: &KeysState, window: &mut Window, cx: &App) -> AnyElement {
    let key = state.grid_key.value(cx);
    let content = Group::vertical(GRID_REGION).scope(|| {
        let input = field(
            &state.grid_key,
            "integrations-steamgriddb-input",
            t("steamgriddb_api_key"),
            true,
            window,
            cx,
        );
        let actions = Group::horizontal("integrations-steamgriddb-actions").scope(|| {
            let empty = key.trim().is_empty();
            div()
                .relative()
                .flex()
                .gap(px(theme::spacing(4.)))
                .child(nav::elements::region_probe(
                    "integrations-steamgriddb-actions",
                ))
                .child(
                    Button::new("integrations-steamgriddb-save", t("steamgriddb_save"))
                        .icon("floppy-disk", 18.)
                        .loading(state.busy)
                        .disabled(empty)
                        .on_click(Handler::new(move |_, cx| save_grid_key(key.clone(), cx)))
                        .render(window),
                )
                .when(!steamgriddb::stored_key().is_empty(), |row| {
                    row.child(
                        Button::new("integrations-steamgriddb-remove", t("steamgriddb_remove"))
                            .variant(Variant::Danger)
                            .disabled(state.busy)
                            .on_click(Handler::new(|_, cx| {
                                steamgriddb::remove_key(cx);
                                with_state(cx, |state, cx| state.grid_key.set_value("", cx));
                                finish(true, t("steamgriddb_key_removed"), cx);
                            }))
                            .render(window),
                    )
                })
        });
        column(GRID_REGION)
            .child(input)
            .child(actions)
            .into_any_element()
    });
    settings_section(
        &tr("settings.steamgriddb"),
        text(&tr("settings.steamgriddb_description")),
        Some(content),
    )
}

/// The disconnect question. The achievements go too, unless the user keeps them.
fn disconnect_modal(state: &KeysState, window: &mut Window) -> Option<AnyElement> {
    let delete = state.delete_achievements;
    let close = Handler::new(|_, cx| close_disconnect(cx));
    Modal {
        layer_id: "integrations-retroachievements-disconnect-modal".into(),
        title: t("retroachievements_disconnect_title"),
        description: Some(t("retroachievements_disconnect_description")),
        initial_focus_id: Some(CONFIRM_CANCEL.into()),
        on_close: close.clone(),
        close_on_backdrop: true,
        close_on_b: true,
        busy: false,
        style: confirmation::style(window),
        cover_image: None,
    }
    .render(&state.disconnect, window, |window| {
        Group::vertical(CONFIRM_REGION).scope(|| {
            let actions = Group::horizontal(CONFIRM_ACTIONS).scope(|| {
                div()
                    .relative()
                    .flex()
                    .justify_end()
                    .gap(px(16.))
                    .w_full()
                    .child(nav::elements::region_probe(CONFIRM_ACTIONS))
                    .child(
                        Button::new(CONFIRM_CANCEL, t("cancel"))
                            .variant(Variant::Secondary)
                            .on_click(close)
                            .render(window),
                    )
                    .child(
                        Button::new(
                            "integrations-retroachievements-disconnect-confirm",
                            t("retroachievements_disconnect"),
                        )
                        .variant(Variant::Danger)
                        .on_click(Handler::new(move |_, cx| disconnect(delete, cx)))
                        .render(window),
                    )
            });
            div()
                .relative()
                .flex()
                .flex_col()
                .gap(px(16.))
                .child(nav::elements::region_probe(CONFIRM_REGION))
                .child(
                    Checkbox::new("integrations-retroachievements-delete", delete)
                        .label(t("retroachievements_delete_on_disconnect"))
                        .block(true)
                        .on_change(|checked, _, cx| {
                            with_state(cx, |state, _| state.delete_achievements = checked)
                        })
                        .render(),
                )
                .child(actions)
                .into_any_element()
        })
    })
}

pub fn render(state: &KeysState, window: &mut Window, cx: &App) -> AnyElement {
    if state.disconnect.mounted(Instant::now())
        && let Some(modal) = disconnect_modal(state, window)
    {
        layer_portal(modal);
    }
    div()
        .flex()
        .flex_col()
        .gap(px(theme::spacing(8.)))
        .w_full()
        .child(retro_achievements(state, window, cx))
        .child(steam_grid_db(state, window, cx))
        .into_any_element()
}
