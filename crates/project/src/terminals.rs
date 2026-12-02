use anyhow::{Context as _, Result};
use collections::HashMap;
use gpui::{App, AppContext as _, Context, Entity, Task, WeakEntity};

use futures::{FutureExt, future::Shared};
use itertools::Itertools as _;
use language::LanguageName;
use remote::{Interactive, RemoteClient};
use rpc::proto;
use settings::{Settings, SettingsLocation};
use std::{
    borrow::Cow,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use task::{Shell, ShellBuilder, ShellKind, SpawnInTerminal};
use terminal::{
    Terminal, TerminalBuilder, TerminalMode, insert_zed_terminal_env,
    terminal_settings::TerminalSettings,
};
use util::{
    ResultExt, command::new_std_command, get_default_system_shell, get_system_shell, maybe,
    rel_path::RelPath,
};

use crate::{Project, ProjectPath};

pub struct Terminals {
    pub(crate) local_handles: Vec<WeakEntity<terminal::Terminal>>,
}

impl Project {
    pub fn active_entry_directory(&self, cx: &App) -> Option<PathBuf> {
        let entry_id = self.active_entry()?;
        let worktree = self.worktree_for_entry(entry_id, cx)?;
        let worktree = worktree.read(cx);
        let entry = worktree.entry_for_id(entry_id)?;

        let absolute_path = worktree.absolutize(entry.path.as_ref());
        if entry.is_dir() {
            Some(absolute_path)
        } else {
            absolute_path.parent().map(|p| p.to_path_buf())
        }
    }

    pub fn active_project_directory(&self, cx: &App) -> Option<Arc<Path>> {
        self.active_entry()
            .and_then(|entry_id| self.worktree_for_entry(entry_id, cx))
            .into_iter()
            .chain(self.worktrees(cx))
            .find_map(|tree| tree.read(cx).root_dir())
    }

    pub fn first_project_directory(&self, cx: &App) -> Option<PathBuf> {
        let worktree = self.worktrees(cx).next()?;
        let worktree = worktree.read(cx);
        if worktree.root_entry()?.is_dir() {
            Some(worktree.abs_path().to_path_buf())
        } else {
            None
        }
    }

    pub fn create_terminal_task(
        &mut self,
        spawn_task: SpawnInTerminal,
        cx: &mut Context<Self>,
    ) -> Task<Result<Entity<Terminal>>> {
        let is_via_remote = self.remote_client.is_some();

        let path: Option<Arc<Path>> = if let Some(cwd) = &spawn_task.cwd {
            if is_via_remote {
                Some(Arc::from(cwd.as_ref()))
            } else {
                let cwd = cwd.to_string_lossy();
                let tilde_substituted = shellexpand::tilde(&cwd);
                Some(Arc::from(Path::new(tilde_substituted.as_ref())))
            }
        } else {
            self.active_project_directory(cx)
        };

        let mut settings_location = None;
        if let Some(path) = path.as_ref()
            && let Some((worktree, _)) = self.find_worktree(path, cx)
        {
            settings_location = Some(SettingsLocation {
                worktree_id: worktree.read(cx).id(),
                path: RelPath::empty(),
            });
        }
        let settings = TerminalSettings::get(settings_location, cx).clone();
        let detect_venv = settings.detect_venv.as_option().is_some();

        let terminal_mode = TerminalMode::task(spawn_task.clone());

        let local_path = if is_via_remote { None } else { path.clone() };
        let remote_client = self.remote_client.clone();
        let shell = match &remote_client {
            Some(remote_client) => remote_client
                .read(cx)
                .shell()
                .unwrap_or_else(get_default_system_shell),
            None => get_system_shell(),
        };
        let path_style = self.path_style(cx);
        let shell_kind = ShellKind::new(&shell, path_style.is_windows());

        // Prepare a task for resolving the environment
        let env_task =
            self.resolve_directory_environment(&shell, path.clone(), remote_client.clone(), cx);

        // Scope the toolchain lookup to the worktree the terminal is being
        // spawned in. Previously this iterated the active editor's worktree
        // and then every visible worktree, so a Python toolchain persisted
        // for worktree A would leak into a terminal opened in worktree B and
        // inject (e.g.) `conda activate base` into a shell that has no
        // business with conda.
        let project_path_contexts: Vec<ProjectPath> = path
            .as_ref()
            .and_then(|p| self.find_worktree(p, cx))
            .map(|(worktree, relative_path)| ProjectPath {
                worktree_id: worktree.read(cx).id(),
                path: relative_path,
            })
            .into_iter()
            .collect();
        let toolchains = project_path_contexts
            .into_iter()
            .filter(|_| detect_venv)
            .map(|p| self.active_toolchain(p, LanguageName::new_static("Python"), cx))
            .collect::<Vec<_>>();
        let lang_registry = self.languages.clone();
        cx.spawn(async move |project, cx| {
            let mut env = env_task.await.unwrap_or_default();
            env.extend(settings.env);

            let activation_script = maybe!(async {
                for toolchain in toolchains {
                    let Some(toolchain) = toolchain.await else {
                        continue;
                    };
                    let language = lang_registry
                        .language_for_name(&toolchain.language_name.0)
                        .await
                        .ok();
                    let lister = language?.toolchain_lister()?;
                    let future =
                        cx.update(|cx| lister.activation_script(&toolchain, shell_kind, cx));
                    return Some(future.await);
                }
                None
            })
            .await
            .unwrap_or_default();

            let builder = project
                .update(cx, move |_, cx| {
                    let format_to_run = |spawn_task: &SpawnInTerminal| {
                        format_task_for_activation(
                            spawn_task,
                            shell_kind,
                            &shell,
                            path_style.is_windows(),
                        )
                    };

                    let (shell, env) = {
                        let to_run =
                            (!activation_script.is_empty()).then(|| format_to_run(&spawn_task));
                        env.extend(spawn_task.env);
                        match remote_client {
                            Some(remote_client) => match activation_script.clone() {
                                activation_script if !activation_script.is_empty() => {
                                    let separator = shell_kind.sequential_commands_separator();
                                    let activation_script =
                                        activation_script.join(&format!("{separator} "));
                                    let to_run = to_run.expect("activation command was formatted");

                                    let arg = format!("{activation_script}{separator} {to_run}");
                                    let args = shell_kind.args_for_shell(true, arg);
                                    let shell = remote_client
                                        .read(cx)
                                        .shell()
                                        .unwrap_or_else(get_default_system_shell);

                                    create_remote_shell(
                                        Some((&shell, &args)),
                                        env,
                                        path,
                                        remote_client,
                                        cx,
                                    )?
                                }
                                _ => create_remote_shell(
                                    spawn_task
                                        .command
                                        .as_ref()
                                        .map(|command| (command, &spawn_task.args)),
                                    env,
                                    path,
                                    remote_client,
                                    cx,
                                )?,
                            },
                            None => match activation_script.clone() {
                                activation_script if !activation_script.is_empty() => {
                                    let separator = shell_kind.sequential_commands_separator();
                                    let activation_script =
                                        activation_script.join(&format!("{separator} "));
                                    let to_run = to_run.expect("activation command was formatted");

                                    let arg = format!("{activation_script}{separator} {to_run}");
                                    let args = shell_kind.args_for_shell(true, arg);

                                    (
                                        Shell::WithArguments {
                                            program: shell,
                                            args,
                                            title_override: None,
                                        },
                                        env,
                                    )
                                }
                                _ => (
                                    if let Some(program) = spawn_task.command {
                                        Shell::WithArguments {
                                            program,
                                            args: spawn_task.args,
                                            title_override: None,
                                        }
                                    } else {
                                        Shell::System
                                    },
                                    env,
                                ),
                            },
                        }
                    };
                    anyhow::Ok(TerminalBuilder::new(
                        local_path.map(|path| path.to_path_buf()),
                        terminal_mode,
                        shell,
                        env,
                        settings.cursor_shape,
                        settings.alternate_scroll,
                        settings.max_scroll_history_lines,
                        settings.path_hyperlink_regexes,
                        Duration::from_millis(settings.path_hyperlink_timeout_ms),
                        is_via_remote,
                        cx.entity_id().as_u64(),
                        cx,
                        activation_script,
                        path_style,
                    ))
                })??
                .await?;
            project.update(cx, move |this, cx| {
                let terminal_handle = cx.new(|cx| builder.subscribe(cx));

                this.terminals
                    .local_handles
                    .push(terminal_handle.downgrade());

                let id = terminal_handle.entity_id();
                cx.observe_release(&terminal_handle, move |project, _terminal, cx| {
                    let handles = &mut project.terminals.local_handles;

                    if let Some(index) = handles
                        .iter()
                        .position(|terminal| terminal.entity_id() == id)
                    {
                        handles.remove(index);
                        cx.notify();
                    }
                })
                .detach();

                terminal_handle
            })
        })
    }

    pub fn create_terminal_shell(
        &mut self,
        cwd: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) -> Task<Result<Entity<Terminal>>> {
        self.create_terminal_shell_internal(cwd, false, cx)
    }

    /// Creates a local terminal even if the project is remote.
    /// In remote projects: opens in Zed's launch directory (bypasses SSH).
    /// In local projects: opens in the project directory (same as regular terminals).
    pub fn create_local_terminal(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Task<Result<Entity<Terminal>>> {
        let working_directory = if self.remote_client.is_some() {
            // Remote project: don't use remote paths, let shell use Zed's cwd
            None
        } else {
            // Local project: use project directory like normal terminals
            self.active_project_directory(cx).map(|p| p.to_path_buf())
        };
        self.create_terminal_shell_internal(working_directory, true, cx)
    }

    /// Internal method for creating terminal shells.
    /// If force_local is true, creates a local terminal even if the project has a remote client.
    /// This allows "breaking out" to a local shell in remote projects.
    fn create_terminal_shell_internal(
        &mut self,
        cwd: Option<PathBuf>,
        force_local: bool,
        cx: &mut Context<Self>,
    ) -> Task<Result<Entity<Terminal>>> {
        let path = cwd.map(|p| Arc::from(&*p));
        let is_via_remote = !force_local && self.remote_client.is_some();

        let mut settings_location = None;
        if let Some(path) = path.as_ref()
            && let Some((worktree, _)) = self.find_worktree(path, cx)
        {
            settings_location = Some(SettingsLocation {
                worktree_id: worktree.read(cx).id(),
                path: RelPath::empty(),
            });
        }
        let settings = TerminalSettings::get(settings_location, cx).clone();
        let detect_venv = settings.detect_venv.as_option().is_some();
        let local_path = if is_via_remote { None } else { path.clone() };

        // See create_terminal_task: scope the toolchain lookup to the
        // worktree the terminal is opened in, not the active editor's
        // worktree or other visible worktrees.
        let project_path_contexts: Vec<ProjectPath> = path
            .as_ref()
            .and_then(|p| self.find_worktree(p, cx))
            .map(|(worktree, relative_path)| ProjectPath {
                worktree_id: worktree.read(cx).id(),
                path: relative_path,
            })
            .into_iter()
            .collect();
        let toolchains = project_path_contexts
            .into_iter()
            .filter(|_| detect_venv)
            .map(|p| self.active_toolchain(p, LanguageName::new_static("Python"), cx))
            .collect::<Vec<_>>();
        let remote_client = if force_local {
            None
        } else {
            self.remote_client.clone()
        };
        let remote_shell_request = remote_client.as_ref().map(|remote_client| {
            remote_client
                .read(cx)
                .proto_client()
                .request(proto::GetTerminalShell {
                    project_id: proto::REMOTE_SERVER_PROJECT_ID,
                    worktree_id: settings_location
                        .map(|settings_location| settings_location.worktree_id.to_proto()),
                })
        });
        let shell = match &remote_client {
            Some(remote_client) => remote_client
                .read(cx)
                .shell()
                .unwrap_or_else(get_default_system_shell),
            None => settings.shell.program(),
        };
        let env_shell = match &remote_client {
            Some(_) => shell.clone(),
            None => get_system_shell(),
        };

        let path_style = self.path_style(cx);

        // Prepare a task for resolving the environment
        let env_task =
            self.resolve_directory_environment(&env_shell, path.clone(), remote_client.clone(), cx);

        let lang_registry = self.languages.clone();
        cx.spawn(async move |project, cx| {
            let remote_shell = if let Some(remote_shell_request) = remote_shell_request {
                let response = remote_shell_request
                    .await
                    .context("failed to get terminal shell settings from remote server")?;
                let shell = response
                    .shell
                    .context("remote server returned no terminal shell")?;
                let shell = task::shell_from_proto(shell)
                    .context("remote server returned an invalid terminal shell")?;
                log::debug!(
                    "create_terminal_shell_internal: using remote terminal shell setting: {shell:?}"
                );
                Some(shell)
            } else {
                None
            };
            let shell_program = remote_shell.as_ref().map(Shell::program).unwrap_or(shell);
            let shell_kind = ShellKind::new(&shell_program, path_style.is_windows());
            let mut env = env_task.await.unwrap_or_default();
            env.extend(settings.env);

            let activation_script = maybe!(async {
                for toolchain in toolchains {
                    let Some(toolchain) = toolchain.await else {
                        continue;
                    };
                    let language = lang_registry
                        .language_for_name(&toolchain.language_name.0)
                        .await
                        .ok();
                    let lister = language?.toolchain_lister()?;
                    let future =
                        cx.update(|cx| lister.activation_script(&toolchain, shell_kind, cx));
                    return Some(future.await);
                }
                None
            })
            .await
            .unwrap_or_default();

            let builder = project
                .update(cx, move |_, cx| {
                    let (shell, env) = {
                        match remote_client {
                            Some(remote_client) => {
                                let empty_args = Vec::new();
                                let spawn_command = match remote_shell.as_ref() {
                                    Some(Shell::System) | None => None,
                                    Some(Shell::Program(program)) => Some((program, &empty_args)),
                                    Some(Shell::WithArguments { program, args, .. }) => {
                                        Some((program, args))
                                    }
                                };
                                create_remote_shell(spawn_command, env, path, remote_client, cx)?
                            }
                            None => (settings.shell, env),
                        }
                    };
                    anyhow::Ok(TerminalBuilder::new(
                        local_path.map(|path| path.to_path_buf()),
                        TerminalMode::interactive(),
                        shell,
                        env,
                        settings.cursor_shape,
                        settings.alternate_scroll,
                        settings.max_scroll_history_lines,
                        settings.path_hyperlink_regexes,
                        Duration::from_millis(settings.path_hyperlink_timeout_ms),
                        is_via_remote,
                        cx.entity_id().as_u64(),
                        cx,
                        activation_script,
                        path_style,
                    ))
                })??
                .await?;
            project.update(cx, move |this, cx| {
                let terminal_handle = cx.new(|cx| builder.subscribe(cx));

                this.terminals
                    .local_handles
                    .push(terminal_handle.downgrade());

                let id = terminal_handle.entity_id();
                cx.observe_release(&terminal_handle, move |project, _terminal, cx| {
                    let handles = &mut project.terminals.local_handles;

                    if let Some(index) = handles
                        .iter()
                        .position(|terminal| terminal.entity_id() == id)
                    {
                        handles.remove(index);
                        cx.notify();
                    }
                })
                .detach();

                terminal_handle
            })
        })
    }

    pub fn clone_terminal(
        &mut self,
        terminal: &Entity<Terminal>,
        cx: &mut Context<'_, Project>,
        cwd: Option<PathBuf>,
    ) -> Task<Result<Entity<Terminal>>> {
        // We cannot clone the task's terminal, as it will effectively re-spawn the task, which might not be desirable.
        // For now, create a new shell instead.
        if terminal.read(cx).task().is_some() {
            return self.create_terminal_shell(cwd, cx);
        }
        let local_path = if self.is_via_remote_server() {
            None
        } else {
            cwd
        };

        let builder = terminal.read(cx).clone_builder(cx, local_path);
        cx.spawn(async |project, cx| {
            let terminal = builder.await?;
            project.update(cx, |project, cx| {
                let terminal_handle = cx.new(|cx| terminal.subscribe(cx));

                project
                    .terminals
                    .local_handles
                    .push(terminal_handle.downgrade());

                let id = terminal_handle.entity_id();
                cx.observe_release(&terminal_handle, move |project, _terminal, cx| {
                    let handles = &mut project.terminals.local_handles;

                    if let Some(index) = handles
                        .iter()
                        .position(|terminal| terminal.entity_id() == id)
                    {
                        handles.remove(index);
                        cx.notify();
                    }
                })
                .detach();

                terminal_handle
            })
        })
    }

    pub fn terminal_settings<'a>(
        &'a self,
        path: &'a Option<PathBuf>,
        cx: &'a App,
    ) -> &'a TerminalSettings {
        let mut settings_location = None;
        if let Some(path) = path.as_ref()
            && let Some((worktree, _)) = self.find_worktree(path, cx)
        {
            settings_location = Some(SettingsLocation {
                worktree_id: worktree.read(cx).id(),
                path: RelPath::empty(),
            });
        }
        TerminalSettings::get(settings_location, cx)
    }

    pub fn exec_in_shell(
        &self,
        command: String,
        cx: &mut Context<Self>,
    ) -> Task<Result<smol::process::Command>> {
        let path = self.first_project_directory(cx);
        let remote_client = self.remote_client.clone();
        let settings = self.terminal_settings(&path, cx).clone();
        let shell = remote_client
            .as_ref()
            .and_then(|remote_client| remote_client.read(cx).shell())
            .map(Shell::Program)
            .unwrap_or(Shell::System);
        let is_windows = self.path_style(cx).is_windows();
        let builder = ShellBuilder::new(&shell, is_windows).non_interactive();
        let (command, args) = builder.build(Some(command), &Vec::new());

        let env_task = self.resolve_directory_environment(
            &shell.program(),
            path.as_ref().map(|p| Arc::from(&**p)),
            remote_client.clone(),
            cx,
        );

        cx.spawn(async move |project, cx| {
            let mut env = env_task.await.unwrap_or_default();
            env.extend(settings.env);

            project.update(cx, move |_, cx| {
                match remote_client {
                    Some(remote_client) => {
                        let command_template = remote_client.read(cx).build_command(
                            Some(command),
                            &args,
                            &env,
                            None,
                            None,
                            Interactive::Yes,
                        )?;
                        let mut command = new_std_command(command_template.program);
                        command.args(command_template.args);
                        command.envs(command_template.env);
                        Ok(command)
                    }
                    None => {
                        let mut command = new_std_command(command);
                        command.args(args);
                        command.envs(env);
                        if let Some(path) = path {
                            command.current_dir(path);
                        }
                        Ok(command)
                    }
                }
                .map(|mut process| {
                    util::set_pre_exec_to_start_new_session(&mut process);
                    smol::process::Command::from(process)
                })
            })?
        })
    }

    pub fn local_terminal_handles(&self) -> &Vec<WeakEntity<terminal::Terminal>> {
        &self.terminals.local_handles
    }

    fn resolve_directory_environment(
        &self,
        shell: &str,
        path: Option<Arc<Path>>,
        remote_client: Option<Entity<RemoteClient>>,
        cx: &mut App,
    ) -> Shared<Task<Option<HashMap<String, String>>>> {
        if let Some(path) = &path {
            let shell = Shell::Program(shell.to_string());
            self.environment
                .update(cx, |project_env, cx| match &remote_client {
                    Some(remote_client) => project_env.remote_directory_environment(
                        &shell,
                        path.clone(),
                        remote_client.clone(),
                        cx,
                    ),
                    None => project_env.local_directory_environment(&shell, path.clone(), cx),
                })
        } else {
            Task::ready(None).shared()
        }
    }
}

