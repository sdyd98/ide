use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::component::input::{EditorState, Rope, RopeExt as _};
use gpui_kit::{prelude::*, *};
use ide_core::vim::{Key, VimText, clamp_normal};

use crate::theme::{EDITOR_FONT_FAMILY, EDITOR_FONT_SIZE, EDITOR_TEXT};

pub struct RopeText<'a>(pub &'a Rope);

impl VimText for RopeText<'_> {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn line_count(&self) -> usize {
        self.0.lines_len()
    }

    fn line_of(&self, offset: usize) -> usize {
        self.0.offset_to_point(offset.min(self.0.len())).row
    }

    fn line_start(&self, line: usize) -> usize {
        self.0.line_start_offset(line)
    }

    fn char_at(&self, offset: usize) -> Option<char> {
        if offset >= self.0.len() {
            return None;
        }
        self.0.char_at(offset)
    }

    fn char_before(&self, offset: usize) -> Option<char> {
        if offset == 0 || offset > self.0.len() {
            return None;
        }
        let start = self.0.floor_char_boundary(offset - 1);
        self.0.char_at(start)
    }

    fn slice(&self, range: Range<usize>) -> String {
        let end = range.end.min(self.0.len());
        let start = range.start.min(end);
        self.0.slice(start..end).to_string()
    }
}

pub fn vim_key(keystroke: &Keystroke) -> Option<Key> {
    let m = &keystroke.modifiers;
    if m.platform || m.alt || m.function {
        return None;
    }
    let key = keystroke.key.as_str();
    if m.control {
        if m.shift {
            return None;
        }
        if key == "[" {
            return Some(Key::Escape);
        }
        let mut chars = key.chars();
        return match (chars.next(), chars.next()) {
            (Some(c), None) if c.is_ascii_lowercase() => Some(Key::Ctrl(c)),
            _ => None,
        };
    }
    let named = match key {
        "escape" => Key::Escape,
        "enter" => Key::Enter,
        "backspace" => Key::Backspace,
        "delete" => Key::Delete,
        "tab" if !m.shift => Key::Tab,
        "up" => Key::Up,
        "down" => Key::Down,
        "left" => Key::Left,
        "right" => Key::Right,
        "home" => Key::Home,
        "end" => Key::End,
        "space" => Key::Char(' '),
        _ => return printable_key(keystroke).map(Key::Char),
    };
    Some(named)
}

fn single_char(text: &str) -> Option<char> {
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if !c.is_control() => Some(c),
        _ => None,
    }
}

fn printable_key(keystroke: &Keystroke) -> Option<char> {
    let typed = keystroke.key_char.as_deref().and_then(single_char);
    if let Some(c) = typed.filter(char::is_ascii) {
        return Some(c);
    }
    match single_char(&keystroke.key).filter(char::is_ascii) {
        Some(c) if keystroke.modifiers.shift && c.is_ascii_lowercase() => {
            Some(c.to_ascii_uppercase())
        }
        Some(c) => Some(c),
        None => typed,
    }
}

pub fn detect_indent_unit(rope: &Rope) -> String {
    let lines = rope.lines_len().min(400);
    let (mut tabs, mut spaces) = (0usize, 0usize);
    let mut widths = [0usize; 9];
    let mut previous = 0usize;
    for row in 0..lines {
        let line = rope.slice_line(row).to_string();
        if line.trim().is_empty() {
            continue;
        }
        if line.starts_with('\t') {
            tabs += 1;
            continue;
        }
        let width = line.chars().take_while(|c| *c == ' ').count();
        if width > 0 {
            spaces += 1;
        }
        let step = width.abs_diff(previous);
        if (2..=8).contains(&step) {
            widths[step] += 1;
        }
        previous = width;
    }
    if tabs > spaces {
        return "\t".into();
    }
    let best = (2..=8)
        .max_by_key(|w| (widths[*w], usize::from(*w == 4)))
        .filter(|w| widths[*w] > 0)
        .unwrap_or(4);
    " ".repeat(best)
}

pub struct VimInputProxy {
    editor: Entity<EditorState>,
    block_text: Rc<Cell<bool>>,
}

impl VimInputProxy {
    pub fn new(editor: Entity<EditorState>, block_text: Rc<Cell<bool>>) -> VimInputProxy {
        VimInputProxy { editor, block_text }
    }

    pub fn editor(&self) -> &Entity<EditorState> {
        &self.editor
    }

    pub fn set_editor(&mut self, editor: Entity<EditorState>) {
        self.editor = editor;
    }

    fn blocked(&self) -> bool {
        self.block_text.get()
    }
}

