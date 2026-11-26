//! The thin bar under a terminal tab that shows the progress its program reports (`OSC 9;4`).

use std::time::Duration;

use gpui::{Animation, AnimationExt as _, Hsla, relative};
use terminal::progress::{ProgressState, TerminalProgress};
use ui::prelude::*;

const BAR_HEIGHT: Pixels = px(2.);
/// Share of the track the moving segment covers while the percent is unknown.
const INDETERMINATE_WIDTH: f32 = 0.3;
const INDETERMINATE_PERIOD: Duration = Duration::from_millis(1400);

/// A bar along the bottom edge of the tab content, which must be `relative`.
pub(crate) fn tab_progress_bar(progress: TerminalProgress, cx: &App) -> AnyElement {
    let colors = cx.theme().colors();
    let status = cx.theme().status();
    let color: Hsla = match progress.state {
        ProgressState::Normal | ProgressState::Indeterminate => colors.text_accent,
        ProgressState::Error => status.error,
        ProgressState::Paused => status.warning,
    };
    let track = div()
        .absolute()
        .left_0()
        .right_0()
        .bottom(-BAR_HEIGHT)
        .h(BAR_HEIGHT)
        .rounded_full()
        .overflow_hidden()
        .bg(colors.border_variant);
    let fill = div().absolute().top_0().h_full().rounded_full().bg(color);

    match (progress.state, progress.percent) {
        (ProgressState::Indeterminate, _) => track
            .child(fill.w(relative(INDETERMINATE_WIDTH)).with_animation(
                "terminal-tab-progress",
                Animation::new(INDETERMINATE_PERIOD).repeat(),
                |fill, delta| fill.left(relative(delta * (1. - INDETERMINATE_WIDTH))),
            ))
            .into_any_element(),
        (_, percent) => {
            // An error or a pause without a percent fills the bar, so its colour still shows.
            let share = percent.map_or(1., |percent| f32::from(percent) / 100.);
            track
                .child(fill.left_0().w(relative(share)))
                .into_any_element()
        }
    }
}