fn create_remote_shell(
    spawn_command: Option<(&String, &Vec<String>)>,
    mut env: HashMap<String, String>,
    working_directory: Option<Arc<Path>>,
    remote_client: Entity<RemoteClient>,
    cx: &mut App,
) -> Result<(Shell, HashMap<String, String>)> {
    insert_zed_terminal_env(&mut env, &release_channel::AppVersion::global(cx));

    let (program, args) = match spawn_command {
        Some((program, args)) => (Some(program.clone()), args),
        None => (None, &Vec::new()),
    };

    let command = remote_client.read(cx).build_command(
        program,
        args.as_slice(),
        &env,
        working_directory.map(|path| path.display().to_string()),
        None,
        Interactive::Yes,
    )?;

    log::debug!("Connecting to a remote server: {:?}", command.program);
    let host = remote_client.read(cx).connection_options().display_name();

    Ok((
        Shell::WithArguments {
            program: command.program,
            args: command.args,
            title_override: Some(format!("{} — Terminal", host)),
        },
        command.env,
    ))
}

fn format_task_for_activation(
    spawn_task: &SpawnInTerminal,
    shell_kind: ShellKind,
    shell: &str,
    is_windows: bool,
) -> String {
    if let Some(command) = &spawn_task.command {
        let command = shell_kind.prepend_command_prefix(command);
        let command = shell_kind.try_quote_prefix_aware(&command);
        let args = spawn_task
            .args
            .iter()
            .enumerate()
            .filter_map(|(index, arg)| {
                quote_prepared_task_arg_for_activation(
                    spawn_task, shell_kind, arg, index, is_windows,
                )
            });

        command.into_iter().chain(args).join(" ")
    } else {
        // todo: this breaks for remotes to windows
        format!("exec {shell} -l")
    }
}

