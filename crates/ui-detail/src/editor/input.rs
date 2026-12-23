//! What the user types.

use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use markup::Line;

use super::history::Step;
use super::shape::{Shape, next_line};
use super::style::Format;
use super::{Inner, OBJECT, before};

impl Inner {
    pub(super) fn connect_buffer(self: &Rc<Self>) {
        let buffer = self.buffer();
        let weak = Rc::downgrade(self);
        buffer.connect_insert_text(move |buffer, at, text| {
            let Some(this) = weak.upgrade().filter(|this| !this.filling.get()) else { return };
            // One kind of line ending, or the lines would be counted wrong.
            if text.contains(['\r', '\u{2029}', OBJECT]) {
                let text = text.replace("\r\n", "\n").replace(['\r', '\u{2029}'], "\n");
                buffer.stop_signal_emission_by_name("insert-text");
                buffer.insert(at, &text.replace(OBJECT, ""));
                return;
            }
            this.remember(Some(Step::Typing));
            this.typing.set(true);
            this.inserting.set(Some((buffer.line_count(), at.line(), at.starts_line())));
        });
        let weak = Rc::downgrade(self);
        buffer.connect_closure(
            "insert-text",
            true,
            glib::closure_local!(move |_: &gtk::TextBuffer,
                                       end: &gtk::TextIter,
                                       text: &str,
                                       _: i32| {
                if let Some(this) = weak.upgrade().filter(|this| !this.filling.get()) {
                    this.inserted(*end, text);
                }
            }),
        );
        let weak = Rc::downgrade(self);
        buffer.connect_delete_range(move |_, start, end| {
            let Some(this) = weak.upgrade().filter(|this| !this.filling.get()) else { return };
            this.remember(Some(Step::Deleting));
            let (first, last) = (start.line(), end.line());
            let from_start = start.starts_line();
            let line = |at: i32| usize::try_from(at).unwrap_or_default();
            if first < last {
                this.view.change_lines(|lines| {
                    // What is left over belongs to the line it came from.
                    let gone = if from_start {
                        line(first)..line(last).min(lines.len())
                    } else {
                        (line(first) + 1).min(lines.len())..(line(last) + 1).min(lines.len())
                    };
                    lines.drain(gone);
                });
            }
            this.touched.set(Some((first, first < last)));
        });
        let weak = Rc::downgrade(self);
        buffer.connect_changed(move |buffer| {
            let Some(this) = weak.upgrade().filter(|this| !this.filling.get()) else { return };
            // An insertion is finished by `inserted`.
            let Some((line, is_joined)) = this.touched.take() else { return };
            if buffer.char_count() == 0 {
                this.view.change_lines(|lines| *lines = vec![Line::default()]);
            }
            this.drop_broken_mentions(line);
            this.lay_out(line);
            if is_joined {
                // Code and text may have become one.
                this.check_line(line);
            }
            this.tell();
        });
        let weak = Rc::downgrade(self);
        buffer.connect_cursor_position_notify(move |_| {
            if let Some(this) = weak.upgrade()
                && !this.filling.get()
                && !this.typing.get()
            {
                this.next.replace(None);
                this.moved.emit(&());
            }
        });
    }

