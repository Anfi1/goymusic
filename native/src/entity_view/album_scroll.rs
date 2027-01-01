use std::{cell::Cell, rc::Rc};

use iced::advanced::{layout, overlay, renderer, widget::{tree, Tree}, Clipboard, Layout, Shell, Widget};

use super::*;

const HERO_SCROLL_LIMIT: f32 = 260.0;
const COMPACT_HEIGHT: f32 = 64.0;
const COMPACT_ART: f32 = 42.0;

pub(super) fn hero_transform(offset: f32, motion: bool) -> (f32, f32) {
    // Scrollable в Iced округляет перенос списка до целого пикселя.
    // Дробный остаток иначе двигает обложку в обратную сторону между шагами списка.
    let scroll = if motion { offset.round().clamp(0.0, HERO_SCROLL_LIMIT) } else { 0.0 };
    (scroll * 0.5, 1.0 - scroll / HERO_SCROLL_LIMIT)
}

fn show_compact(offset: f32, height: f32) -> bool {
    height > 0.0 && offset > height * 0.75
}

pub(super) fn fade_palette(mut palette: DeckPalette, opacity: f32) -> DeckPalette {
    for color in [&mut palette.text_main, &mut palette.text_sub, &mut palette.text_dim,
        &mut palette.mantle, &mut palette.danger, &mut palette.accent]
    {
        color.a *= opacity;
    }
    palette
}

pub(super) fn shift_hero<'a>(
    content: Element<'a, Message>, shift: f32, opacity: f32, height: Rc<Cell<f32>>, revealing: bool,
) -> Element<'a, Message> {
    Element::new(HeroShift { content, shift: shift.round(), interactive: opacity > 0.0, height, revealing })
}

struct HeroShift<'a> {
    content: Element<'a, Message>,
    shift: f32,
    interactive: bool,
    height: Rc<Cell<f32>>,
    revealing: bool,
}

struct HeroShiftTag;

fn hero_cursor(cursor: mouse::Cursor, clip: Rectangle, interactive: bool) -> mouse::Cursor {
    if interactive && cursor.is_over(clip) { cursor } else { mouse::Cursor::Unavailable }
}

impl Widget<Message, Theme, Renderer> for HeroShift<'_> {
    fn size(&self) -> Size<Length> { self.content.as_widget().size() }
    fn children(&self) -> Vec<Tree> { vec![Tree::new(&self.content)] }
    fn tag(&self) -> tree::Tag { tree::Tag::of::<HeroShiftTag>() }
    fn diff(&self, tree: &mut Tree) { tree.children[0].diff(&self.content); }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        let content = self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits);
        let mut size = content.size();
        if self.revealing {
            size.height = self.height.get();
        } else {
            self.height.set(size.height);
        }
        layout::Node::with_children(size, vec![content.move_to(Point::new(0.0, self.shift))])
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn iced::advanced::widget::Operation) {
        if self.interactive {
            self.content.as_widget_mut().operate(&mut tree.children[0], layout.children().next().unwrap(), renderer, operation);
        }
    }

    fn update(&mut self, tree: &mut Tree, event: &iced::Event, layout: Layout<'_>, cursor: mouse::Cursor,
        renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, Message>, viewport: &Rectangle,
    ) {
        let clip = layout.bounds().intersection(viewport).unwrap_or_default();
        let cursor = hero_cursor(cursor, clip, self.interactive);
        self.content.as_widget_mut().update(&mut tree.children[0], event, layout.children().next().unwrap(),
            cursor, renderer, clipboard, shell, &clip);
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style,
        layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle,
    ) {
        if !self.interactive { return; }
        let Some(clip) = layout.bounds().intersection(viewport) else { return; };
        // Рисование и обработка указателя должны обрезаться по одной границе над первой строкой.
        use iced::advanced::Renderer as _;
        let cursor = hero_cursor(cursor, clip, self.interactive);
        renderer.with_layer(clip, |renderer| {
            self.content.as_widget().draw(&tree.children[0], renderer, theme, style,
                layout.children().next().unwrap(), cursor, &clip);
        });
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor,
        viewport: &Rectangle, renderer: &Renderer,
    ) -> mouse::Interaction {
        let Some(clip) = layout.bounds().intersection(viewport).filter(|clip| self.interactive && cursor.is_over(*clip))
            else { return mouse::Interaction::None; };
        self.content.as_widget().mouse_interaction(&tree.children[0], layout.children().next().unwrap(), cursor, &clip, renderer)
    }

    fn overlay<'b>(&'b mut self, tree: &'b mut Tree, layout: Layout<'b>, renderer: &Renderer,
        viewport: &Rectangle, translation: iced::Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        if !self.interactive { return None; }
        let clip = layout.bounds().intersection(viewport)?;
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout.children().next().unwrap(), renderer, &clip, translation)
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn compact_header<'a>(
    album: &'a AlbumDetail, album_type: String, count: usize, palette: DeckPalette, lang: Language,
    gutter: f32, offset: f32, duration: f32, height: Rc<Cell<f32>>, picture: Option<&'a Picture>,
) -> Element<'a, Message> {
    let artists = album.artists.iter().filter_map(|name| nonempty(name.as_deref())).collect::<Vec<_>>().join(", ");
    let album_duration = nonempty(album.duration.as_deref()).map(|value| localize_duration(value, lang));
    let count = songs_count_label(count, lang);
    let metadata = [Some(artists.as_str()), Some(album_type.as_str()), nonempty(album.year.as_deref()),
        Some(count.as_str()), album_duration.as_deref()].into_iter().flatten().filter(|part| !part.is_empty())
        .collect::<Vec<_>>().join("   ");
    CompactHeader { id: &album.id, title: &album.title, metadata, palette, gutter, offset, duration,
        height, art: CompactArt::Album(picture) }.view()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn liked_header<'a>(
    title: &'a str, count: usize, palette: DeckPalette, lang: Language, gutter: f32,
    offset: f32, duration: f32, height: Rc<Cell<f32>>,
) -> Element<'a, Message> {
    let privacy = match lang { Language::En => "Private", Language::Ru => "Приватная" };
    let metadata = format!("{privacy}   {}", songs_count_label(count, lang));
    CompactHeader { id: "LM", title, metadata, palette, gutter, offset,
        duration, height, art: CompactArt::Liked }.view()
}

