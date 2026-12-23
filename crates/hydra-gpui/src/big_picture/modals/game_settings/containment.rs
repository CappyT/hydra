//! The sandbox of one game in the compatibility tab: gamescope, the
//! protections, the extra folders and the permissions.

use std::path::Path;
use std::rc::Rc;

use gpui::{AnyElement, App, IntoElement, ParentElement, Styled, Window, div, px};
use hydra_core::library::LibraryGame;
use hydra_db::keys;

use super::{Access, Flow, settings_section, update};
use crate::app::{self, tr};
use crate::big_picture::app::BigPicture;
use crate::big_picture::components::button::{Button, Variant};
use crate::big_picture::components::control_list::{OnChange, control_list, note, report};
use crate::big_picture::components::exact;
use crate::big_picture::nav::{self, Handler, elements::Group};
use crate::big_picture::theme;
use crate::services::backup_controls::Done;
use crate::services::containment::{self, Tools, game_controls};
use crate::services::prefs;

const PREFIX: &str = "game-compatibility-settings";
const ADD_PATH_ID: &str = "game-compatibility-settings-sandbox-add-path";

fn changed(result: Result<(), String>, cx: &mut App) {
    if let Err(error) = result {
        let done = Done {
            ok: false,
            title: exact(&tr("fork.path_refused")),
            detail: Some(error.into()),
        };
        report(done, cx);
    }
    crate::big_picture::library::reload(cx);
}

fn paths(access: Access, key: &str, paths: Vec<String>, window: &mut Window) -> AnyElement {
    let rows: Vec<AnyElement> = paths
        .into_iter()
        .enumerate()
        .map(|(index, path)| {
            let (key, removed) = (key.to_string(), path.clone());
            let id = format!("{PREFIX}-sandbox-path-{index}");
            div()
                .flex()
                .items_center()
                .gap(px(theme::spacing(4.)))
                .w_full()
                .child(note(path.into()).flex_1().min_w_0())
                .child(
                    Button::new(id, exact(&tr("game_details.clear")))
                        .variant(Variant::Danger)
                        .icon("trash", 16.)
                        .on_click(Handler::new(move |_, cx| {
                            let db = app::db();
                            changed(containment::remove_extra_path(&db, &key, &removed), cx);
                        }))
                        .render(window),
                )
                .into_any_element()
        })
        .collect();
    let key = key.to_string();
    div()
        .flex()
        .flex_col()
        .items_start()
        .gap(px(theme::spacing(4.)))
        .w_full()
        .children(rows)
        .child(
            Button::new(ADD_PATH_ID, exact(&tr("game_details.sandbox_add_path")))
                .variant(Variant::Secondary)
                .icon("folder-open", 16.)
                .on_click(Handler::new(move |_, cx| {
                    let key = key.clone();
                    update(access, cx, move |m, cx| m.open_extra_path_picker(key, cx));
                }))
                .render(window),
        )
        .into_any_element()
}

pub(super) fn sections(
    access: Access,
    game: &LibraryGame,
    width: f32,
    flow: &mut Flow,
    window: &mut Window,
) -> AnyElement {
    let preferences = prefs::get();
    let controls = game_controls(game.shop(), &preferences, &game.0, Tools::installed());
    let on_change: OnChange = Rc::new(|key, value, cx| {
        crate::game::compat::bp_set_value(key, value, cx);
        crate::big_picture::library::reload(cx);
    });
    let mut protections = vec![controls.gamescope];
    protections.extend(controls.protections);
    let region = "game-compatibility-settings-sandbox";
    Group::vertical(region).generated().scope(|| {
        let mut section = |title: &str, description: &str, content, window: &mut Window| {
            settings_section(tr(title), tr(description), width, flow, 0., content, window)
        };
        let mut sections = vec![section(
            "settings.sandbox_section_title",
            "settings.sandbox_section_description",
            control_list(PREFIX, &protections, None, &on_change, window),
            window,
        )];
        if let Some(extra) = controls.extra_paths {
            let key = keys::game(game.shop(), game.object_id());
            sections.push(section(
                "game_details.sandbox_extra_paths",
                "game_details.sandbox_extra_paths_description",
                paths(access, &key, extra, window),
                window,
            ));
        }
        if !controls.permissions.is_empty() {
            sections.push(section(
                "game_details.sandbox_permissions",
                match controls.sandboxed {
                    true => "game_details.sandbox_permissions_description",
                    false => "game_details.sandbox_permissions_sandbox_off",
                },
                control_list(PREFIX, &controls.permissions, None, &on_change, window),
                window,
            ));
        }
        div()
            .relative()
            .flex()
            .flex_col()
            .gap(px(theme::spacing(6.)))
            .w_full()
            .child(nav::elements::region_probe(region))
            .children(sections)
            .into_any_element()
    })
}

impl super::GameSettingsModal {
    fn open_extra_path_picker(&mut self, key: String, cx: &mut gpui::Context<BigPicture>) {
        let access = self.access;
        self.explorer.open(
            crate::big_picture::modals::file_explorer::FileExplorerOptions {
                title: exact(&tr("game_details.sandbox_extra_paths")),
                initial_path: None,
                filters: Vec::new(),
                select_directory: true,
                select_file_and_directory: false,
                on_select: Rc::new(move |path, cx| {
                    update(access, cx, |m, _| m.explorer.close());
                    let db = app::db();
                    changed(containment::add_extra_path(&db, &key, Path::new(&path)), cx);
                }),
            },
            cx,
        );
    }
}
