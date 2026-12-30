use super::*;
use iced::widget::column;

pub(super) fn back<'a>(palette: DeckPalette, lang: Language) -> Element<'a, Message> {
    sheet_back(palette, lang, Icon::ChevronLeft)
}

fn sheet_back<'a>(palette: DeckPalette, lang: Language, icon: Icon) -> Element<'a, Message> {
    let action = Message::Page(PageAction::Back);
    let control = button(glyph(icon, Ink::Custom(palette.text_main), 22.0))
        .padding(11)
        .on_press(action.clone())
        .style(move |_, status| {
            let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
            let fill = if hovered { palette.row_highlight(false) } else { palette.scrim_panel().scale_alpha(0.7) };
            button::Style {
                background: Some(fill.into()),
                border: border::rounded(22),
                ..Default::default()
            }
        });
    let control = focus_button::wrap(control, focus_button::back_id(), action, palette.text_main.scale_alpha(0.30), 22.0);
    crate::ui::tip(palette, control, tr(lang, "window.back"))
}

fn likes<'a>(p: DeckPalette, lang: Language, active: bool) -> Element<'a, Message> {
    let color = if active { p.danger } else { p.text_dim };
    let icon = if active { Icon::HeartSolid } else { Icon::HeartOutline };
    let label = row![
        glyph(icon, Ink::Custom(color), 15.0),
        text(tr(lang, "artist.likes_only")).font(MEDIUM).size(13).wrapping(text::Wrapping::None),
    ].align_y(Alignment::Center).spacing(7);
    let control = button(label).padding([7, 14])
        .on_press(Message::ToggleArtistLikes)
        .style(move |_, state| {
            let over = matches!(state, button::Status::Hovered | button::Status::Pressed);
            let (fill, edge, ink) = if active {
                (p.danger.scale_alpha(0.15), p.danger.scale_alpha(0.4), p.danger)
            } else if over {
                (p.row_highlight(false), p.border_subtle, p.text_main)
            } else {
                (p.scrim_panel(), p.border_subtle, p.text_dim)
            };
            button::Style {
                background: Some(fill.into()),
                border: border::rounded(9).width(1).color(edge),
                text_color: ink,
                shadow: if active {
                    iced::Shadow { color: p.danger.scale_alpha(0.25), blur_radius: 12.0, ..Default::default() }
                } else { Default::default() },
                ..Default::default()
            }
        });
    focus_button::wrap(control, iced::widget::Id::new("artist-sheet-likes"),
        Message::ToggleArtistLikes, p.accent, 9.0)
}

pub(super) fn heading<'a>(
    page: TrackPage<'a>, len: usize, initial: bool, ctx: RenderCtx<'a, '_>, portrait: Option<&'a Picture>,
) -> Element<'a, Message> {
    let (p, lang, phase) = (ctx.palette, ctx.lang, ctx.anim_phase);
    let title = tr(lang, "artist.all_songs");
    let n = title.chars().count().max(2) - 1;
    let spans = title.chars().enumerate().map(|(i, ch)| {
        text::Span::new(ch.to_string()).font(STRONG)
            .color(anim::blend(p.text_main, p.accent, i as f32 / n as f32))
    }).collect::<Vec<text::Span<'_, (), Font>>>();
    let title = iced::widget::rich_text(spans).size(20).wrapping(text::Wrapping::None);
    let count = if initial { tr(lang, "artist.loading").to_owned() } else { track_count_label(len, lang) };
    let count_width = count_badge_width(&count, initial);
    let details = responsive(move |size| {
        let mut info = Row::new().align_y(Alignment::Center).spacing(12).height(Fill);
        if let Some(pic) = portrait {
            let avatar = image(&pic.thumbnail).width(28).height(28).content_fit(ContentFit::Cover).border_radius(14);
            info = info.push(container(avatar).padding(2).style(move |_| container::Style {
                border: border::rounded(16).color(p.accent).width(2),
                ..Default::default()
            }));
        }
        let max_name = name_width(size.width, portrait.is_some(), count_width);
        let name = ellipsized(page.title, 14.0, Some(MEDIUM), Some(p.text_sub));
        let name = container(name).max_width(max_name).clip(true);
        info = info.push(crate::ui::overflow_tip(p, name, page.title, MEDIUM, 14.0));
        let mut value = Row::new().align_y(Alignment::Center).spacing(6);
        if initial {
            value = value.push(anim::spinner(12.0, p.text_dim, phase));
        }
        value = value.push(text(count.clone()).size(13).color(p.text_dim).wrapping(text::Wrapping::None)
            .shaping(text::Shaping::Advanced));
        info.push(container(value).padding([4, 12]).style(move |_| container::Style {
            background: Some(p.scrim_panel().into()),
            border: border::rounded(9),
            ..Default::default()
        })).into()
    });
    let header = row![
        row![title, details].spacing(16).width(Fill).height(Fill).align_y(Alignment::Center),
        likes(p, lang, page.likes_only),
        sheet_back(p, lang, Icon::ChevronDown),
    ].spacing(4).align_y(Alignment::Center).height(66).width(Fill)
        .padding(iced::Padding { left: 24.0, right: 16.0, ..Default::default() });
    column![header, rule(p)].into()
}

