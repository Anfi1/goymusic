use std::cell::Cell;

use iced::advanced::{
    layout, renderer, widget::{operation::{Focusable, Operation}, tree, Id, Tree},
    Clipboard, Layout, Renderer as _, Shell, Widget,
};
use iced::{border, keyboard, mouse, Color, Element, Event, Length, Rectangle, Renderer, Size, Theme};

use crate::Message;

pub fn control<'a>(
    child: Element<'a, Message>, id: &'static str, action: Message, accent: Color, enabled: bool,
) -> Element<'a, Message> {
    let reveal = (matches!(&action, Message::Page(_)) && id != "sidebar-settings")
        .then_some(Message::RevealSidebar as fn(f32) -> Message);
    Element::new(FocusButton {
        child, id: Id::new(id), action, accent, enabled, reveal, require_visible: false,
    })
}

pub(crate) fn control_for<'a, M: Clone + 'a>(
    child: Element<'a, M>, id: Id, action: M, accent: Color, enabled: bool,
) -> Element<'a, M> {
    Element::new(FocusButton {
        child, id, action, accent, enabled, reveal: None, require_visible: true,
    })
}

struct FocusButton<'a, M> {
    child: Element<'a, M>,
    id: Id,
    action: M,
    accent: Color,
    enabled: bool,
    reveal: Option<fn(f32) -> M>,
    require_visible: bool,
}

#[derive(Default)]
struct State {
    focused: bool,
    reveal: bool,
    visible: Cell<bool>,
}

impl Focusable for State {
    fn is_focused(&self) -> bool { self.focused }
    fn focus(&mut self) {
        self.reveal = !self.focused;
        self.focused = true;
    }
    fn unfocus(&mut self) {
        self.focused = false;
        self.reveal = false;
    }
}

pub(crate) fn shows_focus_ring(bounds: Rectangle, viewport: &Rectangle) -> bool {
    bounds.width > 0.0 && bounds.height > 0.0
        && bounds.intersection(viewport).is_some_and(|visible| {
            visible.width >= bounds.width * 0.5 && visible.height >= bounds.height * 0.5
        })
}

fn reveal_offset(bounds: Rectangle, viewport: &Rectangle) -> f32 {
    let top = bounds.y - viewport.y;
    top.min(0.0) + (top + bounds.height - viewport.height).max(0.0)
}

