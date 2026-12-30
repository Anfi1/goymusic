use super::*;
use iced::advanced::{
    layout, overlay, renderer,
    widget::{tree::Tree, Operation},
    Clipboard, Layout, Shell, Widget,
};

mod date;
pub(super) use date::timestamp_bounds;
pub use date::CalendarDate;

const WIDTH: f32 = 280.0;
const MONTH: [[&str; 12]; 2] = [
    [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ],
    [
        "Январь",
        "Февраль",
        "Март",
        "Апрель",
        "Май",
        "Июнь",
        "Июль",
        "Август",
        "Сентябрь",
        "Октябрь",
        "Ноябрь",
        "Декабрь",
    ],
];
const SHORT_MONTH: [[&str; 12]; 2] = [
    [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ],
    [
        "янв.",
        "февр.",
        "мар.",
        "апр.",
        "мая",
        "июн.",
        "июл.",
        "авг.",
        "сент.",
        "окт.",
        "нояб.",
        "дек.",
    ],
];
const WEEKDAY: [[&str; 7]; 2] = [
    ["MO", "TU", "WE", "TH", "FR", "SA", "SU"],
    ["ПН", "ВТ", "СР", "ЧТ", "ПТ", "СБ", "ВС"],
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Mode {
    Days,
    Months,
    Years,
}

#[derive(Clone, Copy, Debug)]
pub enum HistoryCalendarAction {
    Toggle,
    Close,
    Reset,
    Preset(HistoryDateRange),
    Navigate(i32),
    Expand,
    SelectYear(i32),
    SelectMonth(u32),
    SelectDay(CalendarDate),
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Calendar {
    month: CalendarDate,
    mode: Mode,
    available: Option<(CalendarDate, CalendarDate)>,
}

impl Calendar {
    fn new(rows: &[HistoryEntry]) -> Self {
        let mut timestamps = rows.iter().map(|row| row.played_at_ms).filter(|&ms| ms > 0);
        let available = timestamps.next().map(|first| {
            let (min, max) =
                timestamps.fold((first, first), |(min, max), ts| (min.min(ts), max.max(ts)));
            (
                CalendarDate::at_timestamp(min),
                CalendarDate::at_timestamp(max),
            )
        });
        Self {
            month: CalendarDate::today().month_start(),
            mode: Mode::Days,
            available,
        }
    }

    fn can_select(self, day: CalendarDate) -> bool {
        self.available
            .is_none_or(|(min, max)| day >= min && day <= max)
    }

    fn start_year(self) -> i32 {
        (self.month.year - 4).clamp(1601, 9991)
    }
}

impl DiscoveryState {
    pub fn close_history_calendar(&mut self) {
        self.history_calendar = None;
    }

    pub fn update_history_calendar(&mut self, action: HistoryCalendarAction) -> bool {
        use HistoryCalendarAction::*;
        let previous = self.history_date_range;
        match action {
            Toggle if self.history_calendar.is_none() => {
                self.history_calendar = Some(Calendar::new(&self.history))
            }
            Toggle | Close => self.close_history_calendar(),
            Reset => {
                self.history_date_range = HistoryDateRange::AllTime;
                self.close_history_calendar();
            }
            Preset(range) => {
                self.history_date_range = range;
                self.close_history_calendar();
            }
            _ => {
                let Some(calendar) = self.history_calendar.as_mut() else {
                    return false;
                };
                match action {
                    Navigate(delta) => {
                        let step = match calendar.mode {
                            Mode::Days => 1,
                            Mode::Months => 12,
                            Mode::Years => 108,
                        };
                        calendar.month = calendar.month.offset_month(delta * step);
                    }
                    Expand => {
                        calendar.mode = match calendar.mode {
                            Mode::Days => Mode::Months,
                            _ => Mode::Years,
                        }
                    }
                    SelectYear(year) if (1601..=9999).contains(&year) => {
                        calendar.month.year = year;
                        calendar.mode = Mode::Months;
                    }
                    SelectMonth(month) if (1..=12).contains(&month) => {
                        calendar.month.month = month;
                        calendar.mode = Mode::Days;
                    }
                    SelectDay(day) if calendar.can_select(day) => {
                        let (start, end) = match previous {
                            HistoryDateRange::Custom { start, end: None } => {
                                (start.min(day), Some(start.max(day)))
                            }
                            _ => (day, None),
                        };
                        self.history_date_range = HistoryDateRange::Custom { start, end };
                    }
                    _ => {}
                }
            }
        }
        previous != self.history_date_range
    }
}

fn language_index(lang: Language) -> usize {
    usize::from(lang == Language::Ru)
}

fn range_label(range: HistoryDateRange, lang: Language) -> String {
    let short = |date: CalendarDate| {
        let month = SHORT_MONTH[language_index(lang)][date.month as usize - 1];
        if lang == Language::Ru {
            format!("{} {month}", date.day)
        } else {
            format!("{month} {}", date.day)
        }
    };
    match range {
        HistoryDateRange::Custom {
            start,
            end: Some(end),
        } => format!("{} - {}", short(start), short(end)),
        HistoryDateRange::Custom { start, end: None } => short(start),
        _ => range.label(lang).to_owned(),
    }
}

pub(super) fn date_filter<'a>(
    state: &DiscoveryState,
    palette: DeckPalette,
    lang: Language,
) -> Element<'a, Message> {
    let range = state.history_date_range;
    let active = range != HistoryDateRange::AllTime;
    let label = range_label(range, lang);
    let trigger = button(
        row![
            d_icon(
                DIcon::Calendar,
                if active {
                    palette.accent
                } else {
                    palette.text_sub
                },
                14.0
            ),
            text(label)
                .size(14)
                .font(MEDIUM)
                .wrapping(text::Wrapping::None),
        ]
        .spacing(6)
        .align_y(Alignment::Center),
    )
    .on_press(Message::HistoryCalendar(HistoryCalendarAction::Toggle))
    .padding([8, 16])
    .height(HISTORY_FILTER_H)
    .style(move |_, status| accent_toggle_style(palette, active, status))
    .into();
    if let Some(calendar) = state.history_calendar {
        Element::new(Picker {
            trigger,
            popup: calendar_panel(calendar, range, palette, lang),
        })
    } else {
        trigger
    }
}

