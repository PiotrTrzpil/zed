//! Draws the views an agent's extension returns for slots of the terminal UI, and the
//! status marks (dots, pills, spinners) they share with the agent icon's overlays.

use std::{cell::Cell, rc::Rc, sync::Arc, time::Duration};

use collections::HashMap;

use gpui::{
    Animation, AnimationExt as _, AnyElement, App, Bounds, Div, ElementId, FontWeight, Hsla,
    Pixels, Point, SharedString, Styled, Window, canvas, div, pulsating_between,
};
use terminal::agent::{
    AgentIconOverlayPosition, AgentViewAlign, AgentViewKind, AgentViewLayout, AgentViewNode,
    AgentViewSlot, AgentViewTextSize,
};
use ui::{CircularProgress, CommonAnimationExt, Tooltip, prelude::*};

use crate::badges::{self, BadgeColor};

/// Runs a node's action: its id, where it was clicked in the window and the bounds of the
/// clicked node.
pub(crate) type ViewActionHandler =
    Rc<dyn Fn(SharedString, Point<Pixels>, Bounds<Pixels>, &mut Window, &mut App)>;

/// A round status dot of `size` pixels, styled onto `base`.
pub(crate) fn status_dot(base: Div, size: f32, color: Hsla) -> Div {
    base.size(px(size)).rounded_full().bg(color)
}

/// A status dot with a check inside, drawn in `on_color`.
pub(crate) fn status_check_dot(base: Div, size: f32, color: Hsla, on_color: Hsla) -> Div {
    let check_size = (size - 4.).max(6.);
    status_dot(base, size, color)
        .flex()
        .items_center()
        .justify_center()
        .child(
            Icon::new(IconName::Check)
                .size(IconSize::Custom(rems_from_px(check_size)))
                .color(Color::Custom(on_color)),
        )
}