fn quote_prepared_task_arg_for_activation<'a>(
    spawn_task: &SpawnInTerminal,
    shell_kind: ShellKind,
    arg: &'a str,
    index: usize,
    is_windows: bool,
) -> Option<Cow<'a, str>> {
    if spawn_task.shell.shell_kind(is_windows) == ShellKind::Cmd
        && index >= 2
        && spawn_task
            .args
            .get(index - 2)
            .is_some_and(|arg| arg.eq_ignore_ascii_case("/S"))
        && spawn_task
            .args
            .get(index - 1)
            .is_some_and(|arg| arg.eq_ignore_ascii_case("/C"))
    {
        // The /C argument is already a cmd command string from prepare_task_for_spawn.
        // Quoting it again for venv activation makes cmd see the quotes as literals.
        return quote_cmd_command_arg_for_outer_shell(arg, shell_kind).map(Cow::Owned);
    }

    shell_kind.try_quote(arg)
}

fn quote_cmd_command_arg_for_outer_shell(arg: &str, shell_kind: ShellKind) -> Option<String> {
    match shell_kind {
        ShellKind::PowerShell | ShellKind::Pwsh => Some(format!("'{}'", arg.replace('\'', "''"))),
        ShellKind::Cmd => Some(arg.to_string()),
        ShellKind::Posix
        | ShellKind::Csh
        | ShellKind::Tcsh
        | ShellKind::Fish
        | ShellKind::Nushell
        | ShellKind::Rc
        | ShellKind::Xonsh
        | ShellKind::Elvish => shell_kind.try_quote(arg).map(Cow::into_owned),
    }
}

