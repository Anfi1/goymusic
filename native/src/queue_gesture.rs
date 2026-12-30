use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use iced::advanced::{layout, overlay, renderer, widget::{self, Tree}, Clipboard, Layout, Shell, Widget};
use iced::widget::canvas::{self, Action, Event, Frame, Geometry};
use iced::widget::stack;
use iced::{mouse, Color, Element, Length, Point, Rectangle, Renderer, Size, Theme};

use crate::{queue::QueueEntryId, Message};

const DRAG_DISTANCE: f32 = 5.0;
pub const ROW_INSET: f32 = 6.0;
pub const RIGHT_INSET: f32 = 14.0;
pub const ROW_PADDING_X: u16 = 7;
pub const ROW_PADDING_Y: u16 = 5;
const SCROLL_EDGE: f32 = 30.0;
const SCROLL_INTERVAL: Duration = Duration::from_millis(16);
const FOCUS_DELAY: Duration = Duration::from_millis(150);
const FOCUS_DURATION: Duration = Duration::from_millis(260);

#[derive(Default)]
pub struct Scroll {
    pub offset: f32,
    pub maximum: f32,
    pub height: Option<f32>,
    last_focused_index: Option<usize>,
    motion: Option<Motion>,
}

struct Motion {
    start_at: Instant,
    from: Option<f32>,
    to: f32,
}

impl Scroll {
    pub fn focus(&mut self, index: usize, now: Instant, offset: f32) {
        if self.last_focused_index == Some(index) {
            return;
        }
        self.last_focused_index = Some(index);
        self.motion = Some(Motion {
            start_at: now + FOCUS_DELAY,
            from: None,
            to: offset,
        });
    }

    pub fn is_moving(&self) -> bool {
        self.motion.is_some()
    }

    pub fn cancel(&mut self) {
        self.motion = None;
    }

    pub fn reset_focus(&mut self) {
        self.cancel();
        self.last_focused_index = None;
    }

    pub fn advance(&mut self, now: Instant) -> Option<f32> {
        let motion = self.motion.as_mut()?;
        let elapsed = now.checked_duration_since(motion.start_at)?;
        let from = *motion.from.get_or_insert(self.offset);
        let to = motion.to.clamp(0.0, self.maximum);
        let progress = (elapsed.as_secs_f32() / FOCUS_DURATION.as_secs_f32()).min(1.0);
        let eased = progress * progress * (3.0 - 2.0 * progress);
        if progress == 1.0 || (to - from).abs() < 0.5 {
            self.motion = None;
            return Some(to);
        }
        Some(from + (to - from) * eased)
    }
}

pub struct Surface {
    pub rows: Arc<Vec<Option<QueueEntryId>>>,
    pub control_widths: HashMap<QueueEntryId, Rc<Cell<f32>>>,
    pub artist_links: HashMap<QueueEntryId, ArtistLinks>,
    pub offsets: Arc<Vec<f32>>,
    pub scroll_offset: f32,
    pub scroll_maximum: f32,
    pub report_fitted_viewport: bool,
    pub auto_scrolling: bool,
    pub accent: Color,
    pub shade: Color,
}

#[derive(Clone, Default)]
pub struct ArtistLinks {
    local: Rc<RefCell<Vec<Rectangle>>>,
    offset: Rc<Cell<Point>>,
}

impl ArtistLinks {
    pub fn measure<'a, M: 'a>(&self, content: Element<'a, M>, linked: Vec<bool>) -> Element<'a, M> {
        let local = self.local.clone();
        Element::new(LayoutMeasure { content, measure: move |node: &layout::Node| {
            let clip = Rectangle::with_size(node.size());
            let mut local = local.borrow_mut();
            local.clear();
            local.extend(node.children().iter().zip(&linked).filter_map(|(child, linked)| {
                if *linked { child.bounds().intersection(&clip) } else { None }
            }));
        }})
    }

    pub fn place<'a>(&self, content: Element<'a, Message>) -> Element<'a, Message> {
        let offset = self.offset.clone();
        Element::new(LayoutMeasure { content, measure: move |node: &layout::Node| {
            // Второй элемент строки содержит колонку «заголовок, исполнители».
            let Some(info) = node.children().get(1) else { return; };
            let Some(credits) = info.children().get(1) else { return; };
            offset.set(Point::new(
                ROW_INSET + f32::from(ROW_PADDING_X) + info.bounds().x + credits.bounds().x,
                f32::from(ROW_PADDING_Y) + info.bounds().y + credits.bounds().y,
            ));
        }})
    }

    fn contains(&self, point: Point) -> bool {
        let offset = self.offset.get();
        let point = Point::new(point.x - offset.x, point.y - offset.y);
        self.local.borrow().iter().any(|bounds| bounds.contains(point))
    }
}

