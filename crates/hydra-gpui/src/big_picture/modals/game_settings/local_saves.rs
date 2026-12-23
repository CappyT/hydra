//! The game settings' backup tab: the save backups of one game, without an
//! account. The state and the actions are the ones of the desktop
//! (`services::backup_controls`).

use std::path::PathBuf;
use std::time::Instant;

use gpui::{
    AnyElement, App, InteractiveElement, IntoElement, ParentElement, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::*, px,
};
use hydra_core::library::LibraryGame;
use hydra_db::keys;
use hydra_local_save::Artifact;

use super::emulation_saves::save_card;
use super::{Access, Flow, settings_section, update};
use crate::app::{self, tr, tr_with};
use crate::big_picture::app::BigPicture;
use crate::big_picture::components::button::{Button, Size, Variant};
use crate::big_picture::components::checkbox::Checkbox;
use crate::big_picture::components::context_menu::{self, ContextMenu, ContextMenuItem};
use crate::big_picture::components::control_list::{note, report};
use crate::big_picture::components::exact;
use crate::big_picture::components::input::{Input, InputExtras, InputField, InputState};
use crate::big_picture::components::modal::{Modal, ModalMotion, layer_portal};
use crate::big_picture::modals::confirmation::{self, ConfirmationModal};
use crate::big_picture::nav::{self, Handler, elements::Group};
use crate::big_picture::theme;
use crate::game::local_saves_panel::{date, name, state};
use crate::services::backup_controls::{self as backups, Action, Shown};
use crate::services::prefs;

pub(super) const PRIMARY_CONTROL_ID: &str = "game-local-saves-automatic";
const REGION_ID: &str = "game-local-saves-tab";
const KEEP_ID: &str = "game-local-saves-keep";
const RENAME_INPUT_ID: &str = "game-local-saves-rename-input";
const LABEL_LENGTH: usize = 255;

fn t(key: &str) -> SharedString {
    exact(&tr(key))
}

#[derive(Default)]
pub(super) struct LocalSavesState {
    /// The game it is mounted for, and its field with the text last seen.
    mounted: Option<(String, InputState, String)>,
    /// The backup whose menu is open, and where it opens.
    menu: Option<(String, (f32, f32))>,
    /// A restore or a deletion that waits for the answer of the user.
    asked: Option<Action>,
    ask: ModalMotion,
    renamed: Option<(Artifact, InputState)>,
    rename: ModalMotion,
    scroll: ScrollHandle,
}

/// Runs `action` for the game of the modal.
fn run(access: Access, action: Action, cx: &mut App) {
    update(access, cx, move |m, cx| {
        let key = keys::game(&m.shop, &m.object_id);
        backups::run(&key, action, report, cx);
    });
}

fn redraw(cx: &mut App) {
    crate::big_picture::library::reload(cx);
}

impl LocalSavesState {
    pub(super) fn unmount(&mut self) {
        self.mounted = None;
        self.menu = None;
    }

    fn mount(&mut self, key: &str, stored: &str, cx: &mut App) {
        if self
            .mounted
            .as_ref()
            .is_some_and(|(shown, ..)| shown == key)
        {
            return;
        }
        let field = InputState::new_in(cx);
        field.set_value(stored, cx);
        self.mounted = Some((key.to_string(), field, stored.to_string()));
        // a list from an earlier visit can be old
        backups::hide();
    }

    pub(super) fn render(
        &mut self,
        access: Access,
        game: &LibraryGame,
        width: f32,
        top: f32,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let key = keys::game(game.shop(), game.object_id());
        let values = backups::game_values(&prefs::get(), &game.0);
        self.mount(&key, &values.keep, cx);
        backups::show(&key);
        let shown = backups::shown();
        let width = width - theme::spacing(12.);
        let mut flow = Flow::new(top + theme::spacing(6.));

        let mut keep_valid = true;
        if let Some((_, field, seen)) = &mut self.mounted {
            let typed = field.value(cx);
            keep_valid = backups::is_keep(&typed);
            if typed != *seen {
                seen.clone_from(&typed);
                let key = key.clone();
                window.on_next_frame(move |_, cx| {
                    if backups::set_keep(&app::db(), &key, &typed) {
                        redraw(cx);
                    }
                });
            }
        }

        let content = nav::elements::in_scroll(REGION_ID, || {
            Group::vertical(REGION_ID).generated().scope(|| {
                let options = settings_section(
                    tr("settings.backup"),
                    tr("game_details.cloud_save_local_description"),
                    width,
                    &mut flow,
                    0.,
                    self.options(access, &key, &values, keep_valid, &shown, window),
                    window,
                );
                let list = settings_section(
                    format!("{} ({})", tr("game_details.backups"), shown.backups.len()).into(),
                    state(&shown),
                    width,
                    &mut flow,
                    0.,
                    self.list(access, &shown, window),
                    window,
                );
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .gap(px(theme::spacing(6.)))
                    .w_full()
                    .p(px(theme::spacing(6.)))
                    .child(nav::elements::region_probe(REGION_ID))
                    .child(options)
                    .child(list)
                    .into_any_element()
            })
        });
        div()
            .relative()
            .size_full()
            .min_h_0()
            .child(nav::elements::scroll_probe(REGION_ID, &self.scroll))
            .child(
                div()
                    .id(REGION_ID)
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(content),
            )
            .into_any_element()
    }

