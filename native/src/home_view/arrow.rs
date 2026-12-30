use iced::{Color, Point, Rectangle, Renderer, Theme, mouse};
use iced::widget::canvas::{self, Frame, Geometry, Path, Stroke, LineCap, LineJoin};
use crate::{anim, appearance::DeckPalette};
pub(super) struct Arrow {
    pub palette: DeckPalette,
    pub left: bool,
    pub visible: bool,
    pub artist: bool,
}

pub(super) struct ArrowState {
    hover: anim::Motion,
    fade: anim::Motion,
    hovered: bool,
}

impl Default for ArrowState {
    fn default() -> Self {
        Self {
            hover: anim::Motion::at(0.0),
            fade: anim::Motion::at(0.0),
            hovered: false,
        }
    }
}

fn with_alpha(color: Color, alpha: f32) -> Color {
    Color { a: color.a * alpha, ..color }
}

impl<M> canvas::Program<M> for Arrow {
    type State = ArrowState;

    fn update(
        &self,
        state: &mut Self::State,
        event: &canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<M>> {
        match event {
            canvas::Event::Window(iced::window::Event::RedrawRequested(now)) => {
                let duration = if crate::animations_enabled() { 0.2 } else { 0.0 };
                let vis_target = if self.visible { 1.0 } else { 0.0 };
                let hover_target = if self.visible && cursor.land().is_over(bounds) {
                    1.0
                } else {
                    0.0
                };
                state.hovered = hover_target > 0.0;
                let fade_active = state.fade.step_with(*now, vis_target, duration, anim::css_ease);
                let hover_active =
                    state.hover.step_with(*now, hover_target, duration, anim::css_ease);
                (fade_active || hover_active).then(canvas::Action::request_redraw)
            }
            canvas::Event::Mouse(_) => {
                let hovered = self.visible && cursor.land().is_over(bounds);
                if hovered != state.hovered {
                    state.hovered = hovered;
                    Some(canvas::Action::request_redraw())
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let alpha = state.fade.value.clamp(0.0, 1.0);
        if alpha <= 0.001 {
            return Vec::new();
        }

        let hover = state.hover.value.clamp(0.0, 1.0);
        let scale = 1.0 + 0.1 * hover;
        let center = Point::new(bounds.width * 0.5, bounds.height * 0.5);
        let p = &self.palette;

        let (normal_fill, hover_fill, hover_glyph) = if self.artist {
            (p.popover(), p.accent, p.on_accent)
        } else {
            (p.raised, p.accent_soft(), p.accent)
        };
        let fill = with_alpha(anim::blend(normal_fill, hover_fill, hover), alpha);
        let border = with_alpha(p.border, alpha);
        let glyph = with_alpha(anim::blend(p.text_main, hover_glyph, hover), alpha);

        let mut frame = Frame::new(renderer, bounds.size());

        let circle = Path::circle(center, (super::SHELF_ARROW_SIZE - 1.0) * 0.5 * scale);
        frame.fill(&circle, fill);
        frame.stroke(
            &circle,
            Stroke::default().with_color(border).with_width(scale),
        );

        let unit = (20.0 / 24.0) * scale;
        let dir = if self.left { 1.0 } else { -1.0 };
        let dx = 3.0 * unit * dir;
        let dy = 6.0 * unit;
        let chevron = Path::new(|b| {
            b.move_to(Point::new(center.x + dx, center.y + dy));
            b.line_to(Point::new(center.x - dx, center.y));
            b.line_to(Point::new(center.x + dx, center.y - dy));
        });
        frame.stroke(
            &chevron,
            Stroke {
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Stroke::default().with_color(glyph).with_width(2.0 * unit)
            },
        );

        vec![frame.into_geometry()]
    }
}
