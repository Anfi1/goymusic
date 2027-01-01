use std::cell::Cell;
use iced::{mouse, Color, Element, Point, Radians, Rectangle, Renderer, Size, Theme};
use iced::widget::canvas::{self, fill, path::Arc, Cache, Fill, Frame, Geometry, LineCap, LineJoin, Path, Stroke};
use crate::Message;

/// Официальная иконка Яндекс Музыки (совпадает с YandexMusicIcon.tsx в Electron).
pub fn draw_yandex_icon(f: &mut Frame, alpha: f32) {
    const STAR: [(f32, f32); 36] = [
        (21.811, 9.623), (21.733, 9.235), (18.435, 8.659), (20.351, 6.066),
        (20.128, 5.823), (17.309, 7.174), (17.666, 3.584), (17.376, 3.418),
        (15.66, 6.321), (13.732, 2.0), (13.398, 2.0), (13.855, 6.177),
        (9.008, 2.299), (8.596, 2.421), (12.329, 7.108), (4.941, 4.648),
        (4.607, 5.025), (11.203, 8.781), (2.1, 9.534), (2.0, 10.1),
        (11.459, 11.13), (3.571, 17.656), (3.905, 18.111), (13.298, 13.003),
        (11.437, 22.0), (12.006, 22.0), (15.604, 13.534), (17.799, 20.16),
        (18.189, 19.861), (17.287, 13.125), (20.707, 17.003), (20.93, 16.648),
        (18.312, 11.839), (21.966, 13.191), (22.0, 12.781), (18.724, 10.366),
    ];
    let bg = Color::from_rgba(0x11 as f32 / 255.0, 0x05 as f32 / 255.0, 0x03 as f32 / 255.0, alpha);
    let fg = Color::from_rgba(1.0, 0xee as f32 / 255.0, 0.0, alpha);
    f.fill(&Path::rounded_rectangle(Point::new(0.0, 0.0), Size::new(24.0, 24.0), (41.0_f32 / 6.0).into()), bg);
    let star = Path::new(|b| {
        for (i, &(x, y)) in STAR.iter().enumerate() {
            let pt = Point::new(x, y);
            if i == 0 { b.move_to(pt); } else { b.line_to(pt); }
        }
        b.close();
    });
    f.fill(&star, fg);
}

#[derive(Clone, Copy, Eq, PartialEq, Debug)]
pub enum Shape {
    // Парные иконки бокового меню (DeckIcons.tsx)
    HomeOutline,
    HomeSolid,
    ZapOutline,
    ZapSolid,
    HeartOutline,
    HeartSolid,
    PlayerHeart,
    PlayerHeartSolid,
    HardDriveOutline,
    HardDriveSolid,
    AudioLinesOutline,
    AudioLinesSolid,
    HistoryOutline,
    HistorySolid,
    // Симметричные цельнозалитые транспортные иконки (центр 12,12)
    Play,
    Pause,
    Previous,
    Next,
    // Интерфейсные иконки
    Shuffle,
    Repeat,
    RepeatOne,
    HeartCrack,
    Infinity,
    Mic,
    Queue,
    Equalizer,
    PanelLeftClose,
    PanelLeftOpen,
    ChevronLeft,
    ChevronRight,
    ChevronDown,
    Refresh,
    Download,
    Volume,
    VolumeLow,
    Muted,
    Plus,
    Cross,
    Search,
    Clock,
    Pin,
    PinOutline,
    PinOff,
    MusicNote,
    Disc,
    User,
    Settings,
    LogOut,
    Folder,
    // Управление окном (Win11 thin stroke)
    WinMinimize,
    WinMaximize,
    WinRestore,
    WinClose,
    // Переключатель режима текста песен
    SyncTimer,
    AlignLeft,
    MessageSquare,
    Maximize2,
    Minimize2,
    // Wave 7 Deck иконки
    HardDriveDownload,
    Mic2,
    ListMusic,
    VisualizerBars,
    // Брендовые иконки сервисов
    YouTube,
    YouTubeMusic,
    CloudOutline,
    SoundCloud,
    Yandex,
    // Статус и действия
    CheckCircle,
    AlertCircle,
    Trash,
    Pencil,
    Copy,
    Link,
    Radio,
    ListVideo,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Ink {
    Light,
    Dark,
    Dim,
    Accent,
    Danger,
    Warning,
    White,
    Custom(Color),
}

impl Ink {
    pub const fn color(self) -> Color {
        match self {
            Self::Light => Color::from_rgb8(0xdc, 0xdc, 0xdc),
            Self::Dark => Color::from_rgb8(0x14, 0x14, 0x14),
            Self::Dim => Color::from_rgb8(0x99, 0x99, 0x99),
            Self::Accent => Color::from_rgb8(0xa6, 0xd5, 0xc6),
            Self::Danger => Color::from_rgb8(0xf3, 0x8b, 0xa8),
            Self::Warning => Color::from_rgb8(0xf9, 0xe2, 0xaf),
            Self::White => Color::WHITE,
            Self::Custom(c) => c,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Glyph(Shape, Ink, Option<PlayerGlyph>);

#[derive(Clone, Copy, PartialEq)]
struct PlayerGlyph {
    hover_ink: Ink,
    size: f32,
    enabled: bool,
    hover_scale: f32,
    backdrop: Backdrop,
}

#[derive(Clone, Copy, PartialEq)]
enum Backdrop {
    None,
    Round,
    Play(Color),
    Window(Color),
    QueueRating,
}

struct InkMotion {
    from: Color,
    target: Color,
    timing: crate::anim::Motion,
}

impl InkMotion {
    fn new(color: Color) -> Self {
        Self { from: color, target: color, timing: crate::anim::Motion::at(1.0) }
    }

    fn color(&self) -> Color {
        crate::anim::blend(self.from, self.target, self.timing.value)
    }

    fn step(&mut self, now: std::time::Instant, target: Color, duration: f32, ease: fn(f32) -> f32) -> bool {
        if self.target != target {
            self.from = self.color();
            self.target = target;
            self.timing = crate::anim::Motion::at(0.0);
        }
        self.timing.step_with(now, 1.0, duration, ease)
    }
}

#[derive(Default)]
struct PlayerMotion {
    hover: crate::anim::Motion,
    scale: crate::anim::Motion,
    ink: Option<InkMotion>,
    pointer_over: bool,
    pressed: bool,
}

impl PlayerMotion {
    fn set_pointer_over(&mut self, over: bool) -> bool {
        std::mem::replace(&mut self.pointer_over, over) != over
    }

    fn set_pressed(&mut self, pressed: bool) -> bool {
        std::mem::replace(&mut self.pressed, pressed) != pressed
    }

    fn scale_target(&self, reaction: bool) -> f32 {
        if reaction && self.pressed && self.pointer_over {
            -1.0
        } else {
            f32::from(self.pointer_over)
        }
    }
}

impl PlayerGlyph {
    fn reaction(shape: Shape) -> bool {
        matches!(shape, Shape::PlayerHeart | Shape::PlayerHeartSolid | Shape::HeartCrack)
    }
}

pub fn icon(shape: Shape, ink: Ink, size: f32) -> Element<'static, Message> {
    canvas::Canvas::new(Glyph(shape, ink, None)).width(size).height(size).into()
}

pub(super) fn context_menu_icon(
    shape: Shape,
    progress: std::rc::Rc<Cell<f32>>,
    from: Color,
    to: Color,
    size: f32,
) -> Element<'static, Message> {
    reactive_icon(shape, size, move || (crate::anim::blend(from, to, progress.get()), size))
}

pub(super) fn reactive_icon<M: 'static>(
    shape: Shape, side: f32, paint: impl Fn() -> (Color, f32) + 'static,
) -> Element<'static, M> {
    canvas::Canvas::new(ReactiveGlyph { shape, paint }).width(side).height(side).into()
}

struct ReactiveGlyph<F> {
    shape: Shape,
    paint: F,
}

impl<M, F: Fn() -> (Color, f32)> canvas::Program<M> for ReactiveGlyph<F> {
    type State = <Glyph as canvas::Program<Message>>::State;

    fn draw(
        &self, state: &Self::State, renderer: &Renderer, theme: &Theme,
        bounds: Rectangle, cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let (color, size) = (self.paint)();
        let ink = Ink::Custom(color);
        let glyph = Glyph(self.shape, ink, Some(PlayerGlyph {
            hover_ink: ink, size, enabled: false, hover_scale: 1.0, backdrop: Backdrop::None,
        }));
        canvas::Program::draw(&glyph, state, renderer, theme, bounds, cursor)
    }
}

pub fn player_icon(
    shape: Shape,
    ink: Ink,
    hover_ink: Ink,
    size: f32,
    box_size: u32,
    hover_scale: f32,
) -> Element<'static, Message> {
    canvas::Canvas::new(Glyph(shape, ink, Some(PlayerGlyph {
        hover_ink, size, enabled: true, hover_scale, backdrop: Backdrop::None,
    })))
    .width(box_size)
    .height(box_size)
    .into()
}

