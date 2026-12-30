use std::{cell::Cell, ops::Range, rc::Rc};

use iced::{Event, Length, Vector, window};
use iced::advanced::widget::operation::Scrollable;

use super::*;

pub(super) const TOP: f32 = 16.0;
pub(super) const GAP: f32 = 24.0;
const HEADING_GAP: f32 = 8.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Viewport {
    offset: f32,
    height: f32,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Shelf {
    pub index: usize,
    pub y: f32,
    pub heading: f32,
    pub body: f32,
}

impl Shelf {
    pub fn height(self) -> f32 { self.heading + HEADING_GAP + self.body }
    fn end(self) -> f32 { self.y + self.height() }
}

pub(super) fn heading_size(index: usize) -> u32 {
    if index == 0 { 28 } else { 24 }
}

pub(super) fn shelves(page: &HomePage) -> Vec<Shelf> {
    page.sections.iter().enumerate().filter(|(_, section)| !section.items.is_empty())
        .scan(TOP, |y, (index, section)| {
            let shelf = Shelf {
                index,
                y: *y,
                heading: heading_size(index) as f32 * 1.25,
                body: shelf_body_height(section.category.eq_ignore_ascii_case("song"), section.items.len()),
            };
            *y = shelf.end() + GAP;
            Some(shelf)
        }).collect()
}

fn mounted(shelves: &[Shelf], viewport: Viewport) -> Range<usize> {
    let spare = viewport.height.max(300.0);
    let first = shelves.partition_point(|shelf| shelf.end() <= viewport.offset - spare);
    let end = shelves.partition_point(|shelf| shelf.y < viewport.offset + viewport.height + spare);
    first.min(end)..end
}

fn visible(shelves: &[Shelf], range: Range<usize>, viewport: Viewport) -> Vec<usize> {
    let bounds = Rectangle { x: 0.0, y: viewport.offset, width: 1.0, height: viewport.height };
    shelves[range].iter().filter_map(|shelf| {
        let body = Rectangle { x: 0.0, y: shelf.end() - shelf.body, width: 1.0, height: shelf.body };
        shelf_near_viewport(body, bounds).then_some(shelf.index)
    }).collect()
}

pub(super) fn view<'a>(
    shelves: Vec<Shelf>,
    route: u64,
    generation: u64,
    build: impl Fn(Size, &[Shelf], Range<usize>) -> Element<'a, Message> + 'a,
) -> Element<'a, Message> {
    let shelves: Rc<[Shelf]> = shelves.into();
    let in_layout = shelves.clone();
    let window = Rc::new(Cell::new(Viewport::default()));
    let viewport = window.clone();
    let child = iced::widget::responsive(move |size| {
        build(size, &in_layout, mounted(&in_layout, viewport.get()))
    });
    Element::new(Feed { child: child.into(), shelves, route, generation, window })
}

struct Feed<'a> {
    child: Element<'a, Message>,
    shelves: Rc<[Shelf]>,
    route: u64,
    generation: u64,
    window: Rc<Cell<Viewport>>,
}

#[derive(Default)]
struct State {
    viewport: Viewport,
    published: Option<(u64, Range<usize>, Vec<usize>)>,
}

#[derive(Default)]
struct Measure(Option<Viewport>);

impl Operation for Measure {
    fn traverse(&mut self, run: &mut dyn FnMut(&mut dyn Operation)) {
        if self.0.is_none() { run(self); }
    }

    fn scrollable(&mut self, id: Option<&iced::widget::Id>, bounds: Rectangle,
        _: Rectangle, translation: Vector, _: &mut dyn Scrollable,
    ) {
        if id == Some(&super::feed_id()) {
            self.0 = Some(Viewport { offset: translation.y, height: bounds.height });
        }
    }
}

