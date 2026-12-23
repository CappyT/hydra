//! The Backup tab: where the save backups are stored, how many stay and
//! whether new games get them. Save stores the form, as in the Electron fork.

use std::path::PathBuf;

use gpui::{
    AnyElement, App, Context, Entity, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::*, px,
};
use gpui_elements::editable_text::EditableTextState;

use super::{SettingsPage, group_title};
use crate::app::{tr, tr_with};
use crate::components::checkbox::checkbox;
use crate::components::control_rows::{choice, note};
use crate::components::select::SelectOption;
use crate::components::text_field::{FieldTheme, text_field, text_state};
use crate::components::{ButtonTheme, button, toast};
use crate::services::backup_controls::{self, Done, Form};
use crate::services::prefs;
use crate::theme::{self, hex};
use crate::ui_thread;

pub fn report(done: Done, cx: &mut App) {
    match (done.ok, done.detail) {
        (true, detail) => toast::show(
            toast::Kind::Success,
            done.title,
            detail,
            toast::DEFAULT_MS,
            cx,
        ),
        (false, Some(detail)) => toast::error_with(done.title, detail, toast::DEFAULT_MS, cx),
        (false, None) => toast::error(done.title, cx),
    }
}

/// Asks for a folder on a worker.
pub fn pick_folder(current: Option<String>, done: impl FnOnce(PathBuf, &mut App) + Send + 'static) {
    ui_thread::spawn(
        "pick-folder",
        move || {
            if let Some(path) = std::env::var_os("HYDRA_DEV_PICK_FOLDERS") {
                return Some(PathBuf::from(path));
            }
            let mut dialog = crate::services::file_dialog::FileDialog::new();
            if let Some(current) = current.filter(|path| !path.is_empty()) {
                dialog = dialog.set_directory(current);
            }
            dialog.pick_folder()
        },
        move |picked, cx| {
            if let Some(picked) = picked {
                done(picked, cx);
            }
        },
    );
}

/// A path that only a dialog changes.
pub fn path_box(path: Option<&str>, placeholder: SharedString) -> gpui::Div {
    div()
        .flex_1()
        .min_w_0()
        .h(px(40.))
        .px(px(8.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme::border())
        .bg(hex(theme::DARK_BACKGROUND))
        .flex()
        .items_center()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .text_size(px(theme::BUTTON_SIZE))
        .text_color(hex(if path.is_some() { 0xdadbe1 } else { 0x757575 }))
        .child(path.map_or(placeholder, |path| path.to_string().into()))
}

pub fn labelled(label: SharedString, field: impl IntoElement, hint: SharedString) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(div().text_color(hex(theme::BODY)).child(label))
        .child(field)
        .child(note(hint))
}

struct BackupPanel {
    form: Form,
    remote: Entity<EditableTextState>,
    keep: Entity<EditableTextState>,
    testing: bool,
}

impl BackupPanel {
    fn new(cx: &mut Context<Self>) -> Self {
        let form = Form::stored(&prefs::get());
        let (remote, keep) = (text_state(cx), text_state(cx));
        remote.update(cx, |field, cx| field.emplace(&form.remote, cx));
        keep.update(cx, |field, cx| field.emplace(&form.keep, cx));
        Self {
            form,
            remote,
            keep,
            testing: false,
        }
    }