    /// Automatic backup, the number of backups and the save folder.
    fn options(
        &self,
        access: Access,
        key: &str,
        values: &backups::GameValues,
        keep_valid: bool,
        shown: &Shown,
        window: &mut Window,
    ) -> AnyElement {
        let busy = shown.busy.is_some();
        let toggled = key.to_string();
        let automatic = Checkbox::new(PRIMARY_CONTROL_ID, values.automatic)
            .label(t("game_details.enable_automatic_cloud_sync"))
            .block(true)
            .disabled(!values.can_automatic)
            .on_change(move |checked, _, cx| {
                backups::set_automatic(&app::db(), &toggled, checked);
                redraw(cx);
            })
            .render();
        let default_keep = values.default_keep.to_string();
        let keep = self.mounted.as_ref().map(|(_, field, _)| {
            InputField {
                input: Input {
                    state: field,
                    focus_id: KEEP_ID,
                    placeholder: default_keep.clone().into(),
                    icon_left: None,
                    navigation_overrides: None,
                    collapsed: false,
                },
                extras: InputExtras {
                    label: Some(t("game_details.backups_to_keep")),
                    hint: Some(match keep_valid {
                        true => tr_with(
                            "game_details.backups_to_keep_description",
                            &[("count", default_keep.as_str().into())],
                        ),
                        false => t("fork.keep_invalid"),
                    }),
                    error: !keep_valid,
                    ..Default::default()
                },
            }
            .render(window)
        });
        let folder = shown.save_folder.clone();
        let place = match &folder {
            Some(folder) => folder.clone().into(),
            None => t("fork.save_folder_automatic"),
        };
        let has_folder = folder.is_some();
        let row = "game-local-saves-folder-row";
        let buttons = Group::horizontal(row).generated().scope(|| {
            div()
                .relative()
                .flex()
                .gap(px(theme::spacing(4.)))
                .child(nav::elements::region_probe(row))
                .child(
                    Button::new(
                        "game-local-saves-folder",
                        t("game_details.select_executable"),
                    )
                    .variant(Variant::Secondary)
                    .icon("folder-open", 16.)
                    .disabled(busy)
                    .on_click(Handler::new(move |_, cx| {
                        let start = folder.clone();
                        update(access, cx, move |m, cx| {
                            m.open_save_folder_picker(start, cx)
                        });
                    }))
                    .render(window),
                )
                .when(has_folder, |row| {
                    row.child(
                        Button::new("game-local-saves-folder-clear", t("game_details.clear"))
                            .variant(Variant::Danger)
                            .icon("trash", 16.)
                            .disabled(busy)
                            .on_click(Handler::new(move |_, cx| {
                                run(access, Action::SaveFolder(None), cx)
                            }))
                            .render(window),
                    )
                })
        });
        div()
            .flex()
            .flex_col()
            .gap(px(theme::spacing(4.)))
            .w_full()
            .child(automatic)
            .children(keep)
            .child(note(format!("{}: {place}", t("fork.save_folder")).into()))
            .child(buttons)
            .child(note(t("fork.save_folder_description")))
            .into_any_element()
    }

    fn list(&self, access: Access, shown: &Shown, window: &mut Window) -> AnyElement {
        let create = Button::new("game-local-saves-create", t("game_details.create_backup"))
            .loading(shown.busy == Some(backups::Busy::BackUp))
            .disabled(shown.busy.is_some())
            .on_click(Handler::new(move |_, cx| run(access, Action::BackUp, cx)))
            .render(window);
        let cards: Vec<AnyElement> = shown
            .backups
            .iter()
            .map(|backup| self.card(access, backup, shown, window))
            .collect();
        div()
            .flex()
            .flex_col()
            .gap(px(theme::spacing(4.)))
            .w_full()
            .child(div().flex().child(create))
            .children(cards)
            .into_any_element()
    }