    pub(super) fn inserted(self: &Rc<Self>, end: gtk::TextIter, text: &str) {
        let Some((count, line, from_start)) = self.inserting.take() else { return };
        let buffer = self.buffer();
        let mut start = end;
        start.backward_chars(i32::try_from(text.chars().count()).unwrap_or(i32::MAX));
        let added = usize::try_from(buffer.line_count() - count).unwrap_or_default();
        if added > 0 {
            let at = usize::try_from(line).unwrap_or_default();
            self.view.change_lines(|lines| {
                let old = lines.get(at).cloned().unwrap_or_default();
                let more = std::iter::repeat_n(next_line(&old), added);
                let at = if from_start { at } else { at + 1 }.min(lines.len());
                lines.splice(at..at, more);
            });
        }

        let style = match self.next.take() {
            Some(style) => style,
            None => self.style_between(&start, &end),
        };
        self.clear_styles(&start, &end);
        if let Some(tag) = self.style_tag(&style) {
            buffer.apply_tag(&tag, &start, &end);
        }
        for line in start.line()..=end.line() {
            self.drop_broken_mentions(line);
            self.lay_out(line);
        }
        self.typing.set(false);
        self.tell();
        if text == " " && self.styled {
            self.shorthand(&start);
        }
        if text == "@" && (start.starts_line() || before(&start).is_some_and(char::is_whitespace)) {
            // After the view has finished handling the key, but before the next one.
            let weak = Rc::downgrade(self);
            glib::idle_add_local_full(glib::Priority::HIGH, move || {
                if let Some(this) = weak.upgrade() {
                    this.choose_mention(true);
                }
                glib::ControlFlow::Break
            });
        }
    }

    /// Turns "- ", "1. ", "[] " and "# " at the start of a line into what they stand for.
    pub(super) fn shorthand(&self, space: &gtk::TextIter) {
        let line = space.line();
        if Shape::of(&self.view.line(usize::try_from(line).unwrap_or_default()))
            != Some(Shape::Text)
        {
            return;
        }
        let Some(mut start) = self.buffer().iter_at_line(line) else { return };
        let shape = match self.buffer().slice(&start, space, true).as_str() {
            "-" | "*" => Shape::Bullets,
            "1." | "1)" => Shape::Numbers,
            "[]" | "[ ]" => Shape::Checklist,
            "#" => Shape::Heading(1),
            "##" => Shape::Heading(2),
            "###" => Shape::Heading(3),
            ">" => Shape::Quote,
            _ => return,
        };
        // Its own step, so that Ctrl+Z gives back what was typed.
        self.remember(None);
        self.filling.set(true);
        let mut end = *space;
        end.forward_char();
        self.buffer().delete(&mut start, &mut end);
        self.filling.set(false);
        self.shape_lines(line, line, shape);
        self.tell();
    }

    pub(super) fn connect_input(self: &Rc<Self>) {
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            let Some(this) = weak.upgrade().filter(|this| !this.preedit.is_active()) else {
                return glib::Propagation::Proceed;
            };
            let ctrl = modifiers.contains(gdk::ModifierType::CONTROL_MASK);
            let shift = modifiers.contains(gdk::ModifierType::SHIFT_MASK);
            let format = |format| {
                this.toggle(format);
                true
            };
            let done = match key.to_lower() {
                gdk::Key::z if ctrl => {
                    this.step(shift);
                    true
                }
                gdk::Key::b if ctrl && this.styled => format(Format::Bold),
                gdk::Key::i if ctrl && this.styled => format(Format::Italic),
                // With Shift it starts a character by its number.
                gdk::Key::u if ctrl && !shift && this.styled => format(Format::Underline),
                gdk::Key::x if ctrl && shift && this.styled => format(Format::Strike),
                gdk::Key::space if ctrl => this.tick(this.cursor_line()),
                gdk::Key::Return | gdk::Key::KP_Enter if !ctrl => this.enter(),
                gdk::Key::BackSpace if !ctrl => this.backspace(),
                gdk::Key::Tab if !ctrl => this.indent(1),
                gdk::Key::ISO_Left_Tab if !ctrl => this.indent(-1),
                _ => false,
            };
            if done { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        });
        self.view.add_controller(keys);

        let click = gtk::GestureClick::new();
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        click.connect_pressed(move |click, _, x, y| {
            if let Some(this) = weak.upgrade()
                && let Some(line) = this.view.box_at(x, y)
            {
                this.tick(line);
                click.set_state(gtk::EventSequenceState::Claimed);
            }
        });
        self.view.add_controller(click);
    }
}