pub fn queue_rating_icon(shape: Shape, ink: Ink, open: f32, enabled: bool) -> Element<'static, Message> {
    canvas::Canvas::new(Glyph(shape, ink, Some(PlayerGlyph {
        hover_ink: ink, size: 14.0 * (0.72 + 0.28 * open), enabled,
        hover_scale: 1.15, backdrop: Backdrop::QueueRating,
    })))
    .width(iced::Fill)
    .height(iced::Fill)
    .into()
}

pub fn window_icon(
    shape: Shape, ink: Ink, hover_ink: Ink, background: Color, size: f32,
) -> Element<'static, Message> {
    canvas::Canvas::new(Glyph(shape, ink, Some(PlayerGlyph {
        hover_ink, size, enabled: true, hover_scale: 1.0, backdrop: Backdrop::Window(background),
    })))
    .width(iced::Fill)
    .height(iced::Fill)
    .into()
}

pub const REACTION_INSET: f32 = 3.0;

pub fn player_button_side(shape: Shape, side: u32) -> f32 {
    side as f32 + if PlayerGlyph::reaction(shape) { REACTION_INSET * 2.0 } else { 0.0 }
}

pub fn player_button_icon(
    shape: Shape,
    ink: Ink,
    hover_ink: Ink,
    size: f32,
    box_size: u32,
    enabled: bool,
) -> Element<'static, Message> {
    canvas::Canvas::new(Glyph(shape, ink, Some(PlayerGlyph {
        hover_ink, size, enabled, hover_scale: if PlayerGlyph::reaction(shape) { 1.1 } else { 1.0 },
        backdrop: Backdrop::Round,
    })))
    .width(player_button_side(shape, box_size))
    .height(player_button_side(shape, box_size))
    .into()
}

// Круг увеличивается на 5%. Оставляем место внутри Canvas, иначе края срезаются при наведении.
pub const PLAY_DIAMETER: f32 = 46.0;
pub const PLAY_CANVAS: f32 = 50.0;

pub fn player_play_icon(shape: Shape, ink: Ink, backdrop: Color, enabled: bool) -> Element<'static, Message> {
    canvas::Canvas::new(Glyph(shape, ink, Some(PlayerGlyph {
        hover_ink: ink, size: 26.0, enabled, hover_scale: 1.05, backdrop: Backdrop::Play(backdrop),
    })))
    .width(PLAY_CANVAS)
    .height(PLAY_CANVAS)
    .into()
}

fn polyline(points: &[(f32, f32)], close: bool) -> Path {
    Path::new(|b| {
        b.move_to(Point::new(points[0].0, points[0].1));
        for &(x, y) in &points[1..] {
            b.line_to(Point::new(x, y));
        }
        if close {
            b.close();
        }
    })
}

fn svg_stroke_width(shape: Shape, size: f32) -> f32 {
    let width = match shape {
        Shape::HomeOutline | Shape::ZapOutline | Shape::ZapSolid | Shape::HeartOutline
        | Shape::HeartSolid | Shape::HardDriveOutline | Shape::AudioLinesOutline
        | Shape::HistoryOutline => 1.85,
        _ => 2.0,
    };
    width * (size / 24.0)
}

fn rounded_stroke(color: Color, width: f32) -> Stroke<'static> {
    Stroke::default()
        .with_width(width)
        .with_color(color)
        .with_line_cap(LineCap::Round)
        .with_line_join(LineJoin::Round)
}

fn fill_even_odd(f: &mut Frame, path: &Path, color: Color) {
    f.fill(path, Fill { style: color.into(), rule: fill::Rule::EvenOdd });
}

fn zap_path() -> Path {
    // Точные координаты ZAP_PATH из DeckIcons.tsx
    Path::new(|b| {
        b.move_to(Point::new(13.0, 2.5));
        b.line_to(Point::new(4.2, 13.2));
        b.bezier_curve_to(Point::new(3.782, 13.722), Point::new(4.151, 14.496), Point::new(4.82, 14.5));
        b.line_to(Point::new(11.0, 14.5));
        b.line_to(Point::new(10.0, 21.5));
        b.line_to(Point::new(19.8, 10.8));
        b.bezier_curve_to(Point::new(20.213, 10.285), Point::new(19.86, 9.52), Point::new(19.2, 9.5));
        b.line_to(Point::new(13.0, 9.5));
        b.line_to(Point::new(14.0, 2.5));
        b.close();
    })
}

fn heart_path() -> Path {
    // Точные кривые HEART_PATH из DeckIcons.tsx (2..22, центр по x=12).
    // Полукруги верхних долей заданы кубическими Безье без зависимости от направления дуги.
    const K: f32 = 0.5522848 * 5.5;
    Path::new(|b| {
        b.move_to(Point::new(19.0, 14.0));
        b.bezier_curve_to(
            Point::new(20.49, 12.54),
            Point::new(22.0, 10.79),
            Point::new(22.0, 8.5),
        );
        b.bezier_curve_to(
            Point::new(22.0, 8.5 - K),
            Point::new(16.5 + K, 3.0),
            Point::new(16.5, 3.0),
        );
        b.bezier_curve_to(
            Point::new(14.74, 3.0),
            Point::new(13.5, 3.5),
            Point::new(12.0, 5.0),
        );
        b.bezier_curve_to(
            Point::new(10.5, 3.5),
            Point::new(9.26, 3.0),
            Point::new(7.5, 3.0),
        );
        b.bezier_curve_to(
            Point::new(7.5 - K, 3.0),
            Point::new(2.0, 8.5 - K),
            Point::new(2.0, 8.5),
        );
        b.bezier_curve_to(
            Point::new(2.0, 10.8),
            Point::new(3.5, 12.55),
            Point::new(5.0, 14.0),
        );
        b.line_to(Point::new(12.0, 21.0));
        b.close();
    })
}

fn player_heart_path() -> Path {
    Path::new(|b| {
        b.move_to(Point::new(2.0, 9.5));
        b.bezier_curve_to(Point::new(2.0000, 7.2219), Point::new(3.4044, 5.1797), Point::new(5.5316, 4.3644));
        b.bezier_curve_to(Point::new(7.6588, 3.5491), Point::new(10.0684, 4.1295), Point::new(11.5910, 5.8240));
        b.bezier_curve_to(Point::new(11.6969, 5.9372), Point::new(11.8450, 6.0015), Point::new(12.0000, 6.0015));
        b.bezier_curve_to(Point::new(12.1550, 6.0015), Point::new(12.3031, 5.9372), Point::new(12.4090, 5.8240));
        b.bezier_curve_to(Point::new(13.9271, 4.1182), Point::new(16.3426, 3.5302), Point::new(18.4749, 4.3475));
        b.bezier_curve_to(Point::new(20.6071, 5.1647), Point::new(22.0109, 7.2165), Point::new(22.0000, 9.5000));
        b.bezier_curve_to(Point::new(22.0, 11.79), Point::new(20.5, 13.5), Point::new(19.0, 15.0));
        b.line_to(Point::new(13.508, 20.313));
        b.bezier_curve_to(Point::new(13.1311, 20.7459), Point::new(12.5863, 20.9960), Point::new(12.0123, 20.9996));
        b.bezier_curve_to(Point::new(11.4383, 21.0033), Point::new(10.8904, 20.7601), Point::new(10.5080, 20.3320));
        b.line_to(Point::new(5.0, 15.0));
        b.bezier_curve_to(Point::new(3.5, 13.5), Point::new(2.0, 11.8), Point::new(2.0, 9.5));
        b.close();
    })
}

pub(crate) fn draw_pin(f: &mut Frame, shape: Shape, c: Color, scale: f32) {
    let stroke = rounded_stroke(c, 2.0 * scale);
    let line = |f: &mut Frame, points: &[(f32, f32)]| f.stroke(&polyline(points, false), stroke);
    let off = matches!(shape, Shape::PinOff);
    let body = Path::new(|b| {
        b.move_to(Point::new(8.0, 2.0));
        b.line_to(Point::new(16.0, 2.0));
        b.arc(Arc {
            center: Point::new(16.0, 4.0),
            radius: 2.0,
            start_angle: Radians(-std::f32::consts::FRAC_PI_2),
            end_angle: Radians(std::f32::consts::FRAC_PI_2),
        });
        b.quadratic_curve_to(Point::new(15.0, 6.0), Point::new(15.0, 7.0));
        if off {
            b.line_to(Point::new(15.0, 9.34));
            b.move_to(Point::new(17.0, 17.0));
        } else {
            b.line_to(Point::new(15.0, 10.76));
            b.quadratic_curve_to(Point::new(15.0, 11.95), Point::new(16.11, 12.55));
            b.line_to(Point::new(17.89, 13.45));
            b.quadratic_curve_to(Point::new(19.0, 14.05), Point::new(19.0, 15.24));
            b.line_to(Point::new(19.0, 16.0));
            b.quadratic_curve_to(Point::new(19.0, 17.0), Point::new(18.0, 17.0));
        }
        b.line_to(Point::new(6.0, 17.0));
        b.quadratic_curve_to(Point::new(5.0, 17.0), Point::new(5.0, 16.0));
        b.line_to(Point::new(5.0, 15.24));
        b.quadratic_curve_to(Point::new(5.0, 14.05), Point::new(6.11, 13.45));
        b.line_to(Point::new(7.89, 12.55));
        b.quadratic_curve_to(Point::new(9.0, 11.95), Point::new(9.0, 10.76));
        if off {
            b.line_to(Point::new(9.0, 9.0));
        } else {
            b.line_to(Point::new(9.0, 7.0));
            b.quadratic_curve_to(Point::new(9.0, 6.0), Point::new(8.0, 6.0));
            b.arc(Arc {
                center: Point::new(8.0, 4.0),
                radius: 2.0,
                start_angle: Radians(std::f32::consts::FRAC_PI_2),
                end_angle: Radians(3.0 * std::f32::consts::FRAC_PI_2),
            });
            b.close();
        }
    });
    if matches!(shape, Shape::Pin) {
        f.stroke(&polyline(&[(12.0, 16.5), (12.0, 22.0)], false), rounded_stroke(c, 2.0 * scale));
        f.fill(&body, c);
        f.stroke(&body, stroke);
    } else {
        line(f, &[(12.0, 17.0), (12.0, 22.0)]);
        f.stroke(&body, stroke);
        if off {
            line(f, &[(2.0, 2.0), (22.0, 22.0)]);
        }
    }
}