impl EntityInputHandler for VimInputProxy {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        self.editor.update(cx, |s, cx| {
            EntityInputHandler::text_for_range(s, range, adjusted_range, window, cx)
        })
    }

    fn selected_text_range(
        &mut self,
        ignore_disabled_input: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        self.editor.update(cx, |s, cx| {
            EntityInputHandler::selected_text_range(s, ignore_disabled_input, window, cx)
        })
    }

    fn marked_text_range(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.editor.update(cx, |s, cx| {
            EntityInputHandler::marked_text_range(s, window, cx)
        })
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |s, cx| EntityInputHandler::unmark_text(s, window, cx));
    }

    fn paste(&mut self, item: ClipboardItem, window: &mut Window, cx: &mut Context<Self>) {
        if self.blocked() {
            return;
        }
        self.editor
            .update(cx, |s, cx| EntityInputHandler::paste(s, item, window, cx));
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.blocked() {
            return;
        }
        self.editor.update(cx, |s, cx| {
            EntityInputHandler::replace_text_in_range(s, range, text, window, cx)
        });
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.blocked() {
            return;
        }
        self.editor.update(cx, |s, cx| {
            EntityInputHandler::replace_and_mark_text_in_range(
                s,
                range,
                new_text,
                new_selected_range,
                window,
                cx,
            )
        });
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        self.editor.update(cx, |s, cx| {
            EntityInputHandler::bounds_for_range(s, range_utf16, element_bounds, window, cx)
        })
    }

    fn selection_bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        self.editor.update(cx, |s, cx| {
            EntityInputHandler::selection_bounds_for_range(
                s,
                range_utf16,
                element_bounds,
                window,
                cx,
            )
        })
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        self.editor.update(cx, |s, cx| {
            EntityInputHandler::character_index_for_point(s, point, window, cx)
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.blocked() {
            return;
        }
        self.editor.update(cx, |s, cx| {
            EntityInputHandler::set_selected_text_range(s, range_utf16, window, cx)
        });
    }

    fn text_length_utf16(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<usize> {
        self.editor.update(cx, |s, cx| {
            EntityInputHandler::text_length_utf16(s, window, cx)
        })
    }

    fn accepts_text_input(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        !self.blocked()
            && self.editor.update(cx, |s, cx| {
                EntityInputHandler::accepts_text_input(s, window, cx)
            })
    }

    fn text_input_configuration(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> TextInputConfiguration {
        self.editor.update(cx, |s, cx| {
            EntityInputHandler::text_input_configuration(s, window, cx)
        })
    }
}

fn char_width(window: &mut Window) -> Pixels {
    let run = TextRun {
        len: 1,
        font: Font {
            family: EDITOR_FONT_FAMILY.into(),
            ..Default::default()
        },
        color: Hsla::transparent_black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window
        .text_system()
        .shape_line(SharedString::from("0"), px(EDITOR_FONT_SIZE), &[run], None)
        .width
}

pub fn vim_overlay(
    editor: Entity<EditorState>,
    proxy: Entity<VimInputProxy>,
    block_at: Option<usize>,
) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, cx| {
            let focus = editor.read(cx).focus_handle(cx);
            window.handle_input(&focus, ElementInputHandler::new(bounds, proxy.clone()), cx);
            let Some(at) = block_at else {
                return;
            };
            if !focus.is_focused(window) {
                return;
            }
            let state = editor.read(cx);
            let rope = state.text();
            let text = RopeText(rope);
            let at = clamp_normal(&text, at);
            let next = text.next_offset(at);
            let on_char = next > at && text.char_at(at).is_some_and(|c| c != '\n');
            let Some(mut rect) = state.range_to_bounds(&(at..if on_char { next } else { at }))
            else {
                return;
            };
            if !on_char || rect.size.width <= px(1.) {
                rect.size.width = char_width(window).max(px(2.));
            }
            let viewport = state.input_bounds();
            if rect.bottom() <= viewport.top() || rect.top() >= viewport.bottom() {
                return;
            }
            let mut color: Hsla = rgb(EDITOR_TEXT).into();
            color.a = 0.45;
            window.paint_quad(fill(rect, color));
        },
    )
    .absolute()
    .inset_0()
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Keystroke, Modifiers};
    use ide_core::vim::Key;

    use super::vim_key;

    fn stroke(key: &str, key_char: Option<&str>, shift: bool) -> Keystroke {
        Keystroke {
            modifiers: Modifiers {
                shift,
                ..Default::default()
            },
            key: key.into(),
            key_char: key_char.map(Into::into),
        }
    }

    #[test]
    fn korean_layout_keys_map_to_latin_letters() {
        assert_eq!(
            vim_key(&stroke("w", Some("ㅈ"), false)),
            Some(Key::Char('w'))
        );
        assert_eq!(
            vim_key(&stroke("g", Some("ㅎ"), true)),
            Some(Key::Char('G'))
        );
        assert_eq!(
            vim_key(&stroke("$", Some("$"), false)),
            Some(Key::Char('$'))
        );
        assert_eq!(
            vim_key(&stroke("j", Some("j"), false)),
            Some(Key::Char('j'))
        );
    }

    #[test]
    fn modifier_combos_and_named_keys() {
        let mut cmd_s = stroke("s", Some("s"), false);
        cmd_s.modifiers.platform = true;
        assert_eq!(vim_key(&cmd_s), None);
        let mut ctrl_r = stroke("r", None, false);
        ctrl_r.modifiers.control = true;
        assert_eq!(vim_key(&ctrl_r), Some(Key::Ctrl('r')));
        let mut ctrl_bracket = stroke("[", None, false);
        ctrl_bracket.modifiers.control = true;
        assert_eq!(vim_key(&ctrl_bracket), Some(Key::Escape));
        assert_eq!(vim_key(&stroke("escape", None, false)), Some(Key::Escape));
        assert_eq!(
            vim_key(&stroke("space", Some(" "), false)),
            Some(Key::Char(' '))
        );
    }
}
