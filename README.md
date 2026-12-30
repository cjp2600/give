# give

**The terminal-first IDE for product builders.**

Run your tools and coding agents in the terminal. See what changed, review it in context, and take it through Git to a commit and push.

give is an open-source, native workspace that brings a real terminal, live change review, and everyday Git operations into one place. It is built in Rust with [GPUI](https://gpui.rs/), the GPU-accelerated UI framework from the creators of [Zed](https://zed.dev/).

![give showing signup validation changes alongside a terminal and commit panel](docs/images/workspace.png)

## Project connections

Give needs an rcli build with `connect --background` and a configured VPS.
Opening a project waits for the first two-way sync, including in Shell mode.
If connection or sync fails, the current workspace stays open.

Open **Connections** from the welcome screen or the rcli menu. Connect a
folder or a recent project without opening it. Each connected project has separate controls for Claude, Codex, Antigravity
and OpenCode. Use **Start** to run different agents together, **Resume** to
choose a saved conversation, and **Open terminal** to work with a running
agent, including one started on the phone. Stop an agent to keep
sync running, or disconnect an idle project to end sync. Closing a project
leaves its connection available on the Mac. Select **1** under Running agents
to confirm switches between connected projects.

### Reconnect from iPhone

In Connections, choose **Install service** to start the Mac service at login.
For a connected project open **Manage → Allow iPhone reconnect**. Once
registered, a disconnected folder stays listed and can be reopened on the
phone while the Mac is online. Use **Unregister** to remove that permission.
Removing the service preserves registrations. Requires rcli with `service` support.

### Task queue

Choose **Connections → Tasks → New task**, select a registered folder, enter a
prompt and optionally a delay such as 30m. Choose Codex or Claude.
Use **Refresh** to check progress. **View reply** shows the task and the
agent's answer separately. **Open session** continues that exact conversation
in the terminal. Give asks before switching away from a busy agent. Queued
tasks can be cancelled. An active agent holds its project until stopped.

## Built around the way you work

Product work moves between an idea, a command, an agent, a diff, and the next iteration. give keeps that loop visible: your tools do the work in the terminal while the surrounding workspace helps you understand and ship the result.

Open a project and the terminal takes the available workspace. Open a file and its preview appears beside the terminal. Close the last preview and the terminal expands again. Your shell keeps running throughout.

| Capability | What you can do |
| --- | --- |
| Real terminal | Run your shell, CLI tools, development servers, tests, and coding agents on a PTY. Each project has its own session. |
| Quick terminal | Open a separate shell in a centered modal for a short command while the main session keeps running. |
| Live change review | Follow staged, unstaged, and untracked changes in a file tree. Review changes inside the full file, with syntax highlighting and change navigation. |
| Rich previews | Read rendered Markdown and view images and SVGs, with a source toggle where available. |
| Git workflow | Stage files, commit, commit and push, switch branches, fetch, pull, merge, and abort a merge. |
| Branch review | Compare a branch with its base and inspect immutable file versions. GitLab merge request refs are supported through glab. |
| Commit history | Browse reachable commits, inspect their messages and changed files, and copy commit hashes. |
| Context for your tools | Copy paths, line references, or selected code with its location. Paste clipboard images into the terminal as saved file paths. |

## From a working session to a shipped change

1. **Open a repository.** Start your tools or an agent in the project terminal.
2. **Follow the changes.** The file tree updates as the working tree changes. Switch to **Catalog** to browse disk files and folders, including hidden and Git-ignored entries (shown in orange with a `!` file badge). Git's internal `.git` entries stay hidden.
3. **Review in context.** Open file previews, find text, jump between changes, and inspect branch history.
4. **Commit and publish.** Stage the files you want, write a message, and choose **Commit** or **Commit + Push** from the button's arrow menu.

Commits use the existing staged index. Commit + Push publishes the current branch with the same name, using its configured push or tracking remote. If the commit succeeds but push fails, give reports the local commit separately so you can retry the push.

On macOS, select a folder in **Catalog** and press **⌘V** or choose **Paste** from its context menu to copy files from Finder into it. Selecting a file pastes alongside it; a file at the top level targets the project root. Clipboard images without a file become `image.png`, `image.tiff`, or another matching format. Existing names get a numbered suffix. Right-click a catalog file and choose **Delete**, below the separator, then confirm to move it to the system Trash. Pasted and deleted files update the tree at once; their Git colors settle on the following background scan.

Right-click any folder in **Changes** or **Catalog** and choose **New file…** to open a modal: type the file name at the top (subfolders like `notes/todo.md` are created as needed) and its contents below. **Create** or **Enter** in the name field writes the file and opens it in a new preview tab; an existing name is never overwritten.

### Open a file from terminal output

Hold **Ctrl** (or **⌘** on macOS) over a project path in either terminal. The link is underlined and the cursor becomes a pointer. Click `src/main.rs:42` or `src/main.rs#L42` to open line 42 in the preview. A path without a line number opens at the beginning of the file.

### Copy terminal output by paragraph

Hover over terminal output to softly highlight a block of text. Empty lines separate blocks; wrapped lines stay together. Right-click and choose **Copy block** to copy the entire paragraph as plain text, including its portion outside the viewport in retained scrollback. Indentation and explicit line breaks are preserved. The menu also offers **Copy selection**, **Paste**, and **Select all**.

Use **Shift+F10** to open the menu at the terminal cursor. When a terminal program handles mouse input, hold **Shift** while hovering or right-clicking to use give's block controls.

On macOS, **Read block** also sends the exact block to your installed Selection TTS (`spp`) using `~/.local/bin/read-selection --stdin`. The text stays on the clipboard. This personal integration uses the same speech service as ⌘3, without synthesizing keystrokes or needing Accessibility access for give. A new block replaces the current speech.

### A second shell, when you need it

Click the terminal icon in the shell header to open **Quick terminal**. Run a test, check a command, or inspect a file while your main process continues. Close the modal with **×**, **⌘W**, or a click outside to return to the main terminal.

The quick shell retains its state when you close and reopen it. Project sessions remain available while the app is running.

Drag a selection past the top or bottom edge of either terminal and the history scrolls with it, faster the further the pointer goes, so long output such as an error that started off screen can be selected and copied in full.

### The agent's last reply

Open **rcli → Plugins** to toggle installed plugins for Claude or Codex. **This project** overrides the global defaults. **Use global settings** clears both overrides for a plugin. Under **Global**, disabling a marketplace pauses all its plugins across projects. Start a new agent process to apply changes.

While an rcli agent runs for the project, an eye icon appears next to the quick terminal icon. It opens the agent's last reply, read from `rcli last-message`, in a modal: rendered Markdown by default, or **Source** for the original text. Both views are selectable; **Copy all** copies the whole reply as Markdown.

**Save** sends the displayed Markdown to the project's shared rcli Responses library on the VPS. The suggested title includes the date, agent and session. Open **Responses** in the title bar (⌘⇧S or **View → Responses…**) to search titles and text, switch between this project and all projects, rename or delete a response, or open it in a tab and choose **Edit**. Choose **New response** to write Markdown yourself. Give suggests the date, time and project name as the title. **All Responses** on the welcome screen lets you browse without opening a repository. When creating a response there, pick the project folder first.

Install a version of rcli with `response context` and `response sync`. Give reads from a separate SQLite cache per VPS configuration. It refreshes at launch, on window activation, when opening Responses and every 30 seconds while active. **Refresh** checks immediately. Cached responses remain readable and searchable offline. Changes require the VPS. The former `saved_replies.sqlite` file is ignored and never uploaded.

![A quick terminal modal over the main review workspace](docs/images/quick-terminal.png)

<details>
<summary>Start screen</summary>

![The give start screen with its orange wordmark and open-project action](docs/images/welcome.png)

</details>

## Get started

Download a prebuilt package from the [latest release](https://github.com/cjp2600/give/releases/latest). give is in early development; the Linux package is a preview.

| Platform | Download | Installation |
| --- | --- | --- |
| macOS — Apple Silicon and Intel | [Universal DMG](https://github.com/cjp2600/give/releases/download/v0.1.0/give-0.1.0-macos-universal.dmg) · [ZIP](https://github.com/cjp2600/give/releases/download/v0.1.0/give-0.1.0-macos-universal.zip) | Move give.app to Applications. Developer ID signed; notarized by Apple. |
| Linux — x86_64 | [tar.gz](https://github.com/cjp2600/give/releases/download/v0.1.0/give-0.1.0-linux-x64.tar.gz) | Extract and run `./give`. Requires glibc 2.36+, X11 or Wayland, libxkbcommon, and a working Vulkan driver. |

Windows builds are optional and are not included in this release. Install Git and make it available on PATH on every platform. Rust and Xcode are only needed when building from source.

Verify downloads with [SHA256SUMS](https://github.com/cjp2600/give/releases/download/v0.1.0/SHA256SUMS). [Third-party license notices](https://github.com/cjp2600/give/releases/download/v0.1.0/THIRD-PARTY-NOTICES.txt) are included with the release.

### Source requirements

- Git and Rust **1.94 or newer**.
- On macOS, Xcode with the macOS SDK. On Apple Silicon, use an **aarch64** Rust toolchain so native dependencies can load libclang.
- Your usual shell and command-line tools.
- Optional: [glab](https://gitlab.com/gitlab-org/cli) with an authenticated session for GitLab merge request review.

GPUI's runtime shader feature is enabled, so a separate Metal compiler download is not required.

### Run from source on macOS

Clone the repository and launch give:

```sh
git clone https://github.com/cjp2600/give.git
cd give

# Build and launch give.
make run

# Open a project immediately.
make run ARGS=/path/to/project

# Review a branch against its base.
make run ARGS="/path/to/project --review feature/signup"
```

You can also open a repository from the start screen or with **⌘O**.

The first project opens directly in the current window. Once a project is open, choosing another from the app, recent projects, or the macOS Dock menu asks whether to replace it or open a new give process. Choose **Open in New Process** to keep the current window and terminal session running, or **Cancel** to stay where you are.

### Build a macOS app

```sh
# Create an optimized bundle at dist/give.app.
make app

# Build and copy the bundle to /Applications/give.app.
# Quit the running copy before installing.
make install
```

## Settings and themes

Open **File → Settings…**, the toolbar's **Settings** button, or **⌘,**. Settings apply globally to every project. They are saved for future launches, and other running give processes pick up changes within about a second.

- **Appearance:** theme, source preview font size, and a shared monospace font.
- **Terminal:** font size, minimum grid width, and cursor blinking. Existing shells keep running.
- **Workspace:** refresh interval, the default display of deleted lines, recent-project limit, and Git history page size.

Choose from nineteen built-in themes: **give Dark**, **Nord**, **Dracula**, **Tokyo Night**, **Catppuccin Mocha**, **Catppuccin Latte**, **One Dark**, **Monokai**, **Gruvbox Dark**, **Gruvbox Light**, **Solarized Dark**, **Solarized Light**, **GitHub Dark**, **GitHub Light**, **Night Owl**, **Light Owl**, **Ayu Dark**, **Ayu Mirage**, and **Ayu Light**. Scroll the theme gallery to see all options, including six light themes. Themes cover panels, menus, dialogs, diffs, source highlighting, rendered Markdown, and the terminal palette. Selecting a theme previews it immediately; **Cancel** restores the saved theme. **Apply** saves all changes, and **Restore defaults** stages the original defaults for review before saving.

On macOS preferences live in `~/Library/Application Support/give/settings.json`; Linux uses `$XDG_CONFIG_HOME/give/settings.json` (or `~/.config/give/settings.json`), and Windows uses `%APPDATA%/give/settings.json`. Missing fields inherit defaults. Invalid edits retain the last valid settings until corrected. Palette definitions and upstream sources are documented in [assets/themes](assets/themes/README.md).

## Keyboard shortcuts

These are the macOS shortcuts. Navigation applies to the focused pane; text fields and terminal programs keep their normal input behavior.

| Shortcut | Action |
| --- | --- |
| **⌘O** | Open a repository |
| **⌘,** | Open global settings |
| **⌘1** | Show or hide the file tree |
| **⌘2** / **⌘B** | Show or hide the terminal while a file preview is open |
| **⌘W** | Close the active preview, or the quick terminal when it has focus |
| **⌘F** | Find text in the active preview or terminal |
| **⌘R** | Refresh the repository or branch review |
| **⌘⇧R** | Open branch review |
| **⌘↵** | Commit staged changes using the message field |
| **Tab** | Switch between tree and preview focus |
| **↑ / ↓** or **J / K** | Navigate the focused tree or source preview |
| **Space** / **Ctrl+N** | Jump to the next change in a source preview |
| **D** | Show or hide deleted lines |
| **⌘C** | Copy selected text, a path, or a source reference, depending on focus |
| **⌘V** | Paste files or a clipboard image into the focused Catalog folder (macOS) |

Open the bottom history panel with **Git** in the status bar or **View → Toggle Git History**.

## Development

```sh
make test    # Unit, GPUI, and temporary-repository integration tests.
make check   # Formatting checks and Clippy.
make fmt     # Format Rust source.
make build   # Build an optimized executable.
make icons   # Regenerate application icon exports.
```

The UI is rendered natively with GPUI and GPUI Component. The terminal uses Alacritty's terminal engine and portable-pty. Git reads, file loading, and syntax work run in the background; file trees and source previews use virtualized lists.

Source previews highlight Swift, Dart, Kotlin (including Gradle Kotlin scripts), Elixir, Julia, Zig, Vue, Svelte, GraphQL, Terraform, Dockerfiles and other languages. They also support JavaScript and TypeScript (`js`, `jsx`, `mjs`, `cjs`, `ts`, `tsx`, `mts`, `cts`), Astro with embedded scripts and styles, TOML, JSON and JSONC. Multiline comments and strings retain their highlighting when scrolling or showing deleted lines.

| Area | Source |
| --- | --- |
| Application and workspace | [src/main.rs](src/main.rs), [src/ui.rs](src/ui.rs) |
| Terminal engine and view | [src/terminal.rs](src/terminal.rs), [src/terminal_view.rs](src/terminal_view.rs) |
| Repository and branch operations | [src/git.rs](src/git.rs), [src/branches.rs](src/branches.rs) |
| File previews and caching | [src/preview.rs](src/preview.rs), [src/preview_cache.rs](src/preview_cache.rs) |
| Branch review and history | [src/review.rs](src/review.rs), [src/history.rs](src/history.rs), [src/history_view.rs](src/history_view.rs) |
| Integration coverage | [tests/](tests/) |

For terminal implementation notes, see [research/native-terminal.md](research/native-terminal.md). The original giv renderer supplies the golden fixtures used by the preview tests.

## Contributing

Issues and pull requests are welcome. Bug reports are most useful with reproduction steps, your OS version, and the command or Git state that triggers the problem. Use a small example repository when possible.

For changes to Git behavior, add coverage using disposable repositories. For UI behavior, use GPUI tests where possible. Run `make test` and `make check` before submitting a pull request.

## License

Licensed under the [MIT License](LICENSE).