fn draw_rect_rounded(f: &mut Frame, x: f32, y: f32, w: f32, h: f32, r: f32, color: Color) {
    f.fill(&Path::rounded_rectangle(Point::new(x, y), Size::new(w, h), r.into()), color);
}

impl canvas::Program<Message> for Glyph {
    type State = (Cell<Option<(Shape, Ink, f32, Color, f32)>>, Cache, PlayerMotion);

    fn update(&self, (_, _, tween): &mut Self::State, event: &canvas::Event, bounds: Rectangle, cursor: mouse::Cursor)
        -> Option<canvas::Action<Message>>
    {
        let player = self.2?;
        let inset = match player.backdrop {
            Backdrop::Play(_) => (PLAY_CANVAS - PLAY_DIAMETER) * 0.5,
            Backdrop::Round if PlayerGlyph::reaction(self.0) => REACTION_INSET,
            _ => 0.0,
        };
        let over = player.enabled && cursor.is_over(bounds.shrink(inset));
        let redraw = match event {
            canvas::Event::Mouse(mouse::Event::CursorMoved { .. }) => tween.set_pointer_over(over),
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) if over => {
                tween.set_pointer_over(true) | tween.set_pressed(true)
            }
            canvas::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                tween.set_pointer_over(over) | tween.set_pressed(false)
            }
            canvas::Event::Mouse(mouse::Event::CursorLeft)
            | canvas::Event::Window(iced::window::Event::Unfocused) => {
                tween.set_pointer_over(false) | tween.set_pressed(false)
            }
            canvas::Event::Window(iced::window::Event::RedrawRequested(now)) => {
                tween.set_pointer_over(over);
                let animate = crate::animations_enabled();
                let reaction = PlayerGlyph::reaction(self.0);
                let rating = player.backdrop == Backdrop::QueueRating;
                let scale_target = if rating && tween.pressed && over {
                    (0.9 - 1.0) / (player.hover_scale - 1.0)
                } else {
                    tween.scale_target(reaction)
                };
                let window = matches!(player.backdrop, Backdrop::Window(_));
                let duration = if !animate || rating { 0.0 } else if window { 0.15 } else { 0.3 };
                let ease = if window { crate::anim::css_ease } else { crate::anim::icon_ease };
                let hover = tween.hover.step_with(*now, f32::from(over), duration, ease);
                let idle_ink = self.1.color();
                let target_ink = if over { player.hover_ink.color() } else { idle_ink };
                let ink = tween.ink.get_or_insert_with(|| InkMotion::new(idle_ink))
                    .step(*now, target_ink, duration, ease);
                let scale = tween.scale.step_with(
                    *now,
                    scale_target,
                    if player.hover_scale == 1.0 || !animate { 0.0 } else if rating { 0.1 } else if reaction { 0.2 } else { 0.3 },
                    if rating { crate::anim::css_ease } else if reaction { crate::anim::reaction_ease } else { crate::anim::icon_ease },
                );
                hover || scale || ink
            }
            _ => false,
        };
        redraw.then(canvas::Action::request_redraw)
    }

    fn draw(
        &self,
        (last, cache, tween): &Self::State,
        renderer: &Renderer,
        _: &Theme,
        bounds: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<Geometry> {
        let (ink, size, backdrop, backdrop_radius) = match self.2 {
            Some(player) => {
                let scale = 1.0 + tween.scale.value * (player.hover_scale - 1.0);
                let (background, radius) = match player.backdrop {
                    Backdrop::None | Backdrop::QueueRating => (Color::TRANSPARENT, 0.0),
                    Backdrop::Play(c) => (c, PLAY_DIAMETER * 0.5 * scale),
                    Backdrop::Window(c) => (Color { a: c.a * tween.hover.value, ..c }, 0.0),
                    Backdrop::Round => {
                        let inset = if PlayerGlyph::reaction(self.0) { REACTION_INSET } else { 0.0 };
                        (Color::from_rgba(1.0, 1.0, 1.0, 0.08 * tween.hover.value), (bounds.width * 0.5 - inset) * scale)
                    }
                };
                let color = if player.backdrop == Backdrop::QueueRating { self.1.color() }
                    else { tween.ink.as_ref().map_or_else(|| self.1.color(), InkMotion::color) };
                (Ink::Custom(color), player.size * scale, background, radius)
            }
            None => (self.1, bounds.width, Color::TRANSPARENT, 0.0),
        };
        let draw_key = (self.0, ink, size, backdrop, backdrop_radius);
        if last.replace(Some(draw_key)) != Some(draw_key) {
            cache.clear();
        }
        vec![cache.draw(renderer, bounds.size(), |f| {
            if backdrop.a > 0.0 {
                if backdrop_radius > 0.0 {
                    f.fill(&Path::circle(Point::new(bounds.width * 0.5, bounds.height * 0.5), backdrop_radius), backdrop);
                } else {
                    f.fill_rectangle(Point::ORIGIN, bounds.size(), backdrop);
                }
            }
            if let Some(player) = self.2 {
                // Chromium округляет исходную позицию SVG, затем плавно масштабирует от центра.
                let inset = |length: f32| {
                    let origin = (length - player.size) * 0.5;
                    let origin = if player.backdrop == Backdrop::Round { origin.round() } else { origin };
                    origin + (player.size - size) * 0.5
                };
                let origin = if player.backdrop == Backdrop::QueueRating {
                    bounds.width * (1.0 - size / 14.0) * 0.5
                } else { 0.0 };
                f.translate(iced::Vector::new(inset(bounds.width) + origin, inset(bounds.height)));
            }
            // Iced масштабирует путь до тесселяции, а ширину обводки оставляет в пикселях.
            let scale = size / 24.0;
            f.scale(scale);
            let c = ink.color();
            let stroke = rounded_stroke(c, svg_stroke_width(self.0, size));
            let line = |f: &mut Frame, points: &[(f32, f32)]| f.stroke(&polyline(points, false), stroke);

            match self.0 {
                // --- Парные иконки сайдбара (DeckIcons.tsx) ---
                Shape::HomeOutline => {
                    line(f, &[(3.0, 11.5), (12.0, 3.0), (21.0, 11.5)]);
                    let walls = Path::new(|b| {
                        b.move_to(Point::new(5.0, 10.5));
                        b.line_to(Point::new(5.0, 20.0));
                        b.quadratic_curve_to(Point::new(5.0, 21.0), Point::new(6.0, 21.0));
                        b.line_to(Point::new(9.5, 21.0));
                        b.line_to(Point::new(9.5, 15.0));
                        b.quadratic_curve_to(Point::new(9.5, 14.0), Point::new(10.5, 14.0));
                        b.line_to(Point::new(13.5, 14.0));
                        b.quadratic_curve_to(Point::new(14.5, 14.0), Point::new(14.5, 15.0));
                        b.line_to(Point::new(14.5, 21.0));
                        b.line_to(Point::new(18.0, 21.0));
                        b.quadratic_curve_to(Point::new(19.0, 21.0), Point::new(19.0, 20.0));
                        b.line_to(Point::new(19.0, 10.5));
                    });
                    f.stroke(&walls, stroke);
                }
                Shape::HomeSolid => {
                    // Свесы крыши + открытый дверной проем снизу
                    let solid = Path::new(|b| {
                        b.move_to(Point::new(12.71, 2.29));
                        b.bezier_curve_to(Point::new(12.32, 1.9), Point::new(11.68, 1.9), Point::new(11.29, 2.29));
                        b.line_to(Point::new(2.29, 11.29));
                        b.bezier_curve_to(Point::new(1.66, 11.92), Point::new(2.11, 13.0), Point::new(3.0, 13.0));
                        b.line_to(Point::new(4.0, 13.0));
                        b.line_to(Point::new(4.0, 20.0));
                        b.bezier_curve_to(Point::new(4.0, 21.105), Point::new(4.895, 22.0), Point::new(6.0, 22.0));
                        b.line_to(Point::new(9.5, 22.0));
                        b.bezier_curve_to(Point::new(9.776, 22.0), Point::new(10.0, 21.776), Point::new(10.0, 21.5));
                        b.line_to(Point::new(10.0, 15.0));
                        b.bezier_curve_to(Point::new(10.0, 14.448), Point::new(10.448, 14.0), Point::new(11.0, 14.0));
                        b.line_to(Point::new(13.0, 14.0));
                        b.bezier_curve_to(Point::new(13.552, 14.0), Point::new(14.0, 14.448), Point::new(14.0, 15.0));
                        b.line_to(Point::new(14.0, 21.5));
                        b.bezier_curve_to(Point::new(14.0, 21.776), Point::new(14.224, 22.0), Point::new(14.5, 22.0));
                        b.line_to(Point::new(18.0, 22.0));
                        b.bezier_curve_to(Point::new(19.105, 22.0), Point::new(20.0, 21.105), Point::new(20.0, 20.0));
                        b.line_to(Point::new(20.0, 13.0));
                        b.line_to(Point::new(21.0, 13.0));
                        b.bezier_curve_to(Point::new(21.89, 13.0), Point::new(22.34, 11.92), Point::new(21.71, 11.29));
                        b.close();
                    });
                    f.fill(&solid, c);
                }
                Shape::ZapOutline => {
                    f.stroke(&zap_path(), stroke);
                }
                Shape::ZapSolid => {
                    let p = zap_path();
                    f.fill(&p, c);
                    f.stroke(&p, stroke);
                }
                Shape::HeartOutline => {
                    f.stroke(&heart_path(), stroke);
                }
                Shape::HeartSolid => {
                    let p = heart_path();
                    f.fill(&p, c);
                    f.stroke(&p, stroke);
                }
                Shape::PlayerHeart | Shape::PlayerHeartSolid => {
                    let path = player_heart_path();
                    if self.0 == Shape::PlayerHeartSolid {
                        f.fill(&path, c);
                    }
                    f.stroke(&path, stroke);
                }
                Shape::HardDriveOutline => {
                    line(f, &[(2.0, 12.0), (22.0, 12.0)]);
                    let shell = Path::new(|b| {
                        b.move_to(Point::new(5.45, 5.11));
                        b.line_to(Point::new(2.0, 12.0));
                        b.line_to(Point::new(2.0, 18.0));
                        b.bezier_curve_to(Point::new(2.0, 19.105), Point::new(2.895, 20.0), Point::new(4.0, 20.0));
                        b.line_to(Point::new(20.0, 20.0));
                        b.bezier_curve_to(Point::new(21.105, 20.0), Point::new(22.0, 19.105), Point::new(22.0, 18.0));
                        b.line_to(Point::new(22.0, 12.0));
                        b.line_to(Point::new(18.55, 5.11));
                        b.bezier_curve_to(Point::new(18.212, 4.43), Point::new(17.519, 4.0), Point::new(16.76, 4.0));
                        b.line_to(Point::new(7.24, 4.0));
                        b.bezier_curve_to(Point::new(6.481, 4.0), Point::new(5.788, 4.43), Point::new(5.45, 5.11));
                        b.close();
                    });
                    f.stroke(&shell, stroke);
                    f.fill(&Path::circle(Point::new(6.0, 16.0), 0.925), c);
                    f.fill(&Path::circle(Point::new(10.0, 16.0), 0.925), c);
                }
                Shape::HardDriveSolid => {
                    let body = Path::new(|b| {
                        // Верхняя крышка
                        b.move_to(Point::new(7.24, 4.0));
                        b.bezier_curve_to(Point::new(6.481, 4.0), Point::new(5.788, 4.43), Point::new(5.45, 5.11));
                        b.line_to(Point::new(2.27, 11.45));
                        b.line_to(Point::new(21.73, 11.45));
                        b.line_to(Point::new(18.55, 5.11));
                        b.bezier_curve_to(Point::new(18.212, 4.43), Point::new(17.519, 4.0), Point::new(16.76, 4.0));
                        b.close();
                        // Нижний отсек
                        b.move_to(Point::new(2.0, 13.0));
                        b.line_to(Point::new(2.0, 18.0));
                        b.bezier_curve_to(Point::new(2.0, 19.105), Point::new(2.895, 20.0), Point::new(4.0, 20.0));
                        b.line_to(Point::new(20.0, 20.0));
                        b.bezier_curve_to(Point::new(21.105, 20.0), Point::new(22.0, 19.105), Point::new(22.0, 18.0));
                        b.line_to(Point::new(22.0, 13.0));
                        b.close();
                        // Вырезы-индикаторы (even-odd)
                        b.circle(Point::new(6.0, 16.2), 1.2);
                        b.circle(Point::new(10.0, 16.2), 1.2);
                    });
                    fill_even_odd(f, &body, c);
                }
                Shape::AudioLinesOutline => {
                    for (x, y0, y1) in [
                        (3.0, 10.0, 14.0),
                        (7.5, 6.5, 17.5),
                        (12.0, 3.5, 20.5),
                        (16.5, 7.5, 16.5),
                        (21.0, 10.0, 14.0),
                    ] {
                        line(f, &[(x, y0), (x, y1)]);
                    }
                }
                Shape::AudioLinesSolid => {
                    for (x, y, h) in [
                        (2.0, 9.0, 6.0),
                        (6.3, 5.5, 13.0),
                        (10.6, 2.8, 18.4),
                        (14.9, 6.5, 11.0),
                        (19.2, 9.0, 6.0),
                    ] {
                        draw_rect_rounded(f, x, y, 2.8, h, 1.4, c);
                    }
                }
                Shape::HistoryOutline => {
                    let loop_path = Path::new(|b| {
                        b.move_to(Point::new(3.0, 12.0));
                        b.bezier_curve_to(Point::new(3.0, 16.971), Point::new(7.029, 21.0), Point::new(12.0, 21.0));
                        b.bezier_curve_to(Point::new(16.971, 21.0), Point::new(21.0, 16.971), Point::new(21.0, 12.0));
                        b.bezier_curve_to(Point::new(21.0, 7.029), Point::new(16.971, 3.0), Point::new(12.0, 3.0));
                        b.bezier_curve_to(Point::new(9.484, 3.01), Point::new(7.069, 3.991), Point::new(5.26, 5.74));
                        b.line_to(Point::new(3.0, 8.0));
                    });
                    f.stroke(&loop_path, stroke);
                    line(f, &[(3.0, 3.0), (3.0, 8.0), (8.0, 8.0)]);
                    line(f, &[(12.0, 7.0), (12.0, 12.0), (15.5, 14.0)]);
                }
                Shape::HistorySolid => {
                    let bold = rounded_stroke(c, 2.5 * scale);
                    let loop_path = Path::new(|b| {
                        b.arc(Arc {
                            center: Point::new(12.1964, 11.9478),
                            radius: 8.8,
                            start_angle: Radians(-2.367955),
                            end_angle: Radians(3.112929),
                        });
                    });
                    f.stroke(&loop_path, bold);
                    f.stroke(&polyline(&[(5.9, 5.8), (3.5, 8.1)], false), bold);
                    let head = polyline(&[(3.0, 3.2), (3.0, 8.5), (8.3, 8.5)], true);
                    f.fill(&head, c);
                    f.stroke(&head, rounded_stroke(c, 1.4 * scale));
                    f.stroke(&polyline(&[(12.0, 7.2), (12.0, 12.0), (15.5, 14.0)], false), bold);
                }

                // --- Симметричные цельнозалитые транспортные иконки (DeckIcons.tsx) ---
                Shape::Play => {
                    // Оптический центр треугольника слегка смещен вправо для 46px круга.
                    let p = Path::new(|b| {
                        b.move_to(Point::new(6.8, 4.0));
                        b.quadratic_curve_to(Point::new(6.8, 2.1), Point::new(8.5, 3.1));
                        b.line_to(Point::new(20.7, 10.7));
                        b.quadratic_curve_to(Point::new(22.4, 12.0), Point::new(20.7, 13.3));
                        b.line_to(Point::new(8.5, 20.9));
                        b.quadratic_curve_to(Point::new(6.8, 21.9), Point::new(6.8, 20.0));
                        b.close();
                    });
                    f.fill(&p, c);
                }
                Shape::Pause => {
                    draw_rect_rounded(f, 4.8, 2.6, 5.2, 18.8, 1.6, c);
                    draw_rect_rounded(f, 14.0, 2.6, 5.2, 18.8, 1.6, c);
                }
                Shape::Previous => {
                    draw_rect_rounded(f, 3.5, 3.5, 2.8, 17.0, 1.2, c);
                    let tri = Path::new(|b| {
                        b.move_to(Point::new(20.5, 5.2));
                        b.quadratic_curve_to(Point::new(20.5, 3.6), Point::new(19.1, 4.5));
                        b.line_to(Point::new(9.2, 10.9));
                        b.quadratic_curve_to(Point::new(7.8, 12.0), Point::new(9.2, 13.1));
                        b.line_to(Point::new(19.1, 19.5));
                        b.quadratic_curve_to(Point::new(20.5, 20.4), Point::new(20.5, 18.8));
                        b.close();
                    });
                    f.fill(&tri, c);
                }
                Shape::Next => {
                    draw_rect_rounded(f, 17.7, 3.5, 2.8, 17.0, 1.2, c);
                    let tri = Path::new(|b| {
                        b.move_to(Point::new(3.5, 5.2));
                        b.quadratic_curve_to(Point::new(3.5, 3.6), Point::new(4.9, 4.5));
                        b.line_to(Point::new(14.8, 10.9));
                        b.quadratic_curve_to(Point::new(16.2, 12.0), Point::new(14.8, 13.1));
                        b.line_to(Point::new(4.9, 19.5));
                        b.quadratic_curve_to(Point::new(3.5, 20.4), Point::new(3.5, 18.8));
                        b.close();
                    });
                    f.fill(&tri, c);
                }

                // --- Транспортные режимы и дополнительные контролы ---
                Shape::Shuffle => {
                    line(f, &[(18.0, 14.0), (22.0, 18.0), (18.0, 22.0)]);
                    line(f, &[(18.0, 2.0), (22.0, 6.0), (18.0, 10.0)]);
                    let up = Path::new(|b| {
                        b.move_to(Point::new(2.0, 18.0));
                        b.line_to(Point::new(3.973, 18.0));
                        b.bezier_curve_to(Point::new(5.2853, 18.0090), Point::new(6.5185, 17.3737), Point::new(7.273, 16.3));
                        b.line_to(Point::new(12.727, 7.7));
                        b.bezier_curve_to(Point::new(13.4815, 6.6263), Point::new(14.7147, 5.9910), Point::new(16.027, 6.0));
                        b.line_to(Point::new(22.0, 6.0));
                    });
                    let down_start = Path::new(|b| {
                        b.move_to(Point::new(2.0, 6.0));
                        b.line_to(Point::new(3.972, 6.0));
                        b.bezier_curve_to(Point::new(5.4926, 5.9894), Point::new(6.8877, 6.8420), Point::new(7.572, 8.2));
                    });
                    let down_end = Path::new(|b| {
                        b.move_to(Point::new(22.0, 18.0));
                        b.line_to(Point::new(15.959, 18.0));
                        b.bezier_curve_to(Point::new(14.6280, 17.9864), Point::new(13.3910, 17.3117), Point::new(12.659, 16.2));
                        b.line_to(Point::new(12.3, 15.75));
                    });
                    f.stroke(&up, stroke);
                    f.stroke(&down_start, stroke);
                    f.stroke(&down_end, stroke);
                }
                Shape::Repeat | Shape::RepeatOne => {
                    line(f, &[(17.0, 2.0), (21.0, 6.0), (17.0, 10.0)]);
                    let top = Path::new(|b| {
                        b.move_to(Point::new(3.0, 11.0));
                        b.line_to(Point::new(3.0, 10.0));
                        b.bezier_curve_to(Point::new(3.0, 7.7909), Point::new(4.7909, 6.0), Point::new(7.0, 6.0));
                        b.line_to(Point::new(21.0, 6.0));
                    });
                    f.stroke(&top, stroke);
                    line(f, &[(7.0, 22.0), (3.0, 18.0), (7.0, 14.0)]);
                    let bottom = Path::new(|b| {
                        b.move_to(Point::new(21.0, 13.0));
                        b.line_to(Point::new(21.0, 14.0));
                        b.bezier_curve_to(Point::new(21.0, 16.2091), Point::new(19.2091, 18.0), Point::new(17.0, 18.0));
                        b.line_to(Point::new(3.0, 18.0));
                    });
                    f.stroke(&bottom, stroke);
                    if self.0 == Shape::RepeatOne {
                        line(f, &[(11.0, 10.0), (12.0, 10.0), (12.0, 14.0)]);
                    }
                }
                Shape::HeartCrack => {
                    let heart = Path::new(|b| {
                        b.move_to(Point::new(13.508, 20.313));
                        b.bezier_curve_to(Point::new(12.7175, 21.2209), Point::new(11.3099, 21.2298), Point::new(10.508, 20.332));
                        b.line_to(Point::new(5.0, 15.0));
                        b.bezier_curve_to(Point::new(3.5, 13.5), Point::new(2.0, 11.8), Point::new(2.0, 9.5));
                        b.bezier_curve_to(Point::new(2.0, 6.4624), Point::new(4.4624, 3.9991), Point::new(7.5, 3.9991));
                        b.bezier_curve_to(Point::new(9.0607, 3.9991), Point::new(10.5479, 4.6621), Point::new(11.591, 5.823));
                        b.bezier_curve_to(Point::new(11.8212, 6.0379), Point::new(12.1783, 6.0384), Point::new(12.409, 5.824));
                        b.bezier_curve_to(Point::new(13.4521, 4.6621), Point::new(14.9393, 3.9997), Point::new(16.5, 3.9997));
                        b.bezier_curve_to(Point::new(19.5376, 3.9997), Point::new(22.0, 6.4624), Point::new(22.0, 9.5));
                        b.bezier_curve_to(Point::new(22.0, 11.79), Point::new(20.5, 13.5), Point::new(19.0, 15.0));
                        b.close();
                    });
                    let crack = Path::new(|b| {
                        b.move_to(Point::new(12.409, 5.824));
                        b.bezier_curve_to(Point::new(11.707, 6.616), Point::new(11.259, 7.320), Point::new(10.994, 7.990));
                        b.line_to(Point::new(13.147, 10.146));
                        b.bezier_curve_to(Point::new(13.3422, 10.3413), Point::new(13.3422, 10.6577), Point::new(13.147, 10.853));
                        b.line_to(Point::new(10.854, 13.146));
                        b.bezier_curve_to(Point::new(10.6588, 13.3413), Point::new(10.6588, 13.6577), Point::new(10.854, 13.853));
                        b.line_to(Point::new(12.0, 15.0));
                    });
                    f.stroke(&heart, stroke);
                    f.stroke(&crack, stroke);
                }
                Shape::Infinity => {
                    let loop_p = Path::new(|b| {
                        b.move_to(Point::new(6.0, 16.0));
                        b.bezier_curve_to(Point::new(11.0, 16.0), Point::new(13.0, 8.0), Point::new(18.0, 8.0));
                        b.bezier_curve_to(Point::new(20.2091, 8.0), Point::new(22.0, 9.7909), Point::new(22.0, 12.0));
                        b.bezier_curve_to(Point::new(22.0, 14.2091), Point::new(20.2091, 16.0), Point::new(18.0, 16.0));
                        b.bezier_curve_to(Point::new(13.0, 16.0), Point::new(11.0, 8.0), Point::new(6.0, 8.0));
                        b.bezier_curve_to(Point::new(3.7909, 8.0), Point::new(2.0, 9.7909), Point::new(2.0, 12.0));
                        b.bezier_curve_to(Point::new(2.0, 14.2091), Point::new(3.7909, 16.0), Point::new(6.0, 16.0));
                    });
                    f.stroke(&loop_p, stroke);
                }
                Shape::Mic => {
                    f.stroke(
                        &Path::rounded_rectangle(Point::new(9.0, 2.5), Size::new(6.0, 11.5), 3.0.into()),
                        stroke,
                    );
                    let cradle = Path::new(|b| {
                        b.move_to(Point::new(18.5, 10.5));
                        b.line_to(Point::new(18.5, 11.5));
                        b.arc(Arc {
                            center: Point::new(12.0, 11.5),
                            radius: 6.5,
                            start_angle: Radians(0.0),
                            end_angle: Radians(std::f32::consts::PI),
                        });
                        b.line_to(Point::new(5.5, 10.5));
                    });
                    f.stroke(&cradle, stroke);
                    line(f, &[(12.0, 18.0), (12.0, 21.5)]);
                    line(f, &[(8.5, 21.5), (15.5, 21.5)]);
                }
                Shape::Queue => {
                    line(f, &[(3.0, 6.0), (21.0, 6.0)]);
                    line(f, &[(3.0, 12.0), (15.0, 12.0)]);
                    line(f, &[(3.0, 18.0), (11.0, 18.0)]);
                    f.fill(&polyline(&[(16.0, 13.0), (21.5, 16.5), (16.0, 20.0)], true), c);
                }
                Shape::Equalizer => {
                    line(f, &[(3.0, 5.0), (10.0, 5.0)]);
                    line(f, &[(14.0, 5.0), (21.0, 5.0)]);
                    line(f, &[(14.0, 3.0), (14.0, 7.0)]);
                    line(f, &[(3.0, 12.0), (8.0, 12.0)]);
                    line(f, &[(12.0, 12.0), (21.0, 12.0)]);
                    line(f, &[(8.0, 10.0), (8.0, 14.0)]);
                    line(f, &[(3.0, 19.0), (12.0, 19.0)]);
                    line(f, &[(16.0, 19.0), (21.0, 19.0)]);
                    line(f, &[(16.0, 17.0), (16.0, 21.0)]);
                }
                Shape::PanelLeftClose | Shape::PanelLeftOpen => {
                    f.stroke(
                        &Path::rounded_rectangle(Point::new(3.0, 3.0), Size::new(18.0, 18.0), 2.0.into()),
                        stroke,
                    );
                    line(f, &[(9.0, 3.0), (9.0, 21.0)]);
                    if self.0 == Shape::PanelLeftClose {
                        line(f, &[(16.0, 9.0), (13.0, 12.0), (16.0, 15.0)]);
                    } else {
                        line(f, &[(14.0, 9.0), (17.0, 12.0), (14.0, 15.0)]);
                    }
                }
                Shape::ChevronLeft => line(f, &[(15.0, 18.0), (9.0, 12.0), (15.0, 6.0)]),
                Shape::ChevronRight => line(f, &[(9.0, 18.0), (15.0, 12.0), (9.0, 6.0)]),
                Shape::ChevronDown => line(f, &[(6.0, 9.0), (12.0, 15.0), (18.0, 9.0)]),
                Shape::Refresh => {
                    let curve = |side: f32| Path::new(|b| {
                        let p = |x: f32, y: f32| Point::new(12.0 + side * (x - 12.0), 12.0 + side * (y - 12.0));
                        b.move_to(p(3.0, 12.0));
                        b.bezier_curve_to(p(3.0, 7.0294), p(7.0294, 3.0), p(12.0, 3.0));
                        b.bezier_curve_to(p(14.516, 3.0095), p(16.931, 3.9912), p(18.74, 5.74));
                        b.line_to(p(21.0, 8.0));
                    });
                    f.stroke(&curve(1.0), stroke);
                    f.stroke(&curve(-1.0), stroke);
                    line(f, &[(21.0, 3.0), (21.0, 8.0), (16.0, 8.0)]);
                    line(f, &[(8.0, 16.0), (3.0, 16.0), (3.0, 21.0)]);
                }
                Shape::Download => {
                    line(f, &[(12.0, 3.0), (12.0, 15.0)]);
                    line(f, &[(7.0, 10.5), (12.0, 15.5), (17.0, 10.5)]);
                    let tray = Path::new(|b| {
                        b.move_to(Point::new(4.0, 16.0));
                        b.line_to(Point::new(4.0, 19.0));
                        b.quadratic_curve_to(Point::new(4.0, 20.5), Point::new(5.5, 20.5));
                        b.line_to(Point::new(18.5, 20.5));
                        b.quadratic_curve_to(Point::new(20.0, 20.5), Point::new(20.0, 19.0));
                        b.line_to(Point::new(20.0, 16.0));
                    });
                    f.stroke(&tray, stroke);
                }
                Shape::Volume | Shape::VolumeLow | Shape::Muted => {
                    let speaker = Path::new(|b| {
                        b.move_to(Point::new(11.0, 4.702));
                        b.bezier_curve_to(Point::new(11.0, 4.3126), Point::new(10.6844, 3.998), Point::new(10.295, 3.998));
                        b.bezier_curve_to(Point::new(10.1080, 3.998), Point::new(9.9293, 4.0719), Point::new(9.797, 4.204));
                        b.line_to(Point::new(6.413, 7.587));
                        b.bezier_curve_to(Point::new(6.1512, 7.8503), Point::new(5.7873, 8.0011), Point::new(5.416, 8.0));
                        b.line_to(Point::new(3.0, 8.0));
                        b.bezier_curve_to(Point::new(2.4477, 8.0), Point::new(2.0, 8.4477), Point::new(2.0, 9.0));
                        b.line_to(Point::new(2.0, 15.0));
                        b.bezier_curve_to(Point::new(2.0, 15.5523), Point::new(2.4477, 16.0), Point::new(3.0, 16.0));
                        b.line_to(Point::new(5.416, 16.0));
                        b.bezier_curve_to(Point::new(5.7873, 15.9989), Point::new(6.1512, 16.1497), Point::new(6.413, 16.413));
                        b.line_to(Point::new(9.796, 19.797));
                        b.bezier_curve_to(Point::new(9.9293, 19.9281), Point::new(10.1080, 20.002), Point::new(10.295, 20.002));
                        b.bezier_curve_to(Point::new(10.6844, 20.002), Point::new(11.0, 19.6874), Point::new(11.0, 19.298));
                        b.close();
                    });
                    f.stroke(&speaker, stroke);
                    if self.0 == Shape::Muted {
                        line(f, &[(22.0, 9.0), (16.0, 15.0)]);
                        line(f, &[(16.0, 9.0), (22.0, 15.0)]);
                    } else {
                        let w1 = Path::new(|b| {
                            b.move_to(Point::new(16.0, 9.0));
                            b.bezier_curve_to(Point::new(17.3333, 10.7778), Point::new(17.3333, 13.2222), Point::new(16.0, 15.0));
                        });
                        f.stroke(&w1, stroke);
                        if self.0 == Shape::Volume {
                            let w2 = Path::new(|b| {
                                b.move_to(Point::new(19.364, 18.364));
                                b.bezier_curve_to(Point::new(22.8787, 14.8493), Point::new(22.8787, 9.1507), Point::new(19.364, 5.636));
                            });
                            f.stroke(&w2, stroke);
                        }
                    }
                }
                Shape::Plus => {
                    line(f, &[(5.0, 12.0), (19.0, 12.0)]);
                    line(f, &[(12.0, 5.0), (12.0, 19.0)]);
                }
                Shape::Cross => {
                    line(f, &[(6.5, 6.5), (17.5, 17.5)]);
                    line(f, &[(17.5, 6.5), (6.5, 17.5)]);
                }
                Shape::Clock => {
                    f.stroke(&Path::circle(Point::new(12.0, 12.0), 10.0), stroke);
                    line(f, &[(12.0, 6.0), (12.0, 12.0), (16.0, 14.0)]);
                }
                Shape::Search => {
                    f.stroke(&Path::circle(Point::new(11.0, 11.0), 8.0), stroke);
                    line(f, &[(16.66, 16.66), (21.0, 21.0)]);
                }
                Shape::Pin | Shape::PinOutline | Shape::PinOff => draw_pin(f, self.0, c, scale),
                Shape::MusicNote => {
                    line(f, &[(9.0, 18.0), (9.0, 6.0), (20.0, 3.8), (20.0, 16.0)]);
                    f.stroke(&Path::circle(Point::new(6.2, 18.0), 2.8), stroke);
                    f.stroke(&Path::circle(Point::new(17.2, 16.0), 2.8), stroke);
                }
                Shape::Disc => {
                    let center = Point::new(12.0, 12.0);
                    f.fill(&Path::circle(center, 11.8), Color::from_rgb8(20, 20, 20));
                    for i in 0..15 {
                        let v = if i % 3 == 0 { 63 } else { 47 };
                        f.stroke(
                            &Path::circle(center, 4.8 + 0.45 * i as f32),
                            Stroke::default().with_width(0.11).with_color(Color::from_rgb8(v, v, v)),
                        );
                    }
                    f.fill(&Path::circle(center, 3.9), Color::from_rgb8(166, 166, 158));
                    f.fill(&Path::circle(center, 0.56), Color::from_rgb8(32, 32, 32));
                }
                Shape::User => {
                    f.stroke(&Path::circle(Point::new(12.0, 8.0), 4.0), stroke);
                    let shoulders = Path::new(|b| {
                        b.move_to(Point::new(4.5, 20.5));
                        b.bezier_curve_to(
                            Point::new(4.5, 16.0),
                            Point::new(7.8, 14.0),
                            Point::new(12.0, 14.0),
                        );
                        b.bezier_curve_to(
                            Point::new(16.2, 14.0),
                            Point::new(19.5, 16.0),
                            Point::new(19.5, 20.5),
                        );
                    });
                    f.stroke(&shoulders, stroke);
                }
                Shape::Settings => {
                    f.stroke(&Path::circle(Point::new(12.0, 12.0), 3.3), stroke);
                    f.stroke(&Path::circle(Point::new(12.0, 12.0), 7.1), stroke);
                    for i in 0..8 {
                        let angle = i as f32 * std::f32::consts::FRAC_PI_4;
                        let (s, cs) = angle.sin_cos();
                        line(
                            f,
                            &[
                                (12.0 + cs * 7.2, 12.0 + s * 7.2),
                                (12.0 + cs * 10.0, 12.0 + s * 10.0),
                            ],
                        );
                    }
                }
                Shape::LogOut => {
                    let frame = Path::new(|b| {
                        b.move_to(Point::new(9.5, 4.0));
                        b.line_to(Point::new(5.5, 4.0));
                        b.quadratic_curve_to(Point::new(4.0, 4.0), Point::new(4.0, 5.5));
                        b.line_to(Point::new(4.0, 18.5));
                        b.quadratic_curve_to(Point::new(4.0, 20.0), Point::new(5.5, 20.0));
                        b.line_to(Point::new(9.5, 20.0));
                    });
                    f.stroke(&frame, stroke);
                    line(f, &[(9.5, 12.0), (20.5, 12.0)]);
                    line(f, &[(16.0, 7.5), (20.5, 12.0), (16.0, 16.5)]);
                }
                Shape::Folder => {
                    let folder = Path::new(|b| {
                        b.move_to(Point::new(3.0, 6.5));
                        b.quadratic_curve_to(Point::new(3.0, 5.0), Point::new(4.5, 5.0));
                        b.line_to(Point::new(9.5, 5.0));
                        b.line_to(Point::new(11.5, 7.5));
                        b.line_to(Point::new(19.5, 7.5));
                        b.quadratic_curve_to(Point::new(21.0, 7.5), Point::new(21.0, 9.0));
                        b.line_to(Point::new(21.0, 18.0));
                        b.quadratic_curve_to(Point::new(21.0, 19.5), Point::new(19.5, 19.5));
                        b.line_to(Point::new(4.5, 19.5));
                        b.quadratic_curve_to(Point::new(3.0, 19.5), Point::new(3.0, 18.0));
                        b.close();
                    });
                    f.stroke(&folder, stroke);
                }

                // Управление окном
                Shape::WinMinimize => line(f, &[(5.0, 12.0), (19.0, 12.0)]),
                Shape::WinMaximize => {
                    f.stroke(
                        &Path::rounded_rectangle(Point::new(3.0, 3.0), Size::new(18.0, 18.0), 2.0.into()),
                        stroke,
                    );
                }
                Shape::WinRestore => {
                    f.stroke(
                        &Path::rounded_rectangle(Point::new(8.0, 8.0), Size::new(14.0, 14.0), 2.0.into()),
                        stroke,
                    );
                    let back = Path::new(|b| {
                        b.move_to(Point::new(4.0, 16.0));
                        b.bezier_curve_to(Point::new(2.9, 16.0), Point::new(2.0, 15.1), Point::new(2.0, 14.0));
                        b.line_to(Point::new(2.0, 4.0));
                        b.bezier_curve_to(Point::new(2.0, 2.9), Point::new(2.9, 2.0), Point::new(4.0, 2.0));
                        b.line_to(Point::new(14.0, 2.0));
                        b.bezier_curve_to(Point::new(15.1, 2.0), Point::new(16.0, 2.9), Point::new(16.0, 4.0));
                    });
                    f.stroke(&back, stroke);
                }
                Shape::WinClose => {
                    line(f, &[(18.0, 6.0), (6.0, 18.0)]);
                    line(f, &[(6.0, 6.0), (18.0, 18.0)]);
                }

                // --- Переключатели режима текста песен ---
                Shape::SyncTimer => {
                    line(f, &[(9.5, 2.5), (14.5, 2.5)]);
                    line(f, &[(12.0, 2.5), (12.0, 5.2)]);
                    f.stroke(&Path::circle(Point::new(12.0, 13.2), 8.0), stroke);
                    line(f, &[(12.0, 13.2), (12.0, 9.2)]);
                    line(f, &[(12.0, 13.2), (15.2, 15.0)]);
                }
                Shape::AlignLeft => {
                    line(f, &[(3.5, 6.0), (20.5, 6.0)]);
                    line(f, &[(3.5, 12.0), (14.5, 12.0)]);
                    line(f, &[(3.5, 18.0), (18.0, 18.0)]);
                }
                Shape::MessageSquare => {
                    let bubble = Path::new(|b| {
                        b.move_to(Point::new(5.0, 3.0));
                        b.line_to(Point::new(19.0, 3.0));
                        b.quadratic_curve_to(Point::new(21.0, 3.0), Point::new(21.0, 5.0));
                        b.line_to(Point::new(21.0, 15.0));
                        b.quadratic_curve_to(Point::new(21.0, 17.0), Point::new(19.0, 17.0));
                        b.line_to(Point::new(7.4, 17.0));
                        b.line_to(Point::new(3.0, 21.0));
                        b.line_to(Point::new(3.0, 5.0));
                        b.quadratic_curve_to(Point::new(3.0, 3.0), Point::new(5.0, 3.0));
                        b.close();
                    });
                    f.stroke(&bubble, stroke);
                }
                Shape::Maximize2 => {
                    line(f, &[(15.0, 3.0), (21.0, 3.0), (21.0, 9.0)]);
                    line(f, &[(14.0, 10.0), (21.0, 3.0)]);
                    line(f, &[(9.0, 21.0), (3.0, 21.0), (3.0, 15.0)]);
                    line(f, &[(10.0, 14.0), (3.0, 21.0)]);
                }
                Shape::Minimize2 => {
                    line(f, &[(4.0, 14.0), (10.0, 14.0), (10.0, 20.0)]);
                    line(f, &[(3.0, 21.0), (10.0, 14.0)]);
                    line(f, &[(20.0, 10.0), (14.0, 10.0), (14.0, 4.0)]);
                    line(f, &[(21.0, 3.0), (14.0, 10.0)]);
                }
                Shape::HardDriveDownload => {
                    line(f, &[(12.0, 2.0), (12.0, 9.8)]);
                    line(f, &[(8.5, 6.4), (12.0, 9.9), (15.5, 6.4)]);
                    f.stroke(
                        &Path::rounded_rectangle(Point::new(2.0, 13.0), Size::new(20.0, 8.0), 2.0.into()),
                        stroke,
                    );
                    f.fill(&Path::circle(Point::new(6.0, 17.0), 1.05), c);
                    f.fill(&Path::circle(Point::new(10.0, 17.0), 1.05), c);
                }
                Shape::Mic2 => {
                    let handle = Path::new(|b| {
                        b.move_to(Point::new(11.0, 7.601));
                        b.line_to(Point::new(5.006, 15.791));
                        b.bezier_curve_to(Point::new(4.7146, 16.1891), Point::new(4.7570, 16.7402), Point::new(5.106, 17.089));
                        b.line_to(Point::new(5.923, 17.907));
                        b.bezier_curve_to(Point::new(6.2774, 18.2610), Point::new(6.8390, 18.2982), Point::new(7.237, 17.994));
                        b.line_to(Point::new(15.09, 12.0));
                    });
                    let cord = Path::new(|b| {
                        b.move_to(Point::new(16.5, 21.174));
                        b.bezier_curve_to(Point::new(15.5, 20.5), Point::new(14.372, 20.0), Point::new(13.0, 20.0));
                        b.bezier_curve_to(Point::new(10.942, 20.0), Point::new(9.072, 22.356), Point::new(7.0, 22.0));
                        b.bezier_curve_to(Point::new(4.928, 21.644), Point::new(4.225, 18.631), Point::new(5.5, 17.5));
                    });
                    f.stroke(&handle, stroke);
                    f.stroke(&cord, stroke);
                    f.stroke(&Path::circle(Point::new(16.0, 7.0), 5.0), stroke);
                }
                Shape::ListMusic => {
                    line(f, &[(16.0, 5.0), (3.0, 5.0)]);
                    line(f, &[(11.0, 12.0), (3.0, 12.0)]);
                    line(f, &[(11.0, 19.0), (3.0, 19.0)]);
                    line(f, &[(21.0, 16.0), (21.0, 5.0)]);
                    f.stroke(&Path::circle(Point::new(18.0, 16.0), 3.0), stroke);
                }
                Shape::VisualizerBars => {
                    draw_rect_rounded(f, 3.5, 10.5, 3.6, 9.5, 1.8, c);
                    draw_rect_rounded(f, 10.2, 4.0, 3.6, 16.0, 1.8, c);
                    draw_rect_rounded(f, 16.9, 8.0, 3.6, 12.0, 1.8, c);
                }

                // --- Брендовые иконки ---
                Shape::YouTubeMusic => {
                    let center = Point::new(12.0, 12.0);
                    let logo = Path::new(|path| {
                        path.circle(center, 12.0);
                        path.circle(center, 7.104);
                        path.circle(center, 6.228);
                        path.move_to(Point::new(9.684, 15.54));
                        path.line_to(Point::new(9.684, 8.46));
                        path.line_to(Point::new(15.816, 12.0));
                        path.close();
                    });
                    fill_even_odd(f, &logo, c);
                }
                Shape::CloudOutline => {
                    let cloud = Path::new(|b| {
                        b.move_to(Point::new(8.0, 19.0));
                        b.bezier_curve_to(Point::new(4.4, 19.0), Point::new(2.0, 16.0), Point::new(2.0, 12.0));
                        b.bezier_curve_to(Point::new(2.0, 3.8), Point::new(13.5, 2.0), Point::new(16.0, 10.0));
                        b.line_to(Point::new(17.5, 10.0));
                        b.bezier_curve_to(Point::new(23.5, 10.0), Point::new(23.5, 19.0), Point::new(17.5, 19.0));
                        b.close();
                    });
                    f.stroke(&cloud, rounded_stroke(c, 2.0 * scale));
                }
                Shape::YouTube => {
                    // Четкий скругленный прямоугольник YouTube с вырезом play (без двойных колец).
                    let badge = Path::new(|b| {
                        b.rounded_rectangle(Point::new(1.5, 4.6), Size::new(21.0, 14.8), 4.5.into());
                        b.move_to(Point::new(9.7, 8.5));
                        b.line_to(Point::new(16.4, 12.0));
                        b.line_to(Point::new(9.7, 15.5));
                        b.close();
                    });
                    fill_even_odd(f, &badge, c);
                }
                Shape::SoundCloud => {
                    // Четкий силуэт SoundCloud: 4 раздельные полосы по базовой линии + плотное облако.
                    for (x, h) in [
                        (1.2, 4.3),
                        (3.6, 5.9),
                        (6.0, 7.6),
                        (8.4, 6.8),
                    ] {
                        draw_rect_rounded(f, x, 17.5 - h, 1.45, h, 0.72, c);
                    }
                    let cloud = Path::new(|b| {
                        b.move_to(Point::new(10.8, 17.5));
                        b.line_to(Point::new(19.7, 17.5));
                        b.bezier_curve_to(
                            Point::new(21.7, 17.5),
                            Point::new(22.8, 16.0),
                            Point::new(22.8, 14.1),
                        );
                        b.bezier_curve_to(
                            Point::new(22.8, 12.1),
                            Point::new(21.2, 10.6),
                            Point::new(19.25, 10.7),
                        );
                        b.bezier_curve_to(
                            Point::new(18.75, 7.2),
                            Point::new(15.5, 5.4),
                            Point::new(12.4, 6.85),
                        );
                        b.bezier_curve_to(
                            Point::new(11.3, 7.4),
                            Point::new(10.8, 8.4),
                            Point::new(10.8, 9.7),
                        );
                        b.close();
                    });
                    f.fill(&cloud, c);
                }
                Shape::Yandex => {
                    draw_yandex_icon(f, c.a);
                }

                // --- Статус и действия ---
                Shape::AlertCircle => {
                    f.stroke(&Path::circle(Point::new(12.0, 12.0), 10.0), stroke);
                    line(f, &[(12.0, 8.0), (12.0, 12.0)]);
                    f.fill(&Path::circle(Point::new(12.0, 16.0), 1.0), c);
                }
                Shape::CheckCircle => {
                    f.stroke(&Path::circle(Point::new(12.0, 12.0), 9.0), stroke);
                    line(f, &[(8.2, 12.2), (10.9, 15.0), (16.0, 9.5)]);
                }
                Shape::Pencil => {
                    line(f, &[(4.0, 20.0), (5.0, 15.0), (16.5, 3.5), (20.5, 7.5), (9.0, 19.0), (4.0, 20.0)]);
                    line(f, &[(14.0, 6.0), (18.0, 10.0)]);
                }
                Shape::Trash => {
                    line(f, &[(3.5, 6.5), (20.5, 6.5)]);
                    let lid = Path::new(|b| {
                        b.move_to(Point::new(8.5, 6.5));
                        b.line_to(Point::new(8.5, 4.5));
                        b.quadratic_curve_to(Point::new(8.5, 3.5), Point::new(9.5, 3.5));
                        b.line_to(Point::new(14.5, 3.5));
                        b.quadratic_curve_to(Point::new(15.5, 3.5), Point::new(15.5, 4.5));
                        b.line_to(Point::new(15.5, 6.5));
                    });
                    f.stroke(&lid, stroke);
                    let bin = Path::new(|b| {
                        b.move_to(Point::new(5.5, 6.5));
                        b.line_to(Point::new(6.5, 19.0));
                        b.quadratic_curve_to(Point::new(6.7, 20.5), Point::new(8.2, 20.5));
                        b.line_to(Point::new(15.8, 20.5));
                        b.quadratic_curve_to(Point::new(17.3, 20.5), Point::new(17.5, 19.0));
                        b.line_to(Point::new(18.5, 6.5));
                    });
                    f.stroke(&bin, stroke);
                    line(f, &[(10.0, 10.5), (10.2, 16.5)]);
                    line(f, &[(14.0, 10.5), (13.8, 16.5)]);
                }
                Shape::Copy => {
                    let front = Path::new(|b| {
                        b.move_to(Point::new(11.0, 9.0));
                        b.line_to(Point::new(19.0, 9.0));
                        b.quadratic_curve_to(Point::new(21.0, 9.0), Point::new(21.0, 11.0));
                        b.line_to(Point::new(21.0, 19.0));
                        b.quadratic_curve_to(Point::new(21.0, 21.0), Point::new(19.0, 21.0));
                        b.line_to(Point::new(11.0, 21.0));
                        b.quadratic_curve_to(Point::new(9.0, 21.0), Point::new(9.0, 19.0));
                        b.line_to(Point::new(9.0, 11.0));
                        b.quadratic_curve_to(Point::new(9.0, 9.0), Point::new(11.0, 9.0));
                        b.close();
                    });
                    f.stroke(&front, stroke);
                    let back = Path::new(|b| {
                        b.move_to(Point::new(5.5, 15.0));
                        b.line_to(Point::new(4.8, 15.0));
                        b.quadratic_curve_to(Point::new(3.0, 15.0), Point::new(3.0, 13.2));
                        b.line_to(Point::new(3.0, 4.8));
                        b.quadratic_curve_to(Point::new(3.0, 3.0), Point::new(4.8, 3.0));
                        b.line_to(Point::new(13.2, 3.0));
                        b.quadratic_curve_to(Point::new(15.0, 3.0), Point::new(15.0, 4.8));
                        b.line_to(Point::new(15.0, 5.5));
                    });
                    f.stroke(&back, stroke);
                }
                Shape::Link => {
                    let link_a = Path::new(|b| {
                        b.move_to(Point::new(10.0, 13.0));
                        b.bezier_curve_to(
                            Point::new(11.8, 15.4),
                            Point::new(15.2, 15.6),
                            Point::new(17.3, 13.5),
                        );
                        b.line_to(Point::new(19.9, 10.9));
                        b.bezier_curve_to(
                            Point::new(21.8, 9.0),
                            Point::new(21.8, 5.9),
                            Point::new(19.9, 4.1),
                        );
                        b.bezier_curve_to(
                            Point::new(18.0, 2.2),
                            Point::new(14.9, 2.2),
                            Point::new(13.1, 4.1),
                        );
                        b.line_to(Point::new(11.7, 5.5));
                    });
                    let link_b = Path::new(|b| {
                        b.move_to(Point::new(14.0, 11.0));
                        b.bezier_curve_to(
                            Point::new(12.2, 8.6),
                            Point::new(8.8, 8.4),
                            Point::new(6.7, 10.5),
                        );
                        b.line_to(Point::new(4.1, 13.1));
                        b.bezier_curve_to(
                            Point::new(2.2, 15.0),
                            Point::new(2.2, 18.1),
                            Point::new(4.1, 19.9),
                        );
                        b.bezier_curve_to(
                            Point::new(6.0, 21.8),
                            Point::new(9.1, 21.8),
                            Point::new(10.9, 19.9),
                        );
                        b.line_to(Point::new(12.3, 18.5));
                    });
                    f.stroke(&link_a, stroke);
                    f.stroke(&link_b, stroke);
                }
                Shape::Radio => {
                    let center = Point::new(12.0, 12.0);
                    f.fill(&Path::circle(center, 2.1), c);
                    let wave = |radius: f32, start: f32, end: f32| {
                        Path::new(|b| {
                            b.arc(Arc {
                                center,
                                radius,
                                start_angle: Radians(start),
                                end_angle: Radians(end),
                            });
                        })
                    };
                    let q = std::f32::consts::FRAC_PI_4;
                    let pi = std::f32::consts::PI;
                    f.stroke(&wave(5.0, -q, q), stroke);
                    f.stroke(&wave(5.0, pi - q, pi + q), stroke);
                    f.stroke(&wave(8.5, -q, q), stroke);
                    f.stroke(&wave(8.5, pi - q, pi + q), stroke);
                }
                Shape::ListVideo => {
                    line(f, &[(3.0, 6.0), (16.5, 6.0)]);
                    line(f, &[(3.0, 12.0), (11.5, 12.0)]);
                    line(f, &[(3.0, 18.0), (11.5, 18.0)]);
                    let play = Path::new(|b| {
                        b.move_to(Point::new(16.0, 12.0));
                        b.line_to(Point::new(21.5, 15.2));
                        b.line_to(Point::new(16.0, 18.4));
                        b.close();
                    });
                    f.fill(&play, c);
                }
            }
        })]
    }
}

