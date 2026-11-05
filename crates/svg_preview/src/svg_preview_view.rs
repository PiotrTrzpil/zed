use std::mem;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use editor::file_preview::{self, FilePreview, PreviewedBuffer};
use file_icons::FileIcons;
use gpui::{
    AnyElement, App, Bounds, Context, Entity, EntityId, EventEmitter, FocusHandle, Focusable,
    IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement, ParsedSvg, PinchEvent,
    Pixels, Point, Render, RenderImage, SMOOTH_SVG_SCALE_FACTOR, ScrollDelta, ScrollEvent, Size,
    Styled, Subscription, Task, WeakEntity, Window, canvas, div, img, point, px,
};
use language::{Buffer, BufferEvent};
use multi_buffer::MultiBuffer;
use project::{Project, ProjectPath};
use ui::{Tooltip, prelude::*};
use workspace::item::{Item, ItemBufferKind};
use workspace::notifications::NotifyResultExt;
use workspace::{Pane, Workspace};
use zed_actions::preview::OpenSource;

use crate::{OpenFollowingPreview, OpenPreview, OpenPreviewToTheSide};

const MIN_ZOOM: f32 = 0.05;
const MAX_ZOOM: f32 = 64.0;
const SCROLL_LINE_MULTIPLIER: f32 = 20.0;
/// Zoom changes by a factor of `e^(ZOOM_PER_PIXEL * scrolled_pixels)`, so zooming in and back out
/// by the same distance returns to the same zoom.
const ZOOM_PER_PIXEL: f32 = 0.01;
/// Re-rasterizing on every scroll event of a gesture would be wasted work, so the sharp raster is
/// produced once the zoom has settled; until then the previous raster is stretched.
const RERASTERIZE_DELAY: Duration = Duration::from_millis(120);
/// Mirrors the cap in gpui's SVG rasterizer, which logs a warning for every larger request.
const MAX_RASTER_SIZE: f32 = 8192.0;

