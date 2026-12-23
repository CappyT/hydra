//! The Backup settings tab: where the save backups are stored, how many stay
//! and whether new games get them. Save stores the form.

use gpui::{AnyElement, App, IntoElement, ParentElement, Styled, Window, div, prelude::*, px};
use hydra_bp_nav::{FocusDirection, FocusOverrides};

use super::section::{header_return, settings_section, text};
use crate::app::{tr, tr_with};
use crate::big_picture::components::button::{Button, Variant};
use crate::big_picture::components::checkbox::Checkbox;
use crate::big_picture::components::control_list::{note, report};
use crate::big_picture::components::dropdown_select::{DropdownOption, DropdownSelect};
use crate::big_picture::components::input::{Input, InputExtras, InputField, InputState};
use crate::big_picture::components::{exact, toast};
use crate::big_picture::nav::{self, Handler, elements::Group};
use crate::big_picture::theme;
use crate::services::backup_controls::{self, Form};
use crate::services::prefs;

pub const BACKEND_SELECT_ID: &str = "backup-backend-select";
const REGION_ID: &str = "backup-section-region";
const REMOTE_INPUT_ID: &str = "backup-rclone-remote-input";
const KEEP_INPUT_ID: &str = "backup-backups-to-keep-input";

/// The form while the tab is mounted.
pub struct BackupState {
    form: Form,
    remote: InputState,
    keep: InputState,
    testing: bool,
}

impl BackupState {
    pub fn new(cx: &mut App) -> Self {
        let form = Form::stored(&prefs::get());
        let (remote, keep) = (InputState::new_in(cx), InputState::new_in(cx));
        remote.set_value(&form.remote, cx);
        keep.set_value(&form.keep, cx);
        Self {
            form,
            remote,
            keep,
            testing: false,
        }
    }

    fn current(&self, cx: &App) -> Form {
        Form {
            remote: self.remote.value(cx),
            keep: self.keep.value(cx),
            ..self.form.clone()
        }
    }
}

fn with_state(cx: &mut App, f: impl FnOnce(&mut BackupState)) {
    if let Some(root) = crate::big_picture::root() {
        root.update(cx, |root, cx| {
            if let Some(state) = &mut root.pages.settings.backup {
                f(state);
            }
            cx.notify();
        });
    }
}

fn save(form: &Form, cx: &mut App) {
    match form.patch() {
        Some(patch) => {
            prefs::update(patch, cx);
            backup_controls::hide();
            toast::show_success(
                exact(&tr("settings.changes_saved")),
                super::integrations::settings_toast(),
                cx,
            );
        }
        None => toast::show_error(
            exact(&tr("settings.default_backups_to_keep_invalid")),
            super::integrations::settings_toast(),
            cx,
        ),
    }
}

fn test(form: &Form, cx: &mut App) {
    with_state(cx, |state| state.testing = true);
    backup_controls::test_storage(form, |done, cx| {
        with_state(cx, |state| state.testing = false);
        report(done, cx);
    });
}

fn pick_folder(current: String, cx: &mut App) {
    let Some(root) = crate::big_picture::root() else {
        return;
    };
    root.update(cx, |root, cx| {
        root.pages.settings.file_picker.open(
            crate::big_picture::modals::file_explorer::FileExplorerOptions {
                title: exact(&tr("settings.backup_local_path")),
                initial_path: Some(current).filter(|path| !path.is_empty()),
                filters: Vec::new(),
                select_directory: true,
                select_file_and_directory: false,
                on_select: std::rc::Rc::new(|path, cx| {
                    if let Some(root) = crate::big_picture::root() {
                        root.update(cx, |root, _| root.pages.settings.file_picker.close());
                    }
                    with_state(cx, |state| state.form.local_path = path);
                }),
            },
            cx,
        );
        cx.notify();
    });
}

