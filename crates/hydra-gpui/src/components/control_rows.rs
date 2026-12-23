//! The controls of `services::containment` on the desktop: a checkbox or a
//! select, with its description below.

use std::rc::Rc;

use gpui::{
    AnyElement, App, Context, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use serde_json::Value;

use super::checkbox::checkbox;
use super::select::{Select, SelectLook, SelectOption};
use super::tooltip::{self, Place};
use crate::app::tr;
use crate::services::containment::{Control, Kind};
use crate::theme::{self, hex};

type OnChoice = Rc<dyn Fn(&str, &mut App)>;
/// Gets the key and the value to store.
pub type OnChange = Rc<dyn Fn(&'static str, Value, &mut App)>;

/// A select with its own state, for a caller without a view of its own.
#[derive(Default)]
struct ChoiceField {
    id: &'static str,
    select: Select,
    options: Vec<SelectOption>,
    value: SharedString,
    disabled: bool,
    on_choice: Option<OnChoice>,
}

impl Render for ChoiceField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.select.render_with(
            self.id,
            &self.options,
            &self.value,
            false,
            SelectLook {
                fit_content: false,
                disabled: self.disabled,
            },
            window,
            cx,
            |field| &mut field.select,
            |field, value, _, cx| {
                if let Some(on_choice) = field.on_choice.clone() {
                    cx.defer(move |cx| on_choice(&value, cx));
                }
            },
        )
    }
}

/// A select of the full width under its label. `id` is unique in the window.
pub fn choice(
    id: &'static str,
    label: SharedString,
    options: Vec<SelectOption>,
    value: &str,
    disabled: bool,
    on_choice: impl Fn(&str, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let field = window.use_keyed_state(SharedString::from(id), cx, |_, _| ChoiceField::default());
    let value = SharedString::from(value.to_string());
    field.update(cx, |field, _| {
        field.id = id;
        field.options = options;
        field.value = value;
        field.disabled = disabled;
        field.on_choice = Some(Rc::new(on_choice));
    });
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(div().text_color(hex(theme::BODY)).child(label))
        .child(field)
        .into_any_element()
}

/// The small text under a control.
pub fn note(text: SharedString) -> gpui::Div {
    div()
        .text_size(px(theme::SMALL_SIZE))
        .line_height(px(18.))
        .text_color(hex(theme::MUTED))
        .child(text)
}

pub fn control_rows(
    controls: &[Control],
    on_change: &OnChange,
    window: &mut Window,
    cx: &mut App,
) -> Vec<AnyElement> {
    let row = |control: &Control, window: &mut Window, cx: &mut App| {
        let on_change = on_change.clone();
        let field = match &control.kind {
            Kind::Toggle(on) => {
                let id = SharedString::from(format!("control-{}", control.key));
                let toggled = control.toggled();
                let field = checkbox(id.clone(), *on, tr(control.label), control.disabled)
                    .on_click(move |_, _, cx| {
                        if let Some((key, value)) = toggled.clone() {
                            on_change(key, value, cx);
                        }
                    });
                let tip = control.tip.map(tr).unwrap_or_default();
                tooltip::attach(field, id, tip, Place::Top).into_any_element()
            }
            Kind::Choice(selected, options) => {
                let options = options
                    .iter()
                    .map(|(value, label)| SelectOption::new(*value, tr(label)))
                    .collect();
                let changed = control.clone();
                choice(
                    control.key,
                    tr(control.label),
                    options,
                    selected,
                    control.disabled,
                    move |value, cx| {
                        if let Some((key, value)) = changed.chosen(value) {
                            on_change(key, value, cx);
                        }
                    },
                    window,
                    cx,
                )
            }
        };
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(field)
            .child(note(tr(control.description)))
            .into_any_element()
    };
    controls
        .iter()
        .map(|control| row(control, window, cx))
        .collect()
}