impl Widget<Message, Theme, Renderer> for Feed<'_> {
    fn tag(&self) -> tree::Tag { tree::Tag::of::<State>() }
    fn state(&self) -> tree::State { tree::State::new(State::default()) }
    fn size(&self) -> Size<Length> { self.child.as_widget().size() }
    fn children(&self) -> Vec<Tree> { vec![Tree::new(&self.child)] }
    fn diff(&self, tree: &mut Tree) { tree.diff_children(std::slice::from_ref(&self.child)); }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        let state = tree.state.downcast_ref::<State>();
        let height = limits.max().height;
        let height = if height.is_finite() { height } else { state.viewport.height.max(600.0) };
        self.window.set(Viewport { height, ..state.viewport });
        self.child.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, op: &mut dyn Operation) {
        self.child.as_widget_mut().operate(&mut tree.children[0], layout, renderer, op);
    }

    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor,
        renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, Message>, viewport: &Rectangle,
    ) {
        let child = self.child.as_widget_mut();
        let child_tree = &mut tree.children[0];
        child.update(child_tree, event, layout, cursor, renderer, clipboard, shell, viewport);
        if !matches!(event, Event::Window(window::Event::RedrawRequested(_)) | Event::Mouse(_) | Event::Touch(_)) {
            return;
        }
        let mut measure = Measure::default();
        child.operate(child_tree, layout, renderer, &mut measure);
        let Some(next) = measure.0 else { return };
        let range = mounted(&self.shelves, next);
        if range != mounted(&self.shelves, self.window.replace(next)) {
            shell.invalidate_layout();
            shell.request_redraw();
        }
        let state = tree.state.downcast_mut::<State>();
        state.viewport = next;
        let visible = visible(&self.shelves, range.clone(), next);
        if state.published.as_ref().is_some_and(|(generation, old_range, old_visible)| {
            *generation == self.generation && *old_range == range && *old_visible == visible
        }) {
            return;
        }
        let mounted = self.shelves[range.clone()].first().zip(self.shelves[range.clone()].last())
            .map_or(0..0, |(first, last)| first.index..last.index + 1);
        state.published = Some((self.generation, range, visible.clone()));
        shell.publish(Message::FeedVisibility { route: self.route, generation: self.generation, visible, mounted });
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style,
        layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle,
    ) {
        self.child.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor,
        viewport: &Rectangle, renderer: &Renderer,
    ) -> mouse::Interaction {
        self.child.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }

    fn overlay<'b>(&'b mut self, tree: &'b mut Tree, layout: Layout<'b>, renderer: &Renderer,
        viewport: &Rectangle, translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        self.child.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::HomeSection;

    fn shelf_fixture(index: usize, category: &str, count: usize) -> HomeSection {
        HomeSection {
            title: index.to_string(),
            category: category.into(),
            home_role: None,
            feedback: Default::default(),
            items: (0..count).map(|item| HomeItem {
                id: format!("{index}:{item}"), title: item.to_string(), item_type: category.into(),
                display_type: None, artists: Vec::new(), artist_ids: Vec::new(), thumb_url: None,
                album_id: None, playlist_id: None, year: None, description: None, is_pinned: false,
                duration: None, views: None, source: None,
            }).collect(),
        }
    }

    #[test]
    fn short_shelves_and_empty_sections_have_the_same_extent_at_every_scroll_offset() {
        let page = HomePage {
            sections: vec![shelf_fixture(0, "song", 1), shelf_fixture(1, "song", 0),
                shelf_fixture(2, "song", 2), shelf_fixture(3, "album", 20)],
            continuation: None,
        };
        let positions = shelves(&page);
        assert_eq!(positions.iter().map(|shelf| shelf.index).collect::<Vec<_>>(), [0, 2, 3]);
        assert_eq!(positions[0].body, 64.0);
        assert_eq!(positions[1].body, 120.0);
        assert_eq!(positions[2].body, 241.0);
        assert!(positions.windows(2).all(|pair| pair[0].end() + GAP == pair[1].y));

        for offset in [0.0, 210.0, 420.0] {
            let range = mounted(&positions, Viewport { offset, height: 100.0 });
            let kept = &positions[range];
            let first = kept.first().unwrap();
            let last = kept.last().unwrap();
            assert_eq!(first.y - TOP + (last.end() - first.y)
                + (positions.last().unwrap().end() - last.end()), positions.last().unwrap().end() - TOP);
        }
    }

    #[test]
    fn a_fast_jump_updates_the_mount_range_before_the_next_draw() {
        let page = HomePage {
            sections: (0..120).map(|index| shelf_fixture(index, "album", 1)).collect(),
            continuation: None,
        };
        let positions = shelves(&page);
        let end = positions.last().unwrap().end();
        let destination = positions[80].y;
        let mut feed = view(positions, 14, 8, move |_, _, _| scrollable(Space::new().height(end))
            .id(feed_id()).width(FillLen).height(FillLen).into());
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let renderer = runtime.block_on(<Renderer as renderer::Headless>::new(
            iced::Font::DEFAULT, iced::Pixels(14.0), Some("tiny-skia"),
        )).unwrap();
        let mut tree = Tree::new(&feed);
        let limits = layout::Limits::new(Size::ZERO, Size::new(700.0, 570.0));
        let node = feed.as_widget_mut().layout(&mut tree, &renderer, &limits);
        let layout = Layout::new(&node);
        let mut jump = iced::advanced::widget::operation::scrollable::scroll_to(feed_id(),
            iced::advanced::widget::operation::scrollable::AbsoluteOffset { x: None, y: Some(destination) });
        feed.as_widget_mut().operate(&mut tree, layout, &renderer, &mut jump);
        let mut messages = Vec::new();
        let mut shell = Shell::new(&mut messages);
        feed.as_widget_mut().update(&mut tree,
            &Event::Window(window::Event::RedrawRequested(Instant::now())), layout,
            mouse::Cursor::Unavailable, &renderer, &mut iced::advanced::clipboard::Null, &mut shell, &layout.bounds());
        assert!(shell.is_layout_invalid());
        assert!(matches!(messages.as_slice(), [Message::FeedVisibility { route: 14, generation: 8, visible, mounted }]
            if visible.contains(&80) && !visible.contains(&0) && mounted.contains(&80) && mounted.len() < 12));
        let node = feed.as_widget_mut().layout(&mut tree, &renderer, &limits);
        let mut actual = Measure::default();
        feed.as_widget_mut().operate(&mut tree, Layout::new(&node), &renderer, &mut actual);
        assert_eq!(actual.0.unwrap().offset, destination);
    }
}
