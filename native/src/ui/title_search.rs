use super::*;
use std::time::Instant;

#[derive(Default)]
struct RowMotion {
    selected: anim::Motion,
    hover: anim::Motion,
    delete: anim::Motion,
}

#[derive(Default)]
pub(crate) struct SuggestionMotion {
    rows: Vec<RowMotion>,
    pub(crate) pointer: Option<iced::Point>,
    pub(crate) running: bool,
    open: anim::Motion,
}

impl SuggestionMotion {
    fn top(&self, metrics: ShellMetrics) -> f32 {
        (metrics.title_height - 1.0) * 0.5 + TITLE_SEARCH_INPUT * 0.5 + 4.0
            - 8.0 * (1.0 - self.open.value)
    }

    fn step(&mut self, now: Instant, count: usize, selected: Option<usize>, width: f32, animate: bool) {
        self.running = self.open.step_with(now, 1.0, if animate { 0.2 } else { 0.0 }, anim::dropdown_ease);
        self.rows.resize_with(count, RowMotion::default);
        let duration = if animate { 0.15 } else { 0.0 };
        for (i, row) in self.rows.iter_mut().enumerate() {
            let y = TITLE_SUGGESTION_ROW * i as f32;
            let over = self.pointer.is_some_and(|p| (y..y + TITLE_SUGGESTION_ROW).contains(&p.y));
            let delete = over && self.pointer.is_some_and(|p| {
                (width - 32.0..width - 14.0).contains(&p.x)
                    && (p.y - y - TITLE_SUGGESTION_ROW * 0.5).abs() <= 9.0
            });
            for (motion, target) in [
                (&mut row.hover, over), (&mut row.delete, delete), (&mut row.selected, selected == Some(i)),
            ] {
                self.running |= motion.step_with(now, f32::from(target), duration, anim::css_ease);
            }
        }
    }
}

impl Deck {
    pub(crate) fn update_title_motion(&mut self) {
        if self.search_focused && !self.title_suggestions_dismissed {
            let count = self.title_suggestions().len();
            if count > 0 || self.search.suggestions_loading {
                self.title_motion.step(Instant::now(), count, self.title_suggestion_selected,
                    title_search_width(self.width) - 2.0, self.motion);
                return;
            }
        }
        if self.title_motion.running || self.title_motion.open.value > 0.0 {
            self.title_motion = SuggestionMotion::default();
        }
    }

    pub(crate) fn title_search_needs_focus_check(&mut self, x: f32, y: f32) -> bool {
        let metrics = self.prefs.appearance.metrics(self.width, self.sidebar_collapsed);
        let inside_width = (x - self.width * 0.5).abs() <= title_search_width(self.width) * 0.5;
        let input_center = (metrics.title_height - 1.0) * 0.5;
        if inside_width && (y - input_center).abs() <= TITLE_SEARCH_INPUT * 0.5 {
            return true;
        }
        let top = self.title_motion.top(metrics);
        let count = self.title_suggestions().len().max(1) as f32;
        if !inside_width || !self.title_suggestions_visible() || !(top..top + 2.0 + count * TITLE_SUGGESTION_ROW).contains(&y) {
            self.search_focused = false;
            self.title_suggestion_selected = None;
        }
        false
    }

