use std::time::{Duration, Instant};

use iced::advanced::widget::{operation, tree, Operation, Tree};
use iced::advanced::{layout, overlay, renderer, Clipboard, Layout, Shell, Widget};
use iced::widget::canvas::{self, Frame, Geometry, LineCap, LineJoin, Path, Stroke};
use iced::widget::{button, column, container, row, scrollable, text, tooltip, Column, Row, Space};
use iced::{
    alignment, border, font, mouse, Alignment, Color, Element, Fill, Font, Length, Point,
    event::Event, touch, window, Rectangle, Renderer, Size, Theme, Vector,
};

use crate::anim;
use crate::appearance::{DeckPalette, Language};
use crate::catalog::{CommentsPage, LyricLine, LyricsData};
use crate::i18n::tr;

const PILL_RADIUS: f32 = 16.0;
const DECK_RADIUS: f32 = 3.0;
const DESC_COLLAPSE_CHARS: usize = 220;
const STRONG: Font = Font { weight: font::Weight::Bold, ..Font::DEFAULT };
const MEDIUM: Font = Font { weight: font::Weight::Semibold, ..Font::DEFAULT };

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LyricsMode {
    #[default]
    Synced,
    Static,
    Comments,
}

#[derive(Clone, Debug)]
pub enum Message {
    SeekToMs(u64),
    SetMode(LyricsMode),
    ToggleExpand,
    ToggleDescription,
    LoadMoreComments,
    RetryComments,
    Close,
    Retry,
}

#[derive(Clone, Copy, Debug)]
pub struct Model<'a> {
    pub data: Option<&'a LyricsData>,
    pub loading: bool,
    pub error: Option<&'a str>,
    pub has_track: bool,
    pub position_ms: u64,
    pub mode: LyricsMode,
    pub comments: Option<&'a CommentsPage>,
    pub comments_loading: bool,
    pub comments_error: Option<&'a str>,
    pub expanded: bool,
    pub desc_expanded: bool,
    pub anim_phase: f32,
    pub follow_visible: bool,
    pub follow_motion: bool,
    pub revision: u64,
}

/// Возвращает индекс активной строки для позиции `position_ms`.
/// При отсутствии таймкодов или если `position_ms` раньше первой строки, возвращает `None`.
pub fn active_line_index(lines: &[LyricLine], position_ms: u64) -> Option<usize> {
    let mut best: Option<(u64, usize)> = None;
    for (idx, line) in lines.iter().enumerate() {
        let Some(t) = line.time_ms else { continue };
        if t <= position_ms {
            match best {
                Some((best_t, _)) if t < best_t => {}
                _ => best = Some((t, idx)),
            }
        }
    }
    best.map(|(_, idx)| idx)
}

pub fn view<'a>(
    model: Model<'a>,
    width: f32,
    panel_h: f32,
    palette: DeckPalette,
    lang: Language,
    smooth_wheel: bool,
) -> Element<'a, Message> {
    let switcher = build_switcher(&model, width, palette, lang);

    let body: Element<'a, Message> = if !model.has_track {
        centered_note(tr(lang, "lyrics.no_track"), palette)
    } else if model.mode == LyricsMode::Comments {
        comments_body(
            model.comments,
            model.comments_loading,
            model.comments_error,
            model.desc_expanded,
            model.anim_phase,
            palette,
            lang,
            smooth_wheel,
        )
    } else if model.loading {
        let label = match lang {
            Language::En => "Searching for lyrics...",
            Language::Ru => "Поиск текста...",
        };
        loading_body(label, model.anim_phase, palette)
    } else if let Some(err) = model.error {
        error_body(err, Message::Retry, palette, lang)
    } else {
        match model.data {
            None => centered_note(tr(lang, "lyrics.not_found"), palette),
            Some(data) if data.instrumental => centered_note(tr(lang, "lyrics.instrumental"), palette),
            Some(data) if data.lines.is_empty() => centered_note(tr(lang, "lyrics.empty"), palette),
            Some(data) if model.mode == LyricsMode::Synced && data.synced => {
                synced_body(&data.lines, model, panel_h, smooth_wheel)
            }
            Some(data) => static_body(&data.lines, palette, smooth_wheel),
        }
    };

    // Без собственного фона и рамок: стиль задает right_sidebar().
    container(column![switcher, body].width(Fill).height(Fill))
        .width(Length::Fixed(width))
        .height(Fill)
        .into()
}