pub(crate) fn init(cx: &mut App) {
    let proxy = extension::ExtensionHostProxy::default_global(cx);
    proxy.register_terminal_agent_proxy(TerminalAgentRegistryProxy);
}

struct TerminalAgentRegistryProxy;

impl extension::ExtensionTerminalAgentProxy for TerminalAgentRegistryProxy {
    fn register_terminal_agent_extension(
        &self,
        extension_id: Arc<str>,
        extension: Arc<dyn extension::Extension>,
        extension_dir: PathBuf,
        agents: collections::BTreeMap<Arc<str>, extension::TerminalAgentManifestEntry>,
    ) {
        let descriptors = agents
            .into_iter()
            .map(|(id, entry)| {
                let icon = entry.icon.as_deref().map(|icon| {
                    terminal::agent::AgentIconSource::from_extension_str(icon, &extension_dir)
                });
                let launches = entry
                    .launch
                    .into_iter()
                    .map(|launch| terminal::agent::AgentLaunch {
                        name: launch.name,
                        command: launch.command,
                        icon: launch
                            .icon
                            .as_deref()
                            .map(|icon| {
                                terminal::agent::AgentIconSource::from_extension_str(
                                    icon,
                                    &extension_dir,
                                )
                            })
                            .or_else(|| icon.clone()),
                    })
                    .collect();
                terminal::agent::TerminalAgentDescriptor::new(
                    id.as_ref(),
                    entry.name,
                    entry.commands,
                    icon,
                    launches,
                )
                .with_project_files(entry.project_files)
                .with_process_wants(
                    entry.process_env,
                    expand_read_dirs(&entry.read_dirs),
                    entry.open_files,
                    entry.process_argv,
                )
            })
            .collect();
        let provider = Arc::new(ExtensionTerminalAgentAdapter {
            extension_id: extension_id.clone(),
            extension,
            extension_dir,
        });
        terminal::agent::TerminalAgentRegistry::register_extension(
            extension_id,
            provider,
            descriptors,
        );
    }