pub struct SvgPreviewView {
    focus_handle: FocusHandle,
    buffer: Option<Entity<Buffer>>,
    /// Set when the preview was opened for a path, so the pane treats it as that file's item.
    previewed_buffer: Option<Entity<PreviewedBuffer<Self>>>,
    parsed_svg: Option<Arc<ParsedSvg>>,
    current_svg: Option<Result<Arc<RenderImage>, SharedString>>,
    /// `None` fits the SVG to the view, following resizes, until the user zooms.
    zoom: Option<f32>,
    pan_offset: Point<Pixels>,
    drag_position: Option<Point<Pixels>>,
    container_bounds: Option<Bounds<Pixels>>,
    /// The zoom of the latest requested raster, whether it has finished or not.
    raster_zoom: Option<f32>,
    _refresh: Task<()>,
    _rasterize: Task<()>,
    _buffer_subscription: Option<Subscription>,
    _workspace_subscription: Option<Subscription>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SvgPreviewMode {
    /// The preview will always show the contents of the provided editor.
    Default,
    /// The preview will "follow" the last active editor of an SVG file.
    Follow,
}

impl SvgPreviewView {
    pub fn new(
        mode: SvgPreviewMode,
        active_buffer: Entity<MultiBuffer>,
        workspace_handle: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Entity<Self> {
        cx.new(|cx| {
            let followed_workspace = if mode == SvgPreviewMode::Follow {
                workspace_handle.upgrade()
            } else {
                None
            };
            let buffer = active_buffer.read(cx).as_singleton();
            Self::build(buffer, followed_workspace, window, cx)
        })
    }

    fn build(
        buffer: Option<Entity<Buffer>>,
        followed_workspace: Option<Entity<Workspace>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let workspace_subscription =
            followed_workspace.map(|workspace| Self::subscribe_to_workspace(workspace, window, cx));
        let buffer_subscription = buffer
            .as_ref()
            .map(|buffer| Self::create_buffer_subscription(buffer, window, cx));

        let mut this = Self {
            focus_handle: cx.focus_handle(),
            buffer,
            previewed_buffer: None,
            parsed_svg: None,
            current_svg: None,
            zoom: None,
            pan_offset: Point::default(),
            drag_position: None,
            container_bounds: None,
            raster_zoom: None,
            _buffer_subscription: buffer_subscription,
            _workspace_subscription: workspace_subscription,
            _refresh: Task::ready(()),
            _rasterize: Task::ready(()),
        };
        this.render_image(window, cx);
        this
    }

    fn open_source(&mut self, _: &OpenSource, window: &mut Window, cx: &mut Context<Self>) {
        let Some(buffer) = self.buffer.clone() else {
            return;
        };
        let preview = cx.entity();
        file_preview::open_source(buffer, &preview, window, cx);
    }

    fn subscribe_to_workspace(
        workspace: Entity<Workspace>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Subscription {
        cx.subscribe_in(
            &workspace,
            window,
            move |this: &mut SvgPreviewView, workspace, event: &workspace::Event, window, cx| {
                if let workspace::Event::ActiveItemChanged = event {
                    let workspace = workspace.read(cx);
                    if let Some(active_item) = workspace.active_item(cx)
                        && let Some(buffer) = active_item.downcast::<MultiBuffer>()
                        && Self::is_svg_file(&buffer, cx)
                    {
                        let Some(buffer) = buffer.read(cx).as_singleton() else {
                            return;
                        };
                        if this.buffer.as_ref() != Some(&buffer) {
                            this._buffer_subscription =
                                Some(Self::create_buffer_subscription(&buffer, window, cx));
                            this.buffer = Some(buffer);
                            this.zoom = None;
                            this.pan_offset = Point::default();
                            this.render_image(window, cx);
                            cx.notify();
                        }
                    } else {
                        this.set_current(None, window, cx);
                    }
                }
            },
        )
    }

    fn render_image(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(buffer) = self.buffer.as_ref() else {
            return;
        };

        let renderer = cx.svg_renderer();
        let content = buffer.read(cx).snapshot();
        let zoom = self.zoom;
        let container_bounds = self.container_bounds;
        let background_task = cx.background_spawn(async move {
            let parsed_svg = Arc::new(renderer.parse_svg(content.text().as_bytes())?);
            let zoom = zoom.unwrap_or_else(|| match container_bounds {
                Some(bounds) => fit_to_view_zoom(bounds.size, parsed_svg.size()),
                None => 1.0,
            });
            let image = renderer.render_parsed(&parsed_svg, raster_scale(&parsed_svg, zoom))?;
            anyhow::Ok((parsed_svg, zoom, image))
        });

        self._refresh = cx.spawn_in(window, async move |this, cx| {
            let result = background_task.await;

            this.update_in(cx, |view, window, cx| {
                let current = match result {
                    Ok((parsed_svg, zoom, image)) => {
                        view.parsed_svg = Some(parsed_svg);
                        view.raster_zoom = Some(zoom);
                        // A raster requested before this edit would show the old content.
                        view._rasterize = Task::ready(());
                        Ok(image)
                    }
                    Err(error) => {
                        view.parsed_svg = None;
                        view.raster_zoom = None;
                        Err(error.to_string().into())
                    }
                };
                view.set_current(Some(current), window, cx);
            })
            .ok();
        });
    }

    fn effective_zoom(&self) -> Option<f32> {
        self.zoom.or_else(|| {
            let bounds = self.container_bounds?;
            let svg_size = self.parsed_svg.as_ref()?.size();
            Some(fit_to_view_zoom(bounds.size, svg_size))
        })
    }

    fn rasterize_for_current_zoom(&mut self, window: &Window, cx: &mut Context<Self>) {
        let (Some(parsed_svg), Some(zoom)) = (self.parsed_svg.clone(), self.effective_zoom())
        else {
            return;
        };
        if self.raster_zoom == Some(zoom) {
            return;
        }
        self.raster_zoom = Some(zoom);

        let renderer = cx.svg_renderer();
        self._rasterize = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(RERASTERIZE_DELAY).await;
            let image = cx
                .background_spawn(async move {
                    renderer.render_parsed(&parsed_svg, raster_scale(&parsed_svg, zoom))
                })
                .await;

            this.update_in(cx, |view, window, cx| match image {
                Ok(image) => view.set_current(Some(Ok(image)), window, cx),
                Err(error) => log::error!("Failed to rasterize SVG preview: {error}"),
            })
            .ok();
        });
    }