fn build_switcher<'a>(
    model: &Model<'a>,
    width: f32,
    palette: DeckPalette,
    lang: Language,
) -> Element<'a, Message> {
    let loaded_synced = model.data.is_some_and(|d| d.synced && !d.lines.is_empty() && !d.instrumental);
    let loaded_static_only = model.data.is_some_and(|d| !d.synced && !d.lines.is_empty() && !d.instrumental);
    let show_both_modes = loaded_synced && (model.expanded || width >= 400.0);

    let synced_pill = mode_pill(
        PillIcon::SyncTimer,
        tr(lang, "lyrics.synced"),
        model.mode == LyricsMode::Synced,
        Message::SetMode(LyricsMode::Synced),
        palette,
    );
    let static_label = if loaded_static_only || model.loading {
        match lang {
            Language::En => "Lyrics",
            Language::Ru => "Текст",
        }
    } else {
        tr(lang, "lyrics.static")
    };
    let static_pill = mode_pill(
        PillIcon::AlignLeft,
        static_label,
        model.mode == LyricsMode::Static
            || ((loaded_static_only || model.loading) && model.mode == LyricsMode::Synced),
        Message::SetMode(LyricsMode::Static),
        palette,
    );
    let comments_pill = mode_pill(
        PillIcon::MessageSquare,
        tr(lang, "lyrics.comments"),
        model.mode == LyricsMode::Comments,
        Message::SetMode(LyricsMode::Comments),
        palette,
    );
    let expand_btn = icon_pill_button(
        if model.expanded { PillIcon::Minimize2 } else { PillIcon::Maximize2 },
        tr(lang, "lyrics.expand"),
        Message::ToggleExpand,
        palette,
    );

    let primary_mode_pill = if loaded_static_only || model.loading || model.mode == LyricsMode::Static {
        static_pill
    } else {
        synced_pill
    };

    let content: Element<'a, Message> = if width >= 260.0 {
        // Однострочный переключатель как в эталонном Electron v7.1.44 (14_lyrics.png).
        let mut bar = Row::new().spacing(6).align_y(Alignment::Center);
        if show_both_modes {
            bar = bar.push(mode_pill(
                PillIcon::SyncTimer,
                tr(lang, "lyrics.synced"),
                model.mode == LyricsMode::Synced,
                Message::SetMode(LyricsMode::Synced),
                palette,
            ));
            bar = bar.push(mode_pill(
                PillIcon::AlignLeft,
                tr(lang, "lyrics.static"),
                model.mode == LyricsMode::Static,
                Message::SetMode(LyricsMode::Static),
                palette,
            ));
        } else {
            bar = bar.push(primary_mode_pill);
        }
        bar.push(comments_pill).push(expand_btn).into()
    } else {
        // Для узких панелей (< 300px) переносим переключатели на 2 ряда.
        let mut row1 = Row::new().spacing(8).align_y(Alignment::Center);
        if show_both_modes {
            row1 = row1
                .push(mode_pill(
                    PillIcon::SyncTimer,
                    tr(lang, "lyrics.synced"),
                    model.mode == LyricsMode::Synced,
                    Message::SetMode(LyricsMode::Synced),
                    palette,
                ))
                .push(mode_pill(
                    PillIcon::AlignLeft,
                    tr(lang, "lyrics.static"),
                    model.mode == LyricsMode::Static,
                    Message::SetMode(LyricsMode::Static),
                    palette,
                ));
        } else {
            row1 = row1.push(primary_mode_pill);
        }
        column![
            row1,
            row![comments_pill, expand_btn]
                .spacing(8)
                .align_y(Alignment::Center),
        ]
        .spacing(8)
        .align_x(Alignment::Center)
        .into()
    };

    container(content)
        .width(Fill)
        .align_x(alignment::Horizontal::Center)
        .padding(iced::Padding { top: 14.0, right: 12.0, bottom: 10.0, left: 12.0 })
        .into()
}

fn mode_pill(
    icon: PillIcon,
    label: &'static str,
    active: bool,
    on_press: Message,
    palette: DeckPalette,
) -> Element<'static, Message> {
    let fg = if active { palette.on_accent } else { palette.text_sub };
    let content = row![
        pill_icon(icon, fg, 14.0),
        text(label)
            .size(13)
            .font(if active { MEDIUM } else { Font::DEFAULT })
            .shaping(iced::widget::text::Shaping::Advanced),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    button(content)
        .padding([6, 11])
        .on_press(on_press)
        .style(move |_, status| pill_button_style(active, palette, status))
        .into()
}

fn icon_pill_button(
    icon: PillIcon,
    label: &'static str,
    on_press: Message,
    palette: DeckPalette,
) -> Element<'static, Message> {
    let btn = button(container(pill_icon(icon, palette.text_sub, 14.0)).center(Fill))
        .width(34)
        .height(32)
        .padding(0)
        .on_press(on_press)
        .style(move |_, status| pill_button_style(false, palette, status));
    tooltip(btn, text(label).size(12).color(palette.text_main), tooltip::Position::Top)
        .gap(4)
        .padding(6)
        .style(move |_| container::Style {
            background: Some(palette.raised.into()),
            border: border::rounded(DECK_RADIUS).width(1).color(palette.border),
            ..Default::default()
        })
        .into()
}

fn pill_button_style(active: bool, palette: DeckPalette, status: button::Status) -> button::Style {
    let bg = if active {
        match status {
            button::Status::Hovered => palette.accent_hover,
            button::Status::Pressed => Color { a: 0.85, ..palette.accent },
            _ => palette.accent,
        }
    } else {
        match status {
            button::Status::Hovered => Color::from_rgba(1.0, 1.0, 1.0, 0.11),
            button::Status::Pressed => Color::from_rgba(1.0, 1.0, 1.0, 0.15),
            _ => Color::from_rgba(1.0, 1.0, 1.0, 0.06),
        }
    };
    button::Style {
        background: Some(bg.into()),
        text_color: if active { palette.on_accent } else { palette.text_sub },
        border: if active {
            border::rounded(PILL_RADIUS)
        } else {
            border::rounded(PILL_RADIUS).width(1).color(Color::from_rgba(1.0, 1.0, 1.0, 0.10))
        },
        ..Default::default()
    }
}

const FOLLOW_PAUSE: Duration = Duration::from_secs(3);
const FOLLOW_DURATION: Duration = Duration::from_millis(250);
const LYRIC_TAP_SLOP: f32 = 6.0;

struct LyricTouch {
    finger: touch::Finger,
    origin: Point,
    line: Option<usize>,
    moved: bool,
}

impl LyricTouch {
    fn update(&mut self, position: Point) {
        let delta = position - self.origin;
        self.moved |= delta.x.hypot(delta.y) >= LYRIC_TAP_SLOP;
    }

    fn tapped_line(&self, released_line: Option<usize>) -> Option<usize> {
        self.line.filter(|_| !self.moved && self.line == released_line)
    }
}

#[derive(Default)]
struct FollowState {
    revision: u64,
    paused_until: Option<Instant>,
    touch: Option<LyricTouch>,
    mouse_down: bool,
    target: Option<f32>,
    glide: Option<(Instant, f32)>,
}

impl FollowState {
    fn stop_glide(&mut self) {
        self.target = None;
        self.glide = None;
    }

    fn interrupt(&mut self, now: Instant) -> Instant {
        self.stop_glide();
        let deadline = now + FOLLOW_PAUSE;
        self.paused_until = Some(deadline);
        deadline
    }