    fn unregister_terminal_agent_extension(&self, extension_id: Arc<str>) {
        terminal::agent::TerminalAgentRegistry::unregister_extension(extension_id.as_ref());
    }
}

/// The absolute directories of a manifest's `read_dirs`; a leading `~` is the home
/// directory, and entries that are not absolute are dropped.
fn expand_read_dirs(read_dirs: &[String]) -> Vec<PathBuf> {
    let home_dir = paths::home_dir();
    read_dirs
        .iter()
        .filter_map(|read_dir| {
            let read_dir = read_dir.trim();
            let path = match read_dir.strip_prefix('~') {
                Some(rest) => home_dir.join(rest.trim_start_matches('/')),
                None => PathBuf::from(read_dir),
            };
            path.is_absolute().then_some(path)
        })
        .collect()
}

struct ExtensionTerminalAgentAdapter {
    extension_id: Arc<str>,
    extension: Arc<dyn extension::Extension>,
    extension_dir: PathBuf,
}

impl terminal::agent::TerminalAgentExtensionProvider for ExtensionTerminalAgentAdapter {
    fn extension_id(&self) -> &Arc<str> {
        &self.extension_id
    }

    fn detect_agent(
        &self,
        command: String,
        argv: Vec<String>,
    ) -> futures::future::BoxFuture<'static, Option<terminal::agent::AgentKind>> {
        let extension = self.extension.clone();
        async move {
            let detected = extension
                .detect_terminal_agent(command, argv)
                .await
                .ok()??;
            terminal::agent::TerminalAgentRegistry::declared_agent(&detected)
        }
        .boxed()
    }

    fn inspect_agent(
        &self,
        kind: terminal::agent::AgentKind,
        lines: Vec<String>,
    ) -> futures::future::BoxFuture<'static, Option<terminal::agent::TerminalAgentInspection>> {
        let extension = self.extension.clone();
        let agent_id = kind.id().to_owned();
        async move {
            let status = extension
                .inspect_terminal_agent(agent_id, lines)
                .await
                .ok()??;
            let presence = match status.presence {
                extension::TerminalAgentPresence::Empty => terminal::agent::AgentPresence::Empty,
                extension::TerminalAgentPresence::Idle => terminal::agent::AgentPresence::Idle,
                extension::TerminalAgentPresence::Busy => terminal::agent::AgentPresence::Busy,
            };
            Some(terminal::agent::TerminalAgentInspection {
                status: terminal::agent::AgentStatus {
                    kind,
                    presence,
                    background: status.background,
                    loops: status.loops,
                    asking: status.asking,
                },
                status_label: status
                    .status_label
                    .filter(|label| !label.trim().is_empty())
                    .map(Into::into),
            })
        }
        .boxed()
    }

    fn agent_conversation(
        &self,
        kind: terminal::agent::AgentKind,
        pid: u32,
        project_files: Vec<terminal::agent::AgentFile>,
        processes: Vec<terminal::agent_process::AgentProcess>,
    ) -> futures::future::BoxFuture<'static, Option<terminal::agent::Conversation>> {
        let extension = self.extension.clone();
        let agent_id = kind.id().to_owned();
        let processes = processes
            .into_iter()
            .map(|process| extension::TerminalAgentProcess {
                pid: process.pid,
                argv: process.argv,
                env: process.env,
                open_files: process.open_files,
            })
            .collect();
        let project_files = project_files
            .into_iter()
            .map(|file| extension::TerminalAgentFile {
                path: file.path,
                content: file.content,
            })
            .collect();
        async move {
            let conversation = extension
                .terminal_agent_conversation(agent_id, pid, project_files, processes)
                .await
                .ok()??;
            Some(terminal::agent::Conversation {
                session_id: conversation
                    .session_id
                    .filter(|session_id| !session_id.trim().is_empty()),
                title: conversation.title.filter(|title| !title.trim().is_empty()),
                description: conversation
                    .description
                    .filter(|description| !description.trim().is_empty()),
                last_input: conversation
                    .last_input
                    .filter(|input| !input.trim().is_empty()),
                badges: conversation
                    .badges
                    .into_iter()
                    .filter(|badge| !badge.trim().is_empty())
                    .collect(),
                done: conversation.done,
                details: conversation
                    .details
                    .into_iter()
                    .filter_map(|section| {
                        let rows: Vec<_> = section
                            .rows
                            .into_iter()
                            .filter(|row| !row.label.trim().is_empty())
                            .map(|row| terminal::agent::AgentDetail {
                                label: row.label,
                                value: row.value,
                                percent: row.percent.map(|percent| percent.min(100)),
                            })
                            .collect();
                        (!rows.is_empty()).then(|| terminal::agent::AgentDetailSection {
                            title: section.title,
                            rows,
                        })
                    })
                    .collect(),
            })
        }
        .boxed()
    }

    fn agent_handoff(
        &self,
        context: terminal::agent::AgentViewContext,
    ) -> futures::future::BoxFuture<'static, anyhow::Result<Option<String>>> {
        let extension = self.extension.clone();
        let context = extension_view_context(context);
        async move {
            Ok(extension
                .terminal_agent_handoff(context)
                .await?
                .filter(|handoff| !handoff.trim().is_empty()))
        }
        .boxed()
    }

    fn style_agent_icon(
        &self,
        kind: terminal::agent::AgentKind,
        status: terminal::agent::AgentStatus,
        status_label: Option<String>,
        badges: Vec<String>,
        done: bool,
        pid: Option<u32>,
    ) -> futures::future::BoxFuture<'static, Option<terminal::agent::AgentIconStyle>> {
        let extension = self.extension.clone();
        let extension_dir = self.extension_dir.clone();
        let presence = match status.presence {
            terminal::agent::AgentPresence::Empty => extension::TerminalAgentPresence::Empty,
            terminal::agent::AgentPresence::Idle => extension::TerminalAgentPresence::Idle,
            terminal::agent::AgentPresence::Busy => extension::TerminalAgentPresence::Busy,
        };
        let context = extension::TerminalAgentIconContext {
            agent_id: kind.id().to_owned(),
            status: extension::TerminalAgentStatus {
                presence,
                background: status.background,
                loops: status.loops,
                asking: status.asking,
                status_label,
            },
            badges,
            done,
            pid,
        };
        async move {
            let style = extension
                .style_terminal_agent_icon(context)
                .await
                .log_err()??;
            let icon = style
                .icon
                .as_deref()
                .filter(|icon| !icon.trim().is_empty())
                .map(|icon| {
                    terminal::agent::AgentIconSource::from_extension_str(icon, &extension_dir)
                });
            let overlays = style
                .overlays
                .into_iter()
                .map(|overlay| {
                    let position = agent_overlay_position(overlay.position);
                    let kind = match overlay.kind {
                        extension::TerminalIconOverlayKind::Dot(size) => {
                            terminal::agent::AgentIconOverlayKind::Dot(size)
                        }
                        extension::TerminalIconOverlayKind::CheckDot(size) => {
                            terminal::agent::AgentIconOverlayKind::CheckDot(size)
                        }
                        extension::TerminalIconOverlayKind::Pill(text) => {
                            terminal::agent::AgentIconOverlayKind::Pill(text.into())
                        }
                        extension::TerminalIconOverlayKind::Spinner(size) => {
                            terminal::agent::AgentIconOverlayKind::Spinner(size)
                        }
                        extension::TerminalIconOverlayKind::Icon(icon) => {
                            terminal::agent::AgentIconOverlayKind::Icon(
                                terminal::agent::AgentIconSource::from_extension_str(
                                    &icon,
                                    &extension_dir,
                                ),
                            )
                        }
                    };
                    terminal::agent::AgentIconOverlay {
                        position,
                        kind,
                        color: overlay.color.into(),
                        pulse_ms: overlay.pulse_ms,
                        urgent_pulse_ms: overlay.urgent_pulse_ms,
                        stop_pulse_when_active: overlay.stop_pulse_when_active,
                        blink: overlay.blink,
                    }
                })
                .collect();
            let badges = style
                .badges
                .into_iter()
                .map(|badge| terminal::agent::AgentBadgeStyle {
                    icon: terminal::agent::AgentIconSource::from_extension_str(
                        &badge.icon,
                        &extension_dir,
                    ),
                    color: badge.color.into(),
                    label: badge.label.into(),
                })
                .collect();
            Some(terminal::agent::AgentIconStyle {
                icon,
                overlays,
                badges,
                done: style.done,
                bell: style.bell.map(|bell| terminal::agent::AgentBell {
                    sound: match bell.sound {
                        extension::TerminalSound::SystemBell => {
                            terminal::agent::AgentSound::SystemBell
                        }
                        extension::TerminalSound::Zed(name) => {
                            terminal::agent::AgentSound::Zed(name.into())
                        }
                        extension::TerminalSound::File(path) => {
                            terminal::agent::AgentSound::File(extension_dir.join(path))
                        }
                    },
                    // An extension's typo must not turn into a bell storm.
                    interval: bell
                        .interval_ms
                        .map(|ms| std::time::Duration::from_millis(ms.max(1000).into())),
                    when_focused: bell.when_focused,
                }),
            })
        }
        .boxed()
    }

    fn render_agent_view(
        &self,
        slot: terminal::agent::AgentViewSlot,
        context: terminal::agent::AgentViewContext,
    ) -> futures::future::BoxFuture<'static, Option<Vec<terminal::agent::RawAgentViewNode>>> {
        let extension = self.extension.clone();
        let extension_dir = self.extension_dir.clone();
        let slot = extension_view_slot(slot);
        let context = extension_view_context(context);
        async move {
            let nodes = extension
                .render_terminal_view(slot, context)
                .await
                .log_err()??;
            Some(
                nodes
                    .into_iter()
                    .map(|node| terminal::agent::RawAgentViewNode {
                        parent: node.parent,
                        kind: agent_view_kind(node.kind, &extension_dir),
                        color: node.color,
                        tooltip: node.tooltip,
                        tooltip_view: node.tooltip_view.map(agent_view_slot),
                        action: node.action,
                        pulse_ms: node.pulse_ms,
                    })
                    .collect(),
            )
        }
        .boxed()
    }

    fn style_agent_caret(
        &self,
        context: terminal::agent::AgentViewContext,
    ) -> futures::future::BoxFuture<'static, Option<terminal::agent::RawAgentCaretStyle>> {
        let extension = self.extension.clone();
        let extension_dir = self.extension_dir.clone();
        let context = extension_view_context(context);
        async move {
            let style = extension.style_terminal_caret(context).await.log_err()??;
            Some(terminal::agent::RawAgentCaretStyle {
                color: style.color,
                gradient_to: style.gradient_to,
                pulse_ms: style.pulse_ms,
                motion: style
                    .motion
                    .map(|motion| terminal::agent::AgentCaretMotion {
                        distance_px: motion.distance_px,
                        rotate_deg: motion.rotate_deg,
                        period_ms: motion.period_ms,
                    }),
                marks: style
                    .marks
                    .into_iter()
                    .filter(|mark| !mark.icon.trim().is_empty())
                    .map(|mark| terminal::agent::RawAgentCaretMark {
                        icon: terminal::agent::AgentIconSource::from_extension_str(
                            &mark.icon,
                            &extension_dir,
                        ),
                        color: mark.color,
                        position: agent_overlay_position(mark.position),
                        pulse_ms: mark.pulse_ms,
                    })
                    .collect(),
                tooltip: style.tooltip,
                recheck_ms: style.recheck_ms,
            })
        }
        .boxed()
    }

    fn agent_view_action(
        &self,
        action: String,
        context: terminal::agent::AgentViewContext,
    ) -> futures::future::BoxFuture<'static, Option<terminal::agent::AgentViewEffect>> {
        let extension = self.extension.clone();
        let extension_dir = self.extension_dir.clone();
        let context = extension_view_context(context);
        async move {
            let effect = extension
                .terminal_view_action(action, context)
                .await
                .log_err()??;
            Some(match effect {
                extension::TerminalViewEffect::TypeText(text) => {
                    terminal::agent::AgentViewEffect::TypeText(text)
                }
                extension::TerminalViewEffect::SendLine(text) => {
                    terminal::agent::AgentViewEffect::SendLine(text)
                }
                extension::TerminalViewEffect::OpenLink(link) => {
                    terminal::agent::AgentViewEffect::OpenLink(link)
                }
                extension::TerminalViewEffect::Copy(text) => {
                    terminal::agent::AgentViewEffect::Copy(text)
                }
                extension::TerminalViewEffect::Menu(items) => {
                    terminal::agent::AgentViewEffect::Menu(
                        items
                            .into_iter()
                            .filter(|item| !item.action.trim().is_empty())
                            .map(|item| terminal::agent::AgentMenuItem {
                                label: item.label.into(),
                                icon: item
                                    .icon
                                    .as_deref()
                                    .filter(|icon| !icon.trim().is_empty())
                                    .map(|icon| {
                                        terminal::agent::AgentIconSource::from_extension_str(
                                            icon,
                                            &extension_dir,
                                        )
                                    }),
                                action: item.action.into(),
                                separator_before: item.separator_before,
                            })
                            .collect(),
                    )
                }
                extension::TerminalViewEffect::Refresh => terminal::agent::AgentViewEffect::Refresh,
                extension::TerminalViewEffect::OpenPanel => {
                    terminal::agent::AgentViewEffect::OpenPanel
                }
            })
        }
        .boxed()
    }
}