fn calendar_panel<'a>(
    calendar: Calendar,
    range: HistoryDateRange,
    palette: DeckPalette,
    lang: Language,
) -> Element<'a, Message> {
    use HistoryCalendarAction::*;
    let locale = language_index(lang);
    let heading = match calendar.mode {
        Mode::Days => format!(
            "{} {}",
            MONTH[locale][calendar.month.month as usize - 1],
            calendar.month.year
        ),
        Mode::Months => calendar.month.year.to_string(),
        Mode::Years => format!("{} - {}", calendar.start_year(), calendar.start_year() + 8),
    };
    let nav = |icon, step| {
        button(d_icon(icon, palette.text_sub, 16.0))
            .padding(6)
            .on_press(Message::HistoryCalendar(Navigate(step)))
            .style(move |_, status| accent_toggle_style(palette, false, status))
    };
    let header = row![
        nav(DIcon::ChevronLeft, -1),
        button(
            container(text(heading).size(14).font(STRONG))
                .width(FillLen)
                .align_x(Alignment::Center)
        )
        .padding([6, 8])
        .on_press_maybe((calendar.mode != Mode::Years).then_some(Message::HistoryCalendar(Expand)))
        .width(FillLen)
        .style(move |_, status| ghost_button_style(palette, status)),
        nav(DIcon::ChevronRight, 1),
    ]
    .spacing(6)
    .align_y(Alignment::Center);
    let [all, today, week, month]: [Element<'_, Message>; 4] = HistoryDateRange::ALL.map(|value| {
        button(container(text(value.label(lang)).size(11).font(MEDIUM)).center_x(FillLen))
            .padding([4, 3])
            .width(FillLen)
            .height(25)
            .on_press(Message::HistoryCalendar(Preset(value)))
            .style(move |_, status| accent_toggle_style(palette, range == value, status))
            .into()
    });
    let presets = iced::widget::column![
        row![all, today].spacing(4).width(FillLen),
        row![week, month].spacing(4).width(FillLen),
    ]
    .spacing(4)
    .width(FillLen);

    let selection = match calendar.mode {
        Mode::Days => days(calendar, range, palette, lang),
        Mode::Months => choices(
            (1..=12).map(|month| {
                (
                    SHORT_MONTH[locale][month as usize - 1].to_owned(),
                    month == calendar.month.month,
                    SelectMonth(month),
                )
            }),
            palette,
        ),
        Mode::Years => choices(
            (calendar.start_year()..calendar.start_year() + 9).map(|year| {
                (
                    year.to_string(),
                    year == calendar.month.year,
                    SelectYear(year),
                )
            }),
            palette,
        ),
    };
    let footer = row![
        button(
            text(tr(lang, "history.calendar.reset"))
                .size(13)
                .font(STRONG)
        )
        .padding([6, 12])
        .on_press(Message::HistoryCalendar(Reset))
        .style(move |_, status| ghost_button_style(palette, status)),
        Space::new().width(FillLen),
        button(
            text(tr(lang, "history.calendar.apply"))
                .size(13)
                .font(STRONG)
        )
        .padding([6, 12])
        .on_press(Message::HistoryCalendar(Close))
        .style(move |_, status| accent_toggle_style(palette, true, status)),
    ]
    .width(FillLen);
    container(
        iced::widget::column![
            header,
            presets,
            selection,
            container(Space::new().width(FillLen).height(1.0)).style(move |_| container::Style {
                background: Some(palette.border_subtle.into()),
                ..Default::default()
            }),
            footer
        ]
        .spacing(10),
    )
    .padding(16)
    .width(WIDTH)
    .style(move |_| container::Style {
        background: Some(palette.raised.into()),
        border: border::rounded(6).width(1).color(palette.border),
        shadow: iced::Shadow {
            color: with_alpha(Color::BLACK, 0.62),
            offset: iced::Vector::new(0.0, 8.0),
            blur_radius: 24.0,
        },
        ..Default::default()
    })
    .into()
}