enum CompactArt<'a> {
    Album(Option<&'a Picture>),
    Liked,
}

struct CompactHeader<'a> {
    id: &'a str,
    title: &'a str,
    metadata: String,
    palette: DeckPalette,
    gutter: f32,
    offset: f32,
    duration: f32,
    height: Rc<Cell<f32>>,
    art: CompactArt<'a>,
}

impl<'a> CompactHeader<'a> {
    fn visible(&self) -> bool {
        match self.art {
            CompactArt::Album(_) => show_compact(self.offset.round(), self.height.get()),
            CompactArt::Liked => self.offset.round() > 160.0,
        }
    }

    fn view(self) -> Element<'a, Message> {
        canvas::Canvas::new(self).width(Fill).height(COMPACT_HEIGHT).into()
    }
}

#[derive(Default)]
struct CompactMotion {
    id: String,
    reveal: anim::Motion,
}

impl canvas::Program<Message> for CompactHeader<'_> {
    type State = CompactMotion;

    fn update(&self, state: &mut Self::State, event: &iced::Event, bounds: Rectangle, cursor: mouse::Cursor)
        -> Option<canvas::Action<Message>>
    {
        if let iced::Event::Window(iced::window::Event::RedrawRequested(now)) = event {
            let target = f32::from(self.visible());
            if state.id != self.id {
                self.id.clone_into(&mut state.id);
                state.reveal = anim::Motion::at(target);
            }
            return state.reveal.step_with(*now, target, self.duration, anim::route_ease).then(canvas::Action::request_redraw);
        }
        let visible = Rectangle { height: COMPACT_HEIGHT * state.reveal.value, ..bounds };
        let overlaps = match event {
            iced::Event::Mouse(mouse::Event::ButtonPressed(_) | mouse::Event::ButtonReleased(_)) =>
                cursor.is_over(visible),
            iced::Event::Touch(iced::touch::Event::FingerPressed { position, .. }
                | iced::touch::Event::FingerLifted { position, .. }) => visible.contains(*position),
            _ => false,
        };
        (visible.height > 0.0 && overlaps).then(canvas::Action::capture)
    }

    fn draw(&self, state: &Self::State, renderer: &Renderer, _: &Theme, bounds: Rectangle, _: mouse::Cursor) -> Vec<Geometry> {
        let reveal = if state.id == self.id { state.reveal.value }
            else { f32::from(self.visible()) };
        if reveal <= 0.0 { return Vec::new(); }
        let mut frame = Frame::new(renderer, bounds.size());
        let clip = Rectangle::with_size(Size::new(bounds.width, COMPACT_HEIGHT * reveal));
        frame.with_clip(clip, |frame| {
            frame.fill_rectangle(Point::ORIGIN, clip.size(), self.palette.sheet());
            let left = self.gutter;
            let art = Rectangle { x: left, y: (COMPACT_HEIGHT - COMPACT_ART) * 0.5, width: COMPACT_ART, height: COMPACT_ART };
            let origin = Point::new(art.x, art.y);
            match self.art {
                CompactArt::Album(Some(picture)) => frame.draw_image(art, &picture.thumbnail),
                CompactArt::Album(None) =>
                    frame.fill(&Path::rounded_rectangle(origin, art.size(), CARD_RADIUS.into()), self.palette.raised),
                CompactArt::Liked => {
                    let [top, bottom] = liked_cover_colors(1.0);
                    let gradient = canvas::gradient::Linear::new(origin, Point::new(art.x, art.y + art.height))
                        .add_stop(0.0, top).add_stop(1.0, bottom);
                    frame.fill(&Path::rounded_rectangle(origin, art.size(), DECK_RADIUS.into()), gradient);
                    frame.with_save(|f| {
                        let glyph = COMPACT_ART * (80.0 / 153.0);
                        let pad = (COMPACT_ART - glyph) * 0.5;
                        f.translate(iced::Vector::new(art.x + pad, art.y + pad));
                        f.scale(glyph / 24.0);
                        thumbs_up(f, Color::WHITE);
                    });
                }
            }
            let text_x = left + COMPACT_ART + 12.0;
            for (content, y, size, font, color) in [
                (self.title, 9.0, 20.0_f32, MEDIUM, self.palette.text_main),
                (self.metadata.as_str(), 35.0, 14.0, Font::DEFAULT, self.palette.text_sub),
            ] {
                frame.fill_text(canvas::Text {
                    content: content.to_owned(), position: Point::new(text_x, y), size: size.into(), font, color,
                    ..Default::default()
                });
            }
        });
        vec![frame.into_geometry()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hero_parallax_and_opacity_follow_scroll_both_ways() {
        assert_eq!(hero_transform(0.0, true), (0.0, 1.0));
        assert_eq!(hero_transform(130.0, true), (65.0, 0.5));
        assert_eq!(hero_transform(400.0, true), (130.0, 0.0));
        assert_eq!(hero_transform(1.0, true).0, 0.5);
        assert_eq!(hero_transform(150.0, false), (0.0, 1.0));
    }

    #[test]
    fn parallax_stays_still_between_scroll_pixels_and_never_reverses() {
        let mut previous = (0.0, 0.0, 1.0);
        for tick in 0..=27000 {
            let raw = tick as f32 / 100.0;
            let (shift, alpha) = hero_transform(raw, true);
            let list = raw.round();
            let top = shift.round() - list;
            assert!(top <= previous.1 && alpha <= previous.2);
            if list == previous.0 {
                assert_eq!((top, alpha), (previous.1, previous.2));
            }
            previous = (list, top, alpha);
        }
        assert_eq!(hero_transform(59.61, true), hero_transform(60.23, true));
    }

    #[test]
    fn hidden_part_of_header_cannot_hover_over_first_track() {
        let clip = Rectangle { x: 176.0, y: 32.0, width: 600.0, height: 150.0 };
        let above = mouse::Cursor::Available(Point::new(401.0, 181.0));
        let below = mouse::Cursor::Available(Point::new(401.0, 183.0));
        assert_eq!(hero_cursor(above, clip, true).position(), above.position());
        assert_eq!(hero_cursor(below, clip, true).position(), None);
        assert_eq!(hero_cursor(above, clip, false).position(), None);
    }

    #[test]
    fn compact_title_follows_measured_hero_threshold() {
        assert!(!show_compact(150.0, 200.0));
        assert!(show_compact(151.0, 200.0));
        assert!(!show_compact(151.0, 220.0));
        assert!(!show_compact(0.0, 200.0));
    }
}