    fn paused(&self, now: Instant) -> Option<Instant> {
        self.paused_until.filter(|deadline| *deadline > now)
    }

    fn follow(&mut self, now: Instant, position: f32, target: f32, smooth: bool) -> (Option<f32>, bool) {
        if self.mouse_down || self.touch.is_some() || self.paused(now).is_some() {
            return (None, false);
        }
        if !smooth {
            self.glide = None;
            self.target = Some(target);
            return (((position - target).abs() > 0.01).then_some(target), false);
        }
        if self.target != Some(target) {
            self.target = Some(target);
            self.glide = ((position - target).abs() > 0.01).then_some((now, position));
        }
        let Some((start, from)) = self.glide else { return (None, false) };
        let progress =
            (now.saturating_duration_since(start).as_secs_f32() / FOLLOW_DURATION.as_secs_f32()).min(1.0);
        if progress == 1.0 {
            self.glide = None;
        }
        let eased = 1.0 - (1.0 - progress).powi(3);
        (Some(from + (target - from) * eased), progress < 1.0)
    }
}

fn follow_target(line_top: Option<f32>, viewport_height: f32, content_height: f32) -> f32 {
    line_top.map_or(0.0, |top| {
        (top - viewport_height * 0.35).clamp(0.0, (content_height - viewport_height).max(0.0))
    })
}

struct FollowViewport<'a> {
    state: &'a mut FollowState,
    now: Instant,
    line_y: Option<f32>,
    motion: bool,
    redraw: bool,
}

impl Operation for FollowViewport<'_> {
    fn traverse(&mut self, _: &mut dyn FnMut(&mut dyn Operation)) {}

    fn scrollable(&mut self, _: Option<&iced::widget::Id>, bounds: Rectangle,
        content: Rectangle, translation: Vector, scroll: &mut dyn operation::Scrollable,
    ) {
        let target = follow_target(self.line_y.map(|y| y - bounds.y), bounds.height, content.height);
        let (offset, redraw) = self.state.follow(
            self.now, translation.y, target, self.motion && self.line_y.is_some(),
        );
        if let Some(y) = offset {
            scroll.scroll_to(operation::scrollable::AbsoluteOffset { x: None, y: Some(y) });
        }
        self.redraw = redraw;
    }
}

struct FollowLyrics<'a> {
    content: Element<'a, Message>,
    lines: &'a [LyricLine],
    active: Option<usize>,
    revision: u64,
    visible: bool,
    motion: bool,
}

fn lyric_rows(layout: Layout<'_>) -> Option<Layout<'_>> {
    // Scrollable -> центрирующий Container -> Column со строками.
    layout.children().next()?.children().next()
}

#[derive(Default)]
struct LyricsOffset(Vector);

impl Operation for LyricsOffset {
    fn traverse(&mut self, _: &mut dyn FnMut(&mut dyn Operation)) {}

    fn scrollable(&mut self, _: Option<&iced::widget::Id>, _: Rectangle, _: Rectangle,
        translation: Vector, _: &mut dyn operation::Scrollable,
    ) {
        self.0 = translation;
    }
}

fn lyric_at(layout: Layout<'_>, position: Point, offset: Vector) -> Option<usize> {
    lyric_rows(layout)?.children().position(|row| row.bounds().contains(position + offset))
}

impl Widget<Message, Theme, Renderer> for FollowLyrics<'_> {
    fn tag(&self) -> tree::Tag { tree::Tag::of::<FollowState>() }
    fn state(&self) -> tree::State {
        tree::State::new(FollowState { revision: self.revision, ..FollowState::default() })
    }
    fn size(&self) -> Size<Length> { self.content.as_widget().size() }
    fn children(&self) -> Vec<Tree> { vec![Tree::new(&self.content)] }
    fn diff(&self, tree: &mut Tree) {
        let state = tree.state.downcast_mut::<FollowState>();
        if state.revision != self.revision {
            *state = FollowState { revision: self.revision, ..FollowState::default() };
            tree.children[0] = Tree::new(&self.content);
        } else {
            tree.diff_children(std::slice::from_ref(&self.content));
        }
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor,
        renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, Message>, viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<FollowState>();
        let child = self.content.as_widget_mut();
        let child_tree = &mut tree.children[0];
        let bounds = layout.bounds();
        let mut cursor = cursor;
        let mut seek_on_tap = None;
        if self.visible && bounds.intersection(viewport).is_some() {
            let inside = |point| bounds.contains(point) && viewport.contains(point);
            match event {
                Event::Mouse(mouse::Event::WheelScrolled { .. }) if !shell.is_event_captured()
                    && cursor.position().is_some_and(inside) =>
                {
                    shell.request_redraw_at(state.interrupt(Instant::now()));
                }
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                    if !shell.is_event_captured() && cursor.position().is_some_and(inside) =>
                {
                    state.mouse_down = true;
                    state.stop_glide();
                }
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) if state.mouse_down => {
                    state.mouse_down = false;
                    shell.request_redraw();
                }
                Event::Touch(touch_event) => {
                    let (finger, position) = match *touch_event {
                        touch::Event::FingerPressed { id, position }
                        | touch::Event::FingerMoved { id, position }
                        | touch::Event::FingerLifted { id, position }
                        | touch::Event::FingerLost { id, position } => (id, position),
                    };
                    let line_at = |child: &mut dyn Widget<Message, Theme, Renderer>, child_tree: &mut Tree| {
                        if !inside(position) { return None; }
                        let mut offset = LyricsOffset::default();
                        child.operate(child_tree, layout, renderer, &mut offset);
                        lyric_at(layout, position, offset.0)
                    };
                    // При касании кнопки строки не захватывают события Scrollable.
                    // Жест идет по боковому отступу с исходной координатой Y.
                    let scroll_cursor = mouse::Cursor::Available(Point::new(bounds.x, position.y));
                    match *touch_event {
                        touch::Event::FingerPressed { .. } if inside(position) && !shell.is_event_captured() && state.touch.is_none() => {
                            let line = line_at(child, child_tree);
                            state.touch = Some(LyricTouch { finger, origin: position, line, moved: false });
                            state.stop_glide();
                            cursor = scroll_cursor;
                        }
                        _ if state.touch.as_ref().is_some_and(|touch| touch.finger == finger) => {
                            cursor = scroll_cursor;
                            if let Some(touch) = state.touch.as_mut() {
                                touch.update(position);
                            }
                            match *touch_event {
                                touch::Event::FingerMoved { .. } if state.touch.as_ref().is_some_and(|touch| touch.moved) => {
                                    shell.request_redraw_at(state.interrupt(Instant::now()));
                                }
                                touch::Event::FingerLifted { .. } => {
                                    seek_on_tap = state.touch.take()
                                        .and_then(|touch| touch.tapped_line(line_at(child, child_tree)))
                                        .and_then(|index| self.lines.get(index))
                                        .and_then(|line| line.time_ms.filter(|_| !line.text.trim().is_empty()));
                                    shell.request_redraw();
                                }
                                touch::Event::FingerLost { .. } => {
                                    state.touch = None;
                                    shell.request_redraw();
                                }
                                _ => {}
                            }
                        }
                        _ => return,
                    }
                }
                Event::Window(window::Event::Unfocused) => {
                    state.touch = None;
                    state.mouse_down = false;
                }
                Event::Window(window::Event::RedrawRequested(now)) => {
                    if let Some(deadline) = state.paused(*now) {
                        shell.request_redraw_at(deadline);
                    } else {
                        let line_y = self.active.and_then(|index| lyric_rows(layout)?.children().nth(index))
                            .map(|line| line.bounds().y);
                        if line_y.is_some() || self.active.is_none() {
                            let mut follow = FollowViewport { state, now: *now, line_y, motion: self.motion, redraw: false };
                            child.operate(child_tree, layout, renderer, &mut follow);
                            if follow.redraw {
                                shell.request_redraw();
                            }
                        }
                    }
                }
                _ => {}
            }
        } else {
            state.stop_glide();
            state.touch = None;
            state.mouse_down = false;
        }
        child.update(child_tree, event, layout, cursor, renderer, clipboard, shell, viewport);
        if let Some(ms) = seek_on_tap {
            shell.publish(Message::SeekToMs(ms));
            shell.capture_event();
        }
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style,
        layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle,
    ) {
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor,
        viewport: &Rectangle, renderer: &Renderer,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }

    fn overlay<'b>(&'b mut self, tree: &'b mut Tree, layout: Layout<'b>, renderer: &Renderer,
        viewport: &Rectangle, translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

