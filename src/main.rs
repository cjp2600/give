#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod accessibility;
mod appearance;
mod find_view;
mod image_view;
mod project_launch;
mod prompt_bar;
mod rcli_pulse;
mod rcli_view;
mod saved_replies_view;
mod selection_tts;
mod settings_view;
mod terminal_link;
mod terminal_view;
mod ui;

use gpui::{actions, prelude::*, *};
use gpui_component::Root;
use std::{borrow::Cow, path::PathBuf};

struct Assets;
impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        Ok(match path {
            "give-master.png" => Some(Cow::Borrowed(include_bytes!(
                "../assets/icons/give-master.png"
            ))),
            "icons/folder.svg" => Some(Cow::Borrowed(include_bytes!("../assets/ui/folder.svg"))),
            "icons/folder-open.svg" => Some(Cow::Borrowed(include_bytes!(
                "../assets/ui/folder-open.svg"
            ))),
            "icons/panel-right.svg" => Some(Cow::Borrowed(include_bytes!(
                "../assets/ui/panel-right.svg"
            ))),
            "icons/panel-left.svg" => {
                Some(Cow::Borrowed(include_bytes!("../assets/ui/panel-left.svg")))
            }
            "icons/file.svg" => Some(Cow::Borrowed(include_bytes!("../assets/ui/file.svg"))),
            "icons/code.svg" => Some(Cow::Borrowed(include_bytes!("../assets/ui/code.svg"))),
            "icons/branch.svg" => Some(Cow::Borrowed(include_bytes!("../assets/ui/branch.svg"))),
            "icons/history.svg" => Some(Cow::Borrowed(include_bytes!("../assets/ui/history.svg"))),
            "icons/chevron-right.svg" => Some(Cow::Borrowed(include_bytes!(
                "../assets/ui/chevron-right.svg"
            ))),
            "icons/chevron-down.svg" => Some(Cow::Borrowed(include_bytes!(
                "../assets/ui/chevron-down.svg"
            ))),
            "icons/search.svg" => Some(Cow::Borrowed(include_bytes!("../assets/ui/search.svg"))),
            "icons/file-plus.svg" => {
                Some(Cow::Borrowed(include_bytes!("../assets/ui/file-plus.svg")))
            }
            "icons/locate.svg" => Some(Cow::Borrowed(include_bytes!("../assets/ui/locate.svg"))),
            "icons/terminal.svg" => {
                Some(Cow::Borrowed(include_bytes!("../assets/ui/terminal.svg")))
            }
            "icons/config.svg" => Some(Cow::Borrowed(include_bytes!("../assets/ui/config.svg"))),
            "icons/eye.svg" => Some(Cow::Borrowed(include_bytes!("../assets/ui/eye.svg"))),
            "icons/bookmark.svg" => {
                Some(Cow::Borrowed(include_bytes!("../assets/ui/bookmark.svg")))
            }
            "icons/markdown.svg" => {
                Some(Cow::Borrowed(include_bytes!("../assets/ui/markdown.svg")))
            }
            // Also the icon of gpui-component's own spinners, as in a loading button.
            "icons/loader.svg" => Some(Cow::Borrowed(include_bytes!("../assets/ui/loader.svg"))),
            _ => None,
        })
    }
    fn list(&self, prefix: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok([
            "give-master.png",
            "icons/folder.svg",
            "icons/folder-open.svg",
            "icons/file.svg",
            "icons/panel-right.svg",
            "icons/panel-left.svg",
            "icons/code.svg",
            "icons/branch.svg",
            "icons/history.svg",
            "icons/chevron-right.svg",
            "icons/chevron-down.svg",
            "icons/search.svg",
            "icons/file-plus.svg",
            "icons/locate.svg",
            "icons/terminal.svg",
            "icons/config.svg",
            "icons/eye.svg",
            "icons/bookmark.svg",
            "icons/markdown.svg",
            "icons/loader.svg",
        ]
        .into_iter()
        .filter(|path| path.starts_with(prefix))
        .map(Into::into)
        .collect())
    }
}

