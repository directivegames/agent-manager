//! A yes-or-no question before a change that is hard to undo.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::h_flex;
use gpui_kit::*;

/// What the dialog says and what its OK button does.
pub struct Question {
    pub title: SharedString,
    pub body: SharedString,
    /// The OK button's label, a verb such as "Discard".
    pub ok: SharedString,
    /// Whether the OK button is red: the change throws something away.
    pub danger: bool,
}

/// Asks `question`; runs `on_ok` only if the user agrees.
pub fn confirm(
    question: Question,
    window: &mut Window,
    cx: &mut App,
    on_ok: impl Fn(&mut Window, &mut App) + 'static,
) {
    let on_ok = Rc::new(on_ok);
    let Question {
        title,
        body,
        ok,
        danger,
    } = question;
    // OK starts with the focus. Left and Right move it between the buttons,
    // and Enter answers with the one that has it. The builder runs on every
    // frame; focus OK only once.
    let ok_focus = cx.focus_handle();
    let cancel_focus = cx.focus_handle();
    let first = Cell::new(true);
    window.open_alert_dialog(cx, move |alert, window, cx| {
        if first.replace(false) {
            ok_focus.focus(window, cx);
        }
        let (on_enter, on_click) = (on_ok.clone(), on_ok.clone());
        let (left, right) = (cancel_focus.clone(), ok_focus.clone());
        let cancel_has_focus = cancel_focus.clone();
        let variant = if danger {
            ButtonVariant::Danger
        } else {
            ButtonVariant::Primary
        };
        alert
            .title(title.clone())
            .description(body.clone())
            .footer(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap_2()
                    .on_key_down(move |event, window, cx| {
                        let target = match event.keystroke.key.as_str() {
                            "left" => &left,
                            "right" => &right,
                            _ => return,
                        };
                        cx.stop_propagation();
                        target.focus(window, cx);
                    })
                    .child(
                        Button::new("confirm-cancel")
                            .label("Cancel")
                            .track_focus(&cancel_focus)
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("confirm-ok")
                            .label(ok.clone())
                            .with_variant(variant)
                            .track_focus(&ok_focus)
                            .on_click(move |_, window, cx| {
                                window.close_dialog(cx);
                                on_click(window, cx);
                            }),
                    ),
            )
            // Enter: the dialog's own binding, whichever button has the focus.
            .on_ok(move |_, window, cx| {
                if !cancel_has_focus.is_focused(window) {
                    on_enter(window, cx);
                }
                true
            })
    });
}