    fn current(&self, cx: &App) -> Form {
        Form {
            remote: self.remote.read(cx).as_str().to_string(),
            keep: self.keep.read(cx).as_str().to_string(),
            ..self.form.clone()
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        match self.current(cx).patch() {
            Some(patch) => {
                prefs::update(patch, cx);
                backup_controls::hide();
                toast::success(tr("settings.changes_saved"), cx);
            }
            None => toast::error(tr("settings.default_backups_to_keep_invalid"), cx),
        }
    }

    fn test(&mut self, cx: &mut Context<Self>) {
        self.testing = true;
        let panel = cx.entity().downgrade();
        backup_controls::test_storage(&self.current(cx), move |done, cx| {
            let _ = panel.update(cx, |panel, cx| {
                panel.testing = false;
                cx.notify();
            });
            report(done, cx);
        });
        cx.notify();
    }

    fn pick(&mut self, cx: &mut Context<Self>) {
        let panel = cx.entity().downgrade();
        pick_folder(Some(self.form.local_path.clone()), move |picked, cx| {
            let _ = panel.update(cx, |panel, cx| {
                panel.form.local_path = picked.to_string_lossy().into_owned();
                cx.notify();
            });
        });
    }
}

impl Render for BackupPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = cx.entity().downgrade();
        let backend = choice(
            "backup-backend",
            tr("settings.backup_backend"),
            vec![
                SelectOption::new("local", tr("settings.backup_backend_local")),
                SelectOption::new("rclone", tr("settings.backup_backend_rclone")),
            ],
            if self.form.rclone { "rclone" } else { "local" },
            false,
            move |value, cx| {
                let rclone = value == "rclone";
                let _ = panel.update(cx, |panel, cx| {
                    panel.form.rclone = rclone;
                    cx.notify();
                });
            },
            window,
            cx,
        );
        let has_folder = !self.form.local_path.is_empty();
        let place = if self.form.rclone {
            labelled(
                tr("settings.backup_rclone_remote"),
                text_field(
                    "backup-remote",
                    &self.remote,
                    "myremote:games-saves",
                    FieldTheme::Primary,
                ),
                tr("settings.backup_rclone_remote_hint"),
            )
        } else {
            labelled(
                tr("settings.backup_local_path"),
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(path_box(
                        has_folder.then_some(self.form.local_path.as_str()),
                        tr("settings.backup_local_path_placeholder"),
                    ))
                    .child(
                        button("backup-folder-change", ButtonTheme::Outline)
                            .label(tr("settings.change"))
                            .on_click(cx.listener(|panel, _, _, cx| panel.pick(cx))),
                    )
                    .when(has_folder, |row| {
                        row.child(
                            button("backup-folder-clear", ButtonTheme::Outline)
                                .label(tr("game_details.clear"))
                                .on_click(cx.listener(|panel, _, _, cx| {
                                    panel.form.local_path.clear();
                                    cx.notify();
                                })),
                        )
                    }),
                tr("settings.backup_local_path_hint"),
            )
        };
        let count = backup_controls::default_keep_placeholder();
        div()
            .pt(px(12.))
            .flex()
            .flex_col()
            .gap(px(16.))
            .map(super::group_box)
            .child(group_title(tr("settings.backup_backend")))
            .child(
                div()
                    .text_color(hex(theme::BODY))
                    .child(tr("settings.backup_backend_description")),
            )
            .child(backend)
            .child(place)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        checkbox(
                            "backup-new-games",
                            self.form.new_games,
                            tr("settings.auto_backup_new_games"),
                            false,
                        )
                        .on_click(cx.listener(|panel, _, _, cx| {
                            panel.form.new_games = !panel.form.new_games;
                            cx.notify();
                        })),
                    )
                    .child(note(tr("settings.auto_backup_new_games_description"))),
            )
            .child(labelled(
                tr("settings.default_backups_to_keep"),
                text_field(
                    "backup-keep",
                    &self.keep,
                    count.clone(),
                    FieldTheme::Primary,
                ),
                tr_with(
                    "settings.default_backups_to_keep_description",
                    &[("count", count.as_ref().into())],
                ),
            ))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        button("backup-save", ButtonTheme::Primary)
                            .label(tr("settings.save_changes"))
                            .on_click(cx.listener(|panel, _, _, cx| panel.save(cx))),
                    )
                    .child(
                        button("backup-test", ButtonTheme::Outline)
                            .label(tr("settings.backup_test_connection"))
                            .disabled(self.testing)
                            .on_click(cx.listener(|panel, _, _, cx| panel.test(cx))),
                    ),
            )
    }
}

impl SettingsPage {
    pub(super) fn backup_panel(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        window
            .use_keyed_state("settings-backup", cx, |_, cx| BackupPanel::new(cx))
            .into_any_element()
    }
}
