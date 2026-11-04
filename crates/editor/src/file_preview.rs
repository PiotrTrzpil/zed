use std::marker::PhantomData;
use std::path::Path;

use gpui::{App, AppContext as _, Entity, Task, Window};
use language::Buffer;
use project::{Project, ProjectEntryId, ProjectPath};
use settings::{RegisterSetting, Settings};
use util::paths::{PathMatcher, PathStyle};
use workspace::{ItemHandle, Workspace};

use crate::Editor;

/// A view that renders a file's contents and can be opened for a path in place of a text editor.
///
/// To make paths open in the preview, implement [`workspace::ProjectItem`] for the view with
/// `type Item = PreviewedBuffer<Self>` and register it with [`workspace::register_project_item`]
/// after the editor has been registered. Paths then open in the preview when the preview
/// supports them and they match the `file_preview.open_by_default` setting.
pub trait FilePreview: 'static {
    /// Whether this preview can render the file at this path.
    fn can_preview(path: &Path) -> bool;
}

#[derive(Clone, Debug, RegisterSetting)]
pub struct FilePreviewSettings {
    /// Files to open in a preview instead of a text editor, when a preview supports them.
    pub open_by_default: PathMatcher,
}

impl Settings for FilePreviewSettings {
    fn from_settings(content: &settings::SettingsContent) -> Self {
        let globs = content
            .file_preview
            .clone()
            .unwrap()
            .open_by_default
            .unwrap();
        Self {
            open_by_default: PathMatcher::new_lenient(globs, PathStyle::local(), |error| {
                log::error!("Failed to compile patterns in `file_preview.open_by_default`: {error}");
            }),
        }
    }
}

fn opens_by_default<V: FilePreview>(path: &Path, cx: &App) -> bool {
    V::can_preview(path)
        && FilePreviewSettings::get_global(cx)
            .open_by_default
            .is_match_std_path(path)
}

/// A buffer opened to be shown in the file preview `V` rather than in a text editor.
///
/// It is a separate project item type from [`Buffer`], so that registering a preview for it does
/// not replace the editor as the view for buffers opened by other means.
pub struct PreviewedBuffer<V> {
    buffer: Entity<Buffer>,
    _preview: PhantomData<fn() -> V>,
}

impl<V> PreviewedBuffer<V> {
    pub fn buffer(&self) -> &Entity<Buffer> {
        &self.buffer
    }
}

impl<V: FilePreview> project::ProjectItem for PreviewedBuffer<V> {
    fn try_open(
        project: &Entity<Project>,
        path: &ProjectPath,
        cx: &mut App,
    ) -> Option<Task<anyhow::Result<Entity<Self>>>> {
        // For single-file worktrees the relative path is empty, so fall back to the absolute path.
        let should_preview = opens_by_default::<V>(path.path.as_std_path(), cx)
            || project
                .read(cx)
                .absolute_path(path, cx)
                .is_some_and(|abs_path| opens_by_default::<V>(&abs_path, cx));
        if !should_preview {
            return None;
        }

        let open_buffer = project.update(cx, |project, cx| project.open_buffer(path.clone(), cx));
        Some(cx.spawn(async move |cx| {
            let buffer = open_buffer.await?;
            Ok(cx.new(|_| Self {
                buffer,
                _preview: PhantomData,
            }))
        }))
    }

    fn entry_id(&self, cx: &App) -> Option<ProjectEntryId> {
        project::ProjectItem::entry_id(self.buffer.read(cx), cx)
    }

    fn project_path(&self, cx: &App) -> Option<ProjectPath> {
        project::ProjectItem::project_path(self.buffer.read(cx), cx)
    }

    fn is_dirty(&self) -> bool {
        false
    }
}

/// Opens `buffer` in a text editor in the pane that holds `preview`, or in the active pane.
pub fn open_source(
    buffer: Entity<Buffer>,
    preview: &dyn ItemHandle,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(workspace) = Workspace::for_window(window, cx) else {
        return;
    };
    workspace.update(cx, |workspace, cx| {
        let pane = workspace.pane_for_item_id(preview.item_id());
        workspace.open_project_item::<Editor>(pane, buffer, true, true, true, false, window, cx);
    });
}
