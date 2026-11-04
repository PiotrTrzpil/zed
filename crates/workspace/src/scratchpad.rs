use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

use anyhow::{Context as _, Result};
use db::kvp::KeyValueStore;
use fs::Fs;
use gpui::{App, AsyncApp, Entity, Task, WindowHandle};
use project::Project;
use util::ResultExt;

use crate::{
    AppState, MultiWorkspace, OpenMode, OpenOptions, OpenResult, OpenVisible, PathList, Workspace,
    WorkspaceDb, WorkspaceId,
};

const WORKSPACE_ID_KEY: &str = "scratchpad-workspace-id";

/// Directory that holds files created with Save in the Scratchpad.
///
/// This follows Zed's platform data directory, so it is
/// `~/Library/Application Support/Zed/scratchpad` on macOS and
/// `$XDG_DATA_HOME/zed/scratchpad` on Linux.
pub fn directory() -> PathBuf {
    paths::data_dir().join("scratchpad")
}

pub fn is_scratchpad_directory(path: &Path) -> bool {
    let scratchpad = directory();
    if path == scratchpad {
        return true;
    }
    let Some(canonical) = canonical_directory() else {
        return false;
    };
    path == canonical
}

pub fn paths_include_scratchpad(paths: &PathList) -> bool {
    paths
        .paths()
        .iter()
        .any(|path| is_scratchpad_directory(path))
}

pub fn is_inside_scratchpad(path: &Path) -> bool {
    path.ancestors().any(is_scratchpad_directory)
}

pub fn project_is_scratchpad(project: &Project, cx: &App) -> bool {
    project.visible_worktrees(cx).any(|worktree| {
        let worktree = worktree.read(cx);
        !worktree.is_single_file() && is_scratchpad_directory(worktree.abs_path().as_ref())
    })
}

fn canonical_directory() -> Option<PathBuf> {
    canonical_directory_slot()
        .get()
        .cloned()
        .or_else(|| {
            let canonical = std::fs::canonicalize(directory()).ok()?;
            let _ = canonical_directory_slot().set(canonical.clone());
            Some(canonical)
        })
}

/// Build `meeting-notes.md` from the first non-empty line, or a timestamped name.
pub fn file_name(sample: &str, extension: &str) -> String {
    let stem = sample
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(slug_from_line)
        .filter(|slug| !slug.is_empty())
        .unwrap_or_else(timestamp_stem);

    if extension.is_empty() {
        stem
    } else {
        format!("{stem}.{extension}")
    }
}

fn timestamp_stem() -> String {
    let now = chrono::Utc::now();
    format!("scratch-{}", now.format("%Y-%m-%d-%H%M"))
}