fn synced_body<'a>(
    lines: &'a [LyricLine],
    model: Model<'a>,
    panel_h: f32,
    smooth_wheel: bool,
) -> Element<'a, Message> {
    let expanded = model.expanded;
    let active = active_line_index(lines, model.position_ms);
    let font_size = if expanded { 22 } else { 16 };
    let v_pad = (panel_h * 0.40).max(160.0);
    let mut list = Column::new()
        .spacing(if expanded { 18 } else { 14 })
        .padding(iced::Padding { top: v_pad, right: 20.0, bottom: v_pad, left: 20.0 })
        .width(Fill);

    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.text.trim();
        if trimmed.is_empty() {
            list = list.push(Space::new().height(10));
            continue;
        }
        let line_color = match active {
            Some(a) if idx == a => Color::WHITE,
            Some(a) if idx == a + 1 => Color::from_rgba(1.0, 1.0, 1.0, 0.68),
            Some(a) if idx < a => Color::from_rgba(1.0, 1.0, 1.0, 0.34),
            _ => Color::from_rgba(1.0, 1.0, 1.0, 0.50),
        };
        let label = text(trimmed)
            .size(font_size)
            .font(STRONG)
            .line_height(1.35)
            .wrapping(iced::widget::text::Wrapping::Word)
            .shaping(iced::widget::text::Shaping::Advanced)
            .width(Fill);

        if let Some(ms) = line.time_ms {
            list = list.push(
                button(label)
                    .width(Fill)
                    .padding(0)
                    .on_press(Message::SeekToMs(ms))
                    .style(move |_, status| button::Style {
                        background: match status {
                            button::Status::Hovered => Some(Color::from_rgba(1.0, 1.0, 1.0, 0.05).into()),
                            button::Status::Pressed => Some(Color::from_rgba(1.0, 1.0, 1.0, 0.09).into()),
                            _ => None,
                        },
                        text_color: match status {
                            button::Status::Hovered | button::Status::Pressed => Color::WHITE,
                            _ => line_color,
                        },
                        border: border::rounded(DECK_RADIUS),
                        ..Default::default()
                    }),
            );
        } else {
            list = list.push(label.color(line_color));
        }
    }

    if expanded {
        list = list.max_width(680);
    }
    let content = container(list).width(Fill).align_x(alignment::Horizontal::Center);
    let scroller = scrollable(content)
        .id(iced::widget::Id::new("lyrics-scroll"))
        .direction(scrollable::Direction::Vertical(scrollable::Scrollbar::hidden()))
        .height(Fill);
    Element::new(FollowLyrics {
        content: crate::wheel_scroll::smooth(scroller, smooth_wheel),
        lines,
        active,
        revision: model.revision,
        visible: model.follow_visible,
        motion: model.follow_motion,
    })
}

fn static_body<'a>(lines: &'a [LyricLine], palette: DeckPalette, smooth_wheel: bool) -> Element<'a, Message> {
    let mut list = Column::new()
        .spacing(10)
        .padding(iced::Padding { top: 20.0, right: 20.0, bottom: 48.0, left: 20.0 })
        .max_width(520)
        .width(Fill);
    for line in lines {
        let trimmed = line.text.trim();
        if trimmed.is_empty() {
            list = list.push(Space::new().height(10));
        } else {
            list = list.push(
                text(trimmed)
                    .size(15)
                    .font(MEDIUM)
                    .line_height(1.55)
                    .wrapping(iced::widget::text::Wrapping::Word)
                    .shaping(iced::widget::text::Shaping::Advanced)
                    .color(palette.text_sub),
            );
        }
    }
    crate::wheel_scroll::smooth(scrollable(container(list).width(Fill).align_x(alignment::Horizontal::Center))
        .id(iced::widget::Id::new("lyrics-scroll"))
        .direction(scrollable::Direction::Vertical(scrollable::Scrollbar::hidden()))
        .height(Fill), smooth_wheel)
}

