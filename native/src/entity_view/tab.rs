use iced::{Color, Point, Rectangle, Renderer, Size, Theme, alignment, border, mouse};
use iced::widget::{
    canvas::{self, Frame, Geometry, Path},
    text,
};
use crate::{anim, appearance::DeckPalette};
pub(super) struct Tab {
    pub palette: DeckPalette,
    pub selected: bool,
    pub label: &'static str,
}

pub(super) struct TabState {
    hover: anim::Motion,
    select: anim::Motion,
    hovered: bool,
}

impl Default for TabState {
    fn default() -> Self {
        Self {
            hover: anim::Motion::at(0.0),
            select: anim::Motion::at(1.0),
            hovered: false,
        }
    }
}

impl<M> canvas::Program<M> for Tab {
    type State = TabState;

    fn update(
        &self,
        state: &mut Self::State,
        event: &canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<M>> {
        match event {
            canvas::Event::Mouse(
                mouse::Event::CursorMoved { .. }
                | mouse::Event::CursorEntered
                | mouse::Event::CursorLeft,
            ) => {
                let over = !self.selected && cursor.land().is_over(bounds);
                if over != state.hovered {
                    state.hovered = over;
                    return Some(canvas::Action::request_redraw());
                }
                None
            }
            canvas::Event::Window(iced::window::Event::RedrawRequested(now)) => {
                let animate = crate::animations_enabled();
                if self.selected {
                    state.hovered = false;
                    state.hover = anim::Motion::at(0.0);
                    let duration = if animate { 0.2 } else { 0.0 };
                    state
                        .select
                        .step_with(*now, 1.0, duration, anim::css_ease)
                        .then(canvas::Action::request_redraw)
                } else {
                    state.select = anim::Motion::at(0.0);
                    let over = cursor.land().is_over(bounds);
                    state.hovered = over;
                    let target = if over { 1.0 } else { 0.0 };
                    let duration = if animate { 0.15 } else { 0.0 };
                    state
                        .hover
                        .step_with(*now, target, duration, anim::css_ease)
                        .then(canvas::Action::request_redraw)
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
        cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let p = &self.palette;
        let animate = crate::animations_enabled();

        let (bg, text_color, width_scale) = if self.selected {
            let s = if animate { state.select.value } else { 1.0 };
            let opacity = 0.7 + 0.3 * s;
            (
                p.row_highlight(true).scale_alpha(opacity),
                p.accent.scale_alpha(opacity),
                0.95 + 0.05 * s,
            )
        } else {
            let h = if animate {
                state.hover.value
            } else if cursor.land().is_over(bounds) {
                1.0
            } else {
                0.0
            };
            (
                Color::WHITE.scale_alpha(0.05 * h),
                anim::blend(p.text_dim, p.text_main, h),
                1.0,
            )
        };

        if bg.a > 0.0 {
            let width = bounds.width * width_scale;
            let x = (bounds.width - width) * 0.5;
            frame.fill(
                &Path::rounded_rectangle(
                    Point::new(x, 0.0),
                    Size::new(width, bounds.height),
                    border::Radius::from(3.0),
                ),
                bg,
            );
        }

        frame.fill_text(canvas::Text {
            content: self.label.to_owned(),
            position: frame.center(),
            color: text_color,
            size: super::TAB_FONT_SIZE.into(),
            font: super::MEDIUM,
            align_x: text::Alignment::Center,
            align_y: alignment::Vertical::Center,
            shaping: text::Shaping::Advanced,
            ..canvas::Text::default()
        });

        vec![frame.into_geometry()]
    }
}
