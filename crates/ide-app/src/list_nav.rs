use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::{prelude::*, *};
use ide_core::vim::Key;

use crate::vim_ui;

pub struct VimKeys(pub bool);

impl Global for VimKeys {}

pub fn vim_keys_on(cx: &App) -> bool {
    cx.try_global::<VimKeys>().is_some_and(|v| v.0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListKey {
    Up,
    Down,
    First,
    Last,
    Open,
    Collapse,
    Expand,
}

pub fn list_key(keystroke: &Keystroke, vim: bool) -> Option<ListKey> {
    let m = &keystroke.modifiers;
    if m.platform || m.alt || m.control || m.function {
        return None;
    }
    let plain = match keystroke.key.as_str() {
        "up" => Some(ListKey::Up),
        "down" => Some(ListKey::Down),
        "left" => Some(ListKey::Collapse),
        "right" => Some(ListKey::Expand),
        "enter" => Some(ListKey::Open),
        "home" => Some(ListKey::First),
        "end" => Some(ListKey::Last),
        _ => None,
    };
    if plain.is_some() || !vim {
        return plain;
    }
    match vim_ui::vim_key(keystroke)? {
        Key::Char('j') => Some(ListKey::Down),
        Key::Char('k') => Some(ListKey::Up),
        Key::Char('h') => Some(ListKey::Collapse),
        Key::Char('l') => Some(ListKey::Expand),
        Key::Char('o') => Some(ListKey::Open),
        Key::Char('g') => Some(ListKey::First),
        Key::Char('G') => Some(ListKey::Last),
        _ => None,
    }
}

pub fn step<T: PartialEq + Clone>(items: &[T], current: Option<&T>, key: ListKey) -> Option<T> {
    let last = items.len().checked_sub(1)?;
    let at = current.and_then(|c| items.iter().position(|item| item == c));
    let next = match (key, at) {
        (ListKey::First, _) => 0,
        (ListKey::Last, _) => last,
        (ListKey::Down, None) => 0,
        (ListKey::Up, None) => last,
        (ListKey::Down, Some(ix)) => (ix + 1).min(last),
        (ListKey::Up, Some(ix)) => ix.saturating_sub(1),
        (_, Some(ix)) => ix,
        (_, None) => return None,
    };
    items.get(next).cloned()
}

pub struct ListFocus {
    focus_handle: FocusHandle,
    scroll: ScrollHandle,
    reveal: Rc<Cell<bool>>,
}

impl ListFocus {
    pub fn new(cx: &mut App) -> ListFocus {
        ListFocus {
            focus_handle: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            reveal: Rc::new(Cell::new(false)),
        }
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    pub fn scroll(&self) -> &ScrollHandle {
        &self.scroll
    }

    pub fn is_focused(&self, window: &Window) -> bool {
        self.focus_handle.is_focused(window)
    }

    pub fn request_reveal(&self) {
        self.reveal.set(true);
    }

    pub fn marker(&self) -> impl IntoElement + use<> {
        reveal_marker(self.scroll.clone(), Rc::clone(&self.reveal))
    }

    pub fn key(&self, event: &KeyDownEvent, window: &Window, cx: &App) -> Option<ListKey> {
        if !self.is_focused(window) {
            return None;
        }
        list_key(&event.keystroke, vim_keys_on(cx))
    }
}

pub fn reveal_marker(handle: ScrollHandle, request: Rc<Cell<bool>>) -> impl IntoElement + use<> {
    canvas(
        move |bounds, window, _| {
            if !request.replace(false) {
                return;
            }
            let viewport = handle.bounds();
            let offset = handle.offset();
            let shift = if bounds.top() < viewport.top() {
                viewport.top() - bounds.top()
            } else if bounds.bottom() > viewport.bottom() {
                (viewport.bottom() - bounds.bottom()).max(viewport.top() - bounds.top())
            } else {
                return;
            };
            handle.set_offset(point(offset.x, offset.y + shift));
            window.refresh();
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Keystroke, Modifiers};

    use super::{ListKey, list_key, step};

    fn stroke(key: &str, key_char: Option<&str>) -> Keystroke {
        Keystroke {
            modifiers: Modifiers::default(),
            key: key.into(),
            key_char: key_char.map(Into::into),
        }
    }

    #[test]
    fn arrows_always_and_letters_only_with_vim() {
        assert_eq!(list_key(&stroke("down", None), false), Some(ListKey::Down));
        assert_eq!(list_key(&stroke("enter", None), false), Some(ListKey::Open));
        assert_eq!(list_key(&stroke("j", Some("j")), false), None);
        assert_eq!(
            list_key(&stroke("j", Some("ㅓ")), true),
            Some(ListKey::Down)
        );
        assert_eq!(list_key(&stroke("k", Some("k")), true), Some(ListKey::Up));
        assert_eq!(list_key(&stroke("x", Some("x")), true), None);
    }

    #[test]
    fn steps_stay_inside_the_list() {
        let items = [10, 20, 30];
        assert_eq!(step(&items, None, ListKey::Down), Some(10));
        assert_eq!(step(&items, None, ListKey::Up), Some(30));
        assert_eq!(step(&items, Some(&30), ListKey::Down), Some(30));
        assert_eq!(step(&items, Some(&10), ListKey::Up), Some(10));
        assert_eq!(step(&items, Some(&20), ListKey::Last), Some(30));
        assert_eq!(step::<i32>(&[], None, ListKey::Down), None);
    }
}
