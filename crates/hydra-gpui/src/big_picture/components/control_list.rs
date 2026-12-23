//! The controls of `services::containment` in Big Picture: a block checkbox or
//! a dropdown select, with its description.

use std::rc::Rc;

use gpui::{AnyElement, App, IntoElement, ParentElement, SharedString, Styled, Window, div, px};
use hydra_bp_nav::{FocusDirection, FocusOverrideTarget, FocusOverrides};
use serde_json::Value;

use super::checkbox::Checkbox;
use super::dropdown_select::{DropdownOption, DropdownSelect};
use super::{exact, toast};
use crate::app::tr;
use crate::big_picture::nav::Handler;
use crate::big_picture::theme;
use crate::services::backup_controls::Done;
use crate::services::containment::{Control, Kind};

/// Gets the key and the value to store.
pub type OnChange = Rc<dyn Fn(&'static str, Value, &mut App)>;

/// The focus id of the control that stores `key`.
pub fn focus_id(prefix: &str, key: &str) -> String {
    format!("{prefix}-{key}")
}

/// The small text under a control.
pub fn note(text: SharedString) -> gpui::Div {
    div()
        .text_size(px(14.))
        .line_height(gpui::relative(1.4))
        .text_color(theme::text_secondary())
        .child(text)
}

/// `up` is where the first enabled control goes with Up.
pub fn control_list(
    prefix: &str,
    controls: &[Control],
    up: Option<FocusOverrideTarget>,
    on_change: &OnChange,
    window: &mut Window,
) -> AnyElement {
    let first = controls.iter().position(|control| !control.disabled);
    let rows: Vec<AnyElement> = controls
        .iter()
        .enumerate()
        .map(|(index, control)| {
            let id = focus_id(prefix, control.key);
            let mut overrides = FocusOverrides::new();
            if first == Some(index) {
                overrides.set(FocusDirection::Up, up.clone());
            }
            let text = exact(&tr(control.tip.unwrap_or(control.description)));
            let on_change = on_change.clone();
            match &control.kind {
                Kind::Toggle(on) => {
                    let toggled = control.toggled();
                    Checkbox::new(id, *on)
                        .label(exact(&tr(control.label)))
                        .secondary_text(text)
                        .block(true)
                        .disabled(control.disabled)
                        .navigation_overrides(overrides)
                        .on_change(move |_, _, cx| {
                            if let Some((key, value)) = toggled.clone() {
                                on_change(key, value, cx);
                            }
                        })
                        .render()
                }
                Kind::Choice(selected, options) => {
                    let options = options
                        .iter()
                        .map(|(value, label)| DropdownOption::new(*value, exact(&tr(label))))
                        .collect();
                    let changed = control.clone();
                    let select =
                        DropdownSelect::new(id, *selected, options, move |value, _, cx| {
                            if let Some((key, value)) = changed.chosen(value) {
                                on_change(key, value, cx);
                            }
                        })
                        .label(exact(&tr(control.label)))
                        .disabled(control.disabled)
                        .navigation_overrides(overrides)
                        .render(window);
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(theme::spacing(2.)))
                        .p(px(theme::spacing(2.)))
                        .child(select)
                        .child(note(text))
                        .into_any_element()
                }
            }
        })
        .collect();
    div()
        .flex()
        .flex_col()
        .gap(px(theme::spacing(2.)))
        .w_full()
        .children(rows)
        .into_any_element()
}

/// The toast at the end of a backup action or a storage test.
pub fn report(done: Done, cx: &mut App) {
    let options: hydra_bp_data::toast::ToastOptions<Handler> = hydra_bp_data::toast::ToastOptions {
        message: done.detail.map(|detail| detail.to_string()),
        fallback_visual: Some(hydra_bp_data::toast::FallbackVisual::Settings),
        ..Default::default()
    };
    match done.ok {
        true => toast::show_success(done.title, options, cx),
        false => toast::show_error(done.title, options, cx),
    }
}
