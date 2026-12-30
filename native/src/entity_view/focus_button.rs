use iced::advanced::{layout, overlay, renderer, widget::{operation::Focusable, tree, Operation, Tree}, Clipboard, Layout, Shell, Widget};
use iced::{border, keyboard, mouse, Color, Element, Event, Length, Rectangle, Renderer, Size, Theme, Vector};

use super::{Message, PageKind};

pub(crate) fn back_id() -> iced::widget::Id {
    iced::widget::Id::new("artist-sheet-back")
}

pub(crate) fn opener_id(kind: PageKind) -> Option<iced::widget::Id> {
    let id = match kind {
        PageKind::Songs => "artist-open-songs",
        PageKind::Discography => "artist-open-discography",
        PageKind::Videos => "artist-open-videos",
        _ => return None,
    };
    Some(iced::widget::Id::new(id))
}

pub(super) fn wrap<'a>(content: impl Into<Element<'a, Message>>, id: iced::widget::Id,
    action: Message, ring: Color, radius: f32,
) -> Element<'a, Message> {
    Element::new(FocusButton { content: content.into(), id, action, ring, radius })
}

struct FocusButton<'a> {
    content: Element<'a, Message>,
    id: iced::widget::Id,
    action: Message,
    ring: Color,
    radius: f32,
}

#[derive(Default)]
struct ButtonFocus { focused: bool, hidden: std::cell::Cell<bool> }

impl Focusable for ButtonFocus {
    fn is_focused(&self) -> bool { self.focused }
    fn focus(&mut self) { self.focused = true; }
    fn unfocus(&mut self) { self.focused = false; }
}

impl Widget<Message, Theme, Renderer> for FocusButton<'_> {
    fn tag(&self) -> tree::Tag { tree::Tag::of::<ButtonFocus>() }
    fn state(&self) -> tree::State { tree::State::new(ButtonFocus::default()) }
    fn children(&self) -> Vec<Tree> { vec![Tree::new(&self.content)] }
    fn diff(&self, tree: &mut Tree) { tree.diff_children(std::slice::from_ref(&self.content)); }
    fn size(&self) -> Size<Length> { self.content.as_widget().size() }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        let state = tree.state.downcast_mut::<ButtonFocus>();
        if state.hidden.get() {
            state.unfocus();
        } else {
            operation.focusable(Some(&self.id), layout.bounds(), state);
        }
        self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor,
        renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, Message>, viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<ButtonFocus>();
        if matches!(event, Event::Window(iced::window::Event::RedrawRequested(_))) {
            state.hidden.set(true);
        }
        if state.focused && !state.hidden.get() && !shell.is_event_captured() && activation(event) {
            let action = match self.action {
                Message::Page(action) => Message::SheetFromKeyboard(action),
                _ => self.action.clone(),
            };
            shell.publish(action);
            shell.capture_event();
            return;
        }
        self.content.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style,
        layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle,
    ) {
        use iced::advanced::Renderer as _;
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
        let state = tree.state.downcast_ref::<ButtonFocus>();
        state.hidden.set(!crate::focus_button::shows_focus_ring(layout.bounds(), viewport));
        if self.ring.a > 0.0 && state.focused && !state.hidden.get() {
            renderer.fill_quad(renderer::Quad {
                bounds: layout.bounds(), border: border::rounded(self.radius).width(2).color(self.ring),
                ..renderer::Quad::default()
            }, Color::TRANSPARENT);
        }
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }

    fn overlay<'b>(&'b mut self, tree: &'b mut Tree, layout: Layout<'b>, renderer: &Renderer,
        viewport: &Rectangle, translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

fn activation(event: &Event) -> bool {
    matches!(event, Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, repeat, .. })
        if activation_key(key.as_ref(), *modifiers, *repeat))
}

fn activation_key(key: keyboard::Key<&str>, modifiers: keyboard::Modifiers, repeat: bool) -> bool {
    use keyboard::{key::Named, Key};
    modifiers.is_empty() && !repeat && matches!(key, Key::Named(Named::Enter | Named::Space))
}

#[cfg(test)]
mod tests {
    use super::*;
    use keyboard::{key::Named, Key, Modifiers};

    #[test]
    fn focus_button_accepts_plain_enter_or_space_once() {
        assert!(activation_key(Key::Named(Named::Enter), Modifiers::empty(), false));
        assert!(activation_key(Key::Named(Named::Space), Modifiers::empty(), false));
        assert!(!activation_key(Key::Named(Named::Enter), Modifiers::empty(), true));
        assert!(!activation_key(Key::Named(Named::Space), Modifiers::ALT, false));
        assert!(!activation_key(Key::Named(Named::Escape), Modifiers::empty(), false));
    }
}
