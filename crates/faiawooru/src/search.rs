//! A one-line search field, after GPUI's `input` example. Typing goes through GPUI's input handler, so IME
//! composition (Japanese, Chinese…) works. It has a caret and a selection:
//! - Left / Right, Home / End move (Ctrl / Alt+Left / Right by word; Cmd+Left / Right on macOS go to the ends),
//!   with Shift they select; Ctrl+A (Cmd+A) selects everything.
//! - Backspace / Delete remove the selection or one character (with Ctrl / Alt, a word).
//! - Ctrl+C / X / V (Cmd on macOS) copy, cut and paste.
//! - Click places the caret, drag or Shift+click selects, double click selects a word, triple click everything.
//! - Escape clears the field, or, when it is empty, gives the focus back (the `Dismissed` event).

use gpui::prelude::FluentBuilder;
use gpui::*;
use std::ops::Range;

use crate::theme::{ACCENT, BORDER, FAINT, MUTED, PANEL, TEXT};

pub struct SearchBox {
    text: String,
    /// Byte range; empty for a plain caret.
    selected: Range<usize>,
    /// The caret is at `selected.start` (selecting leftwards).
    reversed: bool,
    /// The IME composition in progress, as a byte range of `text`.
    marked: Option<Range<usize>>,
    pub focus: FocusHandle,
    placeholder: SharedString,
    /// Where the text was last painted, for mouse positions and the IME window.
    last_line: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    dragging: bool,
}

/// Escape on an empty field: whoever owns the field takes the focus back.
pub struct Dismissed;
impl EventEmitter<Dismissed> for SearchBox {}

impl SearchBox {
    pub fn new(placeholder: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        SearchBox {
            text: String::new(),
            selected: 0..0,
            reversed: false,
            marked: None,
            focus: cx.focus_handle(),
            placeholder: placeholder.into(),
            last_line: None,
            last_bounds: None,
            dragging: false,
        }
    }

    /// The query, without an unfinished IME composition.
    pub fn query(&self) -> String {
        match &self.marked {
            Some(m) => format!("{}{}", &self.text[..m.start], &self.text[m.end..]),
            None => self.text.clone(),
        }
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.text.clear();
        self.selected = 0..0;
        self.reversed = false;
        self.marked = None;
        cx.notify();
    }

    fn caret(&self) -> usize {
        if self.reversed { self.selected.start } else { self.selected.end }
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.selected = offset..offset;
        self.reversed = false;
        cx.notify();
    }