    pub(super) fn search_suggestions_overlay(&self, metrics: ShellMetrics, p: DeckPalette) -> Option<Element<'_, Message>> {
        if !self.search_focused || self.title_suggestions_dismissed { return None; }
        let suggestions = self.title_suggestions();
        if suggestions.is_empty() && !self.search.suggestions_loading { return None; }
        let opacity = self.title_motion.open.value;
        let lang = self.prefs.appearance.language;
        let mut list = iced::widget::column![].spacing(0);
        if suggestions.is_empty() {
            let color = menu_alpha(p.text_sub, opacity * 0.6);
            list = list.push(container(
                row![anim::spinner(12.0, color, self.anim_phase), text(tr(lang, "search.searching")).size(13).color(color)]
                    .spacing(18).align_y(Alignment::Center)
            ).padding([0, 14]).height(TITLE_SUGGESTION_ROW).align_y(Alignment::Center).width(Fill));
        }
        for (i, suggestion) in suggestions.into_iter().enumerate() {
            let idle = RowMotion::default();
            let state = self.title_motion.rows.get(i).unwrap_or(&idle);
            list = list.push(title_suggestion_row(
                p, suggestion, state.selected.value, state.hover.value, state.delete.value, opacity,
            ));
        }
        let list = mouse_area(list.width(Fill))
            .on_move(|point| Message::TitleSuggestionPointer(Some(point)))
            .on_exit(Message::TitleSuggestionPointer(None));
        let dropdown = container(list)
            .padding(1)
            .width(title_search_width(self.width))
            .clip(true)
            .style(move |_| container::Style {
                shadow: iced::Shadow {
                    color: with_alpha(Color::BLACK, 0.6 * opacity),
                    offset: Vector::new(0.0, 12.0),
                    blur_radius: 32.0,
                },
                ..scrim_box(menu_alpha(p.popover(), opacity), menu_alpha(p.border, opacity), 3.0)
            });
        Some(container(iced::widget::opaque(dropdown))
            .padding(Padding { top: self.title_motion.top(metrics), ..Padding::ZERO })
            .center_x(Fill).into())
    }
}

fn title_suggestion_row<'a>(
    p: DeckPalette, suggestion: TitleSuggestion<'a>, selected: f32, hover: f32, delete_hover: f32, opacity: f32,
) -> Element<'a, Message> {
    let selected = selected.clamp(0.0, 1.0);
    let hover = hover.clamp(0.0, 1.0);
    let delete_hover = delete_hover.clamp(0.0, 1.0);
    let opacity = opacity.clamp(0.0, 1.0);
    let active = hover.max(selected);

    let row_bg = (active * opacity > 0.0).then(|| {
        let color = anim::blend(p.row_highlight(false), p.row_highlight(true), selected / active);
        menu_alpha(color, active * opacity)
    });
    let text_base = anim::blend(p.text_main, p.accent, active);
    let text_color = menu_alpha(text_base, opacity);
    let (lead_shape, lead_color) = if suggestion.recent {
        (Shape::Clock, menu_alpha(with_alpha(p.accent, 0.5), opacity))
    } else {
        (Shape::Search, menu_alpha(with_alpha(text_base, 0.4 + 0.3 * selected), opacity))
    };

    let search = button(
        row![
            icon(lead_shape, Ink::Custom(lead_color), 12.0),
            fitted_text(p, suggestion.query, 14, None, BODY, Fill),
        ]
        .spacing(10)
        .width(Fill)
        .height(Fill)
        .align_y(Alignment::Center),
    )
    .width(Fill)
    .height(TITLE_SUGGESTION_ROW)
    .padding(Padding {
        top: 0.0,
        right: if suggestion.recent { 42.0 } else { 14.0 },
        bottom: 0.0,
        left: 14.0 + 4.0 * active,
    })
    .on_press(Message::UseSuggestion(suggestion.query.to_owned()))
    .style(move |_, _| button::Style {
        background: row_bg.map(Into::into),
        text_color,
        ..Default::default()
    });

    if !suggestion.recent {
        return search.into();
    }

    let delete_alpha = hover * opacity;
    let delete_icon_color = menu_alpha(anim::blend(p.text_sub, p.danger, delete_hover), delete_alpha);
    let delete_bg_alpha = 0.1 * delete_hover * delete_alpha;
    let delete_bg = (delete_bg_alpha > 0.0).then(|| with_alpha(Color::WHITE, delete_bg_alpha));

    let delete = button(
        container(icon(Shape::WinClose, Ink::Custom(delete_icon_color), 11.0))
            .width(Fill)
            .height(Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    )
    .width(18)
    .height(18)
    .padding(0)
    .on_press(Message::RemoveTitleSearchHistory(suggestion.query.to_owned()))
    .style(move |_, _| button::Style {
        background: delete_bg.map(Into::into),
        text_color: delete_icon_color,
        border: border::rounded(3.0),
        ..Default::default()
    });

    stack![
        search,
        container(delete)
            .width(Fill)
            .height(Fill)
            .align_x(Alignment::End)
            .align_y(Alignment::Center)
            .padding(Padding { right: 14.0, ..Default::default() }),
    ]
    .width(Fill)
    .height(TITLE_SUGGESTION_ROW)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn search_hover_switches_rows_and_keyboard_selection_independently() {
        let now = Instant::now();
        let mut m = SuggestionMotion::default();
        m.step(now, 2, None, 358.0, true);
        assert!(m.running);
        m.pointer = Some(iced::Point::new(335.0, 19.0));
        m.step(now, 2, Some(1), 358.0, true);
        m.step(now + Duration::from_millis(100), 2, Some(1), 358.0, true);
        assert!(m.open.value > 0.5 && m.open.value < 1.0);
        assert!(m.rows[0].delete.value > 0.0 && m.rows[0].delete.value < 1.0);
        assert_eq!(m.rows[0].hover.value, m.rows[1].selected.value);
        m.pointer = None;
        m.step(now + Duration::from_millis(110), 2, Some(1), 358.0, true);
        m.step(now + Duration::from_millis(310), 2, Some(1), 358.0, true);
        assert_eq!(m.rows[0].delete.value, 0.0);
        assert_eq!(m.rows[1].selected.value, 1.0);
        assert!(!m.running);
    }

    #[test]
    fn reduced_motion_opens_and_updates_immediately() {
        let mut m = SuggestionMotion::default();
        m.step(Instant::now(), 1, Some(0), 358.0, false);
        assert_eq!(m.open.value, 1.0);
        assert_eq!(m.rows[0].selected.value, 1.0);
        assert!(!m.running);
    }
}

