//! The Backup category of the options modal: the save backups of one game,
//! without an account.

use std::rc::Rc;

use gpui::{
    AnyElement, App, Context, Entity, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::*, px, svg,
};
use gpui_elements::editable_text::{EditableTextState, TextChanged};
use hydra_local_save::Artifact;

use super::compat::header;
use crate::app::{self, tr, tr_with};
use crate::assets::icon;
use crate::components::checkbox::checkbox;
use crate::components::context_menu::{self, Item};
use crate::components::control_rows::note;
use crate::components::modal::{self, Confirm};
use crate::components::prompt::{self, Prompt};
use crate::components::text_field::{FieldTheme, text_field, text_state};
use crate::components::{ButtonTheme, button};
use crate::pages::settings::backup::{labelled, path_box, pick_folder, report};
use crate::services::backup_controls::{self as backups, Action, Busy, Shown};
use crate::services::prefs;
use crate::theme::{self, hex, white};

const LABEL_LENGTH: usize = 255;

fn run(key: &str, action: Action, cx: &mut App) {
    backups::run(key, action, report, cx);
}

fn confirm(key: &str, action: Action, cx: &mut App) {
    let (stem, label) = match action {
        Action::Delete(_) => ("delete_backup", "game_details.delete_backup"),
        _ => ("restore_backup", "fork.restore_backup"),
    };
    let key = key.to_string();
    modal::confirm(
        Confirm::new(
            tr(&format!("fork.{stem}_title")),
            tr(&format!("fork.{stem}_description")),
            tr(label),
            tr("game_details.cancel"),
            true,
            move |_, cx| run(&key, action, cx),
        ),
        cx,
    );
}

fn rename(key: &str, backup: Artifact, cx: &mut App) {
    let key = key.to_string();
    prompt::show(
        Prompt {
            title: tr("game_details.rename_artifact"),
            description: Some(tr("game_details.rename_artifact_description")),
            body: None,
            label: tr("game_details.artifact_name_label"),
            placeholder: tr("game_details.artifact_name_placeholder"),
            text: backup.label.clone().unwrap_or_default(),
            confirm_label: tr("game_details.save_changes"),
            confirm_icon: None,
            cancel_label: tr("game_details.cancel"),
            max_len: Some(LABEL_LENGTH),
            needs_text: true,
            submit_on_enter: true,
            on_submit: Rc::new(move |label, _, cx| {
                prompt::close(cx);
                let label = label.trim().to_string();
                run(&key, Action::Rename(backup.clone(), label), cx);
            }),
        },
        cx,
    );
}

/// The date of a backup in the language of the app.
pub(crate) fn date(backup: &Artifact) -> String {
    hydra_core::library::parse_iso_millis(&backup.created_at)
        .map(|ms| hydra_i18n::date::format_date_time(app::i18n().language(), ms))
        .unwrap_or_default()
}

pub(crate) fn name(backup: &Artifact) -> SharedString {
    match backup.label.as_deref() {
        Some(label) if !label.is_empty() => label.to_string().into(),
        _ => tr_with(
            "game_details.backup_from",
            &[("date", date(backup).as_str().into())],
        ),
    }
}

/// The line above the list, empty when the list says it all.
pub(crate) fn state(shown: &Shown) -> SharedString {
    match (shown.busy, &shown.error) {
        (Some(Busy::BackUp), _) => tr("game_details.uploading_backup"),
        (Some(Busy::Restore), _) => tr("fork.restoring_backup"),
        (_, Some(error)) => format!("{}: {error}", tr("fork.backups_unavailable")).into(),
        _ if shown.backups.is_empty() && !shown.loading => tr("game_details.no_backups"),
        _ => SharedString::default(),
    }
}

struct LocalSaves {
    key: String,
    keep: Entity<EditableTextState>,
    keep_valid: bool,
    _sub: gpui::Subscription,
}

