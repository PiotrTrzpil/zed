use editor::{Editor, MultiBuffer};
use gpui::{AnyElement, App, Entity, Modifiers, WeakEntity};
use markdown_preview::markdown_preview_view::MarkdownPreviewView;
use svg_preview::svg_preview_view::SvgPreviewView;
use tabular_data_preview::TabularDataPreviewPane;
use ui::{Tooltip, prelude::*, text_for_keystroke};
use workspace::{Workspace, item::ItemHandle};

use super::QuickActionBar;

enum PreviewTarget {
    Markdown(Entity<Editor>),
    Svg(Entity<MultiBuffer>),
    TabularData(Entity<Editor>),
}

impl QuickActionBar {
    pub fn render_preview_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        // Resolve against this toolbar's own pane item rather than the
        // workspace's focused item, so each pane's button reflects and
        // targets the content of the pane it belongs to.
        render_preview_button(self.active_item.as_deref()?, self.workspace.clone(), cx)
    }
}

/// The button that previews `active_item` when Zed can (Markdown, SVG, tabular data),
/// in its pane or, with alt held, in a split; on a Markdown preview, the button that
/// switches back to its source. Drawn in the editor toolbar and in the pane's tab bar.
pub fn render_preview_button(
    active_item: &dyn ItemHandle,
    workspace_handle: WeakEntity<Workspace>,
    cx: &App,
) -> Option<AnyElement> {
    if let Some(preview) = active_item.downcast::<MarkdownPreviewView>() {
        return Some(render_show_source_button(preview));
    }
    let editor = active_item.act_as::<Editor>(cx);

    let preview_target = if let Some(editor) = &editor
        && MarkdownPreviewView::is_markdown_file(editor, cx)
    {
        PreviewTarget::Markdown(editor.clone())
    } else if let Some(buffer) = active_item.act_as::<MultiBuffer>(cx)
        && SvgPreviewView::is_svg_file(&buffer, cx)
    {
        PreviewTarget::Svg(buffer)
    } else if let Some(editor) = editor
        && TabularDataPreviewPane::is_tabular_data_file(&editor, cx)
    {
        PreviewTarget::TabularData(editor)
    } else {
        return None;
    };

    let (button_id, tooltip_text, open_action_for_tooltip) = match &preview_target {
        PreviewTarget::Markdown(_) => (
            "toggle-markdown-preview",
            "Preview Markdown",
            &markdown_preview::OpenPreview as &dyn gpui::Action,
        ),
        PreviewTarget::Svg(_) => (
            "toggle-svg-preview",
            "Preview SVG",
            &svg_preview::OpenPreview as &dyn gpui::Action,
        ),
        PreviewTarget::TabularData(_) => (
            "toggle-tabular-preview",
            "Preview Tabular Data",
            &tabular_data_preview::OpenPreview as &dyn gpui::Action,
        ),
    };

    let alt_click = gpui::Keystroke {
        key: "click".into(),
        modifiers: Modifiers::alt(),
        ..Default::default()
    };

    let button = IconButton::new(button_id, IconName::Eye)
        .icon_size(IconSize::Small)
        .style(ButtonStyle::Subtle)
        .tooltip(move |_window, cx| {
            Tooltip::with_meta(
                tooltip_text,
                Some(open_action_for_tooltip),
                format!(
                    "{} to open in a split",
                    text_for_keystroke(&alt_click.modifiers, &alt_click.key, cx)
                ),
                cx,
            )
        })
        .on_click({
            let active_item = active_item.boxed_clone();
            move |_, window, cx| {
                let Some(workspace) = workspace_handle.upgrade() else {
                    return;
                };
                workspace.update(cx, |workspace, cx| {
                    let Some(pane) = workspace.pane_for(active_item.as_ref()) else {
                        return;
                    };
                    let open_to_the_side = window.modifiers().alt;
                    match &preview_target {
                        PreviewTarget::Markdown(editor) => {
                            let editor = editor.clone();
                            if open_to_the_side {
                                MarkdownPreviewView::open_preview_to_the_side_of_pane(
                                    workspace, editor, pane, window, cx,
                                );
                            } else {
                                MarkdownPreviewView::open_preview_in_pane(
                                    workspace, editor, pane, window, cx,
                                );
                            }
                        }
                        PreviewTarget::Svg(buffer) => {
                            let buffer = buffer.clone();
                            if open_to_the_side {
                                SvgPreviewView::open_preview_to_the_side_of_pane(
                                    workspace, buffer, pane, window, cx,
                                );
                            } else {
                                SvgPreviewView::open_preview_in_pane(
                                    workspace, buffer, pane, window, cx,
                                );
                            }
                        }
                        PreviewTarget::TabularData(editor) => {
                            let editor = editor.clone();
                            if open_to_the_side {
                                TabularDataPreviewPane::open_preview_to_the_side_of_pane(
                                    workspace, editor, pane, window, cx,
                                );
                            } else {
                                TabularDataPreviewPane::open_preview_in_pane(
                                    editor, pane, window, cx,
                                );
                            }
                        }
                    }
                });
            }
        });

    Some(button.into_any_element())
}

/// Closes a Markdown preview and returns to its source, like `cmd-shift-v` there.
fn render_show_source_button(preview: Entity<MarkdownPreviewView>) -> AnyElement {
    IconButton::new("markdown-show-source", IconName::Code)
        .icon_size(IconSize::Small)
        .style(ButtonStyle::Subtle)
        .tooltip(|_window, cx| {
            Tooltip::for_action("Show Source", &markdown_preview::CloseAndReturnToEditor, cx)
        })
        .on_click(move |_, window, cx| {
            preview.update(cx, |preview, cx| {
                preview.close_and_return_to_editor(
                    &markdown_preview::CloseAndReturnToEditor,
                    window,
                    cx,
                );
            });
        })
        .into_any_element()
}