fn choices<'a>(
    items: impl Iterator<Item = (String, bool, HistoryCalendarAction)>,
    palette: DeckPalette,
) -> Element<'a, Message> {
    let mut grid = Column::new().width(FillLen).spacing(6);
    let cells: Vec<_> = items.collect();
    for group in cells.chunks(3) {
        grid = grid.push(
            row(group.iter().map(|(label, selected, action)| {
                let selected = *selected;
                button(container(text(label.clone()).size(13).font(MEDIUM)).center(FillLen))
                    .height(33)
                    .width(FillLen)
                    .padding(0)
                    .on_press(Message::HistoryCalendar(*action))
                    .style(move |_, status| {
                        calendar_cell_style(palette, status, selected, false, 4.0)
                    })
                    .into()
            }))
            .width(FillLen)
            .spacing(6),
        );
    }
    grid.into()
}

fn days<'a>(
    calendar: Calendar,
    range: HistoryDateRange,
    palette: DeckPalette,
    lang: Language,
) -> Element<'a, Message> {
    let weekday = row(WEEKDAY[language_index(lang)].into_iter().map(|label| {
        container(
            text(label)
                .size(10)
                .font(HISTORY_HEADING)
                .color(with_alpha(palette.text_sub, 0.55)),
        )
        .center_x(FillLen)
        .width(FillLen)
        .into()
    }))
    .width(FillLen);
    let mut grid = Column::new().width(FillLen).spacing(3).push(weekday);
    let today = CalendarDate::today();
    let selected_range = match range {
        HistoryDateRange::Custom { start, end } => Some((start, end)),
        HistoryDateRange::Today => Some((today, Some(today))),
        _ => None,
    };
    let offset = calendar.month.weekday();
    let total_cells = offset + calendar.month.month_days() as usize;
    for week in 0..total_cells.div_ceil(7) {
        let cells = (0..7).map(|position| {
            let index = 7 * week + position;
            if index < offset || index >= total_cells {
                return Space::new().width(FillLen).height(30).into();
            }
            let date = CalendarDate {
                day: (index - offset + 1) as u32,
                ..calendar.month
            };
            let endpoint =
                selected_range.is_some_and(|(start, end)| date == start || Some(date) == end);
            let inside = selected_range
                .is_some_and(|(start, end)| date > start && end.is_some_and(|end| date < end));
            let label = container(text(date.day.to_string()).size(13).font(MEDIUM)).center(FillLen);
            let base = button(label)
                .width(FillLen)
                .height(30)
                .padding(0)
                .on_press_maybe(
                    calendar
                        .can_select(date)
                        .then_some(Message::HistoryCalendar(HistoryCalendarAction::SelectDay(
                            date,
                        ))),
                )
                .style(move |_, status| {
                    calendar_cell_style(
                        palette,
                        status,
                        endpoint,
                        inside,
                        if inside { 0.0 } else { 4.0 },
                    )
                });
            if date == today {
                let dot =
                    container(Space::new().width(4).height(4)).style(move |_| container::Style {
                        background: Some(
                            if endpoint {
                                palette.on_accent
                            } else {
                                palette.accent
                            }
                            .into(),
                        ),
                        border: border::rounded(2),
                        ..Default::default()
                    });
                stack![
                    base,
                    container(dot)
                        .width(FillLen)
                        .height(30)
                        .padding(2)
                        .align_x(Alignment::Center)
                        .align_y(alignment::Vertical::Bottom)
                ]
                .width(FillLen)
                .height(30)
                .into()
            } else {
                base.into()
            }
        });
        grid = grid.push(row(cells).width(FillLen));
    }
    grid.into()
}