    fn card(
        &self,
        access: Access,
        backup: &Artifact,
        shown: &Shown,
        window: &mut Window,
    ) -> AnyElement {
        let busy = shown.busy.is_some();
        let id = backup.id.clone();
        let mut info = vec![
            date(backup),
            backup.hostname.clone(),
            crate::data::format_bytes(backup.size_bytes as f64),
        ];
        if !shown.device.is_empty() && backup.device_id == shown.device {
            info[1] = format!("{} ({})", backup.hostname, tr("game_details.this_device"));
        }
        if backup.is_frozen {
            info.push(tr("game_details.backup_frozen").to_string());
        }
        info.retain(|part| !part.is_empty());

        let restored = backup.clone();
        let restore = Button::new(
            format!("game-local-saves-restore-{id}"),
            t("fork.restore_backup"),
        )
        .variant(Variant::Secondary)
        .full_width()
        .icon("download-simple-bold", 20.)
        .disabled(busy)
        .on_click(Handler::new(move |_, cx| {
            let action = Action::Restore(restored.clone());
            update(access, cx, move |m, _| m.local_saves.ask(action));
        }))
        .render(window);

        let options_id = format!("game-local-saves-options-{id}");
        let (anchor, opened) = (options_id.clone(), id.clone());
        let mut options = Button::new(options_id.clone(), "")
            .variant(Variant::Secondary)
            .size(Size::Icon)
            .icon("dots-three-vertical-bold", 20.)
            .disabled(busy)
            .on_click(Handler::new(move |_, cx| {
                let position = nav::item_bounds(&anchor)
                    .map(|b| (f32::from(b.right()) - 8., f32::from(b.bottom()) + 8.))
                    .unwrap_or((0., 0.));
                context_menu::opened();
                let opened = opened.clone();
                update(access, cx, move |m, _| {
                    m.local_saves.menu = Some((opened, position))
                });
            }));
        options.label = None;
        let options = options.render(window);
        let menu = self
            .menu
            .as_ref()
            .filter(|(open, _)| *open == id)
            .map(|(_, position)| {
                ContextMenu {
                    key: format!("game-local-saves-menu-{id}"),
                    items: menu_items(access, backup),
                    position: *position,
                    on_close: Handler::new(move |_, cx| {
                        update(access, cx, |m, _| m.local_saves.menu = None)
                    }),
                    restore_focus_id: Some(options_id),
                }
                .render(window)
            });
        let row = format!("game-local-saves-actions-{id}");
        save_card(
            name(backup),
            info.join(" \u{b7} ").into(),
            Group::horizontal(row).generated().scope(|| {
                div()
                    .flex()
                    .w_full()
                    .min_w_0()
                    .gap(px(theme::spacing(4.)))
                    .child(div().flex_1().min_w_0().flex().child(restore))
                    .child(div().flex_none().child(options))
                    .children(menu)
                    .into_any_element()
            }),
        )
    }

    /// Asks before a restore or a deletion.
    fn ask(&mut self, action: Action) {
        self.asked = Some(action);
        self.ask.set_visible(true, Instant::now());
    }

    fn open_rename(&mut self, backup: Artifact, cx: &mut App) {
        let field = InputState::new_in(cx);
        field.info_mut().max_length = Some(LABEL_LENGTH);
        field.set_value(backup.label.as_deref().unwrap_or_default(), cx);
        self.renamed = Some((backup, field));
        self.rename.set_visible(true, Instant::now());
    }

    /// The dialogs over the settings.
    pub(super) fn render_dialogs(&self, access: Access, window: &mut Window, cx: &App) {
        let now = Instant::now();
        if let Some(action) = self.asked.as_ref().filter(|_| self.ask.mounted(now)) {
            let (stem, confirm) = match action {
                Action::Delete(_) => ("delete_backup", "game_details.delete_backup"),
                _ => ("restore_backup", "fork.restore_backup"),
            };
            let action = action.clone();
            let close = move |cx: &mut App| {
                update(access, cx, |m, _| {
                    m.local_saves.ask.set_visible(false, Instant::now())
                })
            };
            let modal = ConfirmationModal {
                layer_id: "game-local-saves-confirmation".into(),
                title: t(&format!("fork.{stem}_title")),
                description: t(&format!("fork.{stem}_description")),
                confirm_label: t(confirm),
                cancel_label: t("game_details.cancel"),
                on_close: Handler::new(move |_, cx| close(cx)),
                on_confirm: Handler::new(move |_, cx| {
                    close(cx);
                    run(access, action.clone(), cx);
                }),
                loading: false,
                danger: true,
                close_on_backdrop: true,
                style: confirmation::style(window),
                power_buttons: false,
            }
            .render(&self.ask, window);
            if let Some(modal) = modal {
                layer_portal(modal);
            }
        }
        if self.rename.mounted(now)
            && let Some((backup, field)) = &self.renamed
            && let Some(modal) = rename_modal(access, backup, field, &self.rename, window, cx)
        {
            layer_portal(modal);
        }
    }
}