struct LayoutMeasure<'a, M, F> {
    content: Element<'a, M>,
    measure: F,
}

impl<M, F: Fn(&layout::Node)> Widget<M, Theme, Renderer> for LayoutMeasure<'_, M, F> {
    fn tag(&self) -> widget::tree::Tag { self.content.as_widget().tag() }
    fn state(&self) -> widget::tree::State { self.content.as_widget().state() }
    fn children(&self) -> Vec<Tree> { self.content.as_widget().children() }
    fn diff(&self, tree: &mut Tree) { self.content.as_widget().diff(tree); }
    fn size(&self) -> Size<Length> { self.content.as_widget().size() }
    fn size_hint(&self) -> Size<Length> { self.content.as_widget().size_hint() }
    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        let node = self.content.as_widget_mut().layout(tree, renderer, limits);
        (self.measure)(&node);
        node
    }
    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn widget::Operation) {
        self.content.as_widget_mut().operate(tree, layout, renderer, operation);
    }
    fn update(&mut self, tree: &mut Tree, event: &iced::Event, layout: Layout<'_>, cursor: mouse::Cursor,
        renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, M>, viewport: &Rectangle,
    ) {
        self.content.as_widget_mut().update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
    }
    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style,
        layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle,
    ) {
        self.content.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
    }
    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor,
        viewport: &Rectangle, renderer: &Renderer,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(tree, layout, cursor, viewport, renderer)
    }
    fn overlay<'b>(&'b mut self, tree: &'b mut Tree, layout: Layout<'b>, renderer: &Renderer,
        viewport: &Rectangle, translation: iced::Vector,
    ) -> Option<overlay::Element<'b, M, Theme, Renderer>> {
        self.content.as_widget_mut().overlay(tree, layout, renderer, viewport, translation)
    }
}

pub fn measured_controls<'a>(content: impl Into<Element<'a, Message>>, width: Rc<Cell<f32>>) -> Element<'a, Message> {
    let content: Element<'a, Message> = content.into();
    stack![content, Element::new(ControlMeasure(width))].into()
}

struct ControlMeasure(Rc<Cell<f32>>);

impl Widget<Message, Theme, Renderer> for ControlMeasure {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(&mut self, _: &mut Tree, _: &Renderer, limits: &layout::Limits) -> layout::Node {
        // Верхний слой Stack получает фактический размер нижнего слоя с кнопками.
        let size = limits.max();
        self.0.set(size.width);
        layout::Node::new(size)
    }

    fn draw(&self, _: &Tree, _: &mut Renderer, _: &Theme, _: &renderer::Style,
        _: Layout<'_>, _: mouse::Cursor, _: &Rectangle,
    ) {}
}

#[derive(Default)]
pub struct Gesture(Option<Press>);

struct Press {
    source: QueueEntryId,
    start: Point,
    dragging: bool,
    next_scroll_at: Option<Instant>,
}

impl Press {
    fn move_to(&mut self, point: Point) {
        self.dragging |= self.start.distance(point) >= DRAG_DISTANCE;
    }

    fn release(mut self, point: Point, target: QueueEntryId) -> Option<Message> {
        self.move_to(point);
        match (self.dragging, self.source == target) {
            (true, false) => Some(Message::QueueDrop(self.source, target)),
            (false, true) => Some(Message::QueueRowActivate(self.source)),
            _ => None,
        }
    }
}