actions!(
    give,
    [
        Quit,
        OpenRepository,
        OpenSettings,
        OpenRcli,
        Refresh,
        Commit,
        NextFile,
        PreviousFile,
        SwitchPane,
        ToggleDeletions,
        NextChange,
        ActivateRow,
        CollapseRow,
        ExpandRow,
        PageDown,
        PageUp,
        FirstRow,
        LastRow,
        CopyDiff,
        ClosePreview,
        ShowAgentReply,
        ShowSavedReplies,
        ToggleTerminal,
        ToggleSidebar,
        ToggleHistory,
        CopyPath,
        PasteFiles,
        Find,
        SelectAllText,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        ReviewBranch,
        ExitReview,
        PickerUp,
        PickerDown,
        PickerCancel,
        PickerOpenActions,
        PickerBack,
        PickerAccept
    ]
);

#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = give, no_json)]
pub struct OpenRecentProject {
    path: PathBuf,
}

fn update_dock_menu(projects: &[PathBuf], cx: &App) {
    #[cfg(not(target_os = "macos"))]
    let _ = (projects, cx);
    #[cfg(target_os = "macos")]
    cx.set_dock_menu(
        projects
            .iter()
            .map(|path| {
                MenuItem::action(
                    format!(
                        "{} — {}",
                        path.file_name().unwrap_or_default().to_string_lossy(),
                        give::recent::display(path)
                    ),
                    OpenRecentProject { path: path.clone() },
                )
            })
            .collect(),
    );
}

