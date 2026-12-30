use std::borrow::Cow;

use iced::widget::{button, container, Row};
use iced::{border, Alignment, Color, Element, Length};

use super::{overflow_tip, DeckPalette, FittedLabel, BODY};
use crate::entity_view::Message;

#[derive(Debug, PartialEq, Eq)]
struct Credit<'a> {
    name: &'a str,
    id: Option<&'a str>,
}

fn credits<'a>(names: &'a [Option<String>], ids: &'a [Option<String>]) -> Vec<Credit<'a>> {
    names.iter().enumerate().filter_map(|(index, name)| {
        let name = name.as_deref()?.trim();
        if name.is_empty() {
            return None;
        }
        let id = ids.get(index).and_then(Option::as_deref).map(str::trim).filter(|id| !id.is_empty());
        Some(Credit { name, id })
    }).collect()
}

pub(crate) fn view(
    palette: DeckPalette,
    names: &[Option<String>],
    ids: &[Option<String>],
    size: u32,
    color: Color,
) -> Option<Element<'static, Message>> {
    view_with_measurement(palette, names, ids, size, color, None)
}

pub(crate) fn view_with_measurement(
    palette: DeckPalette,
    names: &[Option<String>],
    ids: &[Option<String>],
    size: u32,
    color: Color,
    measurement: Option<&crate::queue_gesture::ArtistLinks>,
) -> Option<Element<'static, Message>> {
    view_with_actions(palette, names, ids, size, color, measurement, |_, id| {
        id.map(|id| Message::OpenArtist { id: id.to_owned() })
    })
}

pub(crate) fn view_with_actions(
    palette: DeckPalette,
    names: &[Option<String>],
    ids: &[Option<String>],
    size: u32,
    color: Color,
    measurement: Option<&crate::queue_gesture::ArtistLinks>,
    action_for: impl Fn(&str, Option<&str>) -> Option<Message>,
) -> Option<Element<'static, Message>> {
    let credits = credits(names, ids);
    if credits.is_empty() {
        return None;
    }

    let title = credits.iter().map(|credit| credit.name).collect::<Vec<_>>().join(", ");
    let label = |value: &str, color: Option<Color>| -> Element<'static, Message> {
        Element::new(FittedLabel {
            value: Cow::Owned(value.to_owned()),
            size: size as f32,
            font: BODY,
            color,
            width: Length::Shrink,
            line_height: Default::default(),
        })
    };
    let mut row = Row::new().align_y(Alignment::Center);
    let mut linked = Vec::new();
    for (index, credit) in credits.into_iter().enumerate() {
        if index > 0 {
            row = row.push(label(", ", Some(color)));
            if measurement.is_some() { linked.push(false); }
        }
        let action = action_for(credit.name, credit.id);
        if measurement.is_some() { linked.push(action.is_some()); }
        if let Some(action) = action {
            row = row.push(
                button(label(credit.name, None))
                    .padding(0)
                    .on_press(action)
                    .style(move |_, status| button::Style {
                        background: None,
                        text_color: if matches!(status, button::Status::Hovered | button::Status::Pressed) {
                            palette.text_main
                        } else {
                            color
                        },
                        border: border::rounded(0),
                        ..Default::default()
                    }),
            );
        } else {
            row = row.push(label(credit.name, Some(color)));
        }
    }
    let row = if let Some(measurement) = measurement {
        measurement.measure(row.into(), linked)
    } else {
        row.into()
    };
    Some(overflow_tip(palette, container(row).clip(true), title, BODY, size as f32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_names_and_ids_never_shift_a_credit_to_another_artist() {
        let names = [Some("First".into()), None, Some("Second".into()), Some("Third".into())];
        let ids = [Some("first-id".into()), Some("unknown-name-id".into()), None, Some("third-id".into())];
        assert_eq!(credits(&names, &ids), [
            Credit { name: "First", id: Some("first-id") },
            Credit { name: "Second", id: None },
            Credit { name: "Third", id: Some("third-id") },
        ]);
    }

    #[test]
    fn a_lone_id_only_links_its_position_and_commas_in_names_are_preserved() {
        let names = [Some("An Artist, Jr.".into()), Some("Other Artist".into())];
        let ids = [Some("  artist-id  ".into())];
        assert_eq!(credits(&names, &ids), [
            Credit { name: "An Artist, Jr.", id: Some("artist-id") },
            Credit { name: "Other Artist", id: None },
        ]);
    }
}
