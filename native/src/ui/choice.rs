use super::{with_alpha, BODY, MEDIUM};
use crate::appearance::DeckPalette;
use iced::widget::{button, column, container, image, row, text, Space};
use iced::{border, Alignment, Color, ContentFit, Element, Fill, Length};

pub(super) fn choice_row<'a>(
    p: DeckPalette,
    name: String,
    detail: &'a str,
    handle: Option<&'a image::Handle>,
    selected: bool,
    action: crate::Message,
) -> Element<'a, crate::Message> {
    let text_main = p.text_main;
    let text_sub = p.text_sub;
    let accent = p.accent;
    let border_subtle = p.border_subtle;

    let mut labels = column![text(name)
        .size(14.0)
        .font(MEDIUM)
        .color(text_main)
        .line_height(1.25)
        .width(Fill)
        .wrapping(text::Wrapping::None),]
    .width(Fill)
    .spacing(2.0);

    if !detail.is_empty() {
        labels = labels.push(
            text(detail)
                .size(12.0)
                .font(BODY)
                .color(text_sub)
                .line_height(1.25)
                .width(Fill)
                .wrapping(text::Wrapping::None),
        );
    }

    let text_block = container(labels)
        .width(Fill)
        .height(Fill)
        .align_y(Alignment::Center)
        .clip(true);

    let content = row![
        icon_view(handle, &p, selected),
        text_block,
        selected_indicator(accent, selected),
    ]
    .width(Fill)
    .height(Fill)
    .spacing(12.0)
    .align_y(Alignment::Center);

    button(content)
        .on_press(action)
        .width(Fill)
        .height(Length::Fixed(54.0))
        .padding([0.0, 12.0])
        .style(move |_theme, status| row_style(status, selected, text_main, accent, border_subtle))
        .into()
}

fn icon_view<'a>(
    handle: Option<&'a image::Handle>,
    p: &DeckPalette,
    selected: bool,
) -> Element<'a, crate::Message> {
    match handle {
        Some(handle) => container(
            image(handle.clone())
                .width(Length::Fixed(28.0))
                .height(Length::Fixed(28.0))
                .content_fit(ContentFit::ScaleDown),
        )
        .width(Length::Fixed(28.0))
        .height(Length::Fixed(28.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .into(),
        None => fallback_icon(p, selected),
    }
}

fn fallback_icon<'a>(p: &DeckPalette, selected: bool) -> Element<'a, crate::Message> {
    let color = if selected { p.accent } else { p.text_sub };
    container(crate::glyph::icon(
        crate::glyph::Shape::Settings,
        crate::glyph::Ink::Custom(color),
        18.0,
    ))
    .center(28)
    .into()
}

fn selected_indicator<'a>(accent: Color, selected: bool) -> Element<'a, crate::Message> {
    if !selected {
        return Space::new()
            .width(Length::Fixed(16.0))
            .height(Length::Fixed(16.0))
            .into();
    }

    let core = container(Space::new())
        .width(Length::Fixed(6.0))
        .height(Length::Fixed(6.0))
        .style(move |_| container::Style {
            background: Some(accent.into()),
            border: border::rounded(3.0),
            ..Default::default()
        });

    container(core)
        .width(Length::Fixed(16.0))
        .height(Length::Fixed(16.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(move |_| container::Style {
            background: Some(with_alpha(accent, 0.16).into()),
            border: border::rounded(8.0)
                .width(1.0)
                .color(with_alpha(accent, 0.72)),
            ..Default::default()
        })
        .into()
}

fn row_style(
    status: button::Status,
    selected: bool,
    text_main: Color,
    accent: Color,
    border_subtle: Color,
) -> button::Style {
    let (bg_color, border_color): (Option<Color>, Color) = match (selected, status) {
        (true, button::Status::Active) => {
            (Some(with_alpha(accent, 0.13)), with_alpha(accent, 0.38))
        }
        (true, button::Status::Hovered) => {
            (Some(with_alpha(accent, 0.18)), with_alpha(accent, 0.52))
        }
        (true, button::Status::Pressed) => {
            (Some(with_alpha(accent, 0.10)), with_alpha(accent, 0.30))
        }
        (true, button::Status::Disabled) => {
            (Some(with_alpha(accent, 0.08)), with_alpha(accent, 0.22))
        }
        (false, button::Status::Active) => (None, Color::TRANSPARENT),
        (false, button::Status::Hovered) => (Some(with_alpha(text_main, 0.06)), border_subtle),
        (false, button::Status::Pressed) => (Some(with_alpha(text_main, 0.035)), border_subtle),
        (false, button::Status::Disabled) => (None, Color::TRANSPARENT),
    };

    button::Style {
        background: bg_color.map(Into::into),
        text_color: text_main,
        border: border::rounded(8.0).width(1.0).color(border_color),
        ..Default::default()
    }
}