    fn set_zoom(
        &mut self,
        new_zoom: f32,
        zoom_center: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(old_zoom), Some(bounds)) = (self.effective_zoom(), self.container_bounds) else {
            return;
        };
        let new_zoom = new_zoom.clamp(MIN_ZOOM, MAX_ZOOM);

        // Keep the point under the cursor in place.
        let center_from_view_center = zoom_center - bounds.center();
        let center_from_svg_center = center_from_view_center - self.pan_offset;
        self.pan_offset += center_from_svg_center * (1.0 - new_zoom / old_zoom);

        self.zoom = Some(new_zoom);
        self.rasterize_for_current_zoom(window, cx);
        cx.notify();
    }

    fn reset_zoom(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.zoom = None;
        self.pan_offset = Point::default();
        self.rasterize_for_current_zoom(window, cx);
        cx.notify();
    }

    fn handle_scroll(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Line deltas come from a mouse wheel, which has no other use here. Pixel deltas come from
        // a trackpad, where two-finger scrolling pans and pinching zooms.
        let is_mouse_wheel = matches!(event.delta, ScrollDelta::Lines(_));
        let zooms = event.modifiers.control
            || event.modifiers.platform
            || (is_mouse_wheel && !event.modifiers.shift);
        let delta = match event.delta {
            ScrollDelta::Pixels(pixels) => pixels,
            ScrollDelta::Lines(lines) => lines.map(|lines| px(lines * SCROLL_LINE_MULTIPLIER)),
        };

        if zooms {
            let Some(zoom) = self.effective_zoom() else {
                return;
            };
            let zoom_factor = (f32::from(delta.y) * ZOOM_PER_PIXEL).exp();
            self.set_zoom(zoom * zoom_factor, event.position, window, cx);
        } else {
            self.pan_offset += delta;
            cx.notify();
        }
    }

    fn handle_pinch(&mut self, event: &PinchEvent, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(zoom) = self.effective_zoom() {
            self.set_zoom(zoom * (1.0 + event.delta), event.position, window, cx);
        }
    }