fn extension_view_context(
    context: terminal::agent::AgentViewContext,
) -> extension::TerminalViewContext {
    let presence = match context.status.presence {
        terminal::agent::AgentPresence::Empty => extension::TerminalAgentPresence::Empty,
        terminal::agent::AgentPresence::Idle => extension::TerminalAgentPresence::Idle,
        terminal::agent::AgentPresence::Busy => extension::TerminalAgentPresence::Busy,
    };
    extension::TerminalViewContext {
        agent_id: context.kind.id().to_owned(),
        pid: context.pid,
        status: extension::TerminalAgentStatus {
            presence,
            background: context.status.background,
            loops: context.status.loops,
            asking: context.status.asking,
            status_label: context.status_label,
        },
        badges: context.badges,
        done: context.done,
        active: context.active,
        width_px: context.width_px,
    }
}

fn extension_view_slot(slot: terminal::agent::AgentViewSlot) -> extension::TerminalViewSlot {
    match slot {
        terminal::agent::AgentViewSlot::Tab => extension::TerminalViewSlot::Tab,
        terminal::agent::AgentViewSlot::Header => extension::TerminalViewSlot::Header,
        terminal::agent::AgentViewSlot::Peek => extension::TerminalViewSlot::Peek,
        terminal::agent::AgentViewSlot::HeaderPeek => extension::TerminalViewSlot::HeaderPeek,
        terminal::agent::AgentViewSlot::Panel => extension::TerminalViewSlot::Panel,
    }
}

