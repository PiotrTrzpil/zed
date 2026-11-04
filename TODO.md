# Scratchpad — still to do

The feature is written but has never been compiled or tested. Do not treat it as done until `cargo check` is clean and the behavior below is confirmed.

## Compile and fix

- Check the crates that changed: `workspace`, `editor`, `recent_projects`, `cli`, `zed`.
- `AsyncApp::update` returns the closure's value, not a `Result`. Call sites in `scratchpad::open`, `handle_open_request`, `handle_cli_connection`, and the recent-project openers were adjusted for that. Inside `spawn_in`, `cx` is an `AsyncWindowContext`, whose own `update` takes `(&mut Window, &mut App)` and returns `Result`. Confirm the sidebar opener (`sidebar_recent_projects.rs`) resolves to `AsyncApp::update` and that `.await` is on the `Task`, not on a `Result<Task>`.
- `canonical_directory_slot().set` in `crates/workspace/src/scratchpad.rs` uses `let _ =` on a fallible call. The repo lint disallows that. Match on the `Result` (already-set is fine).
- `navigate_history_impl` in `crates/workspace/src/workspace.rs` revives a closed untitled scratch tab outside the pane borrow. Confirm it borrows `window` legally and that the `PendingNavigation` match returns the existing `cx.spawn_in` task.
- `Editor::scratch_save_name` reads the first lines via `snapshot.text.chars_at`. Confirm that snapshot is `language::BufferSnapshot` and that `0usize` satisfies `ToOffset`.

## Behavior still unverified

- `workspace: open scratchpad`, the File menu item, and the Dock menu item open one Scratchpad window and activate it if it is already open. A normal project window is left alone.
- Identity is the key-value entry `scratchpad-workspace-id` plus the exact saved roots passed to `Workspace::new_local`. Extra files are opened only after that, so the stored id still matches.
- Closing the window or quitting restores tabs, splits, cursors, and unsaved buffers. There is no “save untitled?” prompt. `prepare_to_close` allows hot exit for a scratchpad, and editors force `BufferSerialization::All` even when “restore unsaved buffers” is off.
- `cmd-n` in the Scratchpad creates an untitled buffer, sets Markdown when that language loads, and turns off content language detection. If Markdown fails to load, detection stays on.
- `cmd-s` / Save All / Overwrite on an untitled scratch tab writes into `paths::data_dir()/scratchpad` with no OS dialog. The name comes from the first non-empty line (heading marks stripped, ASCII slug, max 80) or `scratch-YYYY-MM-DD-HHMM` in UTC, with the language suffix (`md` if unset, `txt` for Plain Text), deduped with `-2`, `-3`, …
- `cmd-shift-s` still opens the OS save dialog.
- `cmd-w` on an untitled scratch tab closes with no modal. `cmd-w` on an external file with unsaved edits still prompts or autosaves.
- `cmd-shift-t` / pane: reopen closed item brings an untitled scratch tab back (strong refs, cap 32).
- Drag, `cmd-o`, or `zed --scratch path` (including `path:line:column`) adds a loose file as a single-file worktree and opens a tab. The project panel lists the managed directory before those loose files. Closing an external file’s tab removes that single-file worktree. Files inside the managed directory stay.
- Recent Projects and the sidebar recents list pin this workspace first, label it “Scratchpad”, and open it with `scratchpad::open` instead of merging it into the current window.
- `garbage_collect_workspaces` does not delete a workspace whose paths include the scratch directory.
- `zed --scratch` with no paths still opens the Scratchpad (CLI binary and the `zed` binary args).
- Window title is `Scratchpad`.

## Left as-is on purpose

- The first open of the managed directory can still show the trust modal.
- The welcome screen’s recent list was not changed.
- The project panel was not rewritten; it already sorts directory worktrees before single-file ones.