fn main() {
    give::panic_log::install();
    let mut initial = None;
    let mut review = None;
    let mut arguments = std::env::args_os().skip(1);
    while let Some(argument) = arguments.next() {
        let text = argument.to_string_lossy();
        if text == "--help" {
            println!(
                "give [repository] [--review <branch>]\n\nNative Git review on GPUI. Without a path, open a repository from the welcome screen.\n--review reviews a branch against main, like giv --review."
            );
            return;
        } else if text == "--review" {
            let Some(branch) = arguments.next() else {
                eprintln!("--review needs a branch name");
                std::process::exit(2);
            };
            review = Some(branch.to_string_lossy().into_owned());
        } else if let Some(branch) = text.strip_prefix("--review=") {
            review = Some(branch.to_owned());
        } else {
            initial = Some(PathBuf::from(argument));
        }
    }
    if review.is_some() && initial.is_none() {
        initial = std::env::current_dir().ok();
    }
    Application::new()
        .with_assets(Assets)
        .run(move |cx: &mut App| {
            gpui_component::init(cx);
            terminal_view::init(cx);
            find_view::init(cx);
            appearance::init(cx);
            cx.on_action(|_: &Quit, cx| cx.quit());
            cx.bind_keys([
                KeyBinding::new("secondary-c", CopyPath, Some("Give && !Input && !Terminal")),
                KeyBinding::new(
                    "secondary-v",
                    PasteFiles,
                    Some("Give && !Input && !Terminal"),
                ),
                KeyBinding::new("secondary-f", Find, Some("Give && !Terminal")),
                KeyBinding::new(
                    "secondary-a",
                    SelectAllText,
                    Some("Give && !Input && !Terminal"),
                ),
                KeyBinding::new(
                    "shift-left",
                    SelectLeft,
                    Some("Give && !Input && !Terminal"),
                ),
                KeyBinding::new(
                    "shift-right",
                    SelectRight,
                    Some("Give && !Input && !Terminal"),
                ),
                KeyBinding::new("shift-up", SelectUp, Some("Give && !Input && !Terminal")),
                KeyBinding::new(
                    "shift-down",
                    SelectDown,
                    Some("Give && !Input && !Terminal"),
                ),
                KeyBinding::new("secondary-2", ToggleTerminal, Some("Give")),
                KeyBinding::new("secondary-b", ToggleTerminal, Some("Give")),
                KeyBinding::new("secondary-1", ToggleSidebar, Some("Give")),
                KeyBinding::new("secondary-shift-l", ShowAgentReply, Some("Give")),
                KeyBinding::new("secondary-shift-s", ShowSavedReplies, Some("Give")),
                KeyBinding::new(
                    "secondary-w",
                    ClosePreview,
                    Some("Give && !Input && !Terminal"),
                ),
                KeyBinding::new("secondary-q", Quit, None),
                KeyBinding::new("secondary-,", OpenSettings, None),
                KeyBinding::new("secondary-o", OpenRepository, Some("Give")),
                KeyBinding::new("secondary-r", Refresh, Some("Give && !Terminal")),
                KeyBinding::new("secondary-enter", Commit, Some("Give && !Terminal")),
                KeyBinding::new("down", NextFile, Some("Give && !Input && !Terminal")),
                KeyBinding::new("up", PreviousFile, Some("Give && !Input && !Terminal")),
                KeyBinding::new("tab", SwitchPane, Some("Give && !Input && !Terminal")),
                KeyBinding::new("shift-tab", SwitchPane, Some("Give && !Input && !Terminal")),
                KeyBinding::new("d", ToggleDeletions, Some("Give && !Input && !Terminal")),
                KeyBinding::new("в", ToggleDeletions, Some("Give && !Input && !Terminal")),
                KeyBinding::new("space", NextChange, Some("Give && !Input && !Terminal")),
                KeyBinding::new("ctrl-n", NextChange, Some("Give && !Input && !Terminal")),
                KeyBinding::new("j", NextFile, Some("Give && !Input && !Terminal")),
                KeyBinding::new("о", NextFile, Some("Give && !Input && !Terminal")),
                KeyBinding::new("k", PreviousFile, Some("Give && !Input && !Terminal")),
                KeyBinding::new("л", PreviousFile, Some("Give && !Input && !Terminal")),
                KeyBinding::new("enter", ActivateRow, Some("Give && !Input && !Terminal")),
                KeyBinding::new("left", CollapseRow, Some("Give && !Input && !Terminal")),
                KeyBinding::new("right", ExpandRow, Some("Give && !Input && !Terminal")),
                KeyBinding::new("pagedown", PageDown, Some("Give && !Input && !Terminal")),
                KeyBinding::new("pageup", PageUp, Some("Give && !Input && !Terminal")),
                KeyBinding::new("home", FirstRow, Some("Give && !Input && !Terminal")),
                KeyBinding::new("end", LastRow, Some("Give && !Input && !Terminal")),
                KeyBinding::new("secondary-shift-c", CopyDiff, Some("Give && !Terminal")),
                KeyBinding::new("secondary-shift-r", ReviewBranch, Some("Give && !Terminal")),
                KeyBinding::new("up", PickerUp, Some("BranchPicker > Input")),
                KeyBinding::new("down", PickerDown, Some("BranchPicker > Input")),
                KeyBinding::new("escape", PickerCancel, Some("BranchPicker")),
                KeyBinding::new("right", PickerOpenActions, Some("BranchPicker > Input")),
                KeyBinding::new("up", PickerUp, Some("BranchActions")),
                KeyBinding::new("down", PickerDown, Some("BranchActions")),
                KeyBinding::new("enter", PickerAccept, Some("BranchActions")),
                KeyBinding::new("left", PickerBack, Some("BranchActions")),
                KeyBinding::new("escape", PickerBack, Some("BranchActions")),
            ]);
            cx.set_menus(vec![
                Menu {
                    name: "give".into(),
                    items: vec![
                        MenuItem::action("Settings…", OpenSettings),
                        MenuItem::separator(),
                        MenuItem::action("Quit give", Quit),
                    ],
                },
                Menu {
                    name: "File".into(),
                    items: vec![
                        MenuItem::action("Open Repository…", OpenRepository),
                        MenuItem::action("Settings…", OpenSettings),
                        MenuItem::action("Refresh", Refresh),
                        MenuItem::action("Close Preview", ClosePreview),
                    ],
                },
                Menu {
                    name: "View".into(),
                    items: vec![
                        MenuItem::action("Toggle Left Sidebar", ToggleSidebar),
                        MenuItem::action("Toggle Right Terminal", ToggleTerminal),
                        MenuItem::action("Toggle Git History", ToggleHistory),
                        MenuItem::action("Agent's Last Reply", ShowAgentReply),
                        MenuItem::action("Responses…", ShowSavedReplies),
                    ],
                },
                Menu {
                    name: "Changes".into(),
                    items: vec![
                        MenuItem::action("Switch Tree / Preview", SwitchPane),
                        MenuItem::action("Show / Hide Deleted Lines", ToggleDeletions),
                        MenuItem::action("Next Change", NextChange),
                        MenuItem::action("Copy Diff", CopyDiff),
                        MenuItem::action("Commit Staged Changes", Commit),
                    ],
                },
                Menu {
                    name: "rcli".into(),
                    items: vec![MenuItem::action("rcli Panel…", OpenRcli)],
                },
                Menu {
                    name: "Review".into(),
                    items: vec![
                        MenuItem::action("Review Branch…", ReviewBranch),
                        MenuItem::action("Exit Review", ExitReview),
                    ],
                },
            ]);
            let bounds = Bounds::centered(None, size(px(1280.), px(840.)), cx);
            let window = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(900.), px(600.))),
                    titlebar: Some(gpui_component::TitleBar::title_bar_options()),
                    ..Default::default()
                },
                |window, cx| {
                    let view =
                        cx.new(|cx| ui::Give::new(initial.clone(), review.clone(), window, cx));
                    let project_view = view.downgrade();
                    let project_window = window.window_handle();
                    cx.on_action(move |_: &OpenSettings, cx| {
                        cx.defer(move |cx| {
                            let _ = project_window.update(cx, |_, window, cx| {
                                cx.activate(true);
                                window.activate_window();
                                settings_view::open(window, cx);
                            });
                        });
                    });
                    // Quit from anywhere — the menu, ⌘Q without focus in the project —
                    // asks about an agent in the window's terminal first. Registered
                    // after the plain quit handler, this one answers the action.
                    let quit_view = view.downgrade();
                    cx.on_action(move |_: &Quit, cx| {
                        let view = quit_view.clone();
                        cx.defer(move |cx| {
                            let asked = project_window.update(cx, |_, window, cx| {
                                view.update(cx, |view, cx| {
                                    if view.rcli_may_close(window, cx, |_, cx| cx.quit()) {
                                        return false;
                                    }
                                    cx.activate(true);
                                    window.activate_window();
                                    true
                                })
                                .unwrap_or(false)
                            });
                            if !asked.unwrap_or(false) {
                                cx.quit();
                            }
                        });
                    });
                    cx.on_action(move |action: &OpenRecentProject, cx| {
                        let view = project_view.clone();
                        let path = action.path.clone();
                        // Menu actions can arrive while GPUI is dispatching into this
                        // window. Re-enter it only after that dispatch has finished.
                        cx.defer(move |cx| {
                            let _ = project_window.update(cx, |_, window, cx| {
                                let _ = view.update(cx, |view, cx| {
                                    cx.activate(true);
                                    window.activate_window();
                                    view.request_open(path, window, cx);
                                });
                            });
                        });
                    });
                    cx.new(|cx| Root::new(view, window, cx))
                },
            );
            match window {
                Ok(_) => cx.activate(true),
                Err(error) => {
                    eprintln!("Could not open give: {error:#}");
                    cx.quit();
                }
            }
            cx.on_window_closed(|cx| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
        });
}