fn slug_from_line(line: &str) -> String {
    let line = line.trim().trim_start_matches('#').trim();
    let mut slug = String::new();
    let mut last_was_dash = false;
    for character in line.chars().take(80) {
        if character.is_ascii_alphanumeric() {
            slug.push(character.to_ascii_lowercase());
            last_was_dash = false;
        } else if !last_was_dash && !slug.is_empty() {
            slug.push('-');
            last_was_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    slug
}

pub async fn unique_path(directory: &Path, file_name: &str, fs: &dyn Fs) -> PathBuf {
    let candidate = directory.join(file_name);
    if fs.metadata(&candidate).await.ok().flatten().is_none() {
        return candidate;
    }

    let path = Path::new(file_name);
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("scratch");
    let extension = path.extension().and_then(|extension| extension.to_str());
    for index in 2..10_000 {
        let name = match extension {
            Some(extension) => format!("{stem}-{index}.{extension}"),
            None => format!("{stem}-{index}"),
        };
        let candidate = directory.join(name);
        if fs.metadata(&candidate).await.ok().flatten().is_none() {
            return candidate;
        }
    }

    directory.join(format!("{stem}-{}", timestamp_stem()))
}

/// Open the singleton Scratchpad workspace, creating it if needed.
///
/// `extra_paths` are added to that workspace after it is restored (loose files
/// become single-file worktrees). An already-open Scratchpad window is activated
/// instead of creating another one.
pub fn open(
    extra_paths: Vec<PathBuf>,
    app_state: std::sync::Arc<AppState>,
    cx: &mut App,
) -> Task<Result<OpenResult>> {
    let fs = app_state.fs.clone();
    let db = WorkspaceDb::global(cx);
    let kvp = KeyValueStore::global(cx);
    cx.spawn(async move |cx| {
        let scratchpad_directory = directory();
        fs.create_dir(&scratchpad_directory)
            .await
            .context("creating the scratchpad directory")?;
        if let Ok(canonical) = fs.canonicalize(&scratchpad_directory).await {
            let _ = canonical_directory_slot().set(canonical);
        }

        if let Some((window, workspace)) = find_open_scratchpad(cx) {
            let opened_items = window
                .update(cx, |multi_workspace, window, cx| {
                    window.activate_window();
                    multi_workspace.activate(workspace.clone(), None, window, cx);
                    if extra_paths.is_empty() {
                        return Task::ready(Vec::new());
                    }
                    workspace.update(cx, |workspace, cx| {
                        workspace.open_paths(
                            extra_paths,
                            OpenOptions {
                                visible: Some(OpenVisible::All),
                                focus: Some(true),
                                ..Default::default()
                            },
                            None,
                            window,
                            cx,
                        )
                    })
                })?
                .await;
            remember_workspace_id(&kvp, &workspace, cx).await;
            return Ok(OpenResult {
                window,
                workspace,
                opened_items,
            });
        }

        let mut roots = roots_for_stored_workspace(&db, &kvp, &scratchpad_directory);
        if !roots.iter().any(|path| is_scratchpad_directory(path)) {
            roots.insert(0, scratchpad_directory);
        }

        let result = cx
            .update(|cx| {
                Workspace::new_local(
                    roots,
                    app_state,
                    None,
                    None,
                    None,
                    OpenMode::NewWindow,
                    cx,
                )
            })
            .await?;

        remember_workspace_id(&kvp, &result.workspace, cx).await;

        if extra_paths.is_empty() {
            return Ok(result);
        }

        let OpenResult {
            window,
            workspace,
            opened_items: _,
        } = result;
        let opened_items = window
            .update(cx, |_multi_workspace, window, cx| {
                workspace.update(cx, |workspace, cx| {
                    workspace.open_paths(
                        extra_paths,
                        OpenOptions {
                            visible: Some(OpenVisible::All),
                            focus: Some(true),
                            ..Default::default()
                        },
                        None,
                        window,
                        cx,
                    )
                })
            })?
            .await;
        Ok(OpenResult {
            window,
            workspace,
            opened_items,
        })
    })
}

fn canonical_directory_slot() -> &'static OnceLock<PathBuf> {
    static CANONICAL: OnceLock<PathBuf> = OnceLock::new();
    &CANONICAL
}

fn roots_for_stored_workspace(
    db: &WorkspaceDb,
    kvp: &KeyValueStore,
    scratchpad_directory: &Path,
) -> Vec<PathBuf> {
    let Some(workspace_id) = stored_workspace_id(kvp) else {
        return vec![scratchpad_directory.to_path_buf()];
    };
    let Some(serialized) = db.workspace_for_id(workspace_id) else {
        return vec![scratchpad_directory.to_path_buf()];
    };
    let mut roots: Vec<PathBuf> = serialized.paths.ordered_paths().cloned().collect();
    if roots.is_empty() {
        roots.push(scratchpad_directory.to_path_buf());
    }
    roots
}

fn stored_workspace_id(kvp: &KeyValueStore) -> Option<WorkspaceId> {
    kvp.read_kvp(WORKSPACE_ID_KEY)
        .ok()
        .flatten()
        .and_then(|value| value.parse::<i64>().ok())
        .map(WorkspaceId::from_i64)
}

async fn remember_workspace_id(
    kvp: &KeyValueStore,
    workspace: &Entity<Workspace>,
    cx: &mut AsyncApp,
) {
    let Some(workspace_id) = workspace
        .read_with(cx, |workspace, _| workspace.database_id())
        .ok()
        .flatten()
    else {
        return;
    };
    kvp.write_kvp(WORKSPACE_ID_KEY.to_string(), i64::from(workspace_id).to_string())
        .await
        .log_err();
}

fn find_open_scratchpad(
    cx: &mut AsyncApp,
) -> Option<(WindowHandle<MultiWorkspace>, Entity<Workspace>)> {
    cx.update(|cx| {
        for window in cx.windows() {
            let Some(multi_workspace) = window.downcast::<MultiWorkspace>() else {
                continue;
            };
            let Ok(multi_workspace_ref) = multi_workspace.read(cx) else {
                continue;
            };
            for workspace in multi_workspace_ref.workspaces() {
                if workspace.read(cx).is_scratchpad(cx) {
                    return Some((multi_workspace, workspace.clone()));
                }
            }
        }
        None
    })
}