fn calendar_cell_style(
    palette: DeckPalette,
    status: button::Status,
    endpoint: bool,
    inside: bool,
    radius: f32,
) -> button::Style {
    let background = if endpoint {
        Some(palette.accent)
    } else if inside {
        Some(with_alpha(palette.accent, 0.14))
    } else if status == button::Status::Hovered || status == button::Status::Pressed {
        Some(with_alpha(palette.text_main, 0.08))
    } else {
        None
    };
    button::Style {
        background: background.map(Background::Color),
        text_color: if status == button::Status::Disabled {
            with_alpha(palette.text_sub, 0.28)
        } else if endpoint {
            palette.on_accent
        } else {
            palette.text_main
        },
        border: border::rounded(radius),
        ..Default::default()
    }
}

struct Picker<'a> {
    trigger: Element<'a, Message>,
    popup: Element<'a, Message>,
}

impl Widget<Message, Theme, Renderer> for Picker<'_> {
    fn size(&self) -> Size<Length> {
        self.trigger.as_widget().size()
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.trigger), Tree::new(&self.popup)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.children[0].diff(&self.trigger);
        tree.children[1].diff(&self.popup);
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.trigger
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        self.trigger
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &iced::Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        self.trigger.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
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
        self.trigger.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        self.trigger.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
            cursor,
            viewport,
            renderer,
        )
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        _: &Renderer,
        viewport: &Rectangle,
        translation: iced::Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        let mut anchor = layout.bounds();
        anchor.x += translation.x;
        anchor.y += translation.y;
        if !anchor.intersects(viewport) {
            return None;
        }
        Some(overlay::Element::new(Box::new(Popup {
            anchor,
            content: &mut *self.popup.as_widget_mut(),
            tree: &mut tree.children[1],
        })))
    }
}

struct Popup<'a> {
    anchor: Rectangle,
    content: &'a mut dyn Widget<Message, Theme, Renderer>,
    tree: &'a mut Tree,
}