fn agent_view_slot(slot: extension::TerminalViewSlot) -> terminal::agent::AgentViewSlot {
    match slot {
        extension::TerminalViewSlot::Tab => terminal::agent::AgentViewSlot::Tab,
        extension::TerminalViewSlot::Header => terminal::agent::AgentViewSlot::Header,
        extension::TerminalViewSlot::Peek => terminal::agent::AgentViewSlot::Peek,
        extension::TerminalViewSlot::HeaderPeek => terminal::agent::AgentViewSlot::HeaderPeek,
        extension::TerminalViewSlot::Panel => terminal::agent::AgentViewSlot::Panel,
    }
}

fn agent_view_kind(
    kind: extension::TerminalViewKind,
    extension_dir: &std::path::Path,
) -> terminal::agent::AgentViewKind {
    let layout = |layout: extension::TerminalViewLayout| terminal::agent::AgentViewLayout {
        gap: layout.gap,
        align: match layout.align {
            extension::TerminalViewAlign::Start => terminal::agent::AgentViewAlign::Start,
            extension::TerminalViewAlign::Center => terminal::agent::AgentViewAlign::Center,
            extension::TerminalViewAlign::End => terminal::agent::AgentViewAlign::End,
            extension::TerminalViewAlign::Between => terminal::agent::AgentViewAlign::Between,
        },
        wrap: layout.wrap,
    };
    match kind {
        extension::TerminalViewKind::Row(row) => terminal::agent::AgentViewKind::Row(layout(row)),
        extension::TerminalViewKind::Column(column) => {
            terminal::agent::AgentViewKind::Column(layout(column))
        }
        extension::TerminalViewKind::Text(text) => {
            terminal::agent::AgentViewKind::Text(terminal::agent::AgentViewText {
                text: text.text.into(),
                size: match text.size {
                    extension::TerminalViewTextSize::XSmall => {
                        terminal::agent::AgentViewTextSize::XSmall
                    }
                    extension::TerminalViewTextSize::Small => {
                        terminal::agent::AgentViewTextSize::Small
                    }
                    extension::TerminalViewTextSize::Default => {
                        terminal::agent::AgentViewTextSize::Default
                    }
                },
                bold: text.bold,
                truncate: text.truncate,
            })
        }
        extension::TerminalViewKind::Icon(icon) => terminal::agent::AgentViewKind::Icon(
            terminal::agent::AgentIconSource::from_extension_str(&icon, extension_dir),
        ),
        extension::TerminalViewKind::Pill(text) => {
            terminal::agent::AgentViewKind::Pill(text.into())
        }
        extension::TerminalViewKind::Dot(size) => terminal::agent::AgentViewKind::Dot(size),
        extension::TerminalViewKind::Meter(percent) => {
            terminal::agent::AgentViewKind::Meter(percent)
        }
        extension::TerminalViewKind::Spinner(size) => terminal::agent::AgentViewKind::Spinner(size),
        extension::TerminalViewKind::Divider => terminal::agent::AgentViewKind::Divider,
        extension::TerminalViewKind::Ring { percent, size } => {
            terminal::agent::AgentViewKind::Ring { percent, size }
        }
        extension::TerminalViewKind::Overlay(position) => {
            terminal::agent::AgentViewKind::Overlay(agent_overlay_position(position))
        }
    }
}

