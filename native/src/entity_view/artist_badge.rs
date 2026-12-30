use super::*;
use iced::advanced::{layout, widget::{tree, Tree}, Layout, Renderer as _};

#[derive(Clone, Copy)]
pub(super) enum ArtistBadge {
    Pro,
    Verified,
}

impl ArtistBadge {
    fn side(self) -> f32 {
        match self { Self::Pro => 28.0, Self::Verified => 44.0 }
    }

    fn color(self) -> Color {
        match self {
            Self::Pro => Color::from_rgb8(0xf5, 0x9e, 0x0b),
            Self::Verified => Color::from_rgb8(0x1d, 0x9b, 0xf0),
        }
    }

    pub(super) fn view(self, palette: DeckPalette, lang: Language) -> Element<'static, Message> {
        let label = match self {
            Self::Pro => "artist.pro_badge",
            Self::Verified => "artist.verified_badge",
        };
        let glyph: Element<'static, Message> = Element::new(ArtistBadgeGlyph { badge: self, palette });
        let tooltip = crate::ui::badge_tip(palette, glyph, tr(lang, label), self.color());
        let margin = match self { Self::Pro => 6.0, Self::Verified => 8.0 };
        container(tooltip).padding(iced::Padding::default().left(margin)).into()
    }
}

struct ArtistBadgeGlyph {
    badge: ArtistBadge,
    palette: DeckPalette,
}

impl iced::advanced::Widget<Message, Theme, Renderer> for ArtistBadgeGlyph {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<anim::Motion>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(anim::Motion::default())
    }

    fn size(&self) -> Size<Length> {
        let side = Length::Fixed(self.badge.side());
        Size::new(side, side)
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let side = self.badge.side();
        layout::Node::new(limits.resolve(side, side, Size::ZERO))
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &iced::Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &Renderer,
        _clipboard: &mut dyn iced::advanced::Clipboard,
        shell: &mut iced::advanced::Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<anim::Motion>();
        let target = f32::from(cursor.is_over(layout.bounds()) && cursor.is_over(*viewport));
        if let iced::Event::Window(iced::window::Event::RedrawRequested(now)) = event {
            let duration = if crate::animations_enabled() { 0.2 } else { 0.0 };
            if state.step_with(*now, target, duration, anim::css_ease) {
                shell.request_redraw();
            }
        } else if (target - state.value).abs() > f32::EPSILON {
            shell.request_redraw();
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        _theme: &Theme,
        _style: &iced::advanced::renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        if bounds.width < 1.0 || bounds.height < 1.0 {
            return;
        }

        let t = tree.state.downcast_ref::<anim::Motion>().value;
        let scale = 1.0 + 0.1 * t;
        let scaled_side = self.badge.side() * scale;
        let disc_bounds = Rectangle {
            x: bounds.x + (bounds.width - scaled_side) * 0.5,
            y: bounds.y + (bounds.height - scaled_side) * 0.5,
            width: scaled_side,
            height: scaled_side,
        };

        let base = self.badge.color();
        let hover = match self.badge {
            ArtistBadge::Pro => Color::from_rgb8(0xfb, 0xbf, 0x24),
            ArtistBadge::Verified => base,
        };
        let rim = match self.badge {
            ArtistBadge::Pro => with_alpha(base, 0.4 + 0.1 * t),
            ArtistBadge::Verified => base,
        };
        let halo_alpha = match self.badge {
            ArtistBadge::Pro => 0.25,
            ArtistBadge::Verified => 0.15,
        };
        let shadow = iced::Shadow {
            color: with_alpha(base, halo_alpha * t),
            offset: iced::Vector::ZERO,
            blur_radius: 18.0 * t,
        };

        renderer.fill_quad(
            iced::advanced::renderer::Quad {
                bounds: disc_bounds,
                border: iced::Border {
                    color: rim,
                    width: scale,
                    radius: (scaled_side * 0.5).into(),
                },
                shadow,
                snap: false,
            },
            anim::blend(base, hover, t),
        );

        let mut frame = Frame::new(renderer, bounds.size());
        frame.translate(iced::Vector::new(bounds.width * 0.5, bounds.height * 0.5));
        frame.scale(scale);
        match self.badge {
            ArtistBadge::Pro => {
                let points: [(f32, f32); 10] = std::array::from_fn(|i| {
                    let angle =
                        -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
                    let radius = if i % 2 == 0 { 9.5 } else { 4.0 };
                    (angle.cos() * radius, angle.sin() * radius)
                });
                frame.fill(&polyline(&points, true), self.palette.on_accent);
            }
            ArtistBadge::Verified => {
                frame.scale(38.0_f32 / 24.0);
                let stroke = Stroke::default()
                    .with_width(2.0)
                    .with_line_cap(LineCap::Round)
                    .with_line_join(LineJoin::Round)
                    .with_color(self.palette.text_main);
                frame.stroke(&Path::circle(Point::ORIGIN, 10.0), stroke);
                frame.stroke(&polyline(&[(-3.0, 0.0), (-1.0, 2.0), (3.0, -2.0)], false), stroke);
            }
        }
        renderer.with_translation(
            iced::Vector::new(bounds.x, bounds.y),
            |renderer| {
                iced::advanced::graphics::geometry::Renderer::draw_geometry(
                    renderer,
                    frame.into_geometry(),
                );
            },
        );
    }
}