#[cfg(test)]
mod tests {
    use super::{PlayerMotion, Shape, svg_stroke_width};

    #[test]
    fn svg_outline_and_lucide_follow_the_rendered_size() {
        assert!((svg_stroke_width(Shape::HomeOutline, 18.0) - 1.3875).abs() < 0.0001);
        assert!((svg_stroke_width(Shape::HeartOutline, 20.16) - 1.554).abs() < 0.0001);
        assert_eq!(svg_stroke_width(Shape::PanelLeftClose, 18.0), 1.5);
        assert_eq!(svg_stroke_width(Shape::Volume, 24.0), 2.0);
        assert_eq!(svg_stroke_width(Shape::PlayerHeart, 21.0), 1.75);
    }


    #[test]
    fn player_reaction_canvas_includes_the_hover_inset() {
        use super::{Ink, player_button_icon, player_button_side};
        let ink = Ink::Custom(iced::Color::WHITE);
        for shape in [Shape::PlayerHeart, Shape::PlayerHeartSolid, Shape::HeartCrack, Shape::Shuffle] {
            let glyph = player_button_icon(shape, ink, ink, 21.0, 38, true);
            let side = iced::Length::Fixed(player_button_side(shape, 38));
            assert_eq!(glyph.as_widget().size(), iced::Size::new(side, side));
        }
    }

    #[test]
    fn reaction_press_updates_scale_and_leaving_restores_it() {
        let mut motion = PlayerMotion::default();
        assert_eq!(motion.scale_target(true), 0.0);
        assert!(motion.set_pointer_over(true));
        assert!(!motion.set_pointer_over(true));
        assert_eq!(motion.scale_target(true), 1.0);
        assert!(motion.set_pressed(true));
        assert_eq!(motion.scale_target(true), -1.0);
        assert_eq!(motion.scale_target(false), 1.0);
        assert!(motion.set_pointer_over(false));
        assert_eq!(motion.scale_target(true), 0.0);
        assert!(motion.set_pressed(false));
        assert!(!motion.set_pressed(false));
    }
}