fn agent_overlay_position(
    position: extension::TerminalIconOverlayPosition,
) -> terminal::agent::AgentIconOverlayPosition {
    match position {
        extension::TerminalIconOverlayPosition::TopLeft => {
            terminal::agent::AgentIconOverlayPosition::TopLeft
        }
        extension::TerminalIconOverlayPosition::TopRight => {
            terminal::agent::AgentIconOverlayPosition::TopRight
        }
        extension::TerminalIconOverlayPosition::BottomLeft => {
            terminal::agent::AgentIconOverlayPosition::BottomLeft
        }
        extension::TerminalIconOverlayPosition::BottomRight => {
            terminal::agent::AgentIconOverlayPosition::BottomRight
        }
        extension::TerminalIconOverlayPosition::Top => {
            terminal::agent::AgentIconOverlayPosition::Top
        }
        extension::TerminalIconOverlayPosition::Right => {
            terminal::agent::AgentIconOverlayPosition::Right
        }
        extension::TerminalIconOverlayPosition::Bottom => {
            terminal::agent::AgentIconOverlayPosition::Bottom
        }
        extension::TerminalIconOverlayPosition::Left => {
            terminal::agent::AgentIconOverlayPosition::Left
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn prepared_cmd_task(command_arg: &str) -> SpawnInTerminal {
        SpawnInTerminal {
            command: Some("cmd.exe".to_string()),
            args: vec!["/S".to_string(), "/C".to_string(), command_arg.to_string()],
            shell: Shell::Program("cmd.exe".to_string()),
            ..SpawnInTerminal::default()
        }
    }

    #[test]
    fn formats_prepared_cmd_task_for_powershell_activation() {
        let task = prepared_cmd_task("\"echo Hi there\"");

        assert_eq!(
            format_task_for_activation(&task, ShellKind::PowerShell, "powershell.exe", true),
            "&cmd.exe /S /C '\"echo Hi there\"'"
        );
    }

    #[test]
    fn formats_prepared_cmd_task_for_cmd_activation() {
        let task = prepared_cmd_task("\"echo Hi there\"");

        assert_eq!(
            format_task_for_activation(&task, ShellKind::Cmd, "cmd.exe", true),
            "cmd.exe /S /C \"echo Hi there\""
        );
    }

    #[test]
    fn formats_prepared_cmd_task_with_shell_args_for_activation() {
        let task = SpawnInTerminal {
            command: Some("cmd.exe".to_string()),
            args: vec![
                "/D".to_string(),
                "/S".to_string(),
                "/C".to_string(),
                "\"echo Hi there\"".to_string(),
            ],
            shell: Shell::WithArguments {
                program: "cmd.exe".to_string(),
                args: vec!["/D".to_string()],
                title_override: None,
            },
            ..SpawnInTerminal::default()
        };

        assert_eq!(
            format_task_for_activation(&task, ShellKind::PowerShell, "powershell.exe", true),
            "&cmd.exe /D /S /C '\"echo Hi there\"'"
        );
    }

    #[test]
    fn formats_prepared_cmd_task_with_single_quote_for_powershell_activation() {
        let task = prepared_cmd_task("\"echo It's fine\"");

        assert_eq!(
            format_task_for_activation(&task, ShellKind::PowerShell, "powershell.exe", true),
            "&cmd.exe /S /C '\"echo It''s fine\"'"
        );
    }

    #[test]
    fn formats_non_cmd_task_for_activation() {
        let task = SpawnInTerminal {
            command: Some("cargo".to_string()),
            args: vec!["test".to_string(), "some test".to_string()],
            shell: Shell::System,
            ..SpawnInTerminal::default()
        };

        assert_eq!(
            format_task_for_activation(&task, ShellKind::PowerShell, "powershell.exe", true),
            "&cargo test 'some test'"
        );
    }
}