fn extract_timestamps(input: &str) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    let mut seen = Vec::new();
    for raw in input.split(|c: char| !(c.is_ascii_digit() || c == ':')) {
        let token = raw.trim_matches(':');
        if token.is_empty() {
            continue;
        }
        let parts: Vec<&str> = token.split(':').collect();
        let ms = match parts.as_slice() {
            [m, s] if (1..=3).contains(&m.len()) && s.len() == 2 => {
                if let (Ok(mm), Ok(ss)) = (m.parse::<u64>(), s.parse::<u64>()) {
                    (ss < 60).then(|| (mm * 60 + ss) * 1000)
                } else {
                    None
                }
            }
            [h, m, s] if (1..=2).contains(&h.len()) && m.len() == 2 && s.len() == 2 => {
                if let (Ok(hh), Ok(mm), Ok(ss)) =
                    (h.parse::<u64>(), m.parse::<u64>(), s.parse::<u64>())
                {
                    (mm < 60 && ss < 60).then(|| (hh * 3600 + mm * 60 + ss) * 1000)
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some(ms) = ms {
            if !seen.contains(&ms) {
                seen.push(ms);
                out.push((token.to_owned(), ms));
                if out.len() >= 8 {
                    break;
                }
            }
        }
    }
    out
}

fn comment_timestamps(body: &str, position: Option<u64>) -> Vec<(String, u64)> {
    let mut stamps = extract_timestamps(body);
    if let Some(ms) = position {
        let seconds = ms / 1000;
        stamps.retain(|(_, at)| at / 1000 != seconds);
        stamps.insert(0, (crate::format_duration_clock(seconds as f64), ms));
        stamps.truncate(8);
    }
    stamps
}

fn timestamp_chips<'a>(text_body: &str, position: Option<u64>, palette: DeckPalette) -> Option<Element<'a, Message>> {
    let stamps = comment_timestamps(text_body, position);
    if stamps.is_empty() {
        return None;
    }
    let mut strip = Row::new().spacing(6).align_y(Alignment::Center);
    for (label, ms) in stamps {
        strip = strip.push(
            button(text(label).size(11).font(MEDIUM))
                .padding([2, 7])
                .on_press(Message::SeekToMs(ms))
                .style(move |_, status| button::Style {
                    background: Some(match status {
                        button::Status::Hovered | button::Status::Pressed => {
                            Color { a: 0.22, ..palette.accent }
                        }
                        _ => Color { a: 0.12, ..palette.accent },
                    }.into()),
                    text_color: palette.accent,
                    border: border::rounded(4)
                        .width(1)
                        .color(Color { a: 0.30, ..palette.accent }),
                    ..Default::default()
                }),
        );
    }
    Some(strip.wrap().into())
}

fn truncate_description(desc: &str) -> (&str, bool) {
    if desc.chars().count() <= DESC_COLLAPSE_CHARS {
        return (desc, false);
    }
    let byte_limit = desc
        .char_indices()
        .nth(DESC_COLLAPSE_CHARS)
        .map_or(desc.len(), |(idx, _)| idx);
    let cut = desc[..byte_limit]
        .rfind(char::is_whitespace)
        .filter(|&pos| pos > byte_limit / 2)
        .unwrap_or(byte_limit);
    (desc[..cut].trim_end(), true)
}

fn comments_body<'a>(
    comments: Option<&'a CommentsPage>,
    loading: bool,
    error: Option<&'a str>,
    desc_expanded: bool,
    anim_phase: f32,
    palette: DeckPalette,
    lang: Language,
    smooth_wheel: bool,
) -> Element<'a, Message> {
    let Some(page) = comments else {
        if loading {
            return loading_body(tr(lang, "lyrics.loading_comments"), anim_phase, palette);
        }
        if let Some(err) = error {
            return error_body(err, Message::RetryComments, palette, lang);
        }
        return centered_note(tr(lang, "lyrics.no_comments"), palette);
    };

    let mut list = Column::new()
        .spacing(0)
        .padding(iced::Padding { top: 12.0, right: 16.0, bottom: 24.0, left: 16.0 })
        .width(Fill);

    if let Some(desc) = page.description.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let (short_desc, is_long) = truncate_description(desc);
        let displayed = if desc_expanded || !is_long {
            desc.to_owned()
        } else {
            format!("{short_desc}...")
        };
        let desc_chips = timestamp_chips(&displayed, None, palette);
        let mut desc_col = Column::new().spacing(6).push(
            text(displayed)
                .size(12)
                .line_height(1.45)
                .wrapping(iced::widget::text::Wrapping::Word)
                .shaping(iced::widget::text::Shaping::Advanced)
                .color(palette.text_dim),
        );
        if let Some(chips) = desc_chips {
            desc_col = desc_col.push(chips);
        }
        if is_long {
            let toggle_label = if desc_expanded {
                tr(lang, "lyrics.show_less")
            } else {
                tr(lang, "lyrics.show_more")
            };
            desc_col = desc_col.push(
                button(text(toggle_label).size(12).font(MEDIUM))
                    .padding(0)
                    .on_press(Message::ToggleDescription)
                    .style(move |_, status| button::Style {
                        background: None,
                        text_color: match status {
                            button::Status::Hovered | button::Status::Pressed => palette.accent_hover,
                            _ => palette.accent,
                        },
                        ..Default::default()
                    }),
            );
        }
        list = list.push(
            container(desc_col)
                .width(Fill)
                .padding([10, 12])
                .style(move |_| container::Style {
                    background: Some(Color::from_rgba(1.0, 1.0, 1.0, 0.04).into()),
                    border: border::rounded(6),
                    ..Default::default()
                }),
        );
        list = list.push(Space::new().height(10));
    }

    if page.comments.is_empty() && !loading {
        list = list.push(
            container(text(tr(lang, "lyrics.no_comments")).size(13).color(palette.text_dim))
                .width(Fill)
                .align_x(alignment::Horizontal::Center)
                .padding([16, 0]),
        );
    } else {
        for item in &page.comments {
            let mut head = Row::new().spacing(8).align_y(Alignment::Center);
            head = head.push(
                text(item.author.as_str())
                    .size(12)
                    .font(STRONG)
                    .color(palette.text_main)
                    .shaping(iced::widget::text::Shaping::Advanced),
            );
            if let Some(time) = item.time.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                head = head.push(
                    text(time)
                        .size(11)
                        .color(palette.text_dim)
                        .shaping(iced::widget::text::Shaping::Advanced),
                );
            }
            let mut card = Column::new()
                .spacing(5)
                .push(head)
                .push(
                    text(item.text.as_str())
                        .size(13)
                        .line_height(1.42)
                        .wrapping(iced::widget::text::Wrapping::Word)
                        .shaping(iced::widget::text::Shaping::Advanced)
                        .color(palette.text_sub),
                );
            if let Some(chips) = timestamp_chips(&item.text, item.timestamp_ms, palette) {
                card = card.push(chips);
            }
            if let Some(likes) = item.likes.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                card = card.push(
                    row![
                        pill_icon(PillIcon::Heart, palette.text_dim, 11.0),
                        text(likes)
                            .size(11)
                            .color(palette.text_dim)
                            .shaping(iced::widget::text::Shaping::Advanced),
                    ]
                    .spacing(5)
                    .align_y(Alignment::Center),
                );
            }
            list = list.push(container(card).width(Fill).padding([12, 0]));
            list = list.push(
                container(Space::new().width(Fill).height(1))
                    .width(Fill)
                    .style(move |_| container::Style {
                        background: Some(palette.border_subtle.into()),
                        ..Default::default()
                    }),
            );
        }
    }

    if let Some(err) = error.filter(|_| !loading) {
        list = list.push(error_body(err, Message::RetryComments, palette, lang));
    } else if loading {
        list = list.push(
            container(
                row![
                    anim::spinner(16.0, palette.accent, anim_phase),
                    text(tr(lang, "lyrics.loading_comments")).size(12).color(palette.text_dim),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .width(Fill)
            .align_x(alignment::Horizontal::Center)
            .padding([14, 0]),
        );
    } else if page.continuation.is_some() {
        list = list.push(
            container(
                button(text(tr(lang, "discovery.load_more")).size(12).font(MEDIUM))
                    .padding([6, 14])
                    .on_press(Message::LoadMoreComments)
                    .style(move |_, status| pill_button_style(false, palette, status)),
            )
            .width(Fill)
            .align_x(alignment::Horizontal::Center)
            .padding([14, 0]),
        );
    }

    crate::wheel_scroll::smooth(scrollable(list)
        .id(iced::widget::Id::new("comments-scroll"))
        .direction(scrollable::Direction::Vertical(scrollable::Scrollbar::hidden()))
        .height(Fill), smooth_wheel)
}

fn error_body<'a>(
    err: &'a str,
    retry_msg: Message,
    palette: DeckPalette,
    lang: Language,
) -> Element<'a, Message> {
    container(
        column![
            text(err).size(13).color(palette.danger).align_x(alignment::Horizontal::Center),
            button(text(tr(lang, "action.retry")).size(12).font(MEDIUM))
                .padding([6, 12])
                .on_press(retry_msg)
                .style(move |_, status| button::Style {
                    background: Some(match status {
                        button::Status::Hovered => palette.accent_hover,
                        _ => palette.accent,
                    }.into()),
                    text_color: palette.on_accent,
                    border: border::rounded(DECK_RADIUS),
                    ..Default::default()
                }),
        ]
        .spacing(12)
        .align_x(Alignment::Center),
    )
    .center(Fill)
    .padding(16)
    .into()
}

