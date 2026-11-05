//! The warning block an agent's extension draws over the terminal's caret cell: a
//! see-through fill (flat or a top-to-bottom gradient) that can pulse and shake, with
//! small icons on its corners.

use std::{f32::consts::TAU, time::Duration};

use gpui::{
    Animation, AnimationExt as _, AnyElement, App, ElementId, Hsla, SharedString, div,
    linear_color_stop, linear_gradient,
};
use terminal::agent::{AgentCaretMotion, AgentCaretStyle};
use ui::{Tooltip, prelude::*};

use crate::{
    agent_view::{corner_div, pulsing},
    badges::{self, BadgeColor},
};

/// How opaque the fill is, so the character under the caret stays readable.
const FILL_ALPHA: f32 = 0.55;

/// How large the corner marks are.
const MARK_SIZE: f32 = 10.;

/// The block for `style`, filling the box it is laid out in (the caret cell). `id` must
/// be unique per terminal.
pub(crate) fn render_caret_warning(
    style: &AgentCaretStyle,
    id: SharedString,
    cx: &App,
) -> AnyElement {
    let reduce_motion = cx.reduce_motion();
    let to_fill = |color: Option<terminal::agent::AgentColor>, fallback: Hsla| {
        color
            .map_or(fallback, |color| BadgeColor::new(color).to_hsla(cx))
            .opacity(FILL_ALPHA)
    };
    let top = to_fill(style.color, cx.theme().status().warning);
    let fill = div().absolute().top_0().left_0().size_full().rounded_xs();
    let fill = match style.gradient_to {
        Some(bottom) => fill.bg(linear_gradient(
            180.,
            linear_color_stop(top, 0.),
            linear_color_stop(to_fill(Some(bottom), top), 1.),
        )),
        None => fill.bg(top),
    };
    let fill = match style.pulse_ms.filter(|_| !reduce_motion) {
        Some(period) => pulsing(fill, format!("{id}-pulse"), period),
        None => fill.into_any_element(),
    };

    // Marks sit centered on the block's corners.
    let offset = -MARK_SIZE / 2.;
    let marks = style.marks.iter().enumerate().map(|(index, mark)| {
        let color = mark
            .color
            .map_or(Color::Default, |color| BadgeColor::new(color).to_color(cx));
        let mark_element = corner_div(mark.position, offset).child(
            badges::render_icon_source(&mark.icon, IconName::Warning)
                .size(IconSize::Custom(rems_from_px(MARK_SIZE)))
                .color(color),
        );
        match mark.pulse_ms.filter(|_| !reduce_motion) {
            Some(period) => pulsing(mark_element, format!("{id}-mark-{index}"), period),
            None => mark_element.into_any_element(),
        }
    });

    let block = div()
        .id(ElementId::Name(id.clone()))
        .relative()
        .size_full()
        .child(fill)
        .children(marks)
        .when_some(style.tooltip.clone(), |this, tooltip| {
            this.tooltip(Tooltip::text(tooltip))
        });
    match style.motion.filter(|_| !reduce_motion) {
        Some(motion) => shaking(block, motion, format!("{id}-motion")),
        None => block.into_any_element(),
    }
}

/// `element` moved back and forth by up to `distance_px` sideways and two thirds of it
/// up and down, once every `period_ms`. GPUI cannot rotate a box with its children, so
/// `rotate_deg` is not drawn.
fn shaking<E: IntoElement + Styled + 'static>(
    element: E,
    motion: AgentCaretMotion,
    id: String,
) -> AnyElement {
    let distance = motion.distance_px;
    element
        .with_animation(
            ElementId::Name(format!("{id}-{}", motion.period_ms).into()),
            Animation::new(Duration::from_millis(u64::from(motion.period_ms))).repeat(),
            move |element, delta| {
                let phase = delta * TAU;
                // Twice as fast up and down, so the block jitters rather than circles.
                element
                    .left(px(phase.sin() * distance))
                    .top(px((phase * 2.).sin() * distance * 2. / 3.))
            },
        )
        .into_any_element()
}