impl overlay::Overlay<Message, Theme, Renderer> for Popup<'_> {
    fn layout(&mut self, renderer: &Renderer, bounds: Size) -> layout::Node {
        let node = self.content.layout(
            self.tree,
            renderer,
            &layout::Limits::new(Size::ZERO, bounds),
        );
        let Size { width, height } = node.size();
        let below = self.anchor.y + self.anchor.height + 8.0;
        let top = if below + height > bounds.height && self.anchor.y >= height + 8.0 {
            self.anchor.y - height - 8.0
        } else {
            below
        };
        let left = self.anchor.x + self.anchor.width - width;
        node.move_to(Point::new(
            left.clamp(0.0, (bounds.width - width).max(0.0)),
            top.clamp(0.0, (bounds.height - height).max(0.0)),
        ))
    }

    fn draw(
        &self,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
    ) {
        self.content.draw(
            self.tree,
            renderer,
            theme,
            style,
            layout,
            cursor,
            &layout.bounds(),
        );
    }

    fn update(
        &mut self,
        event: &iced::Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
    ) {
        use iced::keyboard::{key::Named, Key};
        let escape = matches!(
            event,
            iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
                key: Key::Named(Named::Escape),
                ..
            })
        );
        let click = matches!(
            event,
            iced::Event::Mouse(mouse::Event::ButtonPressed(_))
                | iced::Event::Touch(iced::touch::Event::FingerPressed { .. })
        );
        let bounds = layout.bounds();
        if escape || (click && !cursor.is_over(bounds)) {
            shell.publish(Message::HistoryCalendar(HistoryCalendarAction::Close));
            if escape || cursor.is_over(self.anchor) {
                shell.capture_event();
            }
            return;
        }
        self.content.update(
            self.tree, event, layout, cursor, renderer, clipboard, shell, &bounds,
        );
        if cursor.is_over(bounds)
            && (click
                || matches!(
                    event,
                    iced::Event::Mouse(mouse::Event::WheelScrolled { .. })
                ))
        {
            shell.capture_event();
        }
    }

    fn mouse_interaction(
        &self,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        self.content
            .mouse_interaction(self.tree, layout, cursor, &layout.bounds(), renderer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn february(day: u32) -> CalendarDate {
        CalendarDate {
            year: 2024,
            month: 2,
            day,
        }
    }

    #[test]
    fn calendar_sorts_endpoints_and_starts_a_new_range_after_second_click() {
        use HistoryCalendarAction::*;
        let mut state = DiscoveryState::default();
        assert!(!state.update_history_calendar(Toggle));
        assert!(state.update_history_calendar(SelectDay(february(29))));
        assert_eq!(
            state.history_date_range,
            HistoryDateRange::Custom {
                start: february(29),
                end: None
            }
        );
        assert!(state.update_history_calendar(SelectDay(february(2))));
        assert_eq!(
            state.history_date_range,
            HistoryDateRange::Custom {
                start: february(2),
                end: Some(february(29))
            }
        );
        assert!(state.update_history_calendar(SelectDay(february(4))));
        assert!(!state.update_history_calendar(Close));
        assert_eq!(
            state.history_date_range,
            HistoryDateRange::Custom {
                start: february(4),
                end: None
            }
        );
        assert!(state.update_history_calendar(Reset));
        assert_eq!(state.history_date_range, HistoryDateRange::AllTime);
    }

    #[test]
    fn calendar_disables_dates_outside_history_and_retains_presets() {
        use HistoryCalendarAction::*;
        let mut state = DiscoveryState::default();
        state.history_calendar = Some(Calendar {
            month: february(1),
            mode: Mode::Days,
            available: Some((february(2), february(29))),
        });
        assert!(!state.update_history_calendar(SelectDay(february(1))));
        assert!(state.update_history_calendar(SelectDay(february(2))));
        assert!(state.update_history_calendar(SelectDay(february(29))));
        assert!(state.update_history_calendar(Preset(HistoryDateRange::Last7Days)));
        assert_eq!(state.history_date_range, HistoryDateRange::Last7Days);
        assert!(state.history_calendar.is_none());
    }

    #[test]
    fn calendar_uses_local_day_boundaries_and_monday_first_leap_month() {
        let day = february(29);
        let (start, end) = timestamp_bounds(day, Some(day));
        assert_eq!(CalendarDate::at_timestamp(start), day);
        assert_eq!(CalendarDate::at_timestamp(end), day);
        assert_eq!(CalendarDate::at_timestamp(start - 1), february(28));
        assert_eq!(
            CalendarDate::at_timestamp(end + 1_000),
            CalendarDate {
                year: 2024,
                month: 3,
                day: 1
            }
        );
        assert_eq!(timestamp_bounds(day, None), (start, u64::MAX));
        assert_eq!(day.month_days(), 29);
        assert_eq!(day.month_start().weekday(), 3);
    }
}