fn centered_note(message: &'static str, palette: DeckPalette) -> Element<'static, Message> {
    container(
        text(message)
            .size(13)
            .color(palette.text_dim)
            .align_x(alignment::Horizontal::Center),
    )
    .center(Fill)
    .padding(16)
    .into()
}

fn loading_body(label: &'static str, anim_phase: f32, palette: DeckPalette) -> Element<'static, Message> {
    container(
        column![
            anim::spinner(28.0, palette.accent, anim_phase),
            text(label)
                .size(13)
                .color(palette.text_dim)
                .align_x(alignment::Horizontal::Center)
                .shaping(iced::widget::text::Shaping::Advanced),
        ]
        .spacing(14)
        .align_x(Alignment::Center),
    )
    .center(Fill)
    .padding(16)
    .into()
}

#[derive(Clone, Copy)]
enum PillIcon {
    SyncTimer,
    AlignLeft,
    MessageSquare,
    Maximize2,
    Minimize2,
    Heart,
}

struct PillGlyph(PillIcon, Color);

fn pill_icon(icon: PillIcon, color: Color, size: f32) -> Element<'static, Message> {
    canvas::Canvas::new(PillGlyph(icon, color)).width(size).height(size).into()
}

impl canvas::Program<Message> for PillGlyph {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        frame.scale(bounds.width / 24.0);
        let stroke = Stroke::default()
            .with_width(2.0)
            .with_color(self.1)
            .with_line_cap(LineCap::Round)
            .with_line_join(LineJoin::Round);

        match self.0 {
            PillIcon::SyncTimer => {
                frame.stroke(&Path::line(Point::new(10.0, 2.0), Point::new(14.0, 2.0)), stroke);
                frame.stroke(&Path::line(Point::new(12.0, 2.0), Point::new(12.0, 5.5)), stroke);
                frame.stroke(&Path::circle(Point::new(12.0, 14.0), 7.8), stroke);
                frame.stroke(&Path::line(Point::new(12.0, 14.0), Point::new(15.2, 10.8)), stroke);
            }
            PillIcon::AlignLeft => {
                frame.stroke(&Path::line(Point::new(3.5, 6.0), Point::new(20.5, 6.0)), stroke);
                frame.stroke(&Path::line(Point::new(3.5, 12.0), Point::new(15.0, 12.0)), stroke);
                frame.stroke(&Path::line(Point::new(3.5, 18.0), Point::new(17.5, 18.0)), stroke);
            }
            PillIcon::MessageSquare => {
                let bubble = Path::new(|b| {
                    b.move_to(Point::new(5.0, 4.0));
                    b.line_to(Point::new(19.0, 4.0));
                    b.quadratic_curve_to(Point::new(21.0, 4.0), Point::new(21.0, 6.0));
                    b.line_to(Point::new(21.0, 15.0));
                    b.quadratic_curve_to(Point::new(21.0, 17.0), Point::new(19.0, 17.0));
                    b.line_to(Point::new(8.0, 17.0));
                    b.line_to(Point::new(3.0, 21.0));
                    b.line_to(Point::new(3.0, 6.0));
                    b.quadratic_curve_to(Point::new(3.0, 4.0), Point::new(5.0, 4.0));
                    b.close();
                });
                frame.stroke(&bubble, stroke);
            }
            PillIcon::Maximize2 => {
                let top_right = Path::new(|b| {
                    b.move_to(Point::new(15.0, 3.5));
                    b.line_to(Point::new(20.5, 3.5));
                    b.line_to(Point::new(20.5, 9.0));
                });
                let bot_left = Path::new(|b| {
                    b.move_to(Point::new(9.0, 20.5));
                    b.line_to(Point::new(3.5, 20.5));
                    b.line_to(Point::new(3.5, 15.0));
                });
                frame.stroke(&top_right, stroke);
                frame.stroke(&bot_left, stroke);
                frame.stroke(&Path::line(Point::new(20.5, 3.5), Point::new(14.0, 10.0)), stroke);
                frame.stroke(&Path::line(Point::new(3.5, 20.5), Point::new(10.0, 14.0)), stroke);
            }
            PillIcon::Minimize2 => {
                let top_right = Path::new(|b| {
                    b.move_to(Point::new(14.0, 4.0));
                    b.line_to(Point::new(14.0, 10.0));
                    b.line_to(Point::new(20.0, 10.0));
                });
                let bot_left = Path::new(|b| {
                    b.move_to(Point::new(4.0, 14.0));
                    b.line_to(Point::new(10.0, 14.0));
                    b.line_to(Point::new(10.0, 20.0));
                });
                frame.stroke(&top_right, stroke);
                frame.stroke(&bot_left, stroke);
                frame.stroke(&Path::line(Point::new(14.0, 10.0), Point::new(20.5, 3.5)), stroke);
                frame.stroke(&Path::line(Point::new(3.5, 20.5), Point::new(10.0, 14.0)), stroke);
            }
            PillIcon::Heart => {
                const K: f32 = 0.5522848 * 5.5;
                let heart = Path::new(|b| {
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
                });
                frame.stroke(&heart, stroke);
            }
        }
        vec![frame.into_geometry()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follow_targets_measured_top_and_clamps_to_the_scroll_range() {
        assert_eq!(follow_target(Some(200.0), 400.0, 900.0), 60.0);
        assert_eq!(follow_target(Some(20.0), 400.0, 900.0), 0.0);
        assert_eq!(follow_target(Some(880.0), 400.0, 900.0), 500.0);
        assert_eq!(follow_target(None, 400.0, 900.0), 0.0);
    }

    #[test]
    fn follow_resumes_from_manual_offset_after_the_latest_gesture() {
        let now = Instant::now();
        let mut state = FollowState::default();
        assert_eq!(state.follow(now, 0.0, 120.0, true), (Some(0.0), true));
        let (position, moving) = state.follow(now + FOLLOW_DURATION / 2, 0.0, 120.0, true);
        assert!(moving && position.is_some_and(|offset| offset > 0.0 && offset < 120.0));

        let first = state.interrupt(now + FOLLOW_DURATION / 2);
        let latest = state.interrupt(first - Duration::from_secs(1));
        assert_eq!(state.follow(first, 40.0, 240.0, true), (None, false));
        assert_eq!(state.follow(latest, 40.0, 240.0, true), (Some(40.0), true));
        assert_eq!(state.follow(latest + FOLLOW_DURATION, 40.0, 240.0, true), (Some(240.0), false));
        assert_eq!(state.follow(latest + FOLLOW_DURATION, 240.0, 0.0, false), (Some(0.0), false));
    }

    #[test]
    fn iced_follow_keeps_wheel_swipe_tap_and_mouse_click_distinct() {
        use iced::advanced::clipboard;

        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let renderer = runtime.block_on(<Renderer as renderer::Headless>::new(
            iced::Font::DEFAULT, iced::Pixels(14.0), Some("tiny-skia"),
        )).unwrap();
        let list = iced::widget::column![
            Space::new().height(150),
            button("Line").width(Fill).height(70).on_press(Message::SeekToMs(1000)),
            Space::new().height(500),
        ].padding([0, 20]).width(Fill);
        let lines = [line(None, ""), line(Some(1000), "Line"), line(None, "")];
        let content = scrollable(container(list).width(Fill))
            .width(240).height(200)
            .direction(scrollable::Direction::Vertical(scrollable::Scrollbar::hidden()));
        let mut body = FollowLyrics {
            content: crate::wheel_scroll::smooth(content, false),
            lines: &lines,
            active: Some(1),
            revision: 1,
            visible: true,
            motion: false,
        };
        let mut tree = Tree {
            tag: body.tag(),
            state: body.state(),
            children: body.children(),
        };
        let limits = layout::Limits::new(Size::ZERO, Size::new(240.0, 200.0));
        let node = body.layout(&mut tree, &renderer, &limits);
        let layout = Layout::new(&node);
        let bounds = layout.bounds();
        let cursor = mouse::Cursor::Available(bounds.center());
        let mut send = |body: &mut FollowLyrics<'_>, event| {
            let mut messages = Vec::new();
            let mut shell = Shell::new(&mut messages);
            body.update(&mut tree, &event, layout, cursor, &renderer, &mut clipboard::Null, &mut shell, &bounds);
            let mut offset = LyricsOffset::default();
            body.operate(&mut tree, layout, &renderer, &mut offset);
            (offset.0.y, messages)
        };
        let now = Instant::now();
        let redraw = |at| Event::Window(window::Event::RedrawRequested(at));
        assert_eq!(send(&mut body, redraw(now)).0, 80.0);
        let press = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
        let release = Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));
        assert!(send(&mut body, press).1.is_empty());
        body.active = Some(2);
        assert_eq!(send(&mut body, redraw(now)).0, 80.0);
        assert!(matches!(send(&mut body, release).1.as_slice(), [Message::SeekToMs(1000)]));
        body.active = Some(1);
        let wheel = Event::Mouse(mouse::Event::WheelScrolled {
            delta: mouse::ScrollDelta::Pixels { x: 0.0, y: -25.0 },
        });
        assert_eq!(send(&mut body, wheel).0, 105.0);
        assert_eq!(send(&mut body, redraw(now + Duration::from_secs(1))).0, 105.0);
        assert_eq!(send(&mut body, redraw(now + Duration::from_secs(4))).0, 80.0);

        let id = touch::Finger(1);
        let start = bounds.center();
        let end = Point::new(start.x, start.y - 20.0);
        let touch_press = Event::Touch(touch::Event::FingerPressed { id, position: start });
        assert!(send(&mut body, touch_press.clone()).1.is_empty());
        let swipe = Event::Touch(touch::Event::FingerMoved { id, position: end });
        assert_eq!(send(&mut body, swipe).0, 100.0);
        let release_swipe = Event::Touch(touch::Event::FingerLifted { id, position: end });
        assert!(send(&mut body, release_swipe).1.is_empty());
        assert!(send(&mut body, touch_press).1.is_empty());
        let release_tap = Event::Touch(touch::Event::FingerLifted { id, position: start });
        assert!(matches!(send(&mut body, release_tap).1.as_slice(), [Message::SeekToMs(1000)]));

        body.active = None;
        assert_eq!(send(&mut body, redraw(now + Duration::from_secs(5))).0, 0.0);
    }

    fn line(time_ms: Option<u64>, text: &str) -> LyricLine {
        LyricLine { time_ms, text: text.into() }
    }

    #[test]
    fn lyrics_mode_defaults_to_synced() {
        assert_eq!(LyricsMode::default(), LyricsMode::Synced);
    }

    #[test]
    fn active_line_handles_empty_and_before_start() {
        assert_eq!(active_line_index(&[], 0), None);
        assert_eq!(active_line_index(&[], 5000), None);

        let lines = vec![line(Some(2000), "first"), line(Some(5000), "second")];
        assert_eq!(active_line_index(&lines, 0), None);
        assert_eq!(active_line_index(&lines, 1999), None);
    }

    #[test]
    fn active_line_tracks_exact_between_and_after_last() {
        let lines = vec![
            line(Some(1000), "a"),
            line(Some(3000), "b"),
            line(Some(7500), "c"),
        ];
        assert_eq!(active_line_index(&lines, 1000), Some(0));
        assert_eq!(active_line_index(&lines, 2999), Some(0));
        assert_eq!(active_line_index(&lines, 3000), Some(1));
        assert_eq!(active_line_index(&lines, 6000), Some(1));
        assert_eq!(active_line_index(&lines, 7500), Some(2));
        assert_eq!(active_line_index(&lines, 99999), Some(2));
    }

    #[test]
    fn active_line_skips_unsynced_and_handles_duplicate_timestamps() {
        let unsynced = vec![line(None, "plain 1"), line(None, "plain 2")];
        assert_eq!(active_line_index(&unsynced, 5000), None);

        let mixed = vec![
            line(None, "intro"),
            line(Some(1000), "first"),
            line(None, "note"),
            line(Some(1000), "second"),
            line(Some(4000), "third"),
        ];
        assert_eq!(active_line_index(&mixed, 999), None);
        assert_eq!(active_line_index(&mixed, 1000), Some(3));
        assert_eq!(active_line_index(&mixed, 4000), Some(4));
    }

    #[test]
    fn comment_timestamp_keeps_precise_seek_and_avoids_duplicate_chips() {
        assert_eq!(comment_timestamps("0:23 0:27", Some(23999)),
            vec![("0:23".into(), 23999), ("0:27".into(), 27000)]);
        assert_eq!(comment_timestamps("", Some(0)), vec![("0:00".into(), 0)]);
        assert_eq!(comment_timestamps("", Some(3601234)), vec![("1:00:01".into(), 3601234)]);
        assert!(comment_timestamps("hello", None).is_empty());
    }

    #[test]
    fn extract_timestamps_parses_mm_ss_and_hh_mm_ss() {
        let stamps = extract_timestamps("Beat drop at 1:23 and 01:23, outro 1:05:09, bad 2:99 and 12:345.");
        assert_eq!(stamps, vec![
            ("1:23".into(), 83_000),
            ("1:05:09".into(), 3_909_000),
        ]);
    }

    #[test]
    fn truncate_description_respects_word_boundaries() {
        let short = "Short text";
        assert_eq!(truncate_description(short), (short, false));

        let long = "word ".repeat(60);
        let (cut, truncated) = truncate_description(long.trim());
        assert!(truncated);
        assert!(cut.chars().count() <= DESC_COLLAPSE_CHARS);
        assert!(!cut.ends_with(' '));
    }
}