pub fn render(state: &BackupState, window: &mut Window, cx: &App) -> AnyElement {
    let form = state.current(cx);
    let count = backup_controls::default_keep_placeholder();
    let content = Group::vertical(REGION_ID).scope(|| {
        let backend = DropdownSelect::new(
            BACKEND_SELECT_ID,
            if form.rclone { "rclone" } else { "local" },
            vec![
                DropdownOption::new("local", exact(&tr("settings.backup_backend_local"))),
                DropdownOption::new("rclone", exact(&tr("settings.backup_backend_rclone"))),
            ],
            |value, _, cx| {
                let rclone = value == "rclone";
                with_state(cx, |state| state.form.rclone = rclone);
            },
        )
        .label(exact(&tr("settings.backup_backend")))
        .navigation_overrides(FocusOverrides::new().with(FocusDirection::Up, header_return()))
        .render(window);
        let place = if form.rclone {
            InputField {
                input: Input {
                    state: &state.remote,
                    focus_id: REMOTE_INPUT_ID,
                    placeholder: "myremote:games-saves".into(),
                    icon_left: None,
                    navigation_overrides: None,
                    collapsed: false,
                },
                extras: InputExtras {
                    label: Some(exact(&tr("settings.backup_rclone_remote"))),
                    hint: Some(exact(&tr("settings.backup_rclone_remote_hint"))),
                    ..Default::default()
                },
            }
            .render(window)
        } else {
            let start = form.local_path.clone();
            let shown = match form.local_path.is_empty() {
                true => exact(&tr("settings.backup_local_path_placeholder")),
                false => form.local_path.clone().into(),
            };
            div()
                .flex()
                .flex_col()
                .gap(px(theme::spacing(2.)))
                .child(note(
                    format!("{}: {shown}", exact(&tr("settings.backup_local_path"))).into(),
                ))
                .child(Group::horizontal("backup-local-path-row").scope(|| {
                    div()
                        .relative()
                        .flex()
                        .gap(px(theme::spacing(4.)))
                        .child(nav::elements::region_probe("backup-local-path-row"))
                        .child(
                            Button::new("backup-local-path-button", exact(&tr("settings.change")))
                                .variant(Variant::Secondary)
                                .icon("folder-open", 16.)
                                .on_click(Handler::new(move |_, cx| pick_folder(start.clone(), cx)))
                                .render(window),
                        )
                        .when(!form.local_path.is_empty(), |row| {
                            row.child(
                                Button::new(
                                    "backup-local-path-clear",
                                    exact(&tr("game_details.clear")),
                                )
                                .variant(Variant::Secondary)
                                .on_click(Handler::new(|_, cx| {
                                    with_state(cx, |state| state.form.local_path.clear())
                                }))
                                .render(window),
                            )
                        })
                }))
                .child(note(exact(&tr("settings.backup_local_path_hint"))))
                .into_any_element()
        };
        let new_games = Checkbox::new("backup-auto-backup-checkbox", form.new_games)
            .label(exact(&tr("settings.auto_backup_new_games")))
            .secondary_text(exact(&tr("settings.auto_backup_new_games_description")))
            .block(true)
            .on_change(|checked, _, cx| with_state(cx, |state| state.form.new_games = checked))
            .render();
        let keep = InputField {
            input: Input {
                state: &state.keep,
                focus_id: KEEP_INPUT_ID,
                placeholder: count.clone(),
                icon_left: None,
                navigation_overrides: None,
                collapsed: false,
            },
            extras: InputExtras {
                label: Some(exact(&tr("settings.default_backups_to_keep"))),
                hint: Some(tr_with(
                    "settings.default_backups_to_keep_description",
                    &[("count", count.as_ref().into())],
                )),
                error: form.patch().is_none(),
                ..Default::default()
            },
        }
        .render(window);
        let actions = Group::horizontal("backup-actions-region").scope(|| {
            let (saved, tested) = (form.clone(), form.clone());
            div()
                .relative()
                .flex()
                .gap(px(theme::spacing(4.)))
                .child(nav::elements::region_probe("backup-actions-region"))
                .child(
                    Button::new("backup-save-button", exact(&tr("settings.save_changes")))
                        .icon("floppy-disk", 18.)
                        .on_click(Handler::new(move |_, cx| save(&saved, cx)))
                        .render(window),
                )
                .child(
                    Button::new(
                        "backup-test-button",
                        exact(&tr("settings.backup_test_connection")),
                    )
                    .variant(Variant::Secondary)
                    .loading(state.testing)
                    .on_click(Handler::new(move |_, cx| test(&tested, cx)))
                    .render(window),
                )
        });
        div()
            .relative()
            .flex()
            .flex_col()
            .gap(px(theme::spacing(6.)))
            .w_full()
            .child(nav::elements::region_probe(REGION_ID))
            .child(backend)
            .child(place)
            .child(new_games)
            .child(keep)
            .child(actions)
            .into_any_element()
    });
    settings_section(
        &tr("settings.backup"),
        text(&tr("settings.backup_backend_description")),
        Some(content),
    )
}
