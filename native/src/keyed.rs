use std::collections::HashMap;
use std::hash::Hash;
use iced::advanced::{layout, overlay, renderer, widget::{tree, Operation, Tree}, Clipboard, Layout, Shell, Widget};
use iced::widget::{Column, Row};
use iced::{mouse, Element, Fill, Rectangle, Renderer, Size, Theme};

pub fn row<'a, K: Clone + Eq + Hash + 'static, M: 'a>(keys: Vec<K>, row: Row<'a, M>) -> Element<'a, M> {
    Element::new(Keyed { keys, body: row })
}

pub fn column<'a, K: Clone + Eq + Hash + 'static, M: 'a>(items: Vec<(K, Element<'a, M>)>) -> Element<'a, M> {
    let (keys, children) = items.into_iter().unzip();
    Element::new(Keyed { keys, body: Column::from_vec(children).width(Fill) })
}

pub fn reset_on<'a, K: Clone + Eq + Hash + 'static, M: 'a>(key: K, content: Element<'a, M>) -> Element<'a, M> {
    Element::new(Keyed {
        keys: vec![key],
        body: Column::from_vec(vec![content]).width(Fill).height(Fill),
    })
}

struct Keyed<K, C> {
    keys: Vec<K>,
    body: C,
}

impl<K: Clone + Eq + Hash + 'static, C: Widget<Message, Theme, Renderer>, Message>
    Widget<Message, Theme, Renderer> for Keyed<K, C> {
    fn tag(&self) -> tree::Tag { tree::Tag::of::<Vec<K>>() }
    fn state(&self) -> tree::State { tree::State::new(self.keys.clone()) }
    fn children(&self) -> Vec<Tree> { self.body.children() }

    fn diff(&self, tree: &mut Tree) {
        // При сдвиге окна на место строки может прийти отступ или заголовок.
        // Сопоставляем деревья по ключу до штатной проверки типа виджета в Row/Column.
        let previous_keys = tree.state.downcast_mut::<Vec<K>>();
        if *previous_keys != self.keys {
            let mut previous: HashMap<_, _> = previous_keys.drain(..)
                .zip(std::mem::take(&mut tree.children)).collect();
            tree.children = self.keys.iter().map(|key| previous.remove(key).unwrap_or_else(Tree::empty)).collect();
            previous_keys.clone_from(&self.keys);
        }
        self.body.diff(tree);
    }

    fn size(&self) -> Size<iced::Length> { self.body.size() }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        self.body.layout(tree, renderer, limits)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        self.body.operate(tree, layout, renderer, operation);
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style,
        layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle,
    ) {
        self.body.draw(tree, renderer, theme, style, layout, cursor, viewport);
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor,
        viewport: &Rectangle, renderer: &Renderer,
    ) -> mouse::Interaction {
        self.body.mouse_interaction(tree, layout, cursor, viewport, renderer)
    }

    fn update(&mut self, tree: &mut Tree, event: &iced::Event, layout: Layout<'_>, cursor: mouse::Cursor,
        renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, Message>, viewport: &Rectangle,
    ) {
        self.body.update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn overlay<'b>(&'b mut self, tree: &'b mut Tree, layout: Layout<'b>, renderer: &Renderer,
        viewport: &Rectangle, translation: iced::Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        self.body.overlay(tree, layout, renderer, viewport, translation)
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use iced::Length;
    use iced::widget::{button, container, text, Space};

    fn assert_same_tags(actual: &Tree, expected: &Tree) {
        assert_eq!(actual.tag, expected.tag);
        assert_eq!(actual.children.len(), expected.children.len());
        for (actual, expected) in actual.children.iter().zip(&expected.children) {
            assert_same_tags(actual, expected);
        }
    }

    struct PressProbe;

    impl Widget<(), Theme, Renderer> for PressProbe {
        fn tag(&self) -> tree::Tag { tree::Tag::of::<Self>() }
        fn state(&self) -> tree::State { tree::State::new(false) }
        fn size(&self) -> Size<Length> { Size::new(Length::Shrink, Length::Shrink) }
        fn layout(&mut self, _: &mut Tree, _: &Renderer, _: &layout::Limits) -> layout::Node {
            layout::Node::new(Size::ZERO)
        }
        fn draw(&self, _: &Tree, _: &mut Renderer, _: &Theme, _: &renderer::Style,
            _: Layout<'_>, _: mouse::Cursor, _: &Rectangle,
        ) {}
    }

    #[test]
    fn scrolling_through_mixed_rows_and_spacers_keeps_matching_widget_state() {
        let list = |offset: usize| {
            let mut rows: Vec<(usize, Element<'static, ()>)> = vec![];
            if offset > 0 { rows.push((0, Space::new().height(80).into())); }
            for i in offset + 1..offset + 7 {
                let item: Element<'_, ()> = if i % 4 == 0 { text("day").into() }
                    else { button("song").on_press(()).into() };
                rows.push((i, item));
            }
            rows.push((100, Space::new().height(120).into()));
            column(rows)
        };
        let mut tree = Tree::new(&list(0));
        for offset in [1, 2, 4, 33, 24, 3, 0] {
            let next = list(offset);
            tree.diff(&next);
            assert_same_tags(&tree, &Tree::new(&next));
        }
    }

    #[test]
    fn pressed_state_follows_the_original_item_through_stateless_wrappers() {
        let list = |keys: &[u32]| column(keys.iter().map(|&key| {
            let probe = Element::new(PressProbe);
            (key, container(iced::widget::column![probe]).into())
        }).collect());
        let mut tree = Tree::new(&list(&[1, 2, 3]));
        *tree.children[1].children[0].state.downcast_mut::<bool>() = true;

        let shifted = list(&[2, 3, 4]);
        tree.diff(&shifted);
        assert_same_tags(&tree, &Tree::new(&shifted));
        assert!(*tree.children[0].children[0].state.downcast_ref::<bool>());
        assert!(!*tree.children[1].children[0].state.downcast_ref::<bool>());

        let replaced = list(&[9, 3, 4]);
        tree.diff(&replaced);
        assert_same_tags(&tree, &Tree::new(&replaced));
        assert!(!*tree.children[0].children[0].state.downcast_ref::<bool>());
    }
}