impl Surface {
    fn press_target(&self, point: Point, width: f32) -> Option<QueueEntryId> {
        let (index, id) = self.track_at(point, width)?;
        let local = Point::new(point.x, point.y + self.scroll_offset - self.offsets[index]);
        if self.artist_links.get(&id).is_some_and(|links| links.contains(local)) {
            return None;
        }
        let controls = self.control_widths.get(&id)?.get();
        let content_right = width - RIGHT_INSET - f32::from(ROW_PADDING_X);
        (point.x < content_right - controls).then_some(id)
    }

    fn track_at(&self, point: Point, width: f32) -> Option<(usize, QueueEntryId)> {
        if point.x < ROW_INSET || point.x >= width - RIGHT_INSET {
            return None;
        }
        let index = self
            .offsets
            .partition_point(|offset| *offset <= point.y + self.scroll_offset)
            .checked_sub(1)?;
        Some((index, (*self.rows.get(index)?)?))
    }

    fn edge_step(&self, y: f32, height: f32) -> Option<f32> {
        let edge = SCROLL_EDGE.min(height * 0.25);
        if y < edge && self.scroll_offset > 0.0 {
            Some(-10.0 * (1.0 - y / edge))
        } else if y > height - edge && self.scroll_offset < self.scroll_maximum {
            Some(10.0 * (1.0 - (height - y) / edge))
        } else {
            None
        }
    }
}

impl canvas::Program<Message> for Surface {
    type State = Gesture;