fn menu_items(access: Access, backup: &Artifact) -> Vec<ContextMenuItem> {
    let (renamed, protected, deleted) = (backup.clone(), backup.clone(), backup.clone());
    let on = !backup.is_frozen;
    vec![
        ContextMenuItem::new("rename", t("game_details.rename_artifact"))
            .restore_focus_on_close(false)
            .on_select(Handler::new(move |_, cx| {
                let backup = renamed.clone();
                update(access, cx, move |m, cx| {
                    m.local_saves.open_rename(backup, cx)
                });
            })),
        ContextMenuItem::new(
            "protect",
            t(match on {
                true => "game_details.freeze_backup",
                false => "game_details.unfreeze_backup",
            }),
        )
        .on_select(Handler::new(move |_, cx| {
            run(access, Action::Protect(protected.clone(), on), cx)
        })),
        ContextMenuItem::new("delete", t("game_details.delete_backup"))
            .danger(true)
            .disabled(backup.is_frozen)
            .on_select(Handler::new(move |_, cx| {
                let action = Action::Delete(deleted.clone());
                update(access, cx, move |m, _| m.local_saves.ask(action));
            })),
    ]
}

fn rename_modal(
    access: Access,
    backup: &Artifact,
    field: &InputState,
    motion: &ModalMotion,
    window: &mut Window,
    cx: &App,
) -> Option<AnyElement> {
    let close = move |cx: &mut App| {
        update(access, cx, |m, _| {
            m.local_saves.rename.set_visible(false, Instant::now())
        })
    };
    let label = field.value(cx).trim().to_string();
    let empty = label.is_empty();
    let backup = backup.clone();
    let save = Handler::new(move |_, cx| {
        if !label.is_empty() {
            close(cx);
            run(access, Action::Rename(backup.clone(), label.clone()), cx);
        }
    });
    field.info_mut().submit = Some(save.clone());
    Modal {
        layer_id: "game-local-saves-rename".into(),
        title: t("game_details.rename_artifact"),
        description: Some(t("game_details.rename_artifact_description")),
        initial_focus_id: Some(RENAME_INPUT_ID.into()),
        on_close: Handler::new(move |_, cx| close(cx)),
        close_on_backdrop: true,
        close_on_b: true,
        busy: false,
        style: confirmation::style(window),
        cover_image: None,
    }
    .render(motion, window, |window| {
        let region = "game-local-saves-rename-region";
        Group::vertical(region).scope(|| {
            let input = InputField {
                input: Input {
                    state: field,
                    focus_id: RENAME_INPUT_ID,
                    placeholder: t("game_details.artifact_name_placeholder"),
                    icon_left: None,
                    navigation_overrides: None,
                    collapsed: false,
                },
                extras: InputExtras {
                    label: Some(t("game_details.artifact_name_label")),
                    ..Default::default()
                },
            }
            .render(window);
            let row = "game-local-saves-rename-actions";
            let actions = Group::horizontal(row).scope(|| {
                div()
                    .relative()
                    .flex()
                    .justify_end()
                    .gap(px(16.))
                    .w_full()
                    .child(nav::elements::region_probe(row))
                    .child(
                        Button::new("game-local-saves-rename-cancel", t("game_details.cancel"))
                            .variant(Variant::Secondary)
                            .on_click(Handler::new(move |_, cx| close(cx)))
                            .render(window),
                    )
                    .child(
                        Button::new(
                            "game-local-saves-rename-save",
                            t("game_details.save_changes"),
                        )
                        .disabled(empty)
                        .on_click(save)
                        .render(window),
                    )
            });
            div()
                .relative()
                .flex()
                .flex_col()
                .gap(px(16.))
                .child(nav::elements::region_probe(region))
                .child(input)
                .child(actions)
                .into_any_element()
        })
    })
}

impl super::GameSettingsModal {
    fn open_save_folder_picker(
        &mut self,
        start: Option<String>,
        cx: &mut gpui::Context<BigPicture>,
    ) {
        let access = self.access;
        self.explorer.open(
            crate::big_picture::modals::file_explorer::FileExplorerOptions {
                title: t("fork.save_folder"),
                initial_path: start,
                filters: Vec::new(),
                select_directory: true,
                select_file_and_directory: false,
                on_select: std::rc::Rc::new(move |path, cx| {
                    update(access, cx, |m, _| m.explorer.close());
                    run(access, Action::SaveFolder(Some(PathBuf::from(path))), cx);
                }),
            },
            cx,
        );
    }
}
