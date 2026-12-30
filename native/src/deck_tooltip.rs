use std::{borrow::Cow, time::Instant};

use iced::advanced::{
    layout, overlay, renderer, text, text::{Paragraph as _, Renderer as _},
    widget::{tree, Operation, Tree}, Clipboard, Layout, Renderer as _, Shell, Widget,
};
use iced::{border, mouse, Color, Element, Event, Font, Length, Point, Rectangle, Renderer, Size, Theme, Vector};

use crate::{appearance::DeckPalette, ui::BODY};

mod timing;

type Paragraph = <Renderer as text::Renderer>::Paragraph;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Label,
    Overflow(Font, f32),
    Badge(Color),
    Loop(Option<(f64, f64)>, Option<f64>, bool),
}

pub(crate) fn loop_tips<'a, M: 'a>(
    content: Element<'a, M>, palette: DeckPalette, range: Option<(f64, f64)>, duration: Option<f64>, deck: bool,
) -> Element<'a, M> {
    Element::new(Tip { content, palette, label: Cow::Borrowed(""), kind: Kind::Loop(range, duration, deck) })
}

pub(crate) fn tip<'a, M: 'a>(
    p: DeckPalette, content: impl Into<Element<'a, M>>, label: impl Into<Cow<'a, str>>,
) -> Element<'a, M> {
    wrap(p, content.into(), label.into(), Kind::Label)
}

pub(crate) fn overflow_tip<'a, M: 'a>(
    p: DeckPalette, content: impl Into<Element<'a, M>>, label: impl Into<Cow<'a, str>>, font: Font, size: f32,
) -> Element<'a, M> {
    wrap(p, content.into(), label.into(), Kind::Overflow(font, size))
}

pub(crate) fn badge_tip<'a, M: 'a>(
    p: DeckPalette, content: impl Into<Element<'a, M>>, label: impl Into<Cow<'a, str>>, color: Color,
) -> Element<'a, M> {
    wrap(p, content.into(), label.into(), Kind::Badge(color))
}

fn wrap<'a, M: 'a>(
    palette: DeckPalette, content: Element<'a, M>, label: Cow<'a, str>, kind: Kind,
) -> Element<'a, M> {
    if label.trim().is_empty() {
        return content;
    }
    Element::new(Tip { content, label, palette, kind })
}

struct Tip<'a, M> {
    content: Element<'a, M>,
    label: Cow<'a, str>,
    palette: DeckPalette,
    kind: Kind,
}

fn paragraph(label: &str, font: Font, size: f32) -> Paragraph {
    Paragraph::with_text(text::Text {
        content: label,
        bounds: Size::INFINITE,
        size: iced::Pixels(size),
        line_height: iced::Pixels(size * 1.25).into(),
        font,
        align_x: text::Alignment::Left,
        align_y: iced::alignment::Vertical::Top,
        shaping: text::Shaping::Advanced,
        wrapping: text::Wrapping::None,
    })
}

#[derive(Default)]
struct State {
    motion: timing::Motion,
    pointer: Point,
    source: Option<(String, Kind)>,
    width: Option<f32>,
    text: Option<Paragraph>,
}

