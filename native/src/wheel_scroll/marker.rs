use iced::advanced::renderer::Quad;
use iced::{border, Color, Point, Rectangle, Shadow, Vector};

const DIAMETER: f32 = 27.0;
const DOT_SIZE: f32 = 4.0;
const ARROW_STEPS: i32 = 4;
const ARROW_TIP_OFFSET: i32 = 9;

pub(super) fn draw_marker(
    renderer: &mut impl iced::advanced::Renderer,
    anchor: Point,
    horizontal: bool,
    direction: f32,
) {
    let px = anchor.x.floor();
    let py = anchor.y.floor();
    let cx = px + 0.5;
    let cy = py + 0.5;

    let fill_color = Color::from_rgba(0.97, 0.97, 0.97, 0.88);
    let border_color = Color::from_rgba(0.12, 0.12, 0.12, 0.42);
    let shadow_color = Color::from_rgba(0.0, 0.0, 0.0, 0.22);
    let dot_color = Color::from_rgba(0.06, 0.06, 0.06, 0.95);
    let arrow_neutral = Color::from_rgba(0.16, 0.16, 0.16, 0.80);
    let arrow_active = Color::from_rgba(0.05, 0.05, 0.05, 1.0);
    let arrow_inactive = Color::from_rgba(0.20, 0.20, 0.20, 0.45);

    renderer.fill_quad(
        Quad {
            bounds: Rectangle {
                x: cx - DIAMETER * 0.5,
                y: cy - DIAMETER * 0.5,
                width: DIAMETER,
                height: DIAMETER,
            },
            border: border::rounded(DIAMETER * 0.5)
                .width(1.0)
                .color(border_color),
            shadow: Shadow {
                color: shadow_color,
                offset: Vector::new(0.0, 1.0),
                blur_radius: 3.0,
            },
            ..Default::default()
        },
        fill_color,
    );

    renderer.fill_quad(
        Quad {
            bounds: Rectangle {
                x: cx - DOT_SIZE * 0.5,
                y: cy - DOT_SIZE * 0.5,
                width: DOT_SIZE,
                height: DOT_SIZE,
            },
            border: border::rounded(DOT_SIZE * 0.5),
            ..Default::default()
        },
        dot_color,
    );

    let (neg_color, pos_color) = if direction < 0.0 {
        (arrow_active, arrow_inactive)
    } else if direction > 0.0 {
        (arrow_inactive, arrow_active)
    } else {
        (arrow_neutral, arrow_neutral)
    };

    draw_arrow(renderer, px, py, horizontal, false, neg_color);
    draw_arrow(renderer, px, py, horizontal, true, pos_color);
}

fn draw_arrow(
    renderer: &mut impl iced::advanced::Renderer,
    px: f32,
    py: f32,
    horizontal: bool,
    positive: bool,
    color: Color,
) {
    let sign = if positive { 1.0 } else { -1.0 };

    for step in 0..ARROW_STEPS {
        let span = (step * 2 + 1) as f32;
        let offset = (ARROW_TIP_OFFSET - step) as f32 * sign;
        let bounds = if horizontal {
            Rectangle {
                x: px + offset,
                y: py - step as f32,
                width: 1.0,
                height: span,
            }
        } else {
            Rectangle {
                x: px - step as f32,
                y: py + offset,
                width: span,
                height: 1.0,
            }
        };

        renderer.fill_quad(
            Quad {
                bounds,
                ..Default::default()
            },
            color,
        );
    }
}