    fn handle_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        self.drag_position = Some(event.position);
    }

    fn handle_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(last_position) = self.drag_position else {
            return;
        };
        // Checking the pressed button ends the drag even when the button is released elsewhere.
        if matches!(
            event.pressed_button,
            Some(MouseButton::Left | MouseButton::Middle)
        ) {
            self.pan_offset += event.position - last_position;
            self.drag_position = Some(event.position);
            cx.notify();
        } else {
            self.drag_position = None;
        }
    }

    fn layout_svg(
        &mut self,
        image: Arc<RenderImage>,
        bounds: Bounds<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.container_bounds = Some(bounds);
        // In fit-to-view mode, resizing the pane changes the zoom.
        self.rasterize_for_current_zoom(window, cx);

        let zoom = self.effective_zoom()?;
        let svg_size = self.parsed_svg.as_ref()?.size().map(|length| length * zoom);
        let origin = point(
            (bounds.size.width - svg_size.width) / 2.0 + self.pan_offset.x,
            (bounds.size.height - svg_size.height) / 2.0 + self.pan_offset.y,
        );

        Some(
            div()
                .relative()
                .size_full()
                .child(
                    img(image)
                        .absolute()
                        .left(origin.x)
                        .top(origin.y)
                        .w(svg_size.width)
                        .h(svg_size.height)
                        .with_fallback(|| {
                            h_flex()
                                .p_4()
                                .gap_2()
                                .child(Icon::new(IconName::Warning))
                                .child("Failed to load SVG image")
                                .into_any_element()
                        }),
                )
                .into_any_element(),
        )
    }

    pub fn open_for_project_path(
        project_path: ProjectPath,
        workspace: &mut Workspace,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let open_buffer = workspace
            .project()
            .update(cx, |project, cx| project.open_buffer(project_path, cx));

        cx.spawn_in(window, async move |workspace, cx| {
            let Some(buffer) = open_buffer
                .await
                .notify_workspace_async_err(workspace.clone(), cx)
            else {
                return;
            };

            workspace
                .update_in(cx, |workspace, window, cx| {
                    let buffer = cx.new(|cx| MultiBuffer::singleton(buffer, cx));
                    let pane = workspace.active_pane().clone();
                    Self::open_preview_in_pane(workspace, buffer, pane, window, cx);
                })
                .ok();
        })
        .detach();
    }

    fn set_current(
        &mut self,
        image: Option<Result<Arc<RenderImage>, SharedString>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(Ok(image)) = mem::replace(&mut self.current_svg, image) {
            window.drop_image(image).ok();
        }
        cx.notify();
    }

    fn find_existing_preview_item_idx(
        pane: &Pane,
        buffer: &Entity<MultiBuffer>,
        cx: &App,
    ) -> Option<usize> {
        let buffer_id = buffer.read(cx).as_singleton()?.entity_id();
        pane.items_of_type::<SvgPreviewView>()
            .find(|view| {
                view.read(cx)
                    .buffer
                    .as_ref()
                    .is_some_and(|buffer| buffer.entity_id() == buffer_id)
            })
            .and_then(|view| pane.index_for_item(&view))
    }

    pub fn resolve_active_item_as_svg_buffer(
        workspace: &Workspace,
        cx: &mut Context<Workspace>,
    ) -> Option<Entity<MultiBuffer>> {
        workspace
            .active_item(cx)?
            .act_as::<MultiBuffer>(cx)
            .filter(|buffer| Self::is_svg_file(&buffer, cx))
    }

    fn create_svg_view(
        mode: SvgPreviewMode,
        workspace: &mut Workspace,
        buffer: Entity<MultiBuffer>,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Entity<SvgPreviewView> {
        let workspace_handle = workspace.weak_handle();
        SvgPreviewView::new(mode, buffer, workspace_handle, window, cx)
    }

    fn create_buffer_subscription(
        buffer: &Entity<Buffer>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Subscription {
        cx.subscribe_in(
            buffer,
            window,
            move |this, _buffer, event: &BufferEvent, window, cx| match event {
                BufferEvent::Edited { .. } | BufferEvent::Saved => {
                    this.render_image(window, cx);
                }
                _ => {}
            },
        )
    }

    pub fn is_svg_path(path: &Path) -> bool {
        path.extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("svg"))
    }

    pub fn is_svg_file(buffer: &Entity<MultiBuffer>, cx: &App) -> bool {
        buffer
            .read(cx)
            .as_singleton()
            .and_then(|buffer| buffer.read(cx).file())
            .is_some_and(|file| Self::is_svg_path(Path::new(file.file_name(cx))))
    }

    pub fn open_preview_in_pane(
        workspace: &mut Workspace,
        buffer: Entity<MultiBuffer>,
        pane: Entity<Pane>,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        Self::activate_or_add_preview(workspace, buffer, pane, true, window, cx);
    }

    pub fn open_preview_to_the_side_of_pane(
        workspace: &mut Workspace,
        buffer: Entity<MultiBuffer>,
        origin_pane: Entity<Pane>,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let target_pane = workspace.adjacent_pane_of(&origin_pane, window, cx);
        Self::activate_or_add_preview(workspace, buffer, target_pane, false, window, cx);
    }

    fn activate_or_add_preview(
        workspace: &mut Workspace,
        buffer: Entity<MultiBuffer>,
        pane: Entity<Pane>,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let existing_view_idx = Self::find_existing_preview_item_idx(pane.read(cx), &buffer, cx);
        if let Some(existing_view_idx) = existing_view_idx {
            pane.update(cx, |pane, cx| {
                pane.activate_item(existing_view_idx, focus, focus, window, cx);
            });
        } else {
            let view =
                Self::create_svg_view(SvgPreviewMode::Default, workspace, buffer, window, cx);
            pane.update(cx, |pane, cx| {
                pane.add_item(Box::new(view), focus, focus, None, window, cx)
            });
        }
        cx.notify();
    }

    pub fn register(workspace: &mut Workspace, _window: &mut Window, _cx: &mut Context<Workspace>) {
        workspace.register_action(move |workspace, _: &OpenPreview, window, cx| {
            if let Some(item) = workspace.item_for_action(window, cx)
                && let Some(buffer) = item.act_as::<MultiBuffer>(cx)
                && Self::is_svg_file(&buffer, cx)
                && let Some(pane) = workspace.pane_for_item_id(item.item_id())
            {
                Self::open_preview_in_pane(workspace, buffer, pane, window, cx);
            }
        });

        workspace.register_action(move |workspace, _: &OpenPreviewToTheSide, window, cx| {
            if let Some(buffer) = Self::resolve_active_item_as_svg_buffer(workspace, cx) {
                let pane = workspace.active_pane().clone();
                Self::open_preview_to_the_side_of_pane(workspace, buffer, pane, window, cx);
            }
        });

        workspace.register_action(move |workspace, _: &OpenFollowingPreview, window, cx| {
            if let Some(editor) = Self::resolve_active_item_as_svg_buffer(workspace, cx)
                && Self::is_svg_file(&editor, cx)
            {
                let view =
                    Self::create_svg_view(SvgPreviewMode::Follow, workspace, editor, window, cx);
                workspace.active_pane().update(cx, |pane, cx| {
                    pane.add_item(Box::new(view), true, true, None, window, cx)
                });
                cx.notify();
            }
        });
    }
}

