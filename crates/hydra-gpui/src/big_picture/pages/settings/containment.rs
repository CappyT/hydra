//! The sandbox in the Compatibility tab, on Linux.

use std::rc::Rc;

use gpui::{AnyElement, App, IntoElement, ParentElement, Styled, Window, div, px};

use super::section::{header_return, settings_section, text, update_preference};
use crate::app::tr;
use crate::big_picture::components::control_list::{OnChange, control_list, focus_id};
use crate::big_picture::nav::{self, elements::Group};
use crate::big_picture::theme;
use crate::services::containment::{Tools, global_controls};
use crate::services::prefs;

const PREFIX: &str = "compatibility-sandbox";
const REGION_ID: &str = "compatibility-sandbox-region";

/// The first control that takes the focus. The switches of a missing program
/// are disabled, so there can be none.
pub fn first_focus() -> Option<String> {
    let (protections, permissions) = global_controls(&prefs::get(), Tools::installed());
    let mut controls = protections.iter().chain(&permissions);
    controls
        .find(|control| !control.disabled)
        .map(|control| focus_id(PREFIX, control.key))
}

pub fn render(window: &mut Window) -> AnyElement {
    let (protections, permissions) = global_controls(&prefs::get(), Tools::installed());
    let on_change: OnChange = Rc::new(|key, value, cx: &mut App| update_preference(key, value, cx));
    Group::vertical(REGION_ID).scope(|| {
        div()
            .relative()
            .flex()
            .flex_col()
            .gap(px(theme::spacing(8.)))
            .w_full()
            .child(nav::elements::region_probe(REGION_ID))
            .child(settings_section(
                &tr("settings.sandbox_section_title"),
                text(&tr("settings.sandbox_section_description")),
                Some(control_list(
                    PREFIX,
                    &protections,
                    Some(header_return()),
                    &on_change,
                    window,
                )),
            ))
            .child(settings_section(
                &tr("settings.sandbox_permissions"),
                text(&tr("settings.sandbox_permissions_description")),
                Some(control_list(PREFIX, &permissions, None, &on_change, window)),
            ))
            .into_any_element()
    })
}
