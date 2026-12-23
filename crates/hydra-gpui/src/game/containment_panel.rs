//! The sandbox of one game in the options modal: gamescope, the protections,
//! the extra folders and the permissions.

use std::rc::Rc;

use gpui::{AnyElement, App, IntoElement, ParentElement, Styled, Window, div, px};

use super::compat::{header, record, update};
use super::options::key;
use crate::app::{self, tr};
use crate::components::control_rows::{OnChange, control_rows};
use crate::components::{ButtonTheme, button, toast};
use crate::pages::settings::backup::{path_box, pick_folder};
use crate::services::containment::{self, Tools, game_controls};
use crate::services::prefs;

fn changed(result: Result<(), String>, cx: &mut App) {
    if let Err(error) = result {
        toast::error_with(tr("fork.path_refused"), error, toast::DEFAULT_MS, cx);
    }
    cx.refresh_windows();
}

fn add_path(key: String) {
    pick_folder(None, move |folder, cx| {
        let result = containment::add_extra_path(&app::db(), &key, &folder);
        changed(result, cx);
    });
}

fn paths(key: &str, paths: Vec<String>) -> AnyElement {
    let rows = paths.into_iter().enumerate().map(|(index, path)| {
        let key = key.to_string();
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(path_box(Some(&path), "".into()))
            .child(
                button(("sandbox-path-remove", index), ButtonTheme::Outline)
                    .label(tr("game_details.clear"))
                    .on_click(move |_, _, cx| {
                        let result = containment::remove_extra_path(&app::db(), &key, &path);
                        changed(result, cx);
                    }),
            )
    });
    let added = key.to_string();
    div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(header(
            tr("game_details.sandbox_extra_paths"),
            Some(tr("game_details.sandbox_extra_paths_description")),
        ))
        .children(rows)
        .child(
            div().flex().child(
                button("sandbox-path-add", ButtonTheme::Outline)
                    .glyph("file-directory", 16.)
                    .label(tr("game_details.sandbox_add_path"))
                    .on_click(move |_, _, _| add_path(added.clone())),
            ),
        )
        .into_any_element()
}

pub(super) fn sections(
    shop: &str,
    object_id: &str,
    window: &mut Window,
    cx: &mut App,
) -> Vec<AnyElement> {
    let controls = game_controls(shop, &prefs::get(), &record(), Tools::installed());
    let on_change: OnChange = Rc::new(|key, value, cx| {
        update(
            |game| {
                game.insert(key.into(), value);
            },
            cx,
        );
    });
    let column = || div().flex().flex_col().gap(px(16.));
    let mut protections = vec![controls.gamescope];
    protections.extend(controls.protections);
    let mut sections = vec![
        column()
            .children(control_rows(&protections, &on_change, window, cx))
            .into_any_element(),
    ];
    if let Some(extra) = controls.extra_paths {
        sections.push(paths(&key(shop, object_id), extra));
    }
    if !controls.permissions.is_empty() {
        let description = match controls.sandboxed {
            true => "game_details.sandbox_permissions_description",
            false => "game_details.sandbox_permissions_sandbox_off",
        };
        sections.push(
            column()
                .child(header(
                    tr("game_details.sandbox_permissions"),
                    Some(tr(description)),
                ))
                .children(control_rows(&controls.permissions, &on_change, window, cx))
                .into_any_element(),
        );
    }
    sections
}