impl<M: Clone> Widget<M, Theme, Renderer> for FocusButton<'_, M> {
    fn tag(&self) -> tree::Tag { tree::Tag::of::<State>() }
    fn state(&self) -> tree::State { tree::State::new(State::default()) }
    fn children(&self) -> Vec<Tree> { vec![Tree::new(&self.child)] }
    fn size(&self) -> Size<Length> { self.child.as_widget().size() }

    fn diff(&self, tree: &mut Tree) {
        tree.children[0].diff(&self.child);
        if !self.enabled {
            tree.state.downcast_mut::<State>().unfocus();
        }
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        self.child.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self, tree: &mut Tree, layout: Layout<'_>, _: &Renderer, operation: &mut dyn Operation,
    ) {
        let state = tree.state.downcast_mut::<State>();
        if self.enabled && (!self.require_visible || state.visible.get()) {
            operation.focusable(Some(&self.id), layout.bounds(), state);
        } else {
            state.unfocus();
        }
    }

    fn update(
        &mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor,
        renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        use keyboard::{key::Named, Key};
        let state = tree.state.downcast_mut::<State>();
        if self.require_visible && matches!(event, Event::Window(iced::window::Event::RedrawRequested(_))) {
            // Отсеченная карточка может не попасть в draw. Сбрасываем признак перед каждым кадром.
            state.visible.set(false);
        }
        if state.is_focused() {
            match event {
                Event::Window(iced::window::Event::RedrawRequested(_))
                    if std::mem::take(&mut state.reveal) =>
                {
                    if let Some(reveal) = self.reveal {
                        let delta = reveal_offset(layout.bounds(), viewport);
                        if delta.abs() > f32::EPSILON {
                            shell.publish(reveal(delta));
                        }
                    }
                }
                Event::Mouse(mouse::Event::ButtonPressed(_)) | Event::Window(iced::window::Event::Unfocused) => {
                    state.unfocus();
                    shell.request_redraw();
                }
                Event::Keyboard(keyboard::Event::KeyPressed {
                    key: Key::Named(Named::Enter | Named::Space), modifiers, repeat, ..
                }) if self.enabled && (!self.require_visible || state.visible.get())
                    && modifiers.is_empty() && !shell.is_event_captured() =>
                {
                    if !*repeat {
                        shell.publish(self.action.clone());
                    }
                    shell.capture_event();
                    return;
                }
                _ => {}
            }
        }
        self.child.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn draw(
        &self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style,
        layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<State>();
        if self.require_visible {
            state.visible.set(shows_focus_ring(layout.bounds(), viewport));
        }
        self.child.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
        if self.enabled && state.is_focused() && (!self.require_visible || state.visible.get()) {
            renderer.fill_quad(
                renderer::Quad {
                    bounds: layout.bounds(),
                    border: border::rounded(3).width(2.0).color(self.accent),
                    ..Default::default()
                },
                Color::TRANSPARENT,
            );
        }
    }

    fn mouse_interaction(
        &self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &Renderer,
    ) -> mouse::Interaction {
        self.child.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generic_card_button_dispatches_enter_once_when_focused() {
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let mut renderer = runtime.block_on(<Renderer as renderer::Headless>::new(
            iced::Font::DEFAULT, iced::Pixels(14.0), Some("tiny-skia"),
        )).unwrap();
        let id = Id::new("card-test:art");
        let mut button = control_for(
            iced::widget::Space::new().width(80).height(40).into(),
            id.clone(), 42_u8, Color::WHITE, true,
        );
        let mut tree = Tree::new(&button);
        let limits = layout::Limits::new(Size::ZERO, Size::new(80.0, 40.0));
        let node = button.as_widget_mut().layout(&mut tree, &renderer, &limits);
        let layout = Layout::new(&node);
        button.as_widget().draw(
            &tree, &mut renderer, &Theme::Dark, &renderer::Style::default(), layout,
            mouse::Cursor::Unavailable, &layout.bounds(),
        );
        button.as_widget_mut().operate(&mut tree, layout, &renderer,
            &mut iced::advanced::widget::operation::focusable::focus(id));

        let mut messages = Vec::new();
        for repeat in [false, true] {
            let enter = keyboard::Key::Named(keyboard::key::Named::Enter);
            let event = Event::Keyboard(keyboard::Event::KeyPressed {
                key: enter.clone(), modified_key: enter,
                physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Enter),
                location: keyboard::Location::Standard,
                modifiers: keyboard::Modifiers::empty(), text: None, repeat,
            });
            let mut shell = Shell::new(&mut messages);
            button.as_widget_mut().update(
                &mut tree, &event, layout, mouse::Cursor::Unavailable, &renderer,
                &mut iced::advanced::clipboard::Null, &mut shell, &layout.bounds(),
            );
            assert!(shell.is_event_captured());
        }
        assert_eq!(messages, [42]);

        button.as_widget_mut().update(
            &mut tree, &Event::Window(iced::window::Event::RedrawRequested(std::time::Instant::now())),
            layout, mouse::Cursor::Unavailable, &renderer, &mut iced::advanced::clipboard::Null,
            &mut Shell::new(&mut messages), &layout.bounds(),
        );
        button.as_widget_mut().operate(&mut tree, layout, &renderer,
            &mut iced::advanced::widget::operation::focusable::focus(Id::new("card-test:art")));
        assert!(!tree.state.downcast_ref::<State>().is_focused());
    }

    #[test]
    fn clipped_cards_need_half_their_width_and_height_to_receive_focus() {
        let bounds = Rectangle { x: 30.0, y: 30.0, width: 120.0, height: 100.0 };
        let viewport = Rectangle { x: 0.0, y: 0.0, width: 90.0, height: 80.0 };
        assert!(shows_focus_ring(bounds, &viewport));
        assert!(!shows_focus_ring(bounds, &Rectangle { width: 89.0, ..viewport }));
        assert!(!shows_focus_ring(bounds, &Rectangle { height: 79.0, ..viewport }));
        assert!(!shows_focus_ring(bounds, &Rectangle { y: -100.0, ..viewport }));
    }

    #[test]
    fn focus_only_scrolls_the_clipped_part_of_a_navigation_button() {
        let viewport = Rectangle { y: 120.0, height: 95.0, ..Rectangle::default() };
        let row = |y| Rectangle { y, height: 31.0, ..Rectangle::default() };
        assert_eq!(reveal_offset(row(109.0), &viewport), -11.0);
        assert_eq!(reveal_offset(row(184.0), &viewport), 0.0);
        assert_eq!(reveal_offset(row(198.0), &viewport), 14.0);
    }
}
