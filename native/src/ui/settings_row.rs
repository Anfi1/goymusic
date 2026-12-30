use super::*;

const GAP: f32 = 16.0;
const LABEL_MIN_WIDTH: f32 = 224.0;

pub(super) fn responsive_row<'a>(
    label: Element<'a, Message>,
    control: Element<'a, Message>,
) -> Element<'a, Message> {
    Element::new(ResponsiveRow {
        children: [label, control],
        intrinsic_label: false,
    })
}

pub(super) fn intrinsic_row<'a>(
    label: Element<'a, Message>,
    control: Element<'a, Message>,
) -> Element<'a, Message> {
    Element::new(ResponsiveRow {
        children: [label, control],
        intrinsic_label: true,
    })
}

fn wrap(width: f32, label_basis: f32, control_width: f32) -> bool {
    width < control_width + GAP + label_basis
}

fn positions(width: f32, label: Size, control: Size, wrapped: bool) -> (Size, iced::Point, iced::Point) {
    use iced::Point;
    if wrapped {
        let below = label.height + GAP;
        (
            Size::new(width, below + control.height),
            Point::ORIGIN,
            Point::new(0.0, below),
        )
    } else {
        let height = label.height.max(control.height);
        let width = if width.is_finite() {
            width
        } else {
            label.width + GAP + control.width
        };
        (
            Size::new(width, height),
            Point::new(0.0, (height - label.height) * 0.5),
            Point::new(width - control.width, (height - control.height) * 0.5),
        )
    }
}

struct ResponsiveRow<'a> {
    children: [Element<'a, Message>; 2],
    intrinsic_label: bool,
}

impl Widget<Message, Theme, Renderer> for ResponsiveRow<'_> {
    fn size(&self) -> Size<Length> {
        Size::new(Fill, Length::Shrink)
    }

    fn children(&self) -> Vec<Tree> {
        self.children.iter().map(Tree::new).collect()
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(self.children.as_slice());
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let width = limits.max().width;
        let [label, control] = &mut self.children;
        let control =
            control
                .as_widget_mut()
                .layout(&mut tree.children[1], renderer, &limits.loose());
        let control_width = control.size().width;
        let (label, wrapped) = if self.intrinsic_label {
            let measure = layout::Limits::new(Size::ZERO, Size::new(f32::INFINITY, limits.max().height));
            let natural = label.as_widget_mut().layout(&mut tree.children[0], renderer, &measure);
            let wrapped = wrap(width, natural.size().width, control_width);
            let label = if natural.size().width > width {
                label.as_widget_mut().layout(&mut tree.children[0], renderer, &limits.loose())
            } else {
                natural
            };
            (label, wrapped)
        } else {
            let wrapped = wrap(width, LABEL_MIN_WIDTH, control_width);
            let label_width = if wrapped { width } else { width - control_width - GAP };
            let label = label.as_widget_mut().layout(
                &mut tree.children[0],
                renderer,
                &limits.loose().max_width(label_width),
            );
            (label, wrapped)
        };
        let (size, a, b) = positions(width, label.size(), control.size(), wrapped);
        layout::Node::with_children(
            limits.resolve(Fill, Length::Shrink, size),
            vec![label.move_to(a), control.move_to(b)],
        )
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        operation.traverse(&mut |operation| {
            for ((child, state), layout) in self
                .children
                .iter_mut()
                .zip(&mut tree.children)
                .zip(layout.children())
            {
                child
                    .as_widget_mut()
                    .operate(state, layout, renderer, operation);
            }
        });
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
        for ((child, state), layout) in self
            .children
            .iter_mut()
            .zip(&mut tree.children)
            .zip(layout.children())
        {
            child.as_widget_mut().update(
                state, event, layout, cursor, renderer, clipboard, shell, viewport,
            );
            if shell.is_event_captured() {
                break;
            }
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        self.children
            .iter()
            .zip(&tree.children)
            .zip(layout.children())
            .map(|((child, state), layout)| {
                child
                    .as_widget()
                    .mouse_interaction(state, layout, cursor, viewport, renderer)
            })
            .max()
            .unwrap_or_default()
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
        if layout.bounds().intersection(viewport).is_none() {
            return;
        }

        for ((child, state), layout) in self
            .children
            .iter()
            .zip(&tree.children)
            .zip(layout.children())
        {
            child
                .as_widget()
                .draw(state, renderer, theme, style, layout, cursor, viewport);
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: iced::Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        overlay::from_children(
            self.children.as_mut_slice(),
            tree,
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}

#[test]
fn label_basis_and_control_width_determine_wrapping() {
    use iced::Point;
    let label = Size::new(224.0, 40.0);
    let picker = Size::new(180.0, 36.0);
    assert_eq!(
        positions(420.0, label, picker, wrap(420.0, LABEL_MIN_WIDTH, picker.width)),
        (
            Size::new(420.0, 40.0),
            Point::ORIGIN,
            Point::new(240.0, 2.0)
        )
    );
    assert_eq!(
        positions(419.0, label, picker, wrap(419.0, LABEL_MIN_WIDTH, picker.width)),
        (Size::new(419.0, 92.0), Point::ORIGIN, Point::new(0.0, 56.0))
    );
    assert!(!wrap(419.0, LABEL_MIN_WIDTH, 44.0));
    assert_eq!(
        positions(f32::INFINITY, label, picker, false),
        positions(420.0, label, picker, false)
    );
}

#[test]
fn intrinsic_label_wraps_at_its_own_width() {
    use iced::Point;
    let label = Size::new(108.0, 22.0);
    let picker = Size::new(180.0, 37.2);
    let fits = |width| wrap(width, label.width, picker.width);
    assert!(wrap(304.0, LABEL_MIN_WIDTH, picker.width));
    assert!(!fits(304.0));
    assert_eq!(positions(304.0, label, picker, fits(304.0)).2.x, 124.0);
    assert!(fits(303.0));
    assert_eq!(positions(303.0, label, picker, fits(303.0)).2, Point::new(0.0, 38.0));
}