pub(super) struct SearchChrome {
    pub(super) palette: DeckPalette,
    pub(super) focused: bool,
}
impl canvas::Program<Message> for SearchChrome {
    type State = anim::Motion;

    fn update(
        &self,
        state: &mut Self::State,
        event: &iced::Event,
        _bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        if let iced::Event::Window(iced::window::Event::RedrawRequested(now)) = event {
            let target = if self.focused { 1.0 } else { 0.0 };
            let duration = if crate::animations_enabled() { 0.2 } else { 0.0 };
            if state.step_with(*now, target, duration, anim::css_ease) {
                return Some(canvas::Action::request_redraw());
            }
        }
        None
    }

    fn draw(
        &self,
        state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry<Renderer>> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let pad = 3.0;
        let in_w = bounds.width - pad * 2.0;
        let in_h = bounds.height - pad * 2.0;
        if in_w <= 0.0 || in_h <= 0.0 {
            return vec![frame.into_geometry()];
        }

        let t = state.value.clamp(0.0, 1.0);
        let r = 3.0_f32.min(in_w * 0.5).min(in_h * 0.5);

        if t > 0.001 {
            let halo_w = pad * t;
            let half = halo_w * 0.5;
            let halo_path = canvas::Path::rounded_rectangle(
                iced::Point::new(pad - half, pad - half),
                Size::new(in_w + halo_w, in_h + halo_w),
                iced::border::Radius::from(r + half),
            );
            frame.stroke(
                &halo_path,
                canvas::Stroke::default()
                    .with_color(with_alpha(self.palette.accent, 0.10 * t))
                    .with_width(halo_w),
            );
        }

        let input_path = canvas::Path::rounded_rectangle(
            iced::Point::new(pad, pad),
            Size::new(in_w, in_h),
            iced::border::Radius::from(r),
        );
        frame.fill(&input_path, self.palette.scrim_panel());

        if in_w > 1.0 && in_h > 1.0 {
            let border_path = canvas::Path::rounded_rectangle(
                iced::Point::new(pad + 0.5, pad + 0.5),
                Size::new(in_w - 1.0, in_h - 1.0),
                iced::border::Radius::from((r - 0.5).max(0.0)),
            );
            frame.stroke(
                &border_path,
                canvas::Stroke::default()
                    .with_color(anim::blend(self.palette.border, self.palette.accent, t))
                    .with_width(1.0),
            );
        }

        vec![frame.into_geometry()]
    }
}