fn fit_to_view_zoom(container_size: Size<Pixels>, svg_size: Size<Pixels>) -> f32 {
    if svg_size.width <= px(0.) || svg_size.height <= px(0.) {
        return 1.0;
    }
    let horizontal = container_size.width / svg_size.width;
    let vertical = container_size.height / svg_size.height;
    horizontal.min(vertical).clamp(MIN_ZOOM, 1.0)
}

/// The scale to rasterize at for `zoom`, limited so the raster stays within the rasterizer's cap.
fn raster_scale(parsed_svg: &ParsedSvg, zoom: f32) -> f32 {
    let size = parsed_svg.size();
    let largest_side = f32::from(size.width.max(size.height)) * SMOOTH_SVG_SCALE_FACTOR;
    if largest_side <= 0.0 {
        return zoom;
    }
    zoom.min(MAX_RASTER_SIZE / largest_side)
}

impl Render for SvgPreviewView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = v_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .justify_center()
            .items_center()
            .map(|this| match self.current_svg.clone() {
                Some(Ok(image)) => {
                    let view = cx.entity();
                    this.on_scroll(cx.listener(Self::handle_scroll))
                        .on_pinch(cx.listener(Self::handle_pinch))
                        .on_mouse_down(MouseButton::Left, cx.listener(Self::handle_mouse_down))
                        .on_mouse_down(MouseButton::Middle, cx.listener(Self::handle_mouse_down))
                        .on_mouse_move(cx.listener(Self::handle_mouse_move))
                        .child(
                            canvas(
                                move |bounds, window, cx| {
                                    let mut element = view.update(cx, |this, cx| {
                                        this.layout_svg(image, bounds, window, cx)
                                    })?;
                                    element.prepaint_as_root(
                                        bounds.origin,
                                        bounds.size.into(),
                                        window,
                                        cx,
                                    );
                                    Some(element)
                                },
                                |_, element, window, cx| {
                                    if let Some(mut element) = element {
                                        element.paint(window, cx);
                                    }
                                },
                            )
                            .size_full(),
                        )
                }
                Some(Err(e)) => this.child(div().p_4().child(e).into_any_element()),
                None => this.child(div().p_4().child("No SVG file selected")),
            });
        let is_zoomed = self.zoom.is_some() || self.pan_offset != Point::default();

        v_flex()
            .id("SvgPreview")
            .key_context("SvgPreview")
            .track_focus(&self.focus_handle(cx))
            .on_action(cx.listener(Self::open_source))
            .size_full()
            .bg(cx.theme().colors().editor_background)
            .when(self.buffer.is_some(), |this| {
                let focus_handle = self.focus_handle.clone();
                this.child(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_1()
                        .p_1()
                        .when(is_zoomed, |this| {
                            this.child(
                                Button::new("svg-preview-reset-zoom", "Reset Zoom")
                                    .label_size(LabelSize::Small)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.reset_zoom(window, cx);
                                    })),
                            )
                        })
                        .child(
                            Button::new("svg-preview-open-source", "View Source")
                                .start_icon(Icon::new(IconName::Code).size(IconSize::Small))
                                .label_size(LabelSize::Small)
                                .tooltip(Tooltip::for_action_title(
                                    "Open the SVG source in an editor",
                                    &OpenSource,
                                ))
                                .on_click(move |_, window, cx| {
                                    focus_handle.dispatch_action(&OpenSource, window, cx);
                                }),
                        ),
                )
            })
            .child(content)
    }
}

