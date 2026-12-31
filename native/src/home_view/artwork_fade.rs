use std::time::{Duration, Instant};

use iced::advanced::{layout, renderer, widget::{tree, Tree}, Clipboard, Layout, Shell, Widget};
use iced::widget::image::{self, Handle};
use iced::{mouse, ContentFit, Element, Event, Length, Rectangle, Renderer, Size, Theme};

use super::Message;

const FADE_DURATION: Duration = Duration::from_millis(300);

#[derive(Clone, Copy)]
enum Fade {
    Waiting,
    Running { started: Instant, opacity: f32 },
    Ready,
}

impl Fade {
    fn new(loaded: bool, motion: bool) -> Self {
        if loaded || !motion { Self::Ready } else { Self::Waiting }
    }

    fn observe(&mut self, loaded: bool, motion: bool, now: Instant) {
        if !motion {
            *self = Self::Ready;
        } else if loaded && matches!(self, Self::Waiting) {
            *self = Self::Running { started: now, opacity: 0.0 };
        }
    }

    fn step(&mut self, now: Instant) -> bool {
        let Self::Running { started, opacity } = self else { return false; };
        let elapsed = now.saturating_duration_since(*started);
        if elapsed >= FADE_DURATION {
            *self = Self::Ready;
            return false;
        }
        let t = elapsed.as_secs_f32() / FADE_DURATION.as_secs_f32();
        *opacity = crate::anim::cubic_bezier(t, 0.42, 0.0, 0.58, 1.0);
        true
    }

    fn opacity(self) -> f32 {
        match self {
            Self::Waiting => 0.0,
            Self::Running { opacity, .. } => opacity,
            Self::Ready => 1.0,
        }
    }
}

struct State {
    id: u64,
    fade: Fade,
    shade: crate::anim::Motion,
}

pub(super) struct ArtworkFade<'a> {
    pub id: u64,
    pub handle: Option<&'a Handle>,
    pub placeholder: Option<Element<'a, Message>>,
    pub side: f32,
    pub radius: f32,
    pub shade: f32,
    pub motion: bool,
}

impl Widget<Message, Theme, Renderer> for ArtworkFade<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State {
            id: self.id,
            fade: Fade::new(self.handle.is_some(), self.motion),
            shade: crate::anim::Motion::at(self.shade),
        })
    }

    fn children(&self) -> Vec<Tree> {
        self.placeholder.iter().map(Tree::new).collect()
    }

    fn diff(&self, tree: &mut Tree) {
        let state = tree.state.downcast_mut::<State>();
        if state.id != self.id {
            state.id = self.id;
            state.shade = crate::anim::Motion::at(self.shade);
            state.fade = Fade::new(self.handle.is_some(), self.motion);
        } else if matches!(state.fade, Fade::Waiting) && self.handle.is_some() {
            state.fade.observe(true, self.motion, Instant::now());
        } else if !self.motion {
            state.fade = Fade::Ready;
        }
        if let Some(placeholder) = &self.placeholder {
            tree.diff_children(std::slice::from_ref(placeholder));
        } else {
            tree.children.clear();
        }
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(self.side), Length::Fixed(self.side))
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        if let Some(placeholder) = &mut self.placeholder {
            return placeholder.as_widget_mut().layout(&mut tree.children[0], renderer, limits);
        }
        layout::Node::new(limits.resolve(self.side, self.side, Size::ZERO))
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _renderer: &Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        if let Event::Window(iced::window::Event::RedrawRequested(now)) = event {
            let state = tree.state.downcast_mut::<State>();
            let fading = state.fade.step(*now) && self.handle.is_some();
            let shading = state.shade.step(*now, self.shade, if self.motion { FADE_DURATION.as_secs_f32() } else { 0.0 });
            if (fading || shading) && viewport.intersection(&layout.bounds()).is_some() {
                shell.request_redraw();
            }
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        use iced::advanced::Renderer as _;
        if viewport.intersection(&layout.bounds()).is_none() { return; }
        let state = tree.state.downcast_ref::<State>();
        let shade = state.shade.value.clamp(0.0, 1.0);
        if let Some(placeholder) = &self.placeholder {
            placeholder.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
        }
        // Затемняем саму текстуру. У отдельной маски Canvas другое сглаживание на краях.
        let opacity = if self.handle.is_some() { state.fade.opacity() * (1.0 - shade) } else { 0.0 };
        if shade > 0.0 {
            let black = (shade / (1.0 - opacity)).min(1.0);
            renderer.fill_quad(renderer::Quad {
                bounds: layout.bounds(),
                border: iced::border::rounded(self.radius),
                ..Default::default()
            }, iced::Color::from_rgba(0.0, 0.0, 0.0, black));
        }
        if let Some(handle) = self.handle {
            if opacity > 0.0 {
                image::draw(renderer, layout, handle, None, self.radius.into(), ContentFit::Cover,
                    image::FilterMethod::default(), iced::Rotation::default(), opacity, 1.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unloaded_artwork_fades_once_with_css_easing() {
        let now = Instant::now();
        let mut fade = Fade::new(false, true);
        fade.observe(false, true, now);
        assert!(!fade.step(now));
        fade.observe(true, true, now);
        assert_eq!(fade.opacity(), 0.0);
        assert!(fade.step(now + Duration::from_millis(75)));
        assert!((0.12..0.14).contains(&fade.opacity()));
        assert!(fade.step(now + Duration::from_millis(150)));
        assert!((fade.opacity() - 0.5).abs() < 0.001);
        assert!(!fade.step(now + FADE_DURATION));
        assert_eq!(fade.opacity(), 1.0);

        fade.observe(false, true, now + FADE_DURATION);
        fade.observe(true, true, now + FADE_DURATION);
        assert!(!fade.step(now + FADE_DURATION));
        assert_eq!(fade.opacity(), 1.0);
    }

    #[test]
    fn mounted_cached_artwork_and_reduced_motion_are_immediately_opaque() {
        let now = Instant::now();
        for mut fade in [Fade::new(true, true), Fade::new(false, false)] {
            fade.observe(true, true, now);
            assert!(!fade.step(now));
            assert_eq!(fade.opacity(), 1.0);
        }
    }
}