impl LocalSaves {
    fn new(key: String, cx: &mut Context<Self>) -> Self {
        let keep = text_state(cx);
        let stored = backups::game_values(&prefs::get(), &backups::record(&key)).keep;
        keep.update(cx, |field, cx| field.emplace(&stored, cx));
        let sub = cx.subscribe(&keep, |panel: &mut Self, field, _: &TextChanged, cx| {
            let text = field.read(cx).as_str().to_string();
            panel.keep_valid = backups::set_keep(&app::db(), &panel.key, &text);
            cx.notify();
        });
        // a list from an earlier visit can be old
        backups::hide();
        Self {
            key,
            keep,
            keep_valid: true,
            _sub: sub,
        }
    }

    fn row(&self, index: usize, backup: &Artifact, shown: &Shown) -> AnyElement {
        let busy = shown.busy.is_some();
        let this_device = !shown.device.is_empty() && backup.device_id == shown.device;
        let line = |glyph: &'static str, text: String| {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .text_size(px(theme::SMALL_SIZE))
                .text_color(hex(theme::MUTED))
                .child(
                    svg()
                        .path(icon(glyph))
                        .size(px(14.))
                        .flex_none()
                        .text_color(hex(theme::MUTED)),
                )
                .child(text)
        };
        let restored = (self.key.clone(), backup.clone());
        let menu = (self.key.clone(), backup.clone());
        div()
            .p(px(16.))
            .rounded(px(8.))
            .border_1()
            .border_color(theme::border())
            .bg(hex(theme::DARK_BACKGROUND))
            .flex()
            .items_center()
            .gap(px(16.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_color(white(1.0))
                                    .child(name(backup)),
                            )
                            .when(backup.is_frozen, |row| {
                                row.child(
                                    svg()
                                        .path(icon("pin"))
                                        .size(px(14.))
                                        .flex_none()
                                        .text_color(hex(theme::MUTED)),
                                )
                            })
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(theme::SMALL_SIZE))
                                    .text_color(hex(theme::MUTED))
                                    .child(crate::data::format_bytes(backup.size_bytes as f64)),
                            ),
                    )
                    .child(line(
                        "device-desktop",
                        match this_device {
                            true => {
                                format!("{} ({})", backup.hostname, tr("game_details.this_device"))
                            }
                            false => backup.hostname.clone(),
                        },
                    ))
                    .child(line("clock", date(backup))),
            )
            .child(
                button(("local-save-restore", index), ButtonTheme::Outline)
                    .flex_none()
                    .label(tr("fork.restore_backup"))
                    .disabled(busy)
                    .on_click(move |_, _, cx| {
                        confirm(&restored.0, Action::Restore(restored.1.clone()), cx)
                    }),
            )
            .child(
                button(("local-save-menu", index), ButtonTheme::Outline)
                    .flex_none()
                    .label(tr("game_details.options"))
                    .disabled(busy)
                    .on_click(move |event, _, cx| {
                        let (key, backup) = menu.clone();
                        let at = event.position();
                        let protect = match backup.is_frozen {
                            true => "game_details.unfreeze_backup",
                            false => "game_details.freeze_backup",
                        };
                        let items = vec![
                            Item::new("rename", tr("game_details.rename_artifact"), "pencil"),
                            Item::new("protect", tr(protect), "pin"),
                            Item::new("delete", tr("game_details.delete_backup"), "trash-16")
                                .danger()
                                .disabled(backup.is_frozen),
                        ];
                        context_menu::show(
                            f32::from(at.x),
                            f32::from(at.y),
                            items,
                            false,
                            move |id, _, cx| {
                                let backup = backup.clone();
                                match id {
                                    "rename" => rename(&key, backup, cx),
                                    "delete" => confirm(&key, Action::Delete(backup), cx),
                                    _ => {
                                        let on = !backup.is_frozen;
                                        run(&key, Action::Protect(backup, on), cx);
                                    }
                                }
                            },
                            None,
                            cx,
                        );
                    }),
            )
            .into_any_element()
    }
}

