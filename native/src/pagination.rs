use iced::advanced::{layout, renderer, widget::{tree, Tree}, Clipboard, Layout, Shell, Widget};
use iced::{mouse, Element, Event, Length, Rectangle, Renderer, Size, Theme};

pub fn sentinel<M: 'static>(route: u64, token: &str, margin: f32, on_reach: fn(u64, String) -> M) -> Element<'_, M> {
    Element::new(PageEnd { route, token, margin, on_reach })
}

struct PageEnd<'a, M> {
    route: u64,
    token: &'a str,
    margin: f32,
    on_reach: fn(u64, String) -> M,
}

type Sent = Option<(u64, String)>;

fn near_end(end: f32, viewport: Rectangle, margin: f32) -> bool {
    viewport.height > 0.0 && end <= viewport.y + viewport.height + margin
}

impl<M> Widget<M, Theme, Renderer> for PageEnd<'_, M> {
    fn tag(&self) -> tree::Tag { tree::Tag::of::<Sent>() }
    fn state(&self) -> tree::State { tree::State::new(Sent::default()) }
    fn size(&self) -> Size<Length> { Size::new(Length::Shrink, Length::Shrink) }
    fn layout(&mut self, _: &mut Tree, _: &Renderer, _: &layout::Limits) -> layout::Node {
        layout::Node::new(Size::ZERO)
    }

    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, _: mouse::Cursor,
        _: &Renderer, _: &mut dyn Clipboard, shell: &mut Shell<'_, M>, viewport: &Rectangle,
    ) {
        if !matches!(event, Event::Window(iced::window::Event::RedrawRequested(_)))
            || !near_end(layout.bounds().y, *viewport, self.margin) {
            return;
        }
        let sent = tree.state.downcast_mut::<Sent>();
        if sent.as_ref().is_some_and(|(route, token)| *route == self.route && token == self.token) {
            return;
        }
        *sent = Some((self.route, self.token.to_owned()));
        shell.publish((self.on_reach)(self.route, self.token.to_owned()));
    }

    fn draw(&self, _: &Tree, _: &mut Renderer, _: &Theme, _: &renderer::Style,
        _: Layout<'_>, _: mouse::Cursor, _: &Rectangle,
    ) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn end_probe_handles_short_first_batches_and_approaching_the_end() {
        let viewport = Rectangle { x: 0.0, y: 0.0, width: 800.0, height: 600.0 };
        assert!(near_end(400.0, viewport, 250.0));
        assert!(near_end(1300.0, viewport, 700.0));
        assert!(!near_end(1301.0, viewport, 700.0));
        assert!(!near_end(990.0, viewport, 250.0));
        assert!(near_end(990.0, Rectangle { y: 150.0, ..viewport }, 250.0));
        assert!(!near_end(400.0, Rectangle { height: 0.0, ..viewport }, 250.0));
    }
}