impl<M> Widget<M, Theme, Renderer> for Tip<'_, M> {
    fn tag(&self) -> tree::Tag { tree::Tag::of::<State>() }
    fn state(&self) -> tree::State { tree::State::new(State::default()) }
    fn children(&self) -> Vec<Tree> { vec![Tree::new(&self.content)] }
    fn size(&self) -> Size<Length> { self.content.as_widget().size() }

    fn diff(&self, tree: &mut Tree) {
        tree.children[0].diff(&self.content);
        let state = tree.state.downcast_mut::<State>();
        if state.source.as_ref().is_some_and(|(label, kind)| {
            *kind != self.kind || (!matches!(self.kind, Kind::Loop(..)) && label != &self.label)
        }) {
            *state = State::default();
        }
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation,
    ) {
        self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor,
        renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, M>, viewport: &Rectangle,
    ) {
        self.content.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
        let state = tree.state.downcast_mut::<State>();
        let bounds = layout.bounds();
        let mut pointer = cursor.position_over(bounds).filter(|pos| viewport.contains(*pos));
        if let Kind::Loop(range, duration, deck) = self.kind {
            if let Some(position) = pointer {
                if let Some((_, label)) = crate::seek::loop_tip_at(range, duration, deck, position, bounds) {
                    if state.source.as_ref().is_none_or(|(current, _)| *current != label) {
                        state.source = Some((label, self.kind));
                        state.text = None;
                    }
                } else {
                    pointer = None;
                }
            }
        }
        if pointer.is_none() && state.source.is_none() {
            return;
        }
        if cursor.is_levitating() {
            if state.motion.opacity() > 0.0 { shell.request_redraw(); }
            *state = State::default();
            return;
        }
        let now = match event {
            Event::Window(iced::window::Event::RedrawRequested(now)) => *now,
            Event::Mouse(mouse::Event::CursorLeft) | Event::Window(iced::window::Event::Unfocused) => {
                if state.motion.opacity() > 0.0 { shell.request_redraw(); }
                *state = State::default();
                return;
            }
            Event::Mouse(_) => Instant::now(),
            _ => return,
        };
        let old_alpha = state.motion.opacity();
        let mut moved = false;
        if let Some(position) = pointer {
            // Измеряем только строку под указателем, в том числе в виртуализированной очереди.
            if state.source.is_none() {
                state.source = Some((self.label.to_string(), self.kind));
                if let Kind::Overflow(font, size) = self.kind {
                    state.width = Some(paragraph(&self.label, font, size).min_width());
                }
            }
            moved = position != state.pointer;
            state.pointer = position;
        }
        let over = pointer.is_some() && state.width.is_none_or(|width| width > bounds.width + 1.0);
        let redraw = state.motion.update(now, over, matches!(self.kind, Kind::Badge(_)), crate::animations_enabled());
        let alpha = state.motion.opacity();
        if alpha > 0.0 && state.text.is_none() {
            let font = Font { weight: iced::font::Weight::Medium, ..BODY };
            let label = state.source.as_ref().map_or(self.label.as_ref(), |(text, _)| text.as_str());
            state.text = Some(paragraph(&label.replace(['\r', '\n', '\t'], " "), font, 12.0));
        }
        if !over && alpha == 0.0 && pointer.is_none() {
            *state = State::default();
        }
        if let Some(deadline) = redraw.at {
            shell.request_redraw_at(deadline);
        }
        if redraw.now || alpha != old_alpha || (moved && alpha > 0.0) {
            shell.request_redraw();
        }
    }

    fn draw(
        &self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style,
        layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle,
    ) {
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }

    fn mouse_interaction(
        &self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &Renderer,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }

    fn overlay<'b>(
        &'b mut self, tree: &'b mut Tree, layout: Layout<'b>, renderer: &Renderer, viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, Theme, Renderer>> {
        let child = self.content.as_widget_mut().overlay(
            &mut tree.children[0], layout, renderer, viewport, translation,
        );
        let state = tree.state.downcast_ref::<State>();
        let alpha = state.motion.opacity();
        if child.is_some() || alpha <= 0.0 { return child; }
        let text = state.text.as_ref()?;
        Some(overlay::Element::new(Box::new(Bubble {
            text, palette: self.palette, cursor: state.pointer + translation, alpha, kind: self.kind,
        })))
    }
}

struct Bubble<'a> {
    text: &'a Paragraph,
    palette: DeckPalette,
    cursor: Point,
    alpha: f32,
    kind: Kind,
}

impl<M> overlay::Overlay<M, Theme, Renderer> for Bubble<'_> {
    fn layout(&mut self, _: &Renderer, viewport: Size) -> layout::Node {
        let rect = self.text.min_bounds();
        let size = Size::new((rect.width.ceil() + 22.0).min((viewport.width - 16.0).max(0.0)), rect.height + 12.0);
        layout::Node::new(size).move_to(timing::origin(self.cursor, size, viewport))
    }

    fn draw(&self, renderer: &mut Renderer, _: &Theme, _: &renderer::Style, layout: Layout<'_>, _: mouse::Cursor) {
        let bounds = layout.bounds();
        let fade = |c: Color| Color { a: c.a * self.alpha, ..c };
        let (ink, edge) = match self.kind {
            Kind::Badge(color) => (color, Color { a: 0.3, ..color }),
            _ => (self.palette.text_main, Color::from_rgba(1.0, 1.0, 1.0, 0.1)),
        };
        renderer.fill_quad(renderer::Quad {
            bounds,
            border: border::rounded(3).width(1).color(fade(edge)),
            shadow: iced::Shadow {
                color: Color::from_rgba(0.0, 0.0, 0.0, 0.5 * self.alpha),
                offset: Vector::new(0.0, 4.0),
                blur_radius: 20.0,
            },
            ..Default::default()
        }, fade(self.palette.raised));
        let clip = bounds.shrink(iced::Padding::from([5.0, 10.0]));
        renderer.fill_paragraph(self.text, Point::new(bounds.x + 11.0, bounds.y + 6.0), fade(ink), clip);
    }
}