    fn update(
        &self,
        state: &mut Gesture,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<Message>> {
        let point = cursor.position_in(bounds);
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let point = point?;
                if let Some(source) = self.press_target(point, bounds.width) {
                    state.0 = Some(Press {
                        source,
                        start: Point::new(point.x + bounds.x, point.y + bounds.y),
                        dragging: false,
                        next_scroll_at: None,
                    });
                    return Some(if self.auto_scrolling {
                        Action::publish(Message::CancelQueueFocus).and_capture()
                    } else {
                        Action::capture()
                    });
                }
                self.auto_scrolling
                    .then(|| Action::publish(Message::CancelQueueFocus))
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                let press = state.0.as_mut()?;
                press.move_to(*position);
                press
                    .dragging
                    .then(|| Action::request_redraw().and_capture())
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                let press = state.0.take()?;
                let message = point
                    .and_then(|point| {
                        self.track_at(point, bounds.width)
                            .map(|(_, id)| (point, id))
                    })
                    .and_then(|(point, id)| {
                        press.release(Point::new(point.x + bounds.x, point.y + bounds.y), id)
                    });
                Some(match message {
                    Some(message) => Action::publish(message).and_capture(),
                    None => Action::request_redraw().and_capture(),
                })
            }
            Event::Mouse(mouse::Event::WheelScrolled { .. })
                if point.is_some() && self.auto_scrolling =>
            {
                Some(Action::publish(Message::CancelQueueFocus))
            }
            Event::Window(iced::window::Event::RedrawRequested(now)) => {
                if self.report_fitted_viewport {
                    return Some(Action::publish(Message::QueueScrollViewport {
                        start: 0,
                        offset: 0.0,
                        maximum: 0.0,
                        height: bounds.height,
                    }));
                }
                let press = state.0.as_mut().filter(|press| press.dragging)?;
                let step = self.edge_step(point?.y, bounds.height)?;
                if let Some(next) = press.next_scroll_at.filter(|next| next > now) {
                    return Some(Action::request_redraw_at(next));
                }
                press.next_scroll_at = Some(*now + SCROLL_INTERVAL);
                Some(Action::publish(Message::QueueDragScroll(step)))
            }
            Event::Window(iced::window::Event::Unfocused)
            | Event::Mouse(mouse::Event::CursorLeft) =>
                state.0.take().map(|_| Action::request_redraw()),
            Event::Keyboard(iced::keyboard::Event::KeyPressed {
                key: iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape),
                ..
            }) => state.0.take().map(|_| Action::request_redraw().and_capture()),
            _ => None,
        }
    }

    fn draw(
        &self,
        state: &Gesture,
        renderer: &Renderer,
        _: &Theme,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let Some(press) = state.0.as_ref().filter(|press| press.dragging) else {
            return Vec::new();
        };
        let Some(source) = self.rows.iter().position(|row| *row == Some(press.source)) else {
            return Vec::new();
        };
        let mut frame = Frame::new(renderer, bounds.size());
        let width = (bounds.width - ROW_INSET - RIGHT_INSET).max(0.0);
        let top = self.offsets[source] - self.scroll_offset;
        let bottom = self.offsets[source + 1] - self.scroll_offset;
        if bottom > 0.0 && top < bounds.height {
            frame.fill_rectangle(
                Point::new(ROW_INSET, top.max(0.0)),
                Size::new(width, bottom.min(bounds.height) - top.max(0.0)),
                self.shade,
            );
        }
        if let Some((target, _)) = cursor
            .position_in(bounds)
            .and_then(|point| self.track_at(point, bounds.width))
        {
            if target != source {
                let edge = if target > source { target + 1 } else { target };
                let y = (self.offsets[edge] - self.scroll_offset)
                    .clamp(0.0, (bounds.height - 2.0).max(0.0));
                frame.fill_rectangle(Point::new(ROW_INSET, y), Size::new(width, 2.0), self.accent);
            }
        }
        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        state: &Gesture,
        _: Rectangle,
        _: mouse::Cursor,
    ) -> mouse::Interaction {
        if state.0.as_ref().is_some_and(|press| press.dragging) {
            mouse::Interaction::Grabbing
        } else {
            mouse::Interaction::None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queue::PlaybackQueue;

    #[test]
    fn click_and_drag_are_distinct() {
        let mut queue = PlaybackQueue::default();
        let first = queue.play_next("first");
        let second = queue.play_next("second");
        let press = || Press {
            source: first,
            start: Point::ORIGIN,
            dragging: false,
            next_scroll_at: None,
        };
        assert!(
            matches!(press().release(Point::new(2.0, 0.0), first), Some(Message::QueueRowActivate(id)) if id == first)
        );
        assert!(
            matches!(press().release(Point::new(2.0, 60.0), second), Some(Message::QueueDrop(from, to)) if from == first && to == second)
        );
        assert!(press().release(Point::new(6.0, 0.0), first).is_none());
    }

    #[test]
    fn centers_after_delay_and_respects_scroll_range() {
        let start = Instant::now();
        let mut scroll = Scroll {
            offset: 20.0,
            maximum: 100.0,
            height: None,
            last_focused_index: None,
            motion: None,
        };
        scroll.focus(5, start, 150.0);
        assert_eq!(scroll.advance(start), None);
        assert_eq!(scroll.advance(start + FOCUS_DELAY), Some(20.0));
        assert_eq!(
            scroll.advance(start + FOCUS_DELAY + FOCUS_DURATION / 2),
            Some(60.0)
        );
        assert_eq!(
            scroll.advance(start + FOCUS_DELAY + FOCUS_DURATION),
            Some(100.0)
        );
        assert!(!scroll.is_moving());
        scroll.focus(6, start, 0.0);
        scroll.cancel();
        assert_eq!(scroll.advance(start + Duration::from_secs(1)), None);
    }

    #[test]
    fn headers_and_suggestions_are_not_drop_targets() {
        let mut queue = PlaybackQueue::default();
        let first = queue.play_next("first");
        let surface = Surface {
            rows: Arc::new(vec![None, Some(first), None]),
            control_widths: HashMap::new(),
            artist_links: HashMap::new(),
            offsets: Arc::new(vec![0.0, 22.0, 72.0, 122.0]),
            scroll_offset: 10.0,
            scroll_maximum: 30.0,
            report_fitted_viewport: false,
            auto_scrolling: false,
            accent: Color::WHITE,
            shade: Color::BLACK,
        };
        assert_eq!(surface.track_at(Point::new(30.0, 5.0), 300.0), None);
        assert_eq!(
            surface.track_at(Point::new(30.0, 12.0), 300.0),
            Some((1, first))
        );
        assert_eq!(surface.track_at(Point::new(30.0, 62.0), 300.0), None);
        assert_eq!(surface.track_at(Point::new(297.0, 32.0), 300.0), None);
        assert!(surface.edge_step(5.0, 100.0).is_some_and(|step| step < 0.0));
        assert_eq!(surface.edge_step(50.0, 100.0), None);
        assert!(surface
            .edge_step(95.0, 100.0)
            .is_some_and(|step| step > 0.0));
    }

    #[test]
    fn queue_drag_leaves_the_measured_controls_including_override_and_long_duration_clickable() {
        let mut queue = PlaybackQueue::default();
        let id = queue.play_next("fixture");
        let controls = Rc::new(Cell::new(0.0));
        let surface = Surface {
            rows: Arc::new(vec![Some(id)]),
            control_widths: HashMap::from([(id, controls.clone())]),
            artist_links: HashMap::new(),
            offsets: Arc::new(vec![0.0, 50.0]),
            scroll_offset: 0.0,
            scroll_maximum: 0.0,
            report_fitted_viewport: false,
            auto_scrolling: false,
            accent: Color::WHITE,
            shade: Color::BLACK,
        };
        let width = 300.0;
        let two_actions = 16.0 + 3.0 + 16.0;
        let short_duration = 20.0 + 2.0;
        let long_duration = 35.0 + 2.0;
        let override_icon = 12.0 + 3.0;
        for action_width in [0.0, short_duration, two_actions + 3.0 + short_duration,
            override_icon + two_actions + 3.0 + long_duration] {
            controls.set(action_width);
            let edge = width - RIGHT_INSET - f32::from(ROW_PADDING_X) - action_width;
            assert_eq!(surface.press_target(Point::new(edge - 0.5, 25.0), width), Some(id));
            assert_eq!(surface.press_target(Point::new(edge, 25.0), width), None);
            assert_eq!(surface.press_target(Point::new(edge + 0.5, 25.0), width), None);
        }
    }

    #[test]
    fn artist_links_exclude_drag_press_but_not_row_drop_after_scrolling() {
        let mut queue = PlaybackQueue::default();
        let id = queue.play_next("fixture");
        let links = ArtistLinks::default();
        links.offset.set(Point::new(62.0, 27.0));
        links.local.borrow_mut().extend([
            Rectangle::new(Point::ORIGIN, Size::new(20.0, 10.0)),
            Rectangle::new(Point::new(45.0, 0.0), Size::new(30.0, 10.0)),
        ]);
        let surface = Surface {
            rows: Arc::new(vec![None, Some(id)]),
            control_widths: HashMap::from([(id, Rc::new(Cell::new(0.0)))]),
            artist_links: HashMap::from([(id, links)]),
            offsets: Arc::new(vec![0.0, 20.0, 70.0]),
            scroll_offset: 10.0,
            scroll_maximum: 30.0,
            report_fitted_viewport: false,
            auto_scrolling: false,
            accent: Color::WHITE,
            shade: Color::BLACK,
        };
        let first = Point::new(70.0, 39.0);
        assert_eq!(surface.press_target(first, 300.0), None);
        assert_eq!(surface.press_target(Point::new(115.0, 39.0), 300.0), None);
        assert_eq!(surface.track_at(first, 300.0), Some((1, id)));
        assert_eq!(surface.press_target(Point::new(99.0, 39.0), 300.0), Some(id));
        assert_eq!(surface.press_target(Point::new(70.0, 26.0), 300.0), Some(id));
    }
}

#[test]
fn restarting_the_same_queue_index_does_not_override_manual_scroll() {
    let start = Instant::now();
    let mut scroll = Scroll { maximum: 200.0, ..Scroll::default() };
    scroll.focus(4, start, 100.0);
    scroll.cancel();
    scroll.offset = 15.0;
    scroll.focus(4, start, 100.0);
    assert_eq!(scroll.advance(start + FOCUS_DELAY), None);
    scroll.focus(5, start, 150.0);
    assert_eq!(scroll.advance(start + FOCUS_DELAY), Some(15.0));
    scroll.reset_focus();
    assert!(!scroll.is_moving());
    scroll.focus(5, start, 150.0);
    assert!(scroll.is_moving());
}