/// A rounded pill holding a short count or label in `on_color`, styled onto `base`.
pub(crate) fn status_pill(base: Div, text: SharedString, color: Hsla, on_color: Hsla) -> Div {
    base.h(px(14.))
        .min_w(px(14.))
        .px(px(2.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(color)
        .text_size(px(9.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(on_color)
        .child(text)
}

/// A turning ring of `size` pixels.
pub(crate) fn status_spinner(
    size: f32,
    color: Color,
    id: impl Into<ElementId>,
) -> impl IntoElement {
    Icon::new(IconName::LoadCircle)
        .size(IconSize::Custom(rems_from_px(size)))
        .color(color)
        .with_keyed_rotate_animation(id, 12)
}

/// `element` fading in and out every `period` milliseconds.
pub(crate) fn pulsing<E: IntoElement + Styled + 'static>(
    element: E,
    id: impl Into<SharedString>,
    period: u32,
) -> AnyElement {
    let id: SharedString = id.into();
    element
        .with_animation(
            ElementId::Name(format!("{id}-{period}").into()),
            Animation::new(Duration::from_millis(u64::from(period)))
                .repeat()
                .with_easing(pulsating_between(0.5, 1.)),
            |element, opacity| element.opacity(opacity),
        )
        .into_any_element()
}

/// Shows `element` for the first half of each `period` and hides it for the second.
pub(crate) fn blinking<E: IntoElement + Styled + 'static>(
    element: E,
    id: impl Into<SharedString>,
    period: u32,
) -> AnyElement {
    let id: SharedString = id.into();
    element
        .with_animation(
            ElementId::Name(format!("{id}-{period}").into()),
            Animation::new(Duration::from_millis(u64::from(period))).repeat(),
            |element, progress| element.opacity(if progress < 0.5 { 1. } else { 0. }),
        )
        .into_any_element()
}

/// An absolutely placed box `offset` pixels past this corner of its parent, or past the
/// middle of this edge (a strip along the edge that centers what it holds).
pub(crate) fn corner_div(position: AgentIconOverlayPosition, offset: f32) -> Div {
    placed_div(position, offset, offset)
}

/// [`corner_div`] for an overlay on an agent's icon, which never hangs past the icon's
/// left edge: the tab clips there, as the icon sits at its very left. A ring around the
/// icon keeps [`corner_div`], since moving it would put it off-center.
pub(crate) fn icon_overlay_div(position: AgentIconOverlayPosition, offset: f32) -> Div {
    let left_side = matches!(
        position,
        AgentIconOverlayPosition::TopLeft
            | AgentIconOverlayPosition::BottomLeft
            | AgentIconOverlayPosition::Left
    );
    let x = if left_side { offset.max(0.) } else { offset };
    placed_div(position, x, offset)
}

/// An absolutely placed box `x` pixels past its parent's side and `y` past its top or
/// bottom, at `position`.
fn placed_div(position: AgentIconOverlayPosition, x: f32, y: f32) -> Div {
    let base = div().absolute();
    let across = |div: Div| div.top_0().bottom_0().flex().items_center();
    let along = |div: Div| div.left_0().right_0().flex().justify_center();
    match position {
        AgentIconOverlayPosition::TopLeft => base.top(px(y)).left(px(x)),
        AgentIconOverlayPosition::TopRight => base.top(px(y)).right(px(x)),
        AgentIconOverlayPosition::BottomLeft => base.bottom(px(y)).left(px(x)),
        AgentIconOverlayPosition::BottomRight => base.bottom(px(y)).right(px(x)),
        AgentIconOverlayPosition::Top => along(base.top(px(y))),
        AgentIconOverlayPosition::Bottom => along(base.bottom(px(y))),
        AgentIconOverlayPosition::Right => across(base.right(px(x))),
        AgentIconOverlayPosition::Left => across(base.left(px(x))),
    }
}

/// An invisible layer over its (relative) parent that reports the parent's width each
/// time it is laid out.
pub(crate) fn width_probe(
    on_width: impl Fn(Pixels, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    canvas(
        move |bounds, window, cx| on_width(bounds.size.width, window, cx),
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Axis {
    Row,
    Column,
}

/// Turns a sanitized view into elements. `id` keys the nodes' element ids and must be
/// unique per terminal and slot; without `on_action` nodes are not clickable.
/// The views of an agent's slots, which a node's `tooltip_view` shows as a card.
pub(crate) type AgentViews = HashMap<AgentViewSlot, Arc<[AgentViewNode]>>;

/// How wide a hover card grows, in rems.
pub(crate) const VIEW_CARD_MAX_WIDTH_REMS: f32 = 24.;

/// The frame of a hover card: the tab's peek, and the views a node's `tooltip_view`
/// names.
pub(crate) fn view_card() -> Div {
    v_flex()
        .max_w(rems(VIEW_CARD_MAX_WIDTH_REMS))
        .gap_1p5()
        .py_0p5()
}

/// Draws `nodes`; a node whose `tooltip_view` names a slot in `cards` shows that view as
/// its hover card.
pub(crate) fn render_agent_view(
    nodes: &[AgentViewNode],
    id: SharedString,
    on_action: Option<ViewActionHandler>,
    cards: Option<&AgentViews>,
    cx: &App,
) -> AnyElement {
    let mut children = vec![Vec::new(); nodes.len()];
    let mut roots = Vec::new();
    for (index, node) in nodes.iter().enumerate() {
        match node.parent {
            Some(parent) => children[parent].push(index),
            None => roots.push(index),
        }
    }
    let renderer = ViewRenderer {
        nodes,
        children,
        id,
        on_action,
        cards,
    };
    renderer
        .container(h_flex().min_w_0(), &roots, None, Axis::Row, cx)
        .into_any_element()
}

struct ViewRenderer<'a> {
    nodes: &'a [AgentViewNode],
    children: Vec<Vec<usize>>,
    id: SharedString,
    on_action: Option<ViewActionHandler>,
    cards: Option<&'a AgentViews>,
}

impl ViewRenderer<'_> {
    /// `base` holding `children` laid out along `axis`, its overlays taken out of the
    /// flow and drawn on its corners.
    fn container(
        &self,
        base: Div,
        children: &[usize],
        layout: Option<&AgentViewLayout>,
        axis: Axis,
        cx: &App,
    ) -> Div {
        let (overlays, flow): (Vec<usize>, Vec<usize>) = children
            .iter()
            .partition(|&&child| matches!(self.nodes[child].kind, AgentViewKind::Overlay(_)));
        base.when_some(layout, |this, layout| {
            this.gap(px(f32::from(layout.gap)))
                .map(|this| match layout.align {
                    AgentViewAlign::Start => this.justify_start(),
                    AgentViewAlign::Center => this.justify_center(),
                    AgentViewAlign::End => this.justify_end(),
                    AgentViewAlign::Between => this.justify_between(),
                })
                .when(layout.wrap, |this| this.flex_wrap())
        })
        .when(!overlays.is_empty(), |this| this.relative())
        .children(flow.into_iter().map(|child| self.node(child, axis, cx)))
        .children(overlays.into_iter().map(|child| self.node(child, axis, cx)))
    }

    fn node(&self, index: usize, axis: Axis, cx: &App) -> AnyElement {
        let node = &self.nodes[index];
        let children = &self.children[index];
        let color = node.color.map(BadgeColor::new);
        let colors = cx.theme().colors();
        let status = cx.theme().status();
        let on_dot = colors.editor_background;
        let element = match &node.kind {
            AgentViewKind::Row(layout) => self
                .container(h_flex().min_w_0(), children, Some(layout), Axis::Row, cx)
                .when(
                    axis == Axis::Row && layout.align == AgentViewAlign::Between,
                    |this| this.flex_1(),
                ),
            AgentViewKind::Column(layout) => self
                .container(v_flex().min_w_0(), children, Some(layout), Axis::Column, cx)
                .when(
                    axis == Axis::Row && layout.align == AgentViewAlign::Between,
                    |this| this.flex_1(),
                ),
            AgentViewKind::Text(text) => {
                let label = Label::new(text.text.clone())
                    .size(match text.size {
                        AgentViewTextSize::XSmall => LabelSize::XSmall,
                        AgentViewTextSize::Small => LabelSize::Small,
                        AgentViewTextSize::Default => LabelSize::Default,
                    })
                    .color(color.map_or(Color::Default, |color| color.to_color(cx)))
                    .when(text.bold, |this| this.weight(FontWeight::SEMIBOLD));
                if text.truncate {
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .child(label.single_line().truncate())
                } else {
                    div().flex_none().child(label)
                }
            }
            AgentViewKind::Icon(source) => div().flex_none().child(
                badges::render_icon_source(source, IconName::LucideTag)
                    .color(color.map_or(Color::Default, |color| color.to_color(cx))),
            ),
            AgentViewKind::Pill(text) => status_pill(
                div().flex_none(),
                text.clone(),
                color.map_or(status.info, |color| color.to_hsla(cx)),
                on_dot,
            ),
            AgentViewKind::Dot(size) => status_dot(
                div().flex_none(),
                *size,
                color.map_or(colors.icon_muted, |color| color.to_hsla(cx)),
            ),
            AgentViewKind::Meter(percent) => div()
                .flex_none()
                .h(px(3.))
                .map(|this| match axis {
                    Axis::Row => this.w(px(48.)),
                    Axis::Column => this.w_full(),
                })
                .rounded_sm()
                .bg(colors.element_background)
                .child(
                    div()
                        .h_full()
                        .rounded_sm()
                        .bg(color.map_or(colors.text_accent, |color| color.to_hsla(cx)))
                        .w(relative(f32::from(*percent) / 100.)),
                ),
            AgentViewKind::Spinner(size) => div().flex_none().child(status_spinner(
                *size,
                color.map_or(Color::Info, |color| color.to_color(cx)),
                ElementId::Name(format!("{}-spinner-{index}", self.id).into()),
            )),
            AgentViewKind::Divider => match axis {
                Axis::Row => div().flex_none().w(px(1.)).h(px(12.)),
                Axis::Column => div().flex_none().h(px(1.)).w_full(),
            }
            .bg(color.map_or(colors.border_variant, |color| color.to_hsla(cx))),
            AgentViewKind::Ring { percent, size } => {
                let size = px(*size);
                self.container(
                    div()
                        .flex_none()
                        .relative()
                        .size(size)
                        .flex()
                        .items_center()
                        .justify_center(),
                    children,
                    None,
                    Axis::Row,
                    cx,
                )
                .child(
                    div().absolute().top_0().left_0().child(
                        CircularProgress::new(f32::from(*percent), 100., size, cx)
                            .stroke_width(px(1.5))
                            .bg_color(colors.border_variant)
                            .progress_color(
                                color.map_or(colors.text_accent, |color| color.to_hsla(cx)),
                            ),
                    ),
                )
            }
            AgentViewKind::Overlay(position) => {
                // Rings sit a little further out, as the icon overlays draw them.
                let ring = !children.is_empty()
                    && children
                        .iter()
                        .all(|&child| matches!(self.nodes[child].kind, AgentViewKind::Spinner(_)));
                let base = if ring {
                    corner_div(*position, -4.)
                } else {
                    icon_overlay_div(*position, -2.)
                };
                self.container(base.flex(), children, None, Axis::Row, cx)
            }
        };
        self.interactive(index, node, element, cx)
    }

    /// Adds the node's tooltip, click action and pulse.
    fn interactive(
        &self,
        index: usize,
        node: &AgentViewNode,
        element: Div,
        cx: &App,
    ) -> AnyElement {
        let pulse_id = format!("{}-pulse-{index}", self.id);
        let action = node.action.clone().zip(self.on_action.clone());
        let card = node
            .tooltip_view
            .and_then(|slot| Some((slot, self.cards?.get(&slot)?.clone())));
        if card.is_none() && node.tooltip.is_none() && action.is_none() {
            return match node.pulse_ms {
                Some(period) => pulsing(element, pulse_id, period),
                None => element.into_any_element(),
            };
        }
        let hover = cx.theme().colors().ghost_element_hover;
        let element = element
            .id(ElementId::Name(format!("{}-{index}", self.id).into()))
            .map(|this| match (card, node.tooltip.clone()) {
                (Some((slot, nodes)), _) => {
                    let id: SharedString = format!("{}-card-{slot:?}", self.id).into();
                    this.tooltip(Tooltip::element(move |_, cx| {
                        view_card()
                            .child(render_agent_view(&nodes, id.clone(), None, None, cx))
                            .into_any_element()
                    }))
                }
                (None, Some(tooltip)) => this.tooltip(Tooltip::text(tooltip)),
                (None, None) => this,
            })
            .when_some(action, |this, (action, on_action)| {
                let node_bounds = Rc::new(Cell::new(Bounds::default()));
                let probe_bounds = node_bounds.clone();
                this.cursor_pointer()
                    .rounded_sm()
                    .hover(move |style| style.bg(hover))
                    .relative()
                    .child(
                        canvas(
                            move |bounds, _, _| probe_bounds.set(bounds),
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                    )
                    .on_click(move |event, window, cx| {
                        cx.stop_propagation();
                        on_action(
                            action.clone(),
                            event.position(),
                            node_bounds.get(),
                            window,
                            cx,
                        );
                    })
            });
        match node.pulse_ms {
            Some(period) => pulsing(element, pulse_id, period),
            None => element.into_any_element(),
        }
    }
}