    /// Moves the caret end of the selection, keeping the other end.
    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        if self.reversed {
            self.selected.start = offset;
        } else {
            self.selected.end = offset;
        }
        if self.selected.end < self.selected.start {
            self.reversed = !self.reversed;
            self.selected = self.selected.end..self.selected.start;
        }
        cx.notify();
    }

    fn previous_char(&self, offset: usize) -> usize {
        self.text[..offset].char_indices().next_back().map_or(0, |(i, _)| i)
    }

    fn next_char(&self, offset: usize) -> usize {
        self.text[offset..].chars().next().map_or(offset, |c| offset + c.len_utf8())
    }

    /// The start of the word before `offset` (skipping spaces first).
    fn previous_word(&self, offset: usize) -> usize {
        let before = &self.text[..offset];
        let trimmed = before.trim_end();
        trimmed.rfind(char::is_whitespace).map_or(0, |i| i + trimmed[i..].chars().next().unwrap().len_utf8())
    }

    /// The end of the word after `offset` (skipping spaces first).
    fn next_word(&self, offset: usize) -> usize {
        let after = &self.text[offset..];
        let start = after.len() - after.trim_start().len();
        after[start..].find(char::is_whitespace).map_or(self.text.len(), |i| offset + start + i)
    }

    fn word_at(&self, offset: usize) -> Range<usize> {
        let start = self.text[..offset].rfind(char::is_whitespace).map_or(0, |i| i + 1);
        let end = self.text[offset..].find(char::is_whitespace).map_or(self.text.len(), |i| offset + i);
        start..end
    }

    fn replace_selection(&mut self, text: &str, cx: &mut Context<Self>) {
        let range = self.selected.clone();
        self.text.replace_range(range.clone(), text);
        self.move_to(range.start + text.len(), cx);
        self.marked = None;
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        // Keys mid-composition belong to the IME.
        if self.marked.is_some() {
            return;
        }
        let m = &event.keystroke.modifiers;
        let shift = m.shift;
        // Word-wise: Ctrl on Windows / Linux, Option on macOS. To the ends: Cmd on macOS.
        let by_word = if cfg!(target_os = "macos") { m.alt } else { m.control };
        let to_end = cfg!(target_os = "macos") && m.platform;
        let caret = self.caret();
        let target = |this: &Self, forward: bool| match (forward, to_end, by_word) {
            (false, true, _) => 0,
            (true, true, _) => this.text.len(),
            (false, _, true) => this.previous_word(caret),
            (true, _, true) => this.next_word(caret),
            (false, ..) => this.previous_char(caret),
            (true, ..) => this.next_char(caret),
        };
        match event.keystroke.key.as_str() {
            "left" | "right" => {
                let forward = event.keystroke.key == "right";
                if shift {
                    self.select_to(target(self, forward), cx);
                } else if !self.selected.is_empty() && !by_word && !to_end {
                    // Collapse the selection to the side the arrow points to.
                    self.move_to(if forward { self.selected.end } else { self.selected.start }, cx);
                } else {
                    self.move_to(target(self, forward), cx);
                }
            }
            "home" | "end" => {
                let offset = if event.keystroke.key == "home" { 0 } else { self.text.len() };
                if shift { self.select_to(offset, cx) } else { self.move_to(offset, cx) }
            }
            "backspace" | "delete" => {
                if self.selected.is_empty() {
                    let forward = event.keystroke.key == "delete";
                    self.select_to(target(self, forward), cx);
                }
                self.replace_selection("", cx);
            }
            "a" if m.secondary() => {
                self.selected = 0..self.text.len();
                self.reversed = false;
                cx.notify();
            }
            "c" | "x" if m.secondary() => {
                if !self.selected.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(self.text[self.selected.clone()].to_string()));
                    if event.keystroke.key == "x" {
                        self.replace_selection("", cx);
                    }
                }
            }
            "v" if m.secondary() => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    self.replace_selection(&text.replace(['\r', '\n'], " "), cx);
                }
            }
            "escape" if self.text.is_empty() => cx.emit(Dismissed),
            "escape" => self.clear(cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn index_at(&self, position: Point<Pixels>) -> usize {
        match (&self.last_bounds, &self.last_line) {
            (Some(bounds), Some(line)) if !self.text.is_empty() => {
                line.closest_index_for_x(position.x - bounds.left()).min(self.text.len())
            }
            _ => 0,
        }
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus);
        let index = self.index_at(event.position);
        match event.click_count {
            2 => {
                self.selected = self.word_at(index);
                self.reversed = false;
                cx.notify();
            }
            n if n >= 3 => {
                self.selected = 0..self.text.len();
                self.reversed = false;
                cx.notify();
            }
            _ => {
                self.dragging = true;
                if event.modifiers.shift { self.select_to(index, cx) } else { self.move_to(index, cx) }
            }
        }
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.dragging {
            self.select_to(self.index_at(event.position), cx);
        }
    }

    fn utf16_to_byte(&self, utf16: usize) -> usize {
        let mut count = 0;
        for (i, c) in self.text.char_indices() {
            if count >= utf16 {
                return i;
            }
            count += c.len_utf16();
        }
        self.text.len()
    }

    fn byte_to_utf16(&self, byte: usize) -> usize {
        self.text[..byte.min(self.text.len())].encode_utf16().count()
    }

    fn bytes(&self, utf16: &Range<usize>) -> Range<usize> {
        self.utf16_to_byte(utf16.start)..self.utf16_to_byte(utf16.end)
    }

    fn utf16(&self, bytes: &Range<usize>) -> Range<usize> {
        self.byte_to_utf16(bytes.start)..self.byte_to_utf16(bytes.end)
    }

    /// Where new text goes: the given range, else the composition, else the selection.
    fn target(&self, range: Option<Range<usize>>) -> Range<usize> {
        range.map(|r| self.bytes(&r)).or(self.marked.clone()).unwrap_or(self.selected.clone())
    }
}

impl EntityInputHandler for SearchBox {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let bytes = self.bytes(&range);
        *adjusted = Some(self.utf16(&bytes));
        Some(self.text[bytes].to_string())
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: self.utf16(&self.selected), reversed: self.reversed })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|m| self.utf16(m))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(&mut self, range: Option<Range<usize>>, text: &str, _: &mut Window, cx: &mut Context<Self>) {
        let target = self.target(range);
        self.text.replace_range(target.clone(), text);
        self.marked = None;
        self.move_to(target.start + text.len(), cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected_in_text: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = self.target(range);
        let start = target.start;
        self.text.replace_range(target, text);
        self.marked = (!text.is_empty()).then(|| start..start + text.len());
        // The IME's caret inside the composition, in UTF-16 units of `text`.
        let caret = |utf16: usize| {
            start + text.char_indices().scan(0, |n, (i, c)| {
                let here = *n;
                *n += c.len_utf16();
                Some((here, i))
            })
            .find(|(n, _)| *n >= utf16)
            .map_or(text.len(), |(_, i)| i)
        };
        self.selected = selected_in_text.map_or(start + text.len()..start + text.len(), |r| caret(r.start)..caret(r.end));
        self.reversed = false;
        cx.notify();
    }

    /// Lets the IME candidate window open right under the text it is about.
    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let line = self.last_line.as_ref()?;
        let bytes = self.bytes(&range);
        Some(Bounds::from_corners(
            point(element_bounds.left() + line.x_for_index(bytes.start), element_bounds.top()),
            point(element_bounds.left() + line.x_for_index(bytes.end), element_bounds.bottom()),
        ))
    }

    fn character_index_for_point(&mut self, point: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        let bounds = self.last_bounds?;
        let index = self.last_line.as_ref()?.index_for_x(point.x - bounds.left())?;
        Some(self.byte_to_utf16(index))
    }
}