impl Render for LocalSaves {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        backups::show(&self.key);
        let shown = backups::shown();
        let values = backups::game_values(&prefs::get(), &backups::record(&self.key));
        let busy = shown.busy.is_some();
        let (automatic, can_toggle) = (values.automatic, values.can_automatic);
        let default_keep = SharedString::from(values.default_keep.to_string());
        let folder = shown.save_folder.clone();
        let (toggled, picked, cleared, created) = (
            self.key.clone(),
            self.key.clone(),
            self.key.clone(),
            self.key.clone(),
        );
        let current = folder.clone();
        let rows: Vec<AnyElement> = shown
            .backups
            .iter()
            .enumerate()
            .map(|(index, backup)| self.row(index, backup, &shown))
            .collect();
        div()
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(header(
                tr("settings.backup"),
                Some(tr("game_details.cloud_save_local_description")),
            ))
            .child(
                checkbox(
                    "local-save-automatic",
                    automatic,
                    tr("game_details.enable_automatic_cloud_sync"),
                    !can_toggle,
                )
                .on_click(move |_, _, cx| {
                    if can_toggle {
                        backups::set_automatic(&app::db(), &toggled, !automatic);
                        cx.refresh_windows();
                    }
                }),
            )
            .child(
                labelled(
                    tr("game_details.backups_to_keep"),
                    text_field(
                        "local-save-keep",
                        &self.keep,
                        default_keep.clone(),
                        FieldTheme::Dark,
                    ),
                    tr_with(
                        "game_details.backups_to_keep_description",
                        &[("count", default_keep.as_ref().into())],
                    ),
                )
                .when(!self.keep_valid, |column| {
                    column.child(
                        div()
                            .text_size(px(theme::SMALL_SIZE))
                            .text_color(hex(theme::ERROR))
                            .child(tr("fork.keep_invalid")),
                    )
                }),
            )
            .child(labelled(
                tr("fork.save_folder"),
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(path_box(
                        folder.as_deref(),
                        tr("fork.save_folder_automatic"),
                    ))
                    .child(
                        button("local-save-folder", ButtonTheme::Outline)
                            .glyph("file-directory", 16.)
                            .label(tr("game_details.select_executable"))
                            .disabled(busy)
                            .on_click(move |_, _, _| {
                                let key = picked.clone();
                                pick_folder(current.clone(), move |folder, cx| {
                                    run(&key, Action::SaveFolder(Some(folder)), cx)
                                });
                            }),
                    )
                    .when(folder.is_some(), |row| {
                        row.child(
                            button("local-save-folder-clear", ButtonTheme::Outline)
                                .label(tr("game_details.clear"))
                                .disabled(busy)
                                .on_click(move |_, _, cx| {
                                    run(&cleared, Action::SaveFolder(None), cx)
                                }),
                        )
                    }),
                tr("fork.save_folder_description"),
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(16.))
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(hex(theme::BODY))
                            .child(format!(
                                "{} ({})",
                                tr("game_details.backups"),
                                shown.backups.len()
                            )),
                    )
                    .child(
                        button("local-save-create", ButtonTheme::Primary)
                            .flex_none()
                            .label(tr("game_details.create_backup"))
                            .disabled(busy)
                            .on_click(move |_, _, cx| run(&created, Action::BackUp, cx)),
                    ),
            )
            .child(note(state(&shown)))
            .child(div().flex().flex_col().gap(px(8.)).children(rows))
    }
}

pub(super) fn panel(key: &str, window: &mut Window, cx: &mut App) -> AnyElement {
    let id = SharedString::from(format!("local-saves-{key}"));
    let key = key.to_string();
    window
        .use_keyed_state(id, cx, |_, cx| LocalSaves::new(key, cx))
        .into_any_element()
}