fn count_badge_width(count: &str, loading: bool) -> f32 {
    use iced::advanced::text::Paragraph as _;
    let label = crate::ui::fitted_label(count, Font::DEFAULT, 13.0, f32::INFINITY, Default::default());
    label.min_width().ceil() + 24.0 + if loading { 18.0 } else { 0.0 }
}

fn name_width(details_width: f32, portrait: bool, count_width: f32) -> f32 {
    let portrait_slot = if portrait { 32.0 + 12.0 } else { 0.0 };
    (details_width - portrait_slot - 12.0 - count_width).max(0.0)
}

fn rule<'a>(p: DeckPalette) -> Element<'a, Message> {
    container(Space::new().height(1)).width(Fill)
        .style(move |_| container::Style { background: Some(p.border_subtle.into()), ..Default::default() }).into()
}

pub(super) fn labels<'a>(p: DeckPalette, lang: Language) -> Element<'a, Message> {
    let ink = p.text_main.scale_alpha(0.5);
    let label = move |name: &'static str| {
        let letters = name.to_uppercase().chars().map(|ch| ch.to_string()).collect::<Vec<_>>().join("\u{200a}");
        text(letters).size(11).font(MEDIUM).color(ink).wrapping(text::Wrapping::None)
    };
    let labels = responsive(move |size| {
        row![
            container(label("#")).center_x(40),
            container(label(tr(lang, "collection.sort_title"))).padding([0, 12]).width(Fill).clip(true),
            container(label(tr(lang, "history.col_album"))).padding([0, 12]).width(size.width * 0.25).clip(true),
            container(glyph(Icon::Clock, Ink::Custom(ink), 14.0)).align_right(112).padding([0, 24]),
        ].height(36).align_y(Alignment::Center).into()
    }).height(36);
    container(column![labels, rule(p)]).style(move |_| container::Style {
        background: Some(p.sheet().into()), ..Default::default()
    }).into()
}

pub(super) fn no_likes<'a>(p: DeckPalette, lang: Language) -> Element<'a, Message> {
    container(column![
        glyph(Icon::HeartOutline, Ink::Custom(p.danger.scale_alpha(0.6)), 54.0),
        text(tr(lang, "artist.likes_empty")).size(18).font(STRONG).color(p.text_main),
        text(tr(lang, "artist.likes_hint")).size(14).color(p.text_sub),
    ].spacing(10).align_x(Alignment::Center)).center(Fill).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::advanced::text::Paragraph as _;

    #[test]
    fn narrow_all_songs_header_reserves_the_count_and_fits_the_artist_name() {
        let count = count_badge_width("100 tracks", false);
        let narrow = name_width(296.0, true, count);
        let wide = name_width(700.0, true, count);
        let artist = "BRΝ1NG BRAIN SOUND INDUSTRIES";
        let measured = |width| crate::ui::fitted_label(artist, MEDIUM, 14.0, width, Default::default()).min_width();
        assert!(measured(f32::INFINITY) > narrow);
        assert!(measured(narrow) <= narrow);
        assert_eq!(measured(wide), measured(f32::INFINITY));
        assert_eq!(narrow + 32.0 + 2.0 * 12.0 + count, 296.0);
        assert_eq!(name_width(100.0, true, count), 0.0);
        assert_eq!(name_width(296.0, true, count_badge_width("100 tracks", true)), narrow - 18.0);
    }
}