impl Render for SearchBox {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.is_focused(window);
        let empty = self.text.is_empty();

        div()
            .id("search")
            .w_full()
            .h(px(28.))
            .px_2()
            .flex()
            .items_center()
            .gap_1p5()
            .rounded_md()
            .bg(rgb(PANEL))
            .border_1()
            .border_color(rgb(if focused { ACCENT } else { BORDER }))
            .cursor_text()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.dragging = false))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, _| this.dragging = false))
            .child(svg().flex_none().path("icons/search.svg").size(px(12.)).text_color(rgb(MUTED)))
            .child(div().flex_1().min_w_0().overflow_hidden().child(TextLine { input: cx.entity() }))
            .when(!empty, |d| {
                d.child(
                    div()
                        .id("search-clear")
                        .px_1()
                        .rounded_sm()
                        .text_color(rgb(MUTED))
                        .hover(|s| s.text_color(white()))
                        .cursor_pointer()
                        // Not a text click: keep the field's own mouse handling out of it.
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child("✕")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.clear(cx);
                            window.focus(&this.focus);
                        })),
                )
            })
    }
}

/// Paints the text (or the placeholder), the selection and the caret, and registers the input handler.
struct TextLine {
    input: Entity<SearchBox>,
}

struct Painted {
    line: ShapedLine,
    selection: Option<PaintQuad>,
    caret: Option<PaintQuad>,
}

impl IntoElement for TextLine {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for TextLine {
    type RequestLayoutState = ();
    type PrepaintState = Painted;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = window.line_height().into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Painted {
        let input = self.input.read(cx);
        let focused = input.focus.is_focused(window);
        let style = window.text_style();
        let (text, color): (SharedString, Hsla) = if input.text.is_empty() {
            // The placeholder hides while typing would start, so the caret has room.
            (if focused { "".into() } else { input.placeholder.clone() }, rgb(FAINT).into())
        } else {
            (input.text.clone().into(), style.color)
        };
        let run = TextRun {
            len: text.len(),
            font: style.font(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs: Vec<TextRun> = match input.marked.clone().filter(|_| !input.text.is_empty()) {
            Some(m) => [
                TextRun { len: m.start, ..run.clone() },
                TextRun {
                    len: m.end - m.start,
                    underline: Some(UnderlineStyle { color: Some(color), thickness: px(1.), wavy: false }),
                    ..run.clone()
                },
                TextRun { len: text.len() - m.end, ..run },
            ]
            .into_iter()
            .filter(|r| r.len > 0)
            .collect(),
            None => vec![run],
        };
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line = window.text_system().shape_line(text, font_size, &runs, None);
        let x = |i: usize| bounds.left() + line.x_for_index(i);
        let (selection, caret) = if input.selected.is_empty() || input.text.is_empty() {
            let at = if input.text.is_empty() { 0 } else { input.caret() };
            let caret = fill(Bounds::new(point(x(at), bounds.top()), size(px(1.), bounds.size.height)), rgb(TEXT));
            (None, focused.then_some(caret))
        } else {
            let selection = fill(
                Bounds::from_corners(
                    point(x(input.selected.start), bounds.top()),
                    point(x(input.selected.end), bounds.bottom()),
                ),
                rgba((ACCENT << 8) | 0x66),
            );
            (Some(selection), None)
        };
        Painted { line, selection, caret }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        painted: &mut Painted,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.input.read(cx).focus.clone();
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.input.clone()), cx);
        if let Some(selection) = painted.selection.take() {
            window.paint_quad(selection);
        }
        let _ = painted.line.paint(bounds.origin, window.line_height(), window, cx);
        if let Some(caret) = painted.caret.take() {
            window.paint_quad(caret);
        }
        let line = painted.line.clone();
        self.input.update(cx, |input, _| {
            input.last_line = Some(line);
            input.last_bounds = Some(bounds);
        });
    }
}