impl Focusable for SvgPreviewView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<()> for SvgPreviewView {}

impl Item for SvgPreviewView {
    type Event = ();

    fn buffer_kind(&self, _cx: &App) -> ItemBufferKind {
        if self.previewed_buffer.is_some() {
            ItemBufferKind::Singleton
        } else {
            ItemBufferKind::None
        }
    }

    fn for_each_project_item(
        &self,
        cx: &App,
        f: &mut dyn FnMut(EntityId, &dyn project::ProjectItem),
    ) {
        if let Some(previewed_buffer) = &self.previewed_buffer {
            f(previewed_buffer.entity_id(), previewed_buffer.read(cx));
        }
    }

    fn tab_icon(&self, _window: &Window, cx: &App) -> Option<Icon> {
        self.buffer
            .as_ref()
            .and_then(|buffer| buffer.read(cx).file())
            .and_then(|file| FileIcons::get_icon(file.path().as_std_path(), cx))
            .map(Icon::from_path)
            .or_else(|| Some(Icon::new(IconName::Image)))
    }

    fn tab_content_text(&self, _detail: usize, cx: &App) -> SharedString {
        self.buffer
            .as_ref()
            .and_then(|svg_path| svg_path.read(cx).file())
            .map(|name| format!("Preview {}", name.file_name(cx)).into())
            .unwrap_or_else(|| "SVG Preview".into())
    }

    fn telemetry_event_text(&self) -> Option<&'static str> {
        Some("svg preview: open")
    }

    fn to_item_events(_event: &Self::Event, _f: &mut dyn FnMut(workspace::item::ItemEvent)) {}
}

impl FilePreview for SvgPreviewView {
    fn can_preview(path: &Path) -> bool {
        Self::is_svg_path(path)
    }
}

impl workspace::ProjectItem for SvgPreviewView {
    type Item = PreviewedBuffer<Self>;

    fn for_project_item(
        _project: Entity<Project>,
        _pane: Option<&Pane>,
        previewed_buffer: Entity<Self::Item>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let buffer = previewed_buffer.read(cx).buffer().clone();
        let mut this = Self::build(Some(buffer), None, window, cx);
        this.previewed_buffer = Some(previewed_buffer);
        this
    }
}
