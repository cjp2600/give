use crate::{
    ActivateRow, ClosePreview, CollapseRow, Commit, CopyDiff, CopyPath, ExitReview, ExpandRow,
    Find, FirstRow, LastRow, NextChange, NextFile, OpenRcli, OpenRepository, PageDown, PageUp,
    PasteFiles, PickerAccept, PickerBack, PickerCancel, PickerDown, PickerOpenActions, PickerUp,
    PreviousFile, Quit, Refresh, ReviewBranch, SelectAllText, SelectDown, SelectLeft, SelectRight,
    SelectUp, ShowAgentReply, ShowSavedReplies, SwitchPane, ToggleDeletions, ToggleHistory,
    ToggleSidebar, ToggleTerminal,
};
use give::{
    branches, catalog,
    git::{ChangedFile, Diff, LineKind, Repository, Snapshot},
    path_reference, preview,
    preview_cache::{Key, PreviewCache, Slot, Syntax},
    recent,
    review::{self, Branch, Review},
    scrollbar,
    search::{self, SourceMatch},
    text_selection::{self, Point as TextPoint, Selection as TextSelection},
    tree::{self, RowKind, TreeRow},
    watch::ProjectWatcher,
};
use give::{settings, theme};
use gpui::{prelude::*, *};
use gpui_component::{
    Disableable, Sizable, TitleBar, WindowExt,
    button::{Button, ButtonVariants, DropdownButton},
    dialog::DialogButtonProps,
    input::{Input, InputEvent, InputState},
    menu::{ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem},
    text::TextView,
    tooltip::Tooltip,
};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::Duration,
};

/// What the left tree lists: only changed paths (the default) or every project file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TreeMode {
    Changes,
    Catalog,
}

impl TreeMode {
    fn label(self) -> &'static str {
        match self {
            Self::Changes => "CHANGES",
            Self::Catalog => "CATALOG",
        }
    }
}
const TREE_HEIGHT: f32 = 27.;

#[path = "agent_reply_view.rs"]
mod agent_reply_view;
#[path = "approval_view.rs"]
mod approval_view;
#[path = "history_view.rs"]
mod history_view;
#[path = "new_file_view.rs"]
mod new_file_view;
#[path = "rcli_menu.rs"]
mod rcli_menu;
pub(crate) use rcli_menu::Running;

pub struct Give {
    repo: Option<Repository>,
    accessibility: crate::accessibility::Text,
    accessible_diff: Option<Arc<Diff>>,
    accessible_selection: Option<TextSelection>,
    terminal: Option<Entity<crate::terminal_view::TerminalView>>,
    terminals: HashMap<PathBuf, Entity<crate::terminal_view::TerminalView>>,
    terminal_visible: bool,
    footer_agent_working: bool,
    terminal_width: f32,
    terminal_dragging: bool,
    sidebar_visible: bool,
    sidebar_width: f32,
    sidebar_dragging: bool,
    history: Entity<history_view::HistoryPanel>,
    history_visible: bool,
    history_height: f32,
    history_dragging: bool,
    /// What the open context menu's "Copy path" copies, set by the right-clicked row.
    context_copy: Option<ContextCopy>,
    context_catalog: Option<CatalogContext>,
    /// The folder a "New file…" menu item creates in; set for folder rows in both modes.
    context_new_file: Option<CatalogContext>,
    /// A file created from the menu opens once the following scan lists it.
    open_after_refresh: Option<(PathBuf, Option<usize>)>,
    pending_source_line: Option<usize>,
    context_revert: Option<Vec<(ChangedFile, u64)>>,
    change_anchor: Option<PathBuf>,
    change_selection: HashSet<PathBuf>,
    snapshot: Snapshot,
    watcher: Option<ProjectWatcher>,
    tree: Vec<TreeRow>,
    tree_cursor: Option<usize>,
    reveal_after_rebuild: Option<PathBuf>,
    tree_request: u64,
    tree_task: Option<Task<()>>,
    collapsed: HashSet<PathBuf>,
    tree_mode: TreeMode,
    switching_tree: bool,
    /// Catalog directories start collapsed; these are open.
    catalog_expanded: HashSet<PathBuf>,
    /// The catalog first opens the directories of changed files, once per project.
    catalog_seeded: bool,
    focus_left: bool,
    commit_open: bool,
    scrollbar_bounds: Rc<Cell<Bounds<Pixels>>>,
    scrollbar_drag: Option<f32>,
    changes: Arc<Vec<usize>>,
    /// The longest preview row; the list measures its horizontal scroll width from it.
    widest_line: usize,
    show_deletions: bool,
    preview_cursor: usize,
    text_selection: Option<TextSelection>,
    find: Entity<crate::find_view::FindPanel>,
    find_matches: Arc<Vec<SourceMatch>>,
    find_current: Option<usize>,
    find_request: u64,
    find_diff: Option<Arc<Diff>>,
    preview_selecting: bool,
    selection_pointer: Point<Pixels>,
    text_layouts: HashMap<usize, TextLayout>,
    change_index: Option<usize>,
    syntax: Syntax,
    cache: PreviewCache,
    preview_target: Option<(Key, bool)>,
    prefetching: HashSet<Key>,
    current_slot: Option<Arc<Slot>>,
    syntax_pending: HashSet<(Key, bool, usize)>,
    selected: Option<PathBuf>,
    /// Open preview tabs in display order; `selected` is the active one.
    tabs: Vec<PathBuf>,
    /// The agent's last reply, open in a tab before the file tabs.
    reply: Option<Entity<agent_reply_view::AgentReply>>,
    /// The reply tab is shown in place of `selected`, which stays loaded behind it.
    reply_active: bool,
    /// A newer reply arrived while its tab was in the background.
    reply_unseen: bool,
    /// Saved replies open in tabs after the live reply, kept across projects.
    library: Option<WeakEntity<crate::saved_replies_view::SavedLibrary>>,
    syncing_responses: bool,
    saved_tabs: Vec<Entity<agent_reply_view::AgentReply>>,
    /// With `reply_active`, the saved reply shown in place of the live one.
    shown_saved: Option<i64>,
    /// The saved-replies database.
    saved_store: Option<give::saved_replies::Store>,
    diff: Arc<Diff>,
    /// Markdown and SVG files open rendered; this shows their source with changes.
    show_source: bool,
    /// The decoded image for an image file, keyed by its version.
    image: Option<(Key, ImageState)>,
    /// Markdown text joined from `diff`, rebuilt when the diff changes.
    markdown: RefCell<Option<(Arc<Diff>, SharedString)>>,
    filter: String,
    filter_input: Entity<InputState>,
    commit_input: Entity<InputState>,
    focus: FocusHandle,
    files_scroll: UniformListScrollHandle,
    diff_scroll: UniformListScrollHandle,
    notice: String,
    error: bool,
    busy: bool,
    opening: bool,
    picking: bool,
    project_open_pending: bool,
    refreshing: bool,
    preview_loading: bool,
    epoch: u64,
    snapshot_request: u64,
    preview_request: u64,
    /// The branch under review, from the request until Exit review.
    review_branch: Option<String>,
    review: Option<Arc<Review>>,
    /// Loader step while a review fetches and diffs.
    review_step: Option<&'static str>,
    review_error: Option<String>,
    /// `--review` waits for the repository to open.
    pending_review: Option<String>,
    picker_open: bool,
    picker_mode: BranchPickerMode,
    branch_button_bounds: Rc<Cell<Bounds<Pixels>>>,
    branch_panel_bounds: Rc<Cell<Bounds<Pixels>>>,
    branch_row_bounds: Rc<RefCell<HashMap<usize, Bounds<Pixels>>>>,
    branch_menu: Option<BranchMenu>,
    branch_menu_focus: FocusHandle,
    picker_request: u64,
    picker_note: Option<String>,
    branches: Vec<Branch>,
    branch_remotes: Vec<String>,
    branches_loading: bool,
    branch_input: Entity<InputState>,
    branch_query: String,
    branch_cursor: usize,
    branch_scroll: UniformListScrollHandle,
    /// Recently opened project roots, newest first.
    recent: Vec<PathBuf>,
    applied_settings: settings::Settings,
    approval_dialog_token: std::rc::Weak<bool>,
    approvals: approval_view::State,
    rcli: rcli_menu::State,
    _subscriptions: Vec<Subscription>,
}

enum ImageState {
    Loading,
    Ready(crate::image_view::Decoded),
    Failed(SharedString),
}

/// What the preview shows instead of source lines.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Rendered {
    Markdown,
    Image,
}

fn markdown_path(path: &std::path::Path) -> bool {
    path.extension().is_some_and(|ext| {
        matches!(
            ext.to_string_lossy().to_lowercase().as_str(),
            "md" | "markdown" | "mdx"
        )
    })
}

/// A "Copy path" menu item: its label and the clipboard text.
#[derive(Clone)]
struct ContextCopy {
    label: SharedString,
    text: String,
}

/// Capture paths, rather than row indices, while a context menu is open.
#[derive(Clone)]
struct CatalogContext {
    root: PathBuf,
    directory: PathBuf,
    file: Option<PathBuf>,
}

/// A branch picker row: a listed branch, or the typed name as given.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PickerRow {
    Branch(usize),
    Remote(usize),
    Typed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BranchPickerMode {
    Review,
    Switch,
    PullFrom,
    Push,
}

#[derive(Clone, Copy)]
enum BranchAction {
    Checkout,
    Review,
    Merge,
    Pull,
    PullFrom,
    Push,
}

struct BranchMenu {
    branch: Branch,
    actions: Vec<BranchAction>,
    cursor: usize,
}

enum BranchOperation {
    Switch(Branch),
    Fetch,
    Pull,
    PullFrom(Branch),
    Push(String),
    Merge(Branch),
    AbortMerge,
}

impl Give {
    pub fn new(
        initial: Option<PathBuf>,
        review: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter_input = cx.new(|cx| InputState::new(window, cx).placeholder("Filter files…"));
        let commit_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Describe your changes…")
                .auto_grow(3, 6)
        });
        let branch_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Branch name, local or remote…"));
        let find = cx.new(|cx| crate::find_view::FindPanel::new(window, cx));
        let subscriptions = vec![
            cx.on_app_quit(|this: &mut Give, _| {
                this.approvals = Default::default();
                async {}
            }),
            cx.subscribe_in(&find, window, |this, _, event, window, cx| {
                match event {
                    crate::find_view::Event::Changed => this.search_preview(cx),
                    crate::find_view::Event::Next => this.next_match(false, cx),
                    crate::find_view::Event::Previous => this.next_match(true, cx),
                    crate::find_view::Event::Closed => {
                        this.find_request += 1;
                        this.find_matches = Arc::default();
                        this.find_diff = None;
                        this.focus_left = false;
                        this.focus.focus(window);
                    }
                }
                cx.notify();
            }),
            cx.subscribe_in(&filter_input, window, |this, input, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let filter = input.read(cx).value().to_string().to_lowercase();
                    if this.filter == filter {
                        return;
                    }
                    this.filter = filter;
                    this.rebuild_tree(true, cx);
                    cx.notify();
                }
            }),
            cx.subscribe(&commit_input, |_, _, _: &InputEvent, cx| cx.notify()),
            cx.subscribe_in(
                &branch_input,
                window,
                |this, input, event, window, cx| match event {
                    InputEvent::Change => {
                        this.branch_query = input.read(cx).value().trim().to_owned();
                        this.branch_cursor = 0;
                        this.branch_menu = None;
                        this.branch_scroll.scroll_to_item(0, ScrollStrategy::Top);
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => this.confirm_branch(window, cx),
                    _ => {}
                },
            ),
        ];
        let focus = cx.focus_handle();
        focus.focus(window);
        let mut this = Self {
            repo: None,
            accessibility: crate::accessibility::Text::default(),
            accessible_diff: None,
            accessible_selection: None,
            terminal: None,
            terminals: HashMap::new(),
            terminal_visible: false,
            footer_agent_working: false,
            terminal_width: 528.,
            terminal_dragging: false,
            sidebar_visible: true,
            sidebar_width: 270.,
            sidebar_dragging: false,
            history: cx.new(history_view::HistoryPanel::new),
            history_visible: false,
            history_height: 300.,
            history_dragging: false,
            context_copy: None,
            context_catalog: None,
            context_new_file: None,
            open_after_refresh: None,
            pending_source_line: None,
            context_revert: None,
            change_anchor: None,
            change_selection: HashSet::new(),
            snapshot: Snapshot::default(),
            watcher: None,
            tree: Vec::new(),
            tree_cursor: None,
            reveal_after_rebuild: None,
            tree_request: 0,
            tree_task: None,
            collapsed: HashSet::new(),
            tree_mode: TreeMode::Changes,
            switching_tree: false,
            catalog_expanded: HashSet::new(),
            catalog_seeded: false,
            focus_left: true,
            commit_open: false,
            scrollbar_bounds: Rc::new(Cell::new(Bounds::default())),
            scrollbar_drag: None,
            changes: Arc::default(),
            widest_line: 0,
            show_deletions: settings::current().show_deletions,
            preview_cursor: 0,
            text_selection: None,
            find,
            find_matches: Arc::default(),
            find_current: None,
            find_request: 0,
            find_diff: None,
            preview_selecting: false,
            selection_pointer: point(px(0.), px(0.)),
            text_layouts: HashMap::new(),
            change_index: None,
            syntax: Arc::default(),
            cache: PreviewCache::default(),
            preview_target: None,
            prefetching: HashSet::new(),
            current_slot: None,
            syntax_pending: HashSet::new(),
            selected: None,
            tabs: Vec::new(),
            reply: None,
            reply_active: false,
            reply_unseen: false,
            library: None,
            syncing_responses: false,
            saved_tabs: Vec::new(),
            shown_saved: None,
            saved_store: give::saved_replies::store(),
            diff: Arc::default(),
            show_source: false,
            image: None,
            markdown: RefCell::new(None),
            filter: String::new(),
            filter_input,
            commit_input,
            focus,
            files_scroll: UniformListScrollHandle::new(),
            diff_scroll: UniformListScrollHandle::new(),
            notice: "Ready when you are".into(),
            error: false,
            busy: false,
            opening: false,
            picking: false,
            project_open_pending: false,
            refreshing: false,
            preview_loading: false,
            epoch: 0,
            snapshot_request: 0,
            preview_request: 0,
            review_branch: None,
            review: None,
            review_step: None,
            review_error: None,
            pending_review: review,
            picker_open: false,
            picker_mode: BranchPickerMode::Review,
            branch_button_bounds: Rc::new(Cell::new(Bounds::default())),
            branch_panel_bounds: Rc::new(Cell::new(Bounds::default())),
            branch_row_bounds: Rc::default(),
            branch_menu: None,
            branch_menu_focus: cx.focus_handle(),
            picker_request: 0,
            picker_note: None,
            branches: Vec::new(),
            branch_remotes: Vec::new(),
            branches_loading: false,
            branch_input,
            branch_query: String::new(),
            branch_cursor: 0,
            branch_scroll: UniformListScrollHandle::new(),
            recent: recent::store()
                .map(|file| recent::load(&file))
                .unwrap_or_default(),
            applied_settings: settings::current(),
            approval_dialog_token: Default::default(),
            approvals: Default::default(),
            rcli: rcli_menu::State::default(),
            _subscriptions: subscriptions,
        };
        if !cfg!(test) {
            this.sync_responses(window, cx);
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.sync_responses(window, cx);
                }
            })
            .detach();
            cx.spawn_in(window, async move |view, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_secs(30))
                        .await;
                    if view
                        .update_in(cx, |this, window, cx| {
                            if window.is_window_active() {
                                this.sync_responses(window, cx);
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
        }
        crate::update_dock_menu(&this.recent, cx);
        window.on_window_should_close(cx, {
            let view = cx.weak_entity();
            move |window, cx| {
                view.update(cx, |this, cx| {
                    this.rcli_may_close(window, cx, |window, _| window.remove_window())
                })
                .unwrap_or(true)
            }
        });
        cx.background_executor()
            .spawn(async { preview::warm_up() })
            .detach();
        if let Some(path) = initial {
            this.open(path, window, cx);
        } else {
            this.rcli_locate(window, cx, |_, _, _| {});
        }
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(5)).await;
                if view.update(cx, |this, cx| this.rcli_tick(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.spawn_in(window, async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(200))
                    .await;
                if view
                    .update_in(cx, |this, window, cx| {
                        this.rcli_pulse_tick(cx);
                        let footer_working =
                            this.project_terminal().cloned().is_some_and(|terminal| {
                                terminal.update(cx, |view, cx| {
                                    view.refresh_agent_activity(cx)
                                        && !(this.terminal_visible && view.prompt_expanded())
                                })
                            });
                        if footer_working != this.footer_agent_working {
                            this.footer_agent_working = footer_working;
                            cx.notify();
                        }
                        this.approval_dialog(window, cx);
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(settings::current().refresh_seconds))
                    .await;
                if view.update(cx, |this, cx| this.refresh(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                if view
                    .update(cx, |this, cx| {
                        if !this.busy
                            && !this.opening
                            && !this.refreshing
                            && this.review_branch.is_none()
                            && this
                                .watcher
                                .as_ref()
                                .is_some_and(ProjectWatcher::take_changed)
                        {
                            this.refresh(cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        this
    }

    fn catalog(&self) -> bool {
        self.tree_mode == TreeMode::Catalog && self.review_branch.is_none()
    }

    fn set_tree_mode(&mut self, mode: TreeMode, cx: &mut Context<Self>) {
        if self.tree_mode == mode || self.review_branch.is_some() {
            return;
        }
        self.change_anchor = None;
        self.change_selection.clear();
        self.reveal_after_rebuild = None;
        self.tree_mode = mode;
        self.switching_tree = true;
        self.files_scroll.scroll_to_item(0, ScrollStrategy::Top);
        if mode == TreeMode::Catalog && self.snapshot.catalog.is_empty() {
            // The in-flight poll lacks the file list; this refresh replaces it.
            self.snapshot_request += 1;
            self.refreshing = false;
            self.refresh(cx);
            if !self.refreshing {
                self.switching_tree = false;
            }
        } else {
            self.rebuild_tree(false, cx);
        }
        cx.notify();
    }

    fn reveal_current_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.selected.as_ref().filter(|_| self.catalog()) else {
            return;
        };
        self.catalog_expanded.extend(
            path.ancestors()
                .skip(1)
                .filter(|folder| !folder.as_os_str().is_empty())
                .map(|folder| folder.to_owned()),
        );
        self.reveal_after_rebuild = Some(path.clone());
        if !self.filter.is_empty() {
            self.filter.clear();
            self.filter_input
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
        self.focus_left = true;
        self.focus.focus(window);
        self.rebuild_tree(false, cx);
        cx.notify();
    }

    fn rebuild_tree(&mut self, debounce: bool, cx: &mut Context<Self>) {
        let catalog = self.catalog();
        // A filter edit while waiting for the catalog must not publish an empty tree.
        if self.switching_tree && catalog && self.refreshing && self.snapshot.catalog.is_empty() {
            return;
        }
        if catalog && !self.catalog_seeded && !self.snapshot.catalog.is_empty() {
            self.catalog_seeded = true;
            self.catalog_expanded
                .extend(tree::changed_directories(&self.snapshot.files));
        }
        self.tree_request += 1;
        let request = self.tree_request;
        let epoch = self.epoch;
        self.tree_task = Some(cx.spawn(async move |view, cx| {
            if debounce {
                cx.background_executor()
                    .timer(Duration::from_millis(75))
                    .await;
            }
            let state = view
                .update(cx, |this, _| {
                    if request != this.tree_request || epoch != this.epoch {
                        return None;
                    }
                    Some((
                        if catalog {
                            this.snapshot.catalog.clone()
                        } else {
                            this.snapshot.files.clone()
                        },
                        if catalog {
                            this.catalog_expanded.clone()
                        } else {
                            this.collapsed.clone()
                        },
                        this.filter.clone(),
                    ))
                })
                .ok()
                .flatten();
            let Some((files, mut folders, filter)) = state else {
                return;
            };
            let (rows, folders) = cx
                .background_executor()
                .spawn(async move {
                    // A catalog still loading must not forget its open folders.
                    if !files.is_empty() {
                        tree::prune_collapsed(&mut folders, &files);
                    }
                    let files: Vec<_> = files
                        .into_iter()
                        .filter(|file| {
                            filter.is_empty()
                                || file.path.to_string_lossy().to_lowercase().contains(&filter)
                        })
                        .collect();
                    let rows = if catalog {
                        tree::build_catalog(&files, &folders, !filter.is_empty())
                    } else if filter.is_empty() {
                        tree::build_tree(&files, &folders)
                    } else {
                        tree::build_tree(&files, &HashSet::new())
                    };
                    (rows, folders)
                })
                .await;
            let _ = view.update(cx, |this, cx| {
                if request != this.tree_request || epoch != this.epoch {
                    return;
                }
                if catalog != this.catalog() {
                    return;
                }
                if catalog {
                    this.catalog_expanded = folders;
                } else {
                    this.collapsed = folders;
                }
                this.switching_tree = false;
                this.apply_tree(rows);
                this.load_diff(true, cx);
                cx.notify();
            });
        }));
    }

    fn apply_tree(&mut self, rows: Vec<TreeRow>) {
        let previous = self
            .tree_cursor
            .and_then(|i| self.tree.get(i))
            .and_then(|row| row.path().map(|p| (p.to_owned(), row.untracked)));
        self.tree = rows;
        if !self.change_selection.is_empty() {
            let visible: HashSet<_> = self
                .tree
                .iter()
                .filter_map(|row| match &row.kind {
                    RowKind::File(file) => Some(&file.path),
                    _ => None,
                })
                .collect();
            self.change_selection.retain(|path| visible.contains(path));
            self.change_anchor = self
                .change_anchor
                .take()
                .filter(|path| visible.contains(path));
        }
        self.tree_cursor = previous
            .and_then(|(path, untracked)| {
                self.tree
                    .iter()
                    .position(|row| {
                        row.path() == Some(path.as_path()) && row.untracked == untracked
                    })
                    .or_else(|| {
                        self.tree
                            .iter()
                            .position(|row| row.path() == Some(path.as_path()))
                    })
            })
            .or_else(|| self.tree.iter().position(TreeRow::navigable));
        if let Some(path) = self.reveal_after_rebuild.take()
            && self.catalog()
            && self.selected.as_ref() == Some(&path)
            && let Some(index) = self.tree.iter().position(|row| row.path() == Some(&path))
        {
            self.tree_cursor = Some(index);
            self.files_scroll
                .scroll_to_item_strict(index, ScrollStrategy::Center);
        }
        // Refreshes can close stale tabs, but only user navigation opens a file.
        let listed = if self.catalog() {
            &self.snapshot.catalog
        } else {
            &self.snapshot.files
        };
        let files: HashSet<_> = listed.iter().map(|f| &f.path).collect();
        let active = self.active_tab();
        self.tabs.retain(|path| files.contains(path));
        if self
            .selected
            .as_ref()
            .is_some_and(|path| !files.contains(path))
        {
            self.selected = None;
            self.reset_preview_position();
        }
        if self.selected.is_some() {
            return;
        }
        if let Some(index) = active.filter(|_| !self.tabs.is_empty()) {
            self.selected = Some(self.tabs[index.min(self.tabs.len() - 1)].clone());
        }
    }

    fn active_tab(&self) -> Option<usize> {
        let selected = self.selected.as_ref()?;
        self.tabs.iter().position(|path| path == selected)
    }

    /// The preview pane is open: on a file, or on the agent's reply.
    fn preview_open(&self) -> bool {
        self.selected.is_some() || self.reply_active
    }

    /// Shows `path` in the preview. An open tab is activated; otherwise the file
    /// replaces the active tab, or opens in a new tab after it with `new_tab`.
    /// Returns whether the shown file changed.
    fn show_file(&mut self, path: PathBuf, new_tab: bool) -> bool {
        self.reply_active = false;
        if self.selected.as_ref() == Some(&path) {
            return false;
        }
        if !self.tabs.contains(&path) {
            match self.active_tab() {
                Some(index) if new_tab => self.tabs.insert(index + 1, path.clone()),
                Some(index) => self.tabs[index] = path.clone(),
                None => self.tabs.push(path.clone()),
            }
        }
        self.selected = Some(path);
        self.reset_preview_position();
        true
    }

    fn activate_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.tabs.get(index).cloned() else {
            return;
        };
        if let Some(row) = self
            .tree
            .iter()
            .position(|row| row.path() == Some(path.as_path()))
        {
            self.change_selection.clear();
            self.change_anchor = None;
            self.tree_cursor = Some(row);
            self.files_scroll.scroll_to_item(row, ScrollStrategy::Top);
        }
        if self.show_file(path, false) {
            self.load_diff(false, cx);
        }
        self.focus_left = false;
        self.focus.focus(window);
        cx.notify();
    }

    fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        let path = self.tabs.remove(index);
        if self.selected.as_ref() != Some(&path) {
            cx.notify();
            return;
        }
        // Behind the reply the file simply goes; the next file loads when its tab is chosen.
        if self.reply_active {
            self.selected = None;
            self.preview_request += 1;
            self.preview_loading = false;
            self.reset_preview_position();
            cx.notify();
            return;
        }
        if !self.tabs.is_empty() {
            self.selected = None;
            self.activate_tab(index.min(self.tabs.len() - 1), window, cx);
            return;
        }
        self.selected = None;
        self.preview_request += 1;
        self.preview_loading = false;
        self.reset_preview_position();
        self.scrollbar_drag = None;
        self.terminal_dragging = false;
        self.focus_left = true;
        self.terminal_visible = true;
        self.activate_project_terminal(window, cx);
        cx.notify();
    }

    fn reset_preview_position(&mut self) {
        self.pending_source_line = None;
        self.diff = Arc::default();
        self.syntax = Arc::default();
        self.preview_target = None;
        self.current_slot = None;
        self.changes = Arc::default();
        self.diff_scroll = UniformListScrollHandle::new();
        self.preview_cursor = 0;
        self.text_selection = None;
        self.preview_selecting = false;
        self.text_layouts.clear();
        self.change_index = None;
        self.show_source = false;
    }

    fn open_picker(&mut self, _: &OpenRepository, window: &mut Window, cx: &mut Context<Self>) {
        self.pick_project(false, window, cx);
    }

    fn pick_project(&mut self, create: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.project_navigation_busy() {
            return;
        }
        self.picking = true;
        let result = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(
                if create {
                    "Create Project"
                } else {
                    "Open repository"
                }
                .into(),
            ),
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = result.await;
            let _ = view.update_in(cx, |this, window, cx| {
                this.picking = false;
                match result {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.into_iter().next() {
                            if create {
                                this.load_project(path, true, window, cx);
                            } else {
                                this.request_open(path, window, cx);
                            }
                        }
                    }
                    Ok(Err(error)) => this.show_error(error, cx),
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Ask how to open a project only when a workspace is already open.
    pub(crate) fn request_open(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.project_navigation_busy() {
            return;
        }
        if self.repo.is_none() {
            self.open(path, window, cx);
            return;
        }
        self.project_open_pending = true;
        let detail = format!(
            "{}\n\nOpen this project in the current window, or start a new give process and keep this window open.",
            recent::display(&path)
        );
        let answer = window.prompt(
            PromptLevel::Info,
            "How would you like to open this project?",
            Some(&detail),
            &["Replace Current Project", "Open in New Process", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            let answer = answer.await;
            let _ = view.update_in(cx, |this, window, cx| {
                this.project_open_pending = false;
                match answer {
                    Ok(0) => this.rcli_leave_then_open(path, None, window, cx),
                    Ok(1) => this.open_in_new_process(path, cx),
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn open_in_new_process(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.project_open_pending = true;
        let task = cx.background_executor().spawn(async move {
            let repo = Repository::open(&path)?;
            crate::project_launch::launch(&repo.root)
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                this.project_open_pending = false;
                if let Err(error) = result {
                    this.show_error(format!("Could not open a new give process: {error:#}"), cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    // Startup and returning from branch review already have an opening decision.
    fn open(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.load_project(path, false, window, cx);
    }

    fn load_project(
        &mut self,
        path: PathBuf,
        create: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy {
            return;
        }
        self.change_selection.clear();
        self.change_anchor = None;
        self.epoch += 1;
        let epoch = self.epoch;
        self.opening = true;
        self.refreshing = false;
        self.preview_request += 1;
        let returning = self.terminals.contains_key(&path);
        self.notice = "Opening project…".into();
        let configured = settings::current().rcli_path;
        let retry = path.clone();
        self.error = false;
        let catalog = self.tree_mode == TreeMode::Catalog;
        let task = cx.background_executor().spawn(async move {
            let repo = if create {
                Repository::init(&path)?
            } else {
                Repository::open(&path)?
            };
            // Opening is transactional. Existing tabs and the terminal remain
            // in place until the owner confirms initial two-way reconciliation.
            let connection = if cfg!(test) {
                None
            } else {
                let binary = give::rcli::locate(&configured)
                    .ok_or_else(|| anyhow::anyhow!("Choose the rcli binary in Settings › rcli."))?;
                let client = give::rcli::Rcli::new(binary.clone(), repo.root.clone());
                let existing = client
                    .projects()
                    .ok()
                    .and_then(|projects| projects.into_iter().find(|p| p.root == repo.root));
                let project = match existing {
                    Some(project) => project,
                    None => client.ensure_connected()?,
                };
                let clients = if returning {
                    client.clients().unwrap_or_default()
                } else {
                    Vec::new()
                };
                Some((project, binary, clients))
            };
            let watcher = ProjectWatcher::new(&repo.root)
                .inspect_err(|error| eprintln!("give: filesystem watcher unavailable: {error}"))
                .ok();
            let snapshot = repo.snapshot_with(catalog)?;
            anyhow::Ok((repo, snapshot, watcher, connection))
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = task.await;
            let _ = view.update_in(cx, |this, window, cx| {
                if this.epoch != epoch {
                    return;
                }
                this.opening = false;
                match result {
                    Ok((repo, snapshot, watcher, connection)) => {
                        if let Some((project, binary, clients)) = connection {
                            this.record_connection(project, binary, clients);
                        }
                        let new_terminal = !this.terminals.contains_key(&repo.root);
                        window.set_window_title(&format!(
                            "{} — give",
                            repo.root.file_name().unwrap_or_default().to_string_lossy()
                        ));
                        this.remember_project(repo.root.clone(), cx);
                        this.repo = Some(repo);
                        this.watcher = watcher;
                        this.reset_project_view(window, cx);
                        this.snapshot = snapshot;
                        this.terminal_visible = true;
                        this.activate_project_terminal(window, cx);
                        this.notice = "Watching local changes".into();
                        if let Some(target) = this.rcli.pending.take() {
                            this.rcli_return_pending(target, window, cx);
                        } else if new_terminal {
                            this.rcli_autostart(window, cx);
                        } else {
                            this.rcli_poll(cx);
                        }
                        if let Some(branch) = this.pending_review.take() {
                            this.start_review(branch, window, cx);
                        } else {
                            this.rebuild_tree(false, cx);
                        }
                    }
                    Err(error) => {
                        this.rcli.pending = None;
                        this.show_error(&error, cx);
                        if !cfg!(test) {
                            let answer = window.prompt(
                                PromptLevel::Warning,
                                "Could not open project",
                                Some(&format!("{error:#}")),
                                &["Retry", "Cancel"],
                                cx,
                            );
                            cx.spawn_in(window, async move |view, cx| {
                                if matches!(answer.await, Ok(0)) {
                                    let _ = view.update_in(cx, |this, window, cx| {
                                        if this.epoch == epoch {
                                            this.load_project(retry, create, window, cx);
                                        }
                                    });
                                }
                            })
                            .detach();
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn reset_project_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.footer_agent_working = false;
        self.tree_task = None;
        self.switching_tree = false;
        self.commit_open = false;
        self.context_copy = None;
        self.context_catalog = None;
        self.context_new_file = None;
        self.open_after_refresh = None;
        self.context_revert = None;
        self.preview_loading = false;
        self.set_image(None, cx);
        self.cache = PreviewCache::default();
        self.prefetching.clear();
        self.syntax_pending.clear();
        self.current_slot = None;
        self.preview_target = None;
        self.selected = None;
        self.tabs.clear();
        self.close_reply_state();
        self.tree.clear();
        self.tree_cursor = None;
        self.collapsed.clear();
        self.reveal_after_rebuild = None;
        self.catalog_expanded.clear();
        self.catalog_seeded = false;
        self.focus_left = true;
        self.filter.clear();
        self.filter_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.commit_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.review_branch = None;
        self.review = None;
        self.review_step = None;
        self.review_error = None;
        self.close_picker(window, cx);
        self.reset_preview_position();
    }

    pub(crate) fn connection_roots(&self) -> Vec<PathBuf> {
        let mut roots = self.recent.clone();
        if let Some(repo) = &self.repo {
            roots.retain(|r| r != &repo.root);
            roots.insert(0, repo.root.clone());
        }
        roots
    }

    pub(crate) fn closed_connection(
        &mut self,
        root: &std::path::Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.repo.as_ref().is_some_and(|r| r.root == root) {
            self.return_to_dashboard(window, cx);
        }
    }

    fn return_to_dashboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.repo.take() else { return };
        self.change_selection.clear();
        self.change_anchor = None;
        self.epoch += 1;
        self.preview_request += 1;
        self.refreshing = false;
        self.watcher = None;
        self.snapshot = Snapshot::default();
        self.reset_project_view(window, cx);
        if self.find.read(cx).visible {
            self.find.update(cx, |find, cx| find.close(cx));
        }
        self.terminals.remove(&repo.root);
        self.terminal_visible = false;
        self.activate_project_terminal(window, cx);
        self.focus.focus(window);
        window.set_window_title("give");
        self.notice = "Ready when you are".into();
        self.error = false;
        self.dashboard_connections();
        cx.notify();
    }

    fn remember_project(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        recent::remember(&mut self.recent, &root);
        crate::update_dock_menu(&self.recent, cx);
        if let Some(file) = recent::store() {
            let projects = self.recent.clone();
            std::thread::spawn(move || {
                if let Err(error) = recent::save(&file, &projects) {
                    eprintln!("give: could not save recent projects: {error}");
                }
            });
        }
    }

    /// ⌘R: reload the review (fetch included) or the working tree.
    fn manual_refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.review_branch.clone() {
            Some(branch) => self.start_review(branch, window, cx),
            None => self.refresh(cx),
        }
    }

    /// Working-tree polling. A review compares fixed refs, so it is never polled.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.opening || self.refreshing || self.review_branch.is_some() {
            return;
        }
        let Some(repo) = self.repo.clone() else {
            return;
        };
        self.refreshing = true;
        self.snapshot_request += 1;
        let request = self.snapshot_request;
        let epoch = self.epoch;
        let catalog = self.catalog();
        let task = cx
            .background_executor()
            .spawn(async move { repo.snapshot_with(catalog) });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                if epoch != this.epoch || request != this.snapshot_request {
                    return;
                }
                this.refreshing = false;
                match result {
                    Ok(snapshot) => {
                        let changed_tree = this.snapshot.files != snapshot.files
                            || this.snapshot.catalog != snapshot.catalog;
                        this.cache.retain_versions(&snapshot.versions);
                        this.snapshot = snapshot;
                        if changed_tree || this.switching_tree {
                            this.rebuild_tree(false, cx);
                        }
                        if let Some((path, line)) = this.open_after_refresh.take()
                            && this.snapshot.versions.contains_key(&path)
                        {
                            this.show_file(path, true);
                            if let Some(line) = line {
                                this.request_source_line(line);
                            }
                        }
                        this.load_diff(true, cx);
                    }
                    Err(error) => {
                        if catalog && this.catalog() && this.switching_tree {
                            this.switching_tree = false;
                            this.tree_mode = TreeMode::Changes;
                            this.rebuild_tree(false, cx);
                        }
                        this.show_error(error, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn load_diff(&mut self, quiet: bool, cx: &mut Context<Self>) {
        let file = self
            .selected
            .as_ref()
            .and_then(|path| self.snapshot.file(path))
            .cloned();
        let (Some(repo), Some(file)) = (self.repo.clone(), file) else {
            self.preview_request += 1;
            self.preview_target = None;
            self.current_slot = None;
            self.diff = Arc::default();
            self.syntax = Arc::default();
            self.preview_loading = false;
            self.set_image(None, cx);
            self.prefetch_neighbors(cx);
            return;
        };
        let key = Key {
            path: file.path.clone(),
            version: self.snapshot.versions[&file.path],
        };
        self.load_image(&repo, &file, &key, cx);
        let show = self.show_deletions;
        if self.preview_target.as_ref() == Some(&(key.clone(), show)) {
            self.prefetch_neighbors(cx);
            return;
        }
        self.preview_request += 1;
        let request = self.preview_request;
        let epoch = self.epoch;
        self.preview_target = Some((key.clone(), show));
        let slot = self.cache.slot(key);
        let anchor = self
            .diff
            .lines
            .get(self.preview_cursor)
            .and_then(|line| line.new);
        if let Some(Err(error)) = slot.ready() {
            self.preview_error(&slot.key, error.clone(), cx);
            return;
        }
        if let Some(Ok(_)) = slot.ready() {
            self.show_slot(&slot, anchor);
            if slot.styles(show).is_some() {
                self.prefetch_neighbors(cx);
                cx.notify();
                return;
            }
        } else if !quiet {
            self.preview_loading = true;
        }
        let ready = slot.ready().is_some();
        let read_slot = slot.clone();
        let review = self.review.clone();
        let read_task = (!ready).then(|| {
            cx.background_executor()
                .spawn(async move { load_slot(&read_slot, &repo, &file, review.as_deref()) })
        });
        cx.spawn(async move |view, cx| {
            if let Some(task) = read_task {
                let result = task.await;
                let current = view
                    .update(cx, |this, cx| {
                        if epoch != this.epoch || request != this.preview_request {
                            return false;
                        }
                        this.preview_loading = false;
                        if let Err(error) = result {
                            this.preview_error(&slot.key, error, cx);
                            return false;
                        }
                        this.show_slot(&slot, anchor);
                        this.cache.trim();
                        this.prefetch_neighbors(cx);
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !current {
                    return;
                }
            }
            // Plain content is already on screen. Syntax never delays first paint.
            let syntax_slot = slot.clone();
            cx.background_executor()
                .spawn(async move {
                    syntax_slot.highlight_range(show, 0..48);
                })
                .await;
            let _ = view.update(cx, |this, cx| {
                if epoch != this.epoch || request != this.preview_request {
                    return;
                }
                this.syntax = slot.styles(this.show_deletions).unwrap_or_default();
                this.cache.trim();
                cx.notify();
            });
        })
        .detach();
        self.prefetch_neighbors(cx);
    }

    fn load_image(
        &mut self,
        repo: &Repository,
        file: &ChangedFile,
        key: &Key,
        cx: &mut Context<Self>,
    ) {
        if crate::image_view::format(&file.path).is_none() {
            self.set_image(None, cx);
            return;
        }
        if self.image.as_ref().is_some_and(|(shown, _)| shown == key) {
            return;
        }
        self.set_image(Some((key.clone(), ImageState::Loading)), cx);
        let (repo, file, review) = (repo.clone(), file.clone(), self.review.clone());
        let task = cx
            .background_executor()
            .spawn(async move { crate::image_view::load(&repo, &file, review.as_deref()) });
        let key = key.clone();
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                let state = match result {
                    Ok(decoded) => ImageState::Ready(decoded),
                    Err(error) => ImageState::Failed(format!("{error:#}").into()),
                };
                if this.image.as_ref().is_some_and(|(shown, _)| *shown == key) {
                    this.set_image(Some((key, state)), cx);
                    cx.notify();
                } else if let ImageState::Ready(decoded) = state {
                    cx.drop_image(decoded.image, None);
                }
            });
        })
        .detach();
    }

    /// Replaces the shown image, freeing the previous one's GPU texture.
    fn set_image(&mut self, image: Option<(Key, ImageState)>, cx: &mut Context<Self>) {
        if let Some((_, ImageState::Ready(old))) = std::mem::replace(&mut self.image, image) {
            // Deferred so the window that is updating now releases it too.
            cx.defer(move |cx| cx.drop_image(old.image, None));
        }
    }

    fn rendered(&self) -> Option<Rendered> {
        let path = self.selected.as_ref()?;
        let svg = path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"));
        if svg || markdown_path(path) {
            if self.show_source {
                None
            } else if svg {
                Some(Rendered::Image)
            } else {
                Some(Rendered::Markdown)
            }
        } else {
            crate::image_view::format(path).map(|_| Rendered::Image)
        }
    }

    /// Whether the shown file can switch between rendered content and source.
    fn has_source_toggle(&self) -> bool {
        self.selected.as_ref().is_some_and(|path| {
            markdown_path(path)
                || path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
        })
    }

    fn toggle_source(&mut self, cx: &mut Context<Self>) {
        self.show_source = !self.show_source;
        self.text_selection = None;
        cx.notify();
    }

    fn markdown_text(&self) -> SharedString {
        let mut cache = self.markdown.borrow_mut();
        if let Some((diff, text)) = cache.as_ref()
            && Arc::ptr_eq(diff, &self.diff)
        {
            return text.clone();
        }
        let text: SharedString = self
            .diff
            .lines
            .iter()
            .filter(|line| line.kind != LineKind::Removed)
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
            .into();
        *cache = Some((self.diff.clone(), text.clone()));
        text
    }

    fn preview_error(&mut self, key: &Key, error: String, cx: &mut Context<Self>) {
        self.diff = Arc::new(Diff {
            notice: Some(error),
            ..Diff::default()
        });
        self.syntax = Arc::default();
        self.changes = Arc::default();
        self.current_slot = None;
        self.preview_loading = false;
        self.preview_target = None;
        self.cache.remove(&key.path);
        cx.notify();
    }

    fn show_slot(&mut self, slot: &Arc<Slot>, anchor: Option<usize>) {
        let Some(Ok(pair)) = slot.ready() else {
            return;
        };
        self.current_slot = Some(slot.clone());
        let next = pair.mode(self.show_deletions);
        if !Arc::ptr_eq(&next, &self.diff) {
            self.text_selection = None;
        }
        self.diff = next;
        self.changes = Arc::new(scrollbar::changed_lines(&self.diff.lines));
        // Tabs are expanded and the font is monospaced, so characters approximate width.
        self.widest_line = self
            .diff
            .lines
            .iter()
            .enumerate()
            .max_by_key(|(_, line)| line.text.chars().count())
            .map_or(0, |(index, _)| index);
        self.syntax = slot.styles(self.show_deletions).unwrap_or_default();
        self.preview_loading = false;
        self.preview_cursor = anchor
            .and_then(|number| {
                self.diff
                    .lines
                    .iter()
                    .position(|line| line.new == Some(number))
            })
            .unwrap_or_else(|| {
                self.preview_cursor
                    .min(self.diff.lines.len().saturating_sub(1))
            });
        self.change_index = None;
        self.reveal_source_line();
    }

    fn request_source_line(&mut self, line: usize) {
        self.show_source = self.has_source_toggle();
        self.pending_source_line = Some(line);
        if self.current_slot.is_some() {
            self.reveal_source_line();
        }
    }

    fn reveal_source_line(&mut self) {
        let Some(line) = self.pending_source_line.take() else {
            return;
        };
        let row = self
            .diff
            .lines
            .iter()
            .position(|entry| entry.new.is_some_and(|n| n >= line))
            .unwrap_or_else(|| self.diff.lines.len().saturating_sub(1));
        self.preview_cursor = row;
        self.diff_scroll
            .scroll_to_item_strict(row, ScrollStrategy::Top);
    }

    fn ensure_syntax(&mut self, range: std::ops::Range<usize>, cx: &mut Context<Self>) {
        let Some(slot) = self.current_slot.clone() else {
            return;
        };
        let show = self.show_deletions;
        for chunk in range.start / 48..range.end.min(self.diff.lines.len()).div_ceil(48) {
            if self.syntax_pending.len() >= 2 {
                break;
            }
            let range = chunk * 48..(chunk + 1) * 48;
            let key = (slot.key.clone(), show, chunk);
            if slot.range_ready(show, range.clone()) || self.syntax_pending.contains(&key) {
                continue;
            }
            self.syntax_pending.insert(key.clone());
            let slot = slot.clone();
            let work = slot.clone();
            let epoch = self.epoch;
            let task = cx.background_executor().spawn(async move {
                work.highlight_range(show, range);
            });
            cx.spawn(async move |view, cx| {
                task.await;
                let _ = view.update(cx, |this, cx| {
                    if epoch != this.epoch {
                        return;
                    }
                    this.syntax_pending.remove(&key);
                    if this
                        .preview_target
                        .as_ref()
                        .is_some_and(|(key, _)| *key == slot.key)
                    {
                        this.syntax = slot.styles(this.show_deletions).unwrap_or_default();
                    }
                    this.cache.trim();
                    cx.notify();
                });
            })
            .detach();
        }
    }

    fn prefetch_neighbors(&mut self, cx: &mut Context<Self>) {
        if self.prefetching.len() >= 2 || self.opening {
            return;
        }
        let Some(repo) = self.repo.clone() else {
            return;
        };
        let cursor = self.tree_cursor.unwrap_or(0).min(self.tree.len());
        let as_file = |row: &TreeRow| match &row.kind {
            RowKind::File(file) => Some(file.clone()),
            _ => None,
        };
        // Collect at most two paths; walking a large tree must not clone every file.
        let candidates: Vec<_> = if self.selected.is_some() {
            self.tree
                .iter()
                .skip(cursor + 1)
                .find_map(as_file)
                .into_iter()
                .chain(self.tree[..cursor].iter().rev().find_map(as_file))
                .collect()
        } else {
            self.tree
                .iter()
                .skip(cursor)
                .filter_map(as_file)
                .take(2)
                .collect()
        };
        for candidate in candidates {
            if self.prefetching.len() >= 2 {
                break;
            }
            let path = &candidate.path;
            let Some(file) = self.snapshot.file(path).cloned() else {
                continue;
            };
            let Some(version) = self.snapshot.versions.get(&file.path).copied() else {
                continue;
            };
            let key = Key {
                path: file.path.clone(),
                version,
            };
            if self.prefetching.contains(&key) {
                continue;
            }
            let slot = self.cache.slot(key.clone());
            if slot.range_ready(false, 0..48) {
                continue;
            }
            self.prefetching.insert(key.clone());
            let epoch = self.epoch;
            let repo = repo.clone();
            let review = self.review.clone();
            let task = cx.background_executor().spawn(async move {
                if load_slot(&slot, &repo, &file, review.as_deref()).is_ok() {
                    slot.highlight_range(false, 0..48);
                }
            });
            cx.spawn(async move |view, cx| {
                task.await;
                let _ = view.update(cx, |this, _| {
                    if this.epoch == epoch {
                        this.prefetching.remove(&key);
                        this.cache.trim();
                    }
                });
            })
            .detach();
        }
    }

    fn select_row(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.open_row(index, false, false, window, cx);
    }

    /// Moves the tree cursor to `index`; a file opens in the active tab, or in a new
    /// tab with `new_tab`. Folders keep the open preview.
    fn open_row(
        &mut self,
        index: usize,
        new_tab: bool,
        extend: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.tree.get(index).is_some_and(TreeRow::navigable) {
            return;
        }
        self.select_change_range(index, extend);
        self.tree_cursor = Some(index);
        if let RowKind::File(file) = &self.tree[index].kind
            && self.show_file(file.path.clone(), new_tab)
        {
            self.load_diff(false, cx);
        }
        self.focus_left = true;
        self.focus.focus(window);
        cx.notify();
    }

    fn activate_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.tree_cursor else {
            return;
        };
        if !self.focus_left {
            return;
        }
        if matches!(self.tree[index].kind, RowKind::File(_)) {
            self.select_row(index, window, cx);
            self.focus_left = false;
            return;
        }
        if let RowKind::Directory { path, expanded } = &self.tree[index].kind {
            let path = path.clone();
            let expand = !*expanded;
            if self.catalog() {
                if expand {
                    self.catalog_expanded.insert(path);
                } else {
                    self.catalog_expanded.remove(&path);
                }
            } else if expand {
                self.collapsed.remove(&path);
            } else {
                self.collapsed.insert(path);
            }
            self.rebuild_tree(false, cx);
            self.focus.focus(window);
            cx.notify();
        }
    }

    fn tree_arrow(&mut self, expand: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus_left {
            return;
        }
        let Some(index) = self.tree_cursor else {
            return;
        };
        if let RowKind::Directory { expanded, .. } = &self.tree[index].kind
            && *expanded != expand
        {
            self.activate_row(window, cx);
            return;
        }
        if expand {
            if matches!(self.tree[index].kind, RowKind::File(_)) {
                self.select_row(index, window, cx);
                self.focus_left = false;
                cx.notify();
            } else {
                self.navigate(1, window, cx);
            }
        } else {
            let depth = self.tree[index].depth;
            if let Some(parent) = (0..index).rev().find(|i| {
                self.tree[*i].depth < depth
                    && matches!(self.tree[*i].kind, RowKind::Directory { .. })
            }) {
                self.select_row(parent, window, cx);
                self.files_scroll
                    .scroll_to_item(parent, ScrollStrategy::Top);
            }
        }
    }

    fn navigate(&mut self, offset: isize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus_left {
            if self.reply_active || self.diff.lines.is_empty() {
                return;
            }
            self.preview_cursor = self
                .preview_cursor
                .saturating_add_signed(offset)
                .min(self.diff.lines.len() - 1);
            self.diff_scroll
                .scroll_to_item(self.preview_cursor, ScrollStrategy::Top);
            cx.notify();
            return;
        }
        let rows: Vec<_> = self
            .tree
            .iter()
            .enumerate()
            .filter(|(_, row)| row.navigable())
            .map(|(i, _)| i)
            .collect();
        if rows.is_empty() {
            return;
        }
        let current = rows
            .iter()
            .position(|i| Some(*i) == self.tree_cursor)
            .unwrap_or(0);
        let index = rows[current.saturating_add_signed(offset).min(rows.len() - 1)];
        self.files_scroll.scroll_to_item(index, ScrollStrategy::Top);
        self.select_row(index, window, cx);
    }

    fn page(&mut self, direction: isize, window: &mut Window, cx: &mut Context<Self>) {
        let handle = if self.focus_left {
            &self.files_scroll
        } else {
            &self.diff_scroll
        };
        let height = handle.0.borrow().base_handle.bounds().size.height;
        let rows = (f32::from(height)
            / if self.focus_left {
                TREE_HEIGHT
            } else {
                settings::preview_line_height()
            })
        .max(1.) as isize;
        self.navigate(direction * rows, window, cx);
    }

    fn toggle_deletions(&mut self, cx: &mut Context<Self>) {
        if self.reply_active {
            return;
        }
        if self.has_source_toggle() && !self.show_source {
            self.show_source = true;
        }
        self.text_selection = None;
        self.text_layouts.clear();
        self.show_deletions = !self.show_deletions;
        self.load_diff(false, cx);
        cx.notify();
    }

    fn next_change(&mut self, cx: &mut Context<Self>) {
        if self.reply_active {
            return;
        }
        if self.has_source_toggle() && !self.show_source {
            self.show_source = true;
        }
        let blocks = preview::change_blocks(&self.diff.lines);
        if blocks.is_empty() {
            self.notice = "No changed lines in this file".into();
        } else {
            let index = self.change_index.map_or(0, |i| (i + 1) % blocks.len());
            self.change_index = Some(index);
            self.preview_cursor = blocks[index];
            self.diff_scroll
                .scroll_to_item_strict(self.preview_cursor, ScrollStrategy::Center);
            self.notice = format!("Change {}/{} · Space next", index + 1, blocks.len());
        }
        cx.notify();
    }

    fn mutate(&mut self, all: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.opening || self.review_branch.is_some() {
            return;
        }
        let Some(repo) = self.repo.clone() else {
            return;
        };
        let file = if all {
            None
        } else {
            self.snapshot
                .files
                .iter()
                .find(|file| Some(&file.path) == self.selected.as_ref())
                .cloned()
        };
        if !all && file.is_none() {
            return;
        }
        let unstage = !all && file.as_ref().is_some_and(|f| f.staged() && !f.unstaged());
        let catalog = self.catalog();
        self.start_operation(
            if unstage {
                "Unstaging changes…"
            } else {
                "Staging changes…"
            },
            cx,
        );
        let task = cx.background_executor().spawn(async move {
            if unstage {
                repo.unstage(file.as_ref())?;
            } else {
                repo.stage(file.as_ref())?;
            }
            repo.snapshot_with(catalog)
        });
        self.finish_operation(task, "Index updated", window, cx);
    }

    fn commit(&mut self, _: &Commit, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_changes(false, window, cx);
    }

    fn commit_changes(&mut self, push: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.opening || self.review_branch.is_some() {
            return;
        }
        let Some(repo) = self.repo.clone() else {
            return;
        };
        let message = self.commit_input.read(cx).value().to_string();
        if message.trim().is_empty() {
            self.commit_open = true;
            cx.notify();
            self.commit_input
                .update(cx, |input, cx| input.focus(window, cx));
            return;
        }
        if !self.snapshot.files.iter().any(ChangedFile::staged) {
            return;
        }
        self.start_operation(
            if push {
                "Committing and pushing…"
            } else {
                "Committing…"
            },
            cx,
        );
        let catalog = self.catalog();
        let task = cx.background_executor().spawn(async move {
            let result = if push {
                branches::commit_and_push(&repo, &message).map(Some)
            } else {
                repo.commit(&message).map(|()| None)
            };
            (result, repo.snapshot_with(catalog))
        });
        cx.spawn_in(window, async move |view, cx| {
            let (result, snapshot) = task.await;
            let _ = view.update_in(cx, |this, window, cx| {
                this.busy = false;
                let mut errors = Vec::new();
                match result {
                    Ok(outcome) => {
                        this.commit_input.update(cx, |input, cx| input.set_value("", window, cx));
                        match outcome {
                            None => this.notice = "Commit created".into(),
                            Some(branches::CommitPushOutcome::Pushed(message)) => {
                                this.notice = format!("Commit created · {message}");
                            }
                            Some(branches::CommitPushOutcome::PushFailed(error)) => {
                                errors.push(format!("Commit created locally, but push failed: {error}\nRetry with ‘Push…’ in the branch menu."));
                            }
                        }
                    }
                    Err(error) => errors.push(format!("{error:#}")),
                }
                match snapshot {
                    Ok(snapshot) => {
                        this.cache.retain_versions(&snapshot.versions);
                        this.snapshot = snapshot;
                        this.rebuild_tree(false, cx);
                    }
                    Err(error) => errors.push(format!("Refresh failed: {error:#}")),
                }
                if !errors.is_empty() {
                    this.show_error(errors.join("\n"), cx);
                }
                cx.notify();
            });
        }).detach();
    }

    fn start_operation(&mut self, message: &str, cx: &mut Context<Self>) {
        self.busy = true;
        self.error = false;
        self.notice = message.into();
        // Invalidate reads started before the index mutation.
        self.snapshot_request += 1;
        self.preview_request += 1;
        self.preview_target = None;
        self.tree_request += 1;
        self.tree_task = None;
        self.switching_tree = false;
        self.refreshing = false;
        cx.notify();
    }

    fn finish_operation(
        &mut self,
        task: Task<anyhow::Result<Snapshot>>,
        message: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |view, cx| {
            let result = task.await;
            let _ = view.update_in(cx, |this, _, cx| {
                this.busy = false;
                match result {
                    Ok(snapshot) => {
                        this.snapshot = snapshot;
                        this.notice = message.into();
                        this.rebuild_tree(false, cx);
                    }
                    Err(error) => {
                        this.show_error(error, cx);
                        this.refresh(cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// giv's review mode: fetch, then load the MR refs or the merge-base with main.
    fn start_review(&mut self, branch: String, window: &mut Window, cx: &mut Context<Self>) {
        let branch = branch.trim().to_owned();
        let Some(repo) = self.repo.clone() else {
            return;
        };
        if branch.is_empty() || self.busy || self.opening {
            return;
        }
        self.close_picker(window, cx);
        self.change_selection.clear();
        self.change_anchor = None;
        self.epoch += 1;
        let epoch = self.epoch;
        self.review_branch = Some(branch.clone());
        self.review = None;
        self.review_error = None;
        self.review_step = Some("Fetching…");
        self.refreshing = false;
        self.preview_request += 1;
        self.tree_request += 1;
        self.tree_task = None;
        self.switching_tree = false;
        self.cache = PreviewCache::default();
        self.prefetching.clear();
        self.syntax_pending.clear();
        self.snapshot = Snapshot {
            branch: branch.clone(),
            ..Snapshot::default()
        };
        self.tree.clear();
        self.tree_cursor = None;
        self.collapsed.clear();
        self.selected = None;
        self.tabs.clear();
        self.close_reply_state();
        self.terminal_visible = true;
        self.activate_project_terminal(window, cx);
        self.reset_preview_position();
        self.focus_left = true;
        self.notice = format!("Reviewing {branch}…");
        self.error = false;
        let fetch_repo = repo.clone();
        let fetch = cx
            .background_executor()
            .spawn(async move { review::fetch(&fetch_repo) });
        cx.spawn(async move |view, cx| {
            let fetched = fetch.await;
            let proceed = view
                .update(cx, |this, cx| {
                    if this.epoch != epoch {
                        return false;
                    }
                    if let Err(error) = &fetched {
                        this.fail_review(format!("Fetch error: {error:#}"), cx);
                        return false;
                    }
                    this.review_step = Some("Loading latest MR diff…");
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if !proceed {
                return;
            }
            let result = cx
                .background_executor()
                .spawn(async move { Review::load(&repo, &branch) })
                .await;
            let _ = view.update(cx, |this, cx| {
                if this.epoch != epoch {
                    return;
                }
                match result {
                    Ok(review) => {
                        this.review_step = None;
                        this.snapshot = review.snapshot();
                        this.notice = format!(
                            "{} changed file{} in {}",
                            review.files.len(),
                            if review.files.len() == 1 { "" } else { "s" },
                            review.branch
                        );
                        this.review = Some(Arc::new(review));
                        this.rebuild_tree(false, cx);
                    }
                    Err(error) => this.fail_review(format!("Review init error: {error:#}"), cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn fail_review(&mut self, message: String, cx: &mut Context<Self>) {
        self.review_step = None;
        self.review_error = Some(message.clone());
        self.show_error(message, cx);
    }

    fn exit_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.review_branch.is_none() {
            return;
        }
        if let Some(root) = self.repo.as_ref().map(|repo| repo.root.clone()) {
            self.open(root, window, cx);
        }
    }

    fn open_branch_picker(
        &mut self,
        _: &ReviewBranch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_branch_picker(BranchPickerMode::Review, window, cx);
    }

    fn show_branch_picker(
        &mut self,
        mode: BranchPickerMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(repo) = self.repo.clone() else {
            return;
        };
        if self.busy || self.opening {
            return;
        }
        self.picker_open = true;
        self.picker_mode = mode;
        self.branch_menu = None;
        self.branch_row_bounds.borrow_mut().clear();
        self.picker_note = None;
        self.branches.clear();
        self.branch_remotes.clear();
        self.branch_query.clear();
        self.branch_cursor = 0;
        self.branch_scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.branch_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.focus(window, cx);
        });
        self.picker_request += 1;
        let request = self.picker_request;
        self.branches_loading = true;
        // The review picker fetches automatically. Checkout exposes Fetch explicitly.
        cx.spawn(async move |view, cx| {
            for fetch in [false, true] {
                if fetch && mode != BranchPickerMode::Review {
                    break;
                }
                let repo = repo.clone();
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        let fetched = if fetch {
                            review::fetch(&repo).map_err(|error| format!("{error:#}"))
                        } else {
                            Ok(())
                        };
                        (fetched, review::branches(&repo), branches::remotes(&repo))
                    })
                    .await;
                let open = view
                    .update(cx, |this, cx| {
                        if request != this.picker_request || !this.picker_open {
                            return false;
                        }
                        let (fetched, branches, remotes) = result;
                        match remotes {
                            Ok(remotes) => this.branch_remotes = remotes,
                            Err(error) => this.picker_note = Some(format!("{error:#}")),
                        }
                        if let Err(error) = fetched {
                            this.picker_note = Some(format!("Fetch failed: {error}"));
                        }
                        match branches {
                            Ok(branches) => this.set_branches(branches),
                            Err(error) => this.picker_note = Some(format!("{error:#}")),
                        }
                        if fetch || mode != BranchPickerMode::Review {
                            this.branches_loading = false;
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !open {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    /// Replaces the list and keeps the highlighted branch highlighted.
    fn set_branches(&mut self, branches: Vec<Branch>) {
        let highlighted = match self.picker_rows().get(self.branch_cursor) {
            Some(PickerRow::Branch(index)) => self.branches.get(*index).cloned(),
            _ => None,
        };
        self.branches = branches;
        if let Some(branch) = highlighted {
            let rows = self.picker_rows();
            self.branch_cursor = rows
                .iter()
                .position(|row| matches!(row, PickerRow::Branch(i) if self.branches[*i] == branch))
                .unwrap_or(0);
        }
    }

    fn close_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.picker_open {
            return;
        }
        self.picker_open = false;
        self.branch_menu = None;
        self.picker_request += 1;
        self.branches_loading = false;
        self.focus.focus(window);
        cx.notify();
    }

    /// Branches matching the query, then the typed name when no branch has it exactly.
    fn picker_rows(&self) -> Vec<PickerRow> {
        let query = self.branch_query.to_lowercase();
        if self.picker_mode == BranchPickerMode::Push {
            return self
                .branch_remotes
                .iter()
                .enumerate()
                .filter(|(_, remote)| remote.to_lowercase().contains(&query))
                .map(|(index, _)| PickerRow::Remote(index))
                .collect();
        }
        let mut rows: Vec<_> = self
            .branches
            .iter()
            .enumerate()
            .filter(|(_, branch)| branch.name.to_lowercase().contains(&query))
            .filter(|(_, branch)| match self.picker_mode {
                BranchPickerMode::PullFrom => branch.remote.is_some(),
                _ => true,
            })
            .map(|(index, _)| PickerRow::Branch(index))
            .collect();
        if self.picker_mode == BranchPickerMode::Review
            && !self.branch_query.is_empty()
            && !self
                .branches
                .iter()
                .any(|branch| branch.name == self.branch_query)
        {
            rows.push(PickerRow::Typed);
        }
        rows
    }

    fn move_picker(&mut self, offset: isize, cx: &mut Context<Self>) {
        let count = self.picker_rows().len();
        if count == 0 {
            return;
        }
        self.branch_cursor = self
            .branch_cursor
            .saturating_add_signed(offset)
            .min(count - 1);
        self.branch_scroll
            .scroll_to_item(self.branch_cursor, ScrollStrategy::Center);
        cx.notify();
    }

    fn confirm_branch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.picker_open || self.busy || self.opening {
            return;
        }
        let rows = self.picker_rows();
        let row = rows.get(self.branch_cursor.min(rows.len().saturating_sub(1)));
        if self.picker_mode == BranchPickerMode::Switch {
            self.open_branch_actions(window, cx);
            return;
        }
        if self.picker_mode != BranchPickerMode::Review {
            let operation = match row {
                Some(PickerRow::Branch(index)) => {
                    let branch = self.branches[*index].clone();
                    match self.picker_mode {
                        BranchPickerMode::PullFrom => BranchOperation::PullFrom(branch),
                        _ => return,
                    }
                }
                Some(PickerRow::Remote(index)) => {
                    BranchOperation::Push(self.branch_remotes[*index].clone())
                }
                _ => return,
            };
            self.branch_operation(operation, window, cx);
            return;
        }
        let branch = match row {
            Some(PickerRow::Branch(index)) => self.branches[*index].name.clone(),
            Some(PickerRow::Typed) => self.branch_query.clone(),
            Some(PickerRow::Remote(_)) => return,
            None => return,
        };
        self.start_review(branch, window, cx);
    }

    fn open_branch_actions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.picker_mode != BranchPickerMode::Switch
            || self.busy
            || self.opening
            || self.review_step.is_some()
        {
            return;
        }
        let Some(PickerRow::Branch(index)) = self.picker_rows().get(self.branch_cursor).copied()
        else {
            return;
        };
        let branch = self.branches[index].clone();
        let mut actions = Vec::new();
        if !branch.current {
            actions.push(BranchAction::Checkout);
        }
        actions.push(BranchAction::Review);
        if self.review_branch.is_none() {
            if branch.current {
                actions.extend([
                    BranchAction::Pull,
                    BranchAction::PullFrom,
                    BranchAction::Push,
                ]);
            } else {
                actions.push(BranchAction::Merge);
                if branch.remote.is_some() {
                    actions.push(BranchAction::PullFrom);
                }
            }
        }
        self.branch_menu = Some(BranchMenu {
            branch,
            actions,
            cursor: 0,
        });
        self.branch_menu_focus.focus(window);
        cx.notify();
    }

    fn close_branch_actions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.branch_menu = None;
        self.branch_input
            .update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn move_branch_action(&mut self, offset: isize, cx: &mut Context<Self>) {
        if let Some(menu) = &mut self.branch_menu {
            menu.cursor = menu
                .cursor
                .saturating_add_signed(offset)
                .min(menu.actions.len() - 1);
            cx.notify();
        }
    }

    fn run_branch_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.opening || self.review_step.is_some() {
            return;
        }
        let Some(menu) = self.branch_menu.take() else {
            return;
        };
        let branch = menu.branch;
        let operation = match menu.actions[menu.cursor] {
            BranchAction::Checkout => BranchOperation::Switch(branch),
            BranchAction::Review => {
                self.start_review(branch.name, window, cx);
                return;
            }
            BranchAction::Merge => BranchOperation::Merge(branch),
            BranchAction::Pull => BranchOperation::Pull,
            BranchAction::PullFrom if branch.remote.is_some() => BranchOperation::PullFrom(branch),
            BranchAction::PullFrom => {
                self.show_branch_picker(BranchPickerMode::PullFrom, window, cx);
                return;
            }
            BranchAction::Push => {
                self.show_branch_picker(BranchPickerMode::Push, window, cx);
                return;
            }
        };
        self.branch_input
            .update(cx, |input, cx| input.focus(window, cx));
        self.branch_operation(operation, window, cx);
    }

    fn branch_operation(
        &mut self,
        operation: BranchOperation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy
            || self.opening
            || self.review_step.is_some()
            || (self.review_branch.is_some()
                && !matches!(
                    operation,
                    BranchOperation::Switch(_) | BranchOperation::Fetch
                ))
        {
            return;
        }
        let Some(repo) = self.repo.clone() else {
            return;
        };
        if self.branch_menu.take().is_some() {
            self.branch_input
                .update(cx, |input, cx| input.focus(window, cx));
        }
        let fetching = matches!(operation, BranchOperation::Fetch);
        let reviewing = self.review_branch.is_some();
        let message = match &operation {
            BranchOperation::Switch(_) => "Switching branch…",
            BranchOperation::Fetch => "Fetching all remotes…",
            BranchOperation::Pull | BranchOperation::PullFrom(_) => "Pulling current branch…",
            BranchOperation::Push(_) => "Pushing current branch…",
            BranchOperation::Merge(_) => "Merging into current branch…",
            BranchOperation::AbortMerge => "Aborting merge…",
        };
        // Cancel a branch-list read before it can overwrite the post-operation list.
        self.picker_request += 1;
        self.branches_loading = fetching;
        self.picker_note = None;
        self.start_operation(message, cx);
        let catalog = self.catalog();
        let task = cx.background_executor().spawn(async move {
            let result = match operation {
                BranchOperation::Switch(branch) => {
                    branches::switch(&repo, &branch).map(|name| format!("Switched to {name}"))
                }
                BranchOperation::Fetch => review::fetch(&repo)
                    .map(|()| "Fetch complete · remote branches updated".to_owned()),
                BranchOperation::Pull => branches::pull(&repo)
                    .map(|()| "Pull complete · current branch is up to date".to_owned()),
                BranchOperation::PullFrom(branch) => {
                    branches::pull_from(&repo, &branch).map(|()| {
                        format!("Pulled from {} · upstream tracking configured", branch.name)
                    })
                }
                BranchOperation::Push(remote) => branches::push(&repo, &remote),
                BranchOperation::Merge(branch) => branches::merge(&repo, &branch),
                BranchOperation::AbortMerge => {
                    branches::abort_merge(&repo).map(|()| "Merge aborted".to_owned())
                }
            };
            // Read back even after failure: a network operation may have updated refs.
            (result, repo.snapshot_with(catalog), review::branches(&repo))
        });
        cx.spawn_in(window, async move |view, cx| {
            let (result, snapshot, branches) = task.await;
            let _ = view.update_in(cx, |this, window, cx| {
                this.busy = false;
                this.branches_loading = false;
                if reviewing && !fetching && result.is_ok() {
                    this.epoch += 1;
                    this.review_branch = None;
                    this.review = None;
                    this.review_error = None;
                    this.review_step = None;
                }
                let mut errors = Vec::new();
                match snapshot {
                    Ok(snapshot) if this.review_branch.is_none() => {
                        this.cache.retain_versions(&snapshot.versions);
                        this.snapshot = snapshot;
                        this.rebuild_tree(false, cx);
                    }
                    Ok(_) => this.load_diff(true, cx),
                    Err(error) => errors.push(format!("Refresh failed: {error:#}")),
                }
                match branches {
                    Ok(branches) => this.set_branches(branches),
                    Err(error) => errors.push(format!("Branch list failed: {error:#}")),
                }
                match result {
                    Ok(message) => {
                        this.notice = message;
                        if !fetching {
                            this.close_picker(window, cx);
                        }
                    }
                    Err(error) => errors.insert(0, format!("{error:#}")),
                }
                if !errors.is_empty() {
                    let error = errors.join("\n");
                    if this.picker_open {
                        this.picker_note = Some(error.clone());
                    }
                    this.show_error(error, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn show_error(&mut self, error: impl std::fmt::Display, cx: &mut Context<Self>) {
        self.notice = error.to_string();
        self.error = true;
        cx.notify();
    }

    fn open_find(&mut self, _: &Find, window: &mut Window, cx: &mut Context<Self>) {
        if self.reply_active || self.selected.is_none() || self.rendered() == Some(Rendered::Image)
        {
            return;
        }
        if self.rendered() == Some(Rendered::Markdown) {
            self.show_source = true;
        }
        self.focus_left = false;
        self.find.update(cx, |find, cx| find.open(window, cx));
        self.search_preview(cx);
        cx.notify();
    }

    fn search_preview(&mut self, cx: &mut Context<Self>) {
        self.find_request += 1;
        let request = self.find_request;
        let query = self.find.read(cx).query.clone();
        let diff = self.diff.clone();
        self.find_diff = Some(diff.clone());
        self.find_matches = Arc::default();
        self.find_current = None;
        let searching = !query.text.is_empty();
        self.find
            .update(cx, |find, cx| find.set_results(None, 0, searching, cx));
        if !searching {
            return;
        }
        cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(75))
                .await;
            let current = view
                .update(cx, |this, _| this.find_request == request)
                .unwrap_or(false);
            if !current {
                return;
            }
            let source = diff.clone();
            let matches = cx
                .background_executor()
                .spawn(async move { query.source_matches(&source.lines) })
                .await;
            let _ = view.update(cx, |this, cx| {
                if this.find_request != request || !Arc::ptr_eq(&this.diff, &diff) {
                    return;
                }
                this.find_current = if matches.is_empty() {
                    None
                } else {
                    Some(
                        matches
                            .iter()
                            .position(|m| m.row >= this.preview_cursor)
                            .unwrap_or(0),
                    )
                };
                this.find_matches = Arc::new(matches);
                this.reveal_match(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn next_match(&mut self, backwards: bool, cx: &mut Context<Self>) {
        self.find_current =
            search::next_index(self.find_current, self.find_matches.len(), backwards);
        self.reveal_match(cx);
        cx.notify();
    }

    fn reveal_match(&mut self, cx: &mut Context<Self>) {
        if let Some(m) = self
            .find_current
            .and_then(|index| self.find_matches.get(index))
        {
            self.preview_cursor = m.row;
            self.diff_scroll.scroll_to_item(m.row, ScrollStrategy::Top);
            let state = self.diff_scroll.0.borrow();
            let width = f32::from(state.base_handle.bounds().size.width);
            let left =
                self.diff.lines[m.row].text[..m.range.start].chars().count() as f32 * 9. + 124.;
            let offset = state.base_handle.offset();
            state
                .base_handle
                .set_offset(point(px(-(left - width / 2.).max(0.)), offset.y));
        }
        self.find.update(cx, |find, cx| {
            find.set_results(self.find_current, self.find_matches.len(), false, cx)
        });
    }

    fn select_all_text(&mut self, _: &SelectAllText, window: &mut Window, cx: &mut Context<Self>) {
        let Some(last) = self.diff.lines.last() else {
            return;
        };
        self.focus_left = false;
        self.text_selection = Some(TextSelection {
            anchor: TextPoint { row: 0, byte: 0 },
            head: TextPoint {
                row: self.diff.lines.len() - 1,
                byte: last.text.len(),
            },
        });
        self.focus.focus(window);
        cx.notify();
    }

    fn selection_point(&self, row: usize, position: Point<Pixels>) -> TextPoint {
        let Some(line) = self.diff.lines.get(row) else {
            return TextPoint::default();
        };
        let byte = self
            .text_layouts
            .get(&row)
            .map(|layout| {
                let p = point(position.x, layout.bounds().center().y);
                layout
                    .index_for_position(p)
                    .unwrap_or_else(|nearest| nearest)
            })
            .unwrap_or_else(|| {
                if position.x < self.diff_scroll.0.borrow().base_handle.bounds().center().x {
                    0
                } else {
                    line.text.len()
                }
            });
        TextPoint {
            row,
            byte: text_selection::boundary(&line.text, byte),
        }
    }

    fn start_selection(
        &mut self,
        row: usize,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let point = self.selection_point(row, event.position);
        self.preview_cursor = row;
        self.focus_left = false;
        self.focus.focus(window);
        self.selection_pointer = event.position;
        if event.modifiers.shift {
            let selection = self
                .text_selection
                .get_or_insert_with(|| TextSelection::new(point));
            selection.head = point;
        } else if event.click_count == 2 {
            let range = text_selection::word(&self.diff.lines[row].text, point.byte);
            self.text_selection = Some(TextSelection {
                anchor: TextPoint {
                    row,
                    byte: range.start,
                },
                head: TextPoint {
                    row,
                    byte: range.end,
                },
            });
        } else if event.click_count >= 3 {
            self.text_selection = Some(TextSelection {
                anchor: TextPoint { row, byte: 0 },
                head: TextPoint {
                    row,
                    byte: self.diff.lines[row].text.len(),
                },
            });
        } else {
            self.text_selection = Some(TextSelection::new(point));
        }
        self.preview_selecting = true;
        cx.stop_propagation();
        cx.notify();
        cx.spawn_in(window, async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(32))
                    .await;
                let active = view
                    .update_in(cx, |this, _, cx| {
                        if !this.preview_selecting {
                            return false;
                        }
                        let bounds = this.diff_scroll.0.borrow().base_handle.bounds();
                        if this.selection_pointer.y < bounds.top()
                            || this.selection_pointer.y > bounds.bottom()
                        {
                            this.drag_selection(this.selection_pointer, cx);
                        }
                        true
                    })
                    .unwrap_or(false);
                if !active {
                    break;
                }
            }
        })
        .detach();
    }

    fn drag_selection(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        if self.diff.lines.is_empty() {
            return;
        }
        let state = self.diff_scroll.0.borrow();
        let bounds = state.base_handle.bounds();
        let mut offset = state.base_handle.offset();
        if position.y < bounds.top() {
            offset.y += px(settings::preview_line_height());
        } else if position.y > bounds.bottom() {
            offset.y -= px(settings::preview_line_height());
        }
        state.base_handle.set_offset(offset);
        let y = position.y.clamp(bounds.top(), bounds.bottom() - px(1.));
        let row = (f32::from(y - bounds.top() - state.base_handle.offset().y)
            / settings::preview_line_height())
        .floor()
        .max(0.) as usize;
        drop(state);
        let point = self.selection_point(row.min(self.diff.lines.len() - 1), position);
        if let Some(selection) = &mut self.text_selection {
            selection.head = point;
        }
        self.preview_cursor = point.row;
        cx.notify();
    }

    fn extend_selection(&mut self, vertical: isize, horizontal: isize, cx: &mut Context<Self>) {
        if self.focus_left || self.diff.lines.is_empty() {
            return;
        }
        let mut selection = self.text_selection.unwrap_or_else(|| {
            TextSelection::new(TextPoint {
                row: self.preview_cursor,
                byte: 0,
            })
        });
        selection.head =
            text_selection::step(selection.head, &self.diff.lines, vertical, horizontal);
        self.preview_cursor = selection.head.row;
        self.text_selection = Some(selection);
        self.diff_scroll
            .scroll_to_item(self.preview_cursor, ScrollStrategy::Top);
        cx.notify();
    }

    fn copy_diff(&mut self, _: &CopyDiff, _: &mut Window, cx: &mut Context<Self>) {
        if !self.diff.raw.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.diff.raw.clone()));
            self.notice = "Diff copied to clipboard".into();
            self.error = false;
            cx.notify();
        }
    }

    fn close_preview(&mut self, _: &ClosePreview, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.shown_saved.filter(|_| self.reply_active) {
            self.close_saved(id, window, cx);
        } else if self.reply_active {
            self.close_reply(window, cx);
        } else if let Some(index) = self.active_tab() {
            self.close_tab(index, window, cx);
        }
    }

    fn toggle_terminal(&mut self, _: &ToggleTerminal, window: &mut Window, cx: &mut Context<Self>) {
        if self.repo.is_some() && !self.preview_open() {
            return;
        }
        self.terminal_visible = !self.terminal_visible;
        self.activate_project_terminal(window, cx);
        if !self.terminal_visible {
            self.focus.focus(window);
        }
        cx.notify();
    }

    fn toggle_history(&mut self, _: &ToggleHistory, window: &mut Window, cx: &mut Context<Self>) {
        if self.repo.is_none() {
            return;
        }
        self.history_visible = !self.history_visible;
        self.history_dragging = false;
        self.focus.focus(window);
        cx.notify();
    }

    fn toggle_sidebar(&mut self, _: &ToggleSidebar, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_visible = !self.sidebar_visible;
        self.sidebar_dragging = false;
        // Arrow keys would otherwise move through a tree that is not on screen.
        if !self.sidebar_visible && self.selected.is_some() {
            self.focus_left = false;
        }
        self.focus.focus(window);
        cx.notify();
    }

    fn absolute(&self, path: &std::path::Path) -> PathBuf {
        self.repo
            .as_ref()
            .map_or_else(|| path.to_owned(), |repo| repo.root.join(path))
    }

    /// The file or folder's absolute path, shared by right-click and Ctrl-C.
    fn tree_copy(&self, index: usize) -> Option<ContextCopy> {
        let path = match &self.tree.get(index)?.kind {
            RowKind::File(file) => &file.path,
            RowKind::Directory { path, .. } => path,
            _ => return None,
        };
        Some(ContextCopy {
            label: "Copy path".into(),
            text: self.absolute(path).to_string_lossy().into_owned(),
        })
    }

    fn catalog_context(&self, index: Option<usize>) -> Option<CatalogContext> {
        if !self.catalog() {
            return None;
        }
        let row = index.and_then(|index| self.tree.get(index));
        let path = row.and_then(TreeRow::path);
        Some(CatalogContext {
            root: self.repo.as_ref()?.root.clone(),
            directory: catalog::paste_directory(
                path,
                row.is_some_and(|row| matches!(row.kind, RowKind::Directory { .. })),
            ),
            file: row.and_then(|row| match &row.kind {
                RowKind::File(file) => Some(file.path.clone()),
                _ => None,
            }),
        })
    }

    fn select_change_range(&mut self, index: usize, extend: bool) {
        self.change_selection.clear();
        if self.tree_mode != TreeMode::Changes || self.review_branch.is_some() {
            self.change_anchor = None;
            return;
        }
        let RowKind::File(file) = &self.tree[index].kind else {
            self.change_anchor = None;
            return;
        };
        let anchor = self
            .change_anchor
            .as_ref()
            .filter(|_| extend)
            .and_then(|path| self.tree.iter().position(|row| row.path() == Some(path)));
        let start = anchor.unwrap_or(index);
        if anchor.is_none() {
            self.change_anchor = Some(file.path.clone());
        }
        for row in &self.tree[start.min(index)..=start.max(index)] {
            if let RowKind::File(file) = &row.kind {
                self.change_selection.insert(file.path.clone());
            }
        }
    }

    fn tree_context(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.tree[index]
            .path()
            .is_some_and(|p| self.change_selection.contains(p))
        {
            self.select_change_range(index, false);
        }
        if self.tree_mode == TreeMode::Changes
            && self.review_branch.is_none()
            && matches!(self.tree[index].kind, RowKind::File(_))
        {
            self.context_revert = self
                .tree
                .iter()
                .filter_map(|row| match &row.kind {
                    RowKind::File(f) if self.change_selection.contains(&f.path) => Some(f),
                    _ => None,
                })
                .map(|f| self.snapshot.versions.get(&f.path).map(|v| (f.clone(), *v)))
                .collect();
        }
        self.context_copy = self.tree_copy(index);
        self.context_catalog = self.catalog_context(Some(index));
        self.context_new_file = self.new_file_context(index);
        self.tree_cursor = Some(index);
        self.focus_left = true;
        self.focus.focus(window);
        cx.notify();
    }

    /// A folder row offers "New file…" in Changes and Catalog alike.
    fn new_file_context(&self, index: usize) -> Option<CatalogContext> {
        if self.review_branch.is_some() {
            return None;
        }
        let RowKind::Directory { path, .. } = &self.tree.get(index)?.kind else {
            return None;
        };
        Some(CatalogContext {
            root: self.repo.as_ref()?.root.clone(),
            directory: path.clone(),
            file: None,
        })
    }

    fn can_create_file(&self, target: &CatalogContext) -> bool {
        !self.busy
            && !self.opening
            && self.review_branch.is_none()
            && self
                .repo
                .as_ref()
                .is_some_and(|repo| repo.root == target.root)
    }

    /// Opens the modal with a name field above and the file's contents below.
    fn open_new_file_dialog(
        &mut self,
        target: CatalogContext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_create_file(&target) || window.has_active_dialog(cx) {
            return;
        }
        let viewport = window.viewport_size();
        let width = (f32::from(viewport.width) - 80.).min(1040.);
        let height = (f32::from(viewport.height) - 120.).min(600.);
        let form = cx.new(|cx| new_file_view::NewFileForm::new(height - 100., window, cx));
        let owner = cx.entity().downgrade();
        let folder = if target.directory.as_os_str().is_empty() {
            "/".to_owned()
        } else {
            format!("{}/", target.directory.to_string_lossy())
        };
        let content = form.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let form = content.clone();
            let owner = owner.clone();
            let target = target.clone();
            dialog
                .title(
                    div()
                        .px_3()
                        .py_2()
                        .pr_10()
                        .flex()
                        .gap_3()
                        .text_size(px(12.))
                        .child("New file")
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(rgb(theme::current().colors.muted))
                                .child(folder.clone()),
                        ),
                )
                .width(px(width))
                .margin_top(px((f32::from(viewport.height) - height) / 2. - 30.))
                .p_0()
                .pb_3()
                .gap_0()
                .overflow_hidden()
                .child(content.clone())
                .button_props(DialogButtonProps::default().ok_text("Create"))
                // The modal has no padding of its own, so inset the buttons like the fields.
                .footer(|ok, cancel, window, cx| {
                    vec![
                        div()
                            .flex()
                            .gap_2()
                            .px_3()
                            .child(cancel(window, cx))
                            .child(ok(window, cx))
                            .into_any_element(),
                    ]
                })
                // Returning false keeps the modal open with the error shown.
                .on_ok(move |_, _, cx| {
                    let (name, contents) = {
                        let form = form.read(cx);
                        (
                            form.name.read(cx).value().to_string(),
                            form.content.read(cx).value().to_string(),
                        )
                    };
                    let result = owner
                        .update(cx, |this, cx| {
                            this.create_file(target.clone(), &name, &contents, cx)
                        })
                        .unwrap_or_else(|_| Err(anyhow::anyhow!("The project is closed")));
                    match result {
                        Ok(()) => true,
                        Err(error) => {
                            form.update(cx, |form, cx| {
                                form.error = Some(error.to_string().into());
                                cx.notify();
                            });
                            false
                        }
                    }
                })
        });
        form.update(cx, |form, cx| form.focus_name(window, cx));
    }

    /// Opens the agent's last reply in its tab, or shows the tab when it is open.
    /// Reads the cache again, so the tab shows the reply as it is now: that of the
    /// agent in this terminal, or the project's only other one.
    fn show_agent_reply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.reply.is_some() {
            self.activate_reply(window, cx);
        }
        let Some(rcli) = self.rcli() else {
            return;
        };
        let rcli = rcli.quiet();
        let task = cx
            .background_executor()
            .spawn(async move { rcli.clients() });
        cx.spawn_in(window, async move |view, cx| {
            let result = task.await;
            let _ = view.update_in(cx, |this, window, cx| match result {
                Ok(clients) => match this.reply_client(&clients, cx) {
                    Some((origin, markdown)) => this.open_agent_reply(origin, markdown, window, cx),
                    None if this.reply.is_none() => {
                        this.show_error("The agent has no reply yet", cx)
                    }
                    None => {}
                },
                Err(error) => this.show_error(error, cx),
            });
        })
        .detach();
    }

    /// The agent and reply the tab shows: the agent in this terminal, or else the
    /// project's other agent with a reply.
    fn reply_client(
        &self,
        clients: &[give::rcli::Client],
        cx: &App,
    ) -> Option<(give::saved_replies::Origin, String)> {
        let here = self
            .project_terminal()
            .and_then(|terminal| terminal.read(cx).foreground());
        let client = clients
            .iter()
            .find(|client| Some(client.pid) == here)
            .or_else(|| clients.iter().find(|c| !c.markdown.trim().is_empty()))
            .filter(|client| !client.markdown.trim().is_empty())?;
        let agent = client
            .agent()
            .map(|agent| agent.label().to_owned())
            .unwrap_or_else(|| client.session.clone());
        let origin = give::saved_replies::Origin {
            agent,
            session: client.session.clone(),
            project: self
                .repo
                .as_ref()
                .map(|repo| repo.root.to_string_lossy().into_owned())
                .unwrap_or_default(),
        };
        Some((origin, client.markdown.clone()))
    }

    /// Shows `markdown` in the reply tab, opening the tab before the file tabs.
    fn open_agent_reply(
        &mut self,
        origin: give::saved_replies::Origin,
        markdown: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match &self.reply {
            Some(reply) => {
                reply.update(cx, |reply, cx| reply.set_reply(origin, markdown, cx));
            }
            None => {
                let store = self.saved_store.clone();
                self.reply = Some(
                    cx.new(|cx| agent_reply_view::AgentReply::new(origin, markdown, store, cx)),
                );
            }
        }
        self.activate_reply(window, cx);
    }

    /// The reply view the preview shows, live or saved.
    fn shown_reply(&self, cx: &App) -> Option<&Entity<agent_reply_view::AgentReply>> {
        if !self.reply_active {
            return None;
        }
        match self.shown_saved {
            Some(id) => self
                .saved_tabs
                .iter()
                .find(|tab| tab.read(cx).saved_id() == Some(id)),
            None => self.reply.as_ref(),
        }
    }

    /// The list of saved replies, with or without a project.
    fn sync_responses(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(library) = &self.library {
            let _ = library.update(cx, |view, cx| view.sync_status(true, None, cx));
        }
        if self.syncing_responses {
            return;
        }
        let Some(file) = self.saved_store.clone() else {
            return;
        };
        self.syncing_responses = true;
        let ids = self
            .saved_tabs
            .iter()
            .filter_map(|tab| tab.read(cx).saved_id())
            .collect::<Vec<_>>();
        let task = cx.background_executor().spawn(async move {
            file.sync()?;
            ids.into_iter()
                .map(|id| give::saved_replies::get(&file, id).map(|reply| (id, reply)))
                .collect::<anyhow::Result<Vec<_>>>()
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = task.await;
            let _ = view.update_in(cx, |this, window, cx| {
                this.syncing_responses = false;
                if let Some(library) = &this.library {
                    let error = result
                        .as_ref()
                        .err()
                        .map(|e| format!("Showing cached responses · {e:#}"));
                    let _ = library.update(cx, |view, cx| view.sync_status(false, error, cx));
                }
                if let Ok(items) = result {
                    for (id, reply) in items {
                        if let Some(reply) = reply {
                            if let Some(tab) = this
                                .saved_tabs
                                .iter()
                                .find(|tab| tab.read(cx).saved_id() == Some(id))
                            {
                                tab.update(cx, |tab, cx| tab.refresh_saved(reply, cx));
                            }
                        } else {
                            this.saved_changed(id, None, window, cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn show_saved_replies(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open = cx.entity().downgrade();
        let changed = open.clone();
        if window.has_active_dialog(cx) {
            return;
        }
        let refresh = open.clone();
        self.library = crate::saved_replies_view::open_library(
            self.repo.as_ref().map(|repo| repo.root.clone()),
            Rc::new(move |window, cx| {
                let _ = refresh.update(cx, |this, cx| this.sync_responses(window, cx));
            }),
            self.saved_store.clone(),
            Rc::new(move |reply, window, cx| {
                let _ = open.update(cx, |this, cx| this.open_saved_reply(reply, window, cx));
            }),
            Rc::new(move |id, title, window, cx| {
                let _ = changed.update(cx, |this, cx| this.saved_changed(id, title, window, cx));
            }),
            window,
            cx,
        );
        self.sync_responses(window, cx);
    }

    /// Shows a saved reply in its tab, opening one after the others if needed.
    fn open_saved_reply(
        &mut self,
        reply: give::saved_replies::SavedReply,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = reply.id;
        if let Some(tab) = self
            .saved_tabs
            .iter()
            .find(|tab| tab.read(cx).saved_id() == Some(id))
        {
            tab.update(cx, |tab, cx| tab.refresh_saved(reply, cx));
        } else {
            let store = self.saved_store.clone();
            self.saved_tabs
                .push(cx.new(|cx| agent_reply_view::AgentReply::saved(reply, store, cx)));
        }
        self.activate_saved(id, window, cx);
    }

    fn activate_saved(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.read(cx).visible {
            self.find.update(cx, |find, cx| find.close(cx));
        }
        self.reply_active = true;
        self.shown_saved = Some(id);
        self.focus_left = false;
        self.focus.focus(window);
        cx.notify();
    }

    fn close_saved(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self
            .saved_tabs
            .iter()
            .position(|tab| tab.read(cx).saved_id() == Some(id))
        else {
            return;
        };
        self.saved_tabs.remove(index);
        if self.reply_active && self.shown_saved == Some(id) {
            self.shown_saved = None;
            // The neighbouring saved tab, as when closing a file tab.
            let next = self
                .saved_tabs
                .get(index.min(self.saved_tabs.len().saturating_sub(1)))
                .and_then(|tab| tab.read(cx).saved_id());
            match next {
                Some(next) if self.selected.is_none() => self.activate_saved(next, window, cx),
                _ => self.show_after_reply(window, cx),
            }
        } else {
            cx.notify();
        }
    }

    /// A saved reply was renamed (`Some`) or deleted (`None`) in the list.
    fn saved_changed(
        &mut self,
        id: i64,
        title: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match title {
            Some(title) => {
                for tab in &self.saved_tabs {
                    if tab.read(cx).saved_id() == Some(id) {
                        tab.update(cx, |tab, cx| tab.set_title(title.clone(), cx));
                    }
                }
            }
            None => {
                if let Some(reply) = self.reply.clone() {
                    reply.update(cx, |reply, cx| reply.forget_saved(id, cx));
                }
                self.close_saved(id, window, cx);
            }
        }
    }

    /// The shown reply tab went: a file waiting behind it, another reply tab, the
    /// first file tab, or the terminal comes forward.
    fn show_after_reply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reply_active = false;
        self.shown_saved = None;
        if self.selected.is_some() {
            cx.notify();
        } else if self.reply.is_some() {
            self.activate_reply(window, cx);
        } else if let Some(id) = self
            .saved_tabs
            .first()
            .and_then(|tab| tab.read(cx).saved_id())
        {
            self.activate_saved(id, window, cx);
        } else if !self.tabs.is_empty() {
            self.activate_tab(0, window, cx);
        } else {
            if self.repo.is_none() {
                self.focus.focus(window);
                cx.notify();
                return;
            }
            self.focus_left = true;
            self.terminal_visible = true;
            self.activate_project_terminal(window, cx);
            cx.notify();
        }
    }

    fn activate_reply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.reply.is_none() {
            return;
        }
        if self.find.read(cx).visible {
            self.find.update(cx, |find, cx| find.close(cx));
        }
        self.reply_active = true;
        self.shown_saved = None;
        self.reply_unseen = false;
        self.focus_left = false;
        self.focus.focus(window);
        cx.notify();
    }

    /// A newer reply from the polled clients goes into an open tab at once; a tab in
    /// the background marks it as unread.
    pub(crate) fn update_reply_tab(
        &mut self,
        clients: &[give::rcli::Client],
        cx: &mut Context<Self>,
    ) {
        let Some(reply) = self.reply.clone() else {
            return;
        };
        let Some((origin, markdown)) = self.reply_client(clients, cx) else {
            return;
        };
        let changed = reply.update(cx, |reply, cx| reply.set_reply(origin, markdown, cx));
        if changed && !(self.reply_active && self.shown_saved.is_none()) {
            self.reply_unseen = true;
            cx.notify();
        }
    }

    fn close_reply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let was_shown = self.reply_active && self.shown_saved.is_none();
        self.reply = None;
        self.reply_unseen = false;
        if was_shown {
            self.show_after_reply(window, cx);
        } else {
            cx.notify();
        }
    }

    /// The live reply belongs to the project; saved tabs stay, and one shown stays shown.
    fn close_reply_state(&mut self) {
        self.reply = None;
        self.reply_unseen = false;
        if self.shown_saved.is_none() {
            self.reply_active = false;
        }
    }

    /// Writes the file at once, so a taken name or bad path is reported in the modal.
    fn create_file(
        &mut self,
        target: CatalogContext,
        name: &str,
        contents: &str,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.can_create_file(&target),
            "Wait for the current operation"
        );
        let path = catalog::create_file(&target.root, &target.directory, name, contents)?;
        let folders = path
            .ancestors()
            .skip(1)
            .filter(|folder| !folder.as_os_str().is_empty())
            .map(|folder| folder.to_owned())
            .collect::<Vec<_>>();
        for folder in &folders {
            self.collapsed.remove(folder);
        }
        self.catalog_expanded.extend(folders);
        self.snapshot.insert_new_file(path.clone());
        self.open_after_refresh = Some((path.clone(), None));
        self.notice = format!("Created {}", path.to_string_lossy());
        self.error = false;
        self.rebuild_tree(false, cx);
        self.refresh(cx);
        cx.notify();
        Ok(())
    }

    fn can_edit_catalog(&self, target: &CatalogContext) -> bool {
        self.catalog()
            && !self.busy
            && !self.opening
            && self
                .repo
                .as_ref()
                .is_some_and(|repo| repo.root == target.root)
    }

    fn paste_files(&mut self, _: &PasteFiles, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus_left || !self.focus.is_focused(window) {
            return;
        }
        if let Some(target) = self.catalog_context(self.tree_cursor) {
            self.paste_into(target, cx);
        }
    }

    fn paste_into(&mut self, target: CatalogContext, cx: &mut Context<Self>) {
        if !self.can_edit_catalog(&target) {
            return;
        }
        #[cfg(target_os = "macos")]
        let payload = catalog::read_clipboard();
        #[cfg(not(target_os = "macos"))]
        let payload = cx.read_from_clipboard().and_then(|item| {
            let images = item
                .into_entries()
                .filter_map(|entry| match entry {
                    ClipboardEntry::Image(image) => Some(image),
                    _ => None,
                })
                .collect::<Vec<_>>();
            (!images.is_empty())
                .then(|| catalog::Paste::Images(crate::terminal_view::clipboard_images(images)))
        });
        let Some(payload) = payload else {
            self.show_error("Copy files or an image to paste into the catalog", cx);
            return;
        };
        self.catalog_expanded.extend(
            target
                .directory
                .ancestors()
                .filter(|path| !path.as_os_str().is_empty())
                .map(|path| path.to_owned()),
        );
        self.start_operation("Pasting files…", cx);
        let directory = target.directory.clone();
        let task = cx
            .background_executor()
            .spawn(async move { catalog::paste(&target.root, &target.directory, payload) });
        self.finish_catalog_edit(
            task,
            move |snapshot, pasted| {
                for path in pasted {
                    if let Some(name) = path.file_name() {
                        snapshot.insert_new_file(directory.join(name));
                    }
                }
            },
            "Files pasted",
            cx,
        );
    }

    /// Ask before moving a file to Trash; the menu item is easy to hit by accident.
    fn confirm_delete_catalog_file(
        &mut self,
        target: CatalogContext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = target.file.clone() else {
            return;
        };
        if !self.can_edit_catalog(&target) {
            return;
        }
        let name = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy();
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Move “{name}” to Trash?"),
            Some(&path.to_string_lossy()),
            &["Move to Trash", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            if let Ok(0) = answer.await {
                let _ = view.update(cx, |this, cx| this.delete_catalog_file(target, cx));
            }
        })
        .detach();
    }

    fn delete_catalog_file(&mut self, target: CatalogContext, cx: &mut Context<Self>) {
        if !self.can_edit_catalog(&target) {
            return;
        }
        let Some(path) = target.file else {
            return;
        };
        self.start_operation("Moving file to Trash…", cx);
        let removed = path.clone();
        let task = cx
            .background_executor()
            .spawn(async move { catalog::trash(&target.root, &path) });
        self.finish_catalog_edit(
            task,
            move |snapshot, ()| snapshot.remove_file(&removed),
            "File moved to Trash",
            cx,
        );
    }

    /// Catalog edits touch only the chosen paths, so show them without waiting
    /// for a full disk and Git scan; a background refresh then settles statuses.
    fn finish_catalog_edit<T: 'static>(
        &mut self,
        task: Task<anyhow::Result<T>>,
        apply: impl FnOnce(&mut Snapshot, T) + 'static,
        message: &'static str,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(value) => {
                        apply(&mut this.snapshot, value);
                        this.notice = message.into();
                        this.rebuild_tree(false, cx);
                    }
                    Err(error) => this.show_error(error, cx),
                }
                this.refresh(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// The selection with its lines when the row is inside it, otherwise that line.
    fn preview_copy(&self, row: usize) -> Option<ContextCopy> {
        let path = self.absolute(self.selected.as_ref()?);
        let selection = self
            .text_selection
            .filter(|selection| {
                let (start, end) = selection.ordered();
                (start.row..=end.row).contains(&row)
            })
            .and_then(|selection| path_reference::selection(&path, &self.diff.lines, selection));
        Some(match selection {
            Some(text) => ContextCopy {
                label: "Copy path with selection".into(),
                text,
            },
            None => ContextCopy {
                label: "Copy path with line".into(),
                text: path_reference::line(&path, &self.diff.lines, row),
            },
        })
    }

    fn preview_context(&mut self, row: usize) {
        self.context_copy = self.preview_copy(row);
    }

    fn copy_path(&mut self, _: &CopyPath, _: &mut Window, cx: &mut Context<Self>) {
        let copy = if self.focus_left {
            self.tree_cursor.and_then(|index| self.tree_copy(index))
        } else {
            let text = self
                .text_selection
                .map(|selection| selection.text(&self.diff.lines))
                .unwrap_or_default();
            if !text.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                self.notice = "Selection copied".into();
                self.error = false;
                cx.notify();
                return;
            }
            self.preview_copy(self.preview_cursor)
        };
        if let Some(copy) = copy {
            self.write_path(copy, cx);
        }
    }

    fn write_path(&mut self, copy: ContextCopy, cx: &mut Context<Self>) {
        self.notice = format!("Copied {}", copy.text.lines().next().unwrap_or_default());
        self.error = false;
        cx.write_to_clipboard(ClipboardItem::new_string(copy.text));
        cx.notify();
    }

    fn confirm_revert(
        &mut self,
        files: Vec<(ChangedFile, u64)>,
        epoch: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let paths = files
            .iter()
            .map(|(f, _)| f.path.to_string_lossy())
            .collect::<Vec<_>>()
            .join("\n");
        let target = if files.len() == 1 {
            paths.clone()
        } else {
            format!("{} files", files.len())
        };
        let detail = format!(
            "Staged and working changes will be discarded. Added files will be removed.\n\n{paths}"
        );
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Revert uncommitted changes in {target}?"),
            Some(&detail),
            &["Cancel", "Revert"],
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            if let Ok(1) = answer.await {
                let _ = view.update_in(cx, |this, window, cx| {
                    if this.epoch != epoch
                        || this.busy
                        || this.opening
                        || this.catalog()
                        || this.review_branch.is_some()
                    {
                        return;
                    }
                    let Some(repo) = this.repo.clone() else {
                        return;
                    };
                    this.start_operation("Reverting changes…", cx);
                    let task = cx.background_executor().spawn(async move {
                        repo.revert(&files)?;
                        repo.snapshot()
                    });
                    this.finish_operation(task, "Changes reverted", window, cx);
                });
            }
        })
        .detach();
    }

    /// The tree and preview context menu; an empty menu does not open.
    fn context_menu(
        view: &WeakEntity<Self>,
        menu: PopupMenu,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let Some(entity) = view.upgrade() else {
            return menu;
        };
        let state = entity.read(cx);
        let copy = state.context_copy.clone();
        let target = state.context_catalog.clone();
        let enabled = target
            .as_ref()
            .is_some_and(|target| state.can_edit_catalog(target));
        let mut menu = menu;
        if let Some(copy) = copy {
            let view = view.clone();
            menu = menu.item(
                PopupMenuItem::new(copy.label.clone()).on_click(move |_, _, cx| {
                    let _ = view.update(cx, |this, cx| this.write_path(copy.clone(), cx));
                }),
            );
        }
        if let Some(target) = state.context_new_file.clone() {
            let view = view.clone();
            menu = menu.item(
                PopupMenuItem::new("New file…")
                    .disabled(!state.can_create_file(&target))
                    .on_click(move |_, window, cx| {
                        let _ = view.update(cx, |this, cx| {
                            this.open_new_file_dialog(target.clone(), window, cx)
                        });
                    }),
            );
        }
        if let Some(files) = state.context_revert.clone() {
            let view = view.clone();
            let epoch = state.epoch;
            menu = menu.separator().item(
                PopupMenuItem::new("Revert")
                    .disabled(
                        state.busy
                            || state.opening
                            || files.is_empty()
                            || files.iter().any(|(f, _)| f.conflicted()),
                    )
                    .on_click(move |_, window, cx| {
                        let _ = view.update(cx, |this, cx| {
                            this.confirm_revert(files.clone(), epoch, window, cx)
                        });
                    }),
            );
        }
        if let Some(target) = target {
            let paste_view = view.clone();
            let paste_target = target.clone();
            menu = menu.item(PopupMenuItem::new("Paste").disabled(!enabled).on_click(
                move |_, _, cx| {
                    let _ =
                        paste_view.update(cx, |this, cx| this.paste_into(paste_target.clone(), cx));
                },
            ));
            if target.file.is_some() {
                let delete_view = view.clone();
                menu = menu.separator().item(
                    PopupMenuItem::new("Delete").disabled(!enabled).on_click(
                        move |_, window, cx| {
                            let _ = delete_view.update(cx, |this, cx| {
                                this.confirm_delete_catalog_file(target.clone(), window, cx)
                            });
                        },
                    ),
                );
            }
        }
        menu
    }

    fn activate_project_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(previous) = self.terminal.take() {
            previous.update(cx, |view, cx| view.set_visible(false, window, cx));
        }
        let path = self
            .repo
            .as_ref()
            .map(|repo| repo.root.clone())
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
        if self.terminal_visible && !self.terminals.contains_key(&path) {
            let terminal =
                cx.new(|cx| crate::terminal_view::TerminalView::new(path.clone(), window, cx));
            cx.subscribe_in(
                &terminal,
                window,
                |this, terminal, _: &crate::terminal_view::ExitRequested, window, cx| {
                    this.rcli_exit_requested(terminal.clone(), window, cx)
                },
            )
            .detach();
            cx.subscribe_in(
                &terminal,
                window,
                |this, _, _: &crate::terminal_view::ShowAgentReply, window, cx| {
                    this.show_agent_reply(window, cx)
                },
            )
            .detach();
            cx.subscribe_in(
                &terminal,
                window,
                |this, terminal, location: &crate::terminal_link::Location, window, cx| {
                    if this.terminal.as_ref() != Some(terminal) || this.repo.is_none() {
                        return;
                    }
                    let path = location.path.clone();
                    let line = location.line.unwrap_or(1);
                    this.open_after_refresh = None;
                    if this.review_branch.is_none()
                        && !this.snapshot.files.iter().any(|file| file.path == path)
                    {
                        this.set_tree_mode(TreeMode::Catalog, cx);
                    }
                    if this.snapshot.file(&path).is_some() {
                        this.show_file(path, true);
                        this.request_source_line(line);
                        this.load_diff(false, cx);
                    } else if this.catalog() {
                        this.open_after_refresh = Some((path, Some(line)));
                        this.refresh(cx);
                    } else {
                        this.show_error("This file is outside the current review", cx);
                        return;
                    }
                    this.focus_left = false;
                    this.focus.focus(window);
                    cx.notify();
                },
            )
            .detach();
            self.terminals.insert(path.clone(), terminal);
        }
        self.terminal = self.terminals.get(&path).cloned();
        if let Some(terminal) = &self.terminal {
            terminal.update(cx, |view, cx| {
                view.set_visible(self.terminal_visible, window, cx)
            });
        }
    }

    fn terminal_panel(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sidebar = self.repo.is_none() || self.preview_open();
        let width = self
            .terminal_width
            .min((f32::from(window.viewport_size().width) - 600.).max(280.));
        div()
            .flex()
            .when(sidebar, |el| el.w(px(width)).flex_shrink_0())
            .when(!sidebar, |el| el.flex_1().min_w_0())
            .h_full()
            .bg(rgb(theme::current().colors.panel))
            .when(sidebar, |el| {
                el.child(
                    div()
                        .id("terminal-resize")
                        .w(px(4.))
                        .h_full()
                        .flex_shrink_0()
                        .cursor_col_resize()
                        .bg(rgb(theme::current().colors.border))
                        .hover(|el| el.bg(rgb(theme::current().colors.accent)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.terminal_dragging = true;
                                cx.stop_propagation();
                            }),
                        ),
                )
            })
            // The terminal takes what the handle leaves, so it can never squeeze the handle out.
            .when_some(self.terminal.clone(), |el, terminal| {
                el.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .overflow_hidden()
                        .child(terminal),
                )
            })
    }

    fn drag_ui(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.history_dragging {
            self.history_height =
                (f32::from(window.viewport_size().height - event.position.y) - 25.).clamp(
                    150.,
                    (f32::from(window.viewport_size().height) - 180.).max(150.),
                );
            cx.notify();
        } else if self.sidebar_dragging {
            self.sidebar_width = f32::from(event.position.x).clamp(
                180.,
                (f32::from(window.viewport_size().width) * 0.6).max(180.),
            );
            cx.notify();
        } else if self.terminal_dragging && (self.repo.is_none() || self.preview_open()) {
            self.terminal_width = (f32::from(window.viewport_size().width - event.position.x))
                .clamp(
                    280.,
                    (f32::from(window.viewport_size().width) - 600.).max(280.),
                );
            cx.notify();
        } else if self.preview_selecting && event.dragging() {
            self.selection_pointer = event.position;
            self.drag_selection(event.position, cx);
        } else {
            self.drag_overview(event, window, cx);
        }
    }

    fn toolbar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let branch_bounds = self.branch_button_bounds.clone();
        let name = self
            .repo
            .as_ref()
            .and_then(|repo| repo.root.file_name())
            .map(|name| name.to_string_lossy().into_owned());
        TitleBar::new()
            // TitleBar supplies an inner 12 px inset in fullscreen; the outer
            // traffic-light reserve is only needed in a windowed macOS window.
            .when(window.is_fullscreen(), |bar| bar.pl_0())
            .bg(rgb(theme::current().colors.title_bar))
            .border_color(rgb(theme::current().colors.border))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .text_size(px(12.))
                    .child(brand_wordmark(18.))
                    .when_some(name, |el, name| {
                        el.child(
                            div()
                                .text_color(rgb(theme::current().colors.border))
                                .child("/"),
                        )
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(name))
                    })
                    .when(self.repo.is_some(), |el| {
                        el.child(
                            div()
                                .text_color(rgb(theme::current().colors.border))
                                .child("/"),
                        )
                        .when(self.review_branch.is_some(), |el| {
                            el.child(
                                div()
                                    .px_1p5()
                                    .rounded(px(3.))
                                    .bg(rgb(theme::current().colors.selected))
                                    .text_size(px(10.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::current().colors.accent))
                                    .child("REVIEW"),
                            )
                        })
                        .child(
                            div()
                                .id("current-branch")
                                .relative()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .px_2()
                                .py_1()
                                .rounded(px(4.))
                                .cursor_pointer()
                                .hover(|el| el.bg(rgb(theme::current().colors.surface)))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if this.picker_open {
                                        this.close_picker(window, cx);
                                    } else {
                                        this.show_branch_picker(
                                            BranchPickerMode::Switch,
                                            window,
                                            cx,
                                        );
                                    }
                                }))
                                .text_color(rgb(if self.review_branch.is_some() {
                                    theme::current().colors.text
                                } else {
                                    theme::current().colors.muted
                                }))
                                .child(ui_icon("branch", 13., theme::current().colors.muted))
                                .child(
                                    div().max_w(px(300.)).truncate().child(
                                        self.review_branch
                                            .clone()
                                            .unwrap_or_else(|| self.snapshot.branch.clone()),
                                    ),
                                )
                                .child(ui_icon("chevron-down", 10., theme::current().colors.muted))
                                .child(
                                    canvas(
                                        move |bounds, _, _| branch_bounds.set(bounds),
                                        |_, _, _, _| {},
                                    )
                                    .absolute()
                                    .inset_0(),
                                ),
                        )
                        .when_some(self.review.as_ref(), |el, review| {
                            el.child(
                                div()
                                    .text_color(rgb(theme::current().colors.muted))
                                    .child(format!("vs {}", review.compared_to())),
                            )
                        })
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pr_3()
                    .child(
                        div()
                            .id("toggle-sidebar")
                            .w(px(30.))
                            .h(px(24.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(4.))
                            .cursor_pointer()
                            .bg(rgb(if self.sidebar_visible {
                                theme::current().colors.surface
                            } else {
                                theme::current().colors.title_bar
                            }))
                            .hover(|el| el.bg(rgb(theme::current().colors.surface)))
                            .tooltip(|window, cx| {
                                Tooltip::new("Toggle left sidebar · ⌘1").build(window, cx)
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_sidebar(&ToggleSidebar, window, cx)
                            }))
                            .child(ui_icon(
                                "panel-left",
                                17.,
                                if self.sidebar_visible {
                                    theme::current().colors.accent
                                } else {
                                    theme::current().colors.muted
                                },
                            )),
                    )
                    .child(
                        div()
                            .id("toggle-terminal")
                            .w(px(30.))
                            .h(px(24.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(4.))
                            .cursor_pointer()
                            .bg(rgb(if self.terminal_visible {
                                theme::current().colors.surface
                            } else {
                                theme::current().colors.title_bar
                            }))
                            .when(self.repo.is_some() && !self.preview_open(), |el| {
                                el.opacity(0.5)
                            })
                            .hover(|el| el.bg(rgb(theme::current().colors.surface)))
                            .tooltip({
                                let can_hide = self.repo.is_none() || self.preview_open();
                                move |window, cx| {
                                    Tooltip::new(if can_hide {
                                        "Toggle right terminal · ⌘2"
                                    } else {
                                        "Open a file to hide the terminal"
                                    })
                                    .build(window, cx)
                                }
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_terminal(&ToggleTerminal, window, cx)
                            }))
                            .child(ui_icon(
                                "panel-right",
                                17.,
                                if self.terminal_visible {
                                    theme::current().colors.accent
                                } else {
                                    theme::current().colors.muted
                                },
                            )),
                    )
                    .when(self.review_branch.is_some(), |el| {
                        el.child(
                            Button::new("exit-review")
                                .ghost()
                                .xsmall()
                                .label("Exit review")
                                .disabled(self.busy || self.opening)
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.exit_review(window, cx)),
                                ),
                        )
                    })
                    .child(
                        Button::new("review-branch")
                            .ghost()
                            .xsmall()
                            .icon(gpui_component::Icon::empty().path("icons/branch.svg"))
                            .label("Review branch")
                            .tooltip("Review a branch against main · ⌘⇧R")
                            .disabled(self.repo.is_none() || self.busy || self.opening)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_branch_picker(&ReviewBranch, window, cx)
                            })),
                    )
                    .child(
                        Button::new("refresh")
                            .ghost()
                            .xsmall()
                            .label("Refresh")
                            .disabled(self.repo.is_none() || self.busy || self.opening)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.manual_refresh(window, cx)),
                            ),
                    )
                    .child(self.rcli_button(cx))
                    .child(
                        div()
                            .debug_selector(|| "saved-replies-button".into())
                            .child(
                                Button::new("saved-replies")
                                    .ghost()
                                    .xsmall()
                                    .label("Responses")
                                    .icon(gpui_component::Icon::empty().path("icons/bookmark.svg"))
                                    .tooltip("Responses · ⌘⇧S")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.show_saved_replies(window, cx)
                                    })),
                            ),
                    )
                    .child(
                        Button::new("settings")
                            .ghost()
                            .xsmall()
                            .label("Settings")
                            .icon(gpui_component::Icon::empty().path("icons/config.svg"))
                            .tooltip("Settings · ⌘,")
                            .on_click(|_, window, cx| crate::settings_view::open(window, cx)),
                    )
                    .child({
                        let view = cx.entity().downgrade();
                        let recent = self.recent.clone();
                        let current = self.repo.as_ref().map(|repo| repo.root.clone());
                        Button::new("open")
                            .ghost()
                            .xsmall()
                            .label("Open project")
                            .icon(gpui_component::Icon::empty().path("icons/chevron-down.svg"))
                            .disabled(self.project_navigation_busy())
                            .dropdown_menu_with_anchor(Corner::TopRight, move |menu, _, _| {
                                let mut menu = menu.min_w(px(260.)).max_w(px(420.));
                                if current.is_some() {
                                    let view = view.clone();
                                    menu = menu
                                        .item(PopupMenuItem::new("Close Project").on_click(
                                            move |_, window, cx| {
                                                let _ = view.update(cx, |this, cx| {
                                                    this.close_project(window, cx)
                                                });
                                            },
                                        ))
                                        .separator();
                                }
                                let recent = recent
                                    .iter()
                                    .filter(|path| current.as_ref() != Some(*path))
                                    .take(8)
                                    .cloned()
                                    .collect::<Vec<_>>();
                                if !recent.is_empty() {
                                    menu = menu.label("Recent projects");
                                    for path in recent {
                                        let view = view.clone();
                                        let label = path.clone();
                                        menu = menu.item(
                                            PopupMenuItem::element(move |_, _| {
                                                project_label(&label, false)
                                            })
                                            .on_click(move |_, window, cx| {
                                                let path = path.clone();
                                                let _ = view.update(cx, |this, cx| {
                                                    this.request_open(path, window, cx)
                                                });
                                            }),
                                        );
                                    }
                                    menu = menu.separator();
                                }
                                let view = view.clone();
                                menu.item(PopupMenuItem::new("Browse…").on_click(
                                    move |_, window, cx| {
                                        let _ = view.update(cx, |this, cx| {
                                            this.open_picker(&OpenRepository, window, cx)
                                        });
                                    },
                                ))
                            })
                    }),
            )
    }

    /// The sidebar title doubles as the Changes/Catalog switch.
    fn tree_mode_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity().downgrade();
        let current = self.tree_mode;
        Button::new("tree-mode")
            .ghost()
            .xsmall()
            .label(current.label())
            .icon(gpui_component::Icon::empty().path("icons/chevron-down.svg"))
            .disabled(self.opening)
            .dropdown_menu_with_anchor(Corner::TopLeft, move |mut menu, _, _| {
                for (mode, label) in [
                    (TreeMode::Changes, "Changes"),
                    (TreeMode::Catalog, "Catalog · all files"),
                ] {
                    let view = view.clone();
                    menu = menu.item(PopupMenuItem::new(label).checked(mode == current).on_click(
                        move |_, _, cx| {
                            let _ = view.update(cx, |this, cx| this.set_tree_mode(mode, cx));
                        },
                    ));
                }
                menu
            })
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let staged = self
            .snapshot
            .files
            .iter()
            .filter(|file| file.staged())
            .count();
        let working = self
            .snapshot
            .files
            .iter()
            .filter(|file| file.unstaged())
            .count();
        let reviewing = self.review_branch.is_some();
        let can_commit = staged > 0
            && !self.busy
            && !self.opening
            && !self.commit_input.read(cx).value().trim().is_empty();
        let view = cx.entity().downgrade();
        let content = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                div()
                    .h(px(36.))
                    .px_3()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_size(px(11.))
                            .text_color(rgb(theme::current().colors.muted))
                            .when(reviewing, |el| el.child("BRANCH"))
                            .when(!reviewing, |el| el.child(self.tree_mode_menu(cx)))
                            .child(
                                div()
                                    .text_color(rgb(theme::current().colors.accent))
                                    .child(self.snapshot.files.len().to_string()),
                            ),
                    )
                    .when(!reviewing, |el| {
                        el.child(
                            Button::new("all")
                                .ghost()
                                .xsmall()
                                .label("Stage all")
                                .disabled(self.busy || self.opening || working == 0)
                                .on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.mutate(true, window, cx)
                                    }),
                                ),
                        )
                    }),
            )
            .child(
                div()
                    .px_2()
                    .pb_2()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.filter_input)
                                .small()
                                .appearance(false)
                                .prefix(ui_icon("search", 13., theme::current().colors.muted)),
                        ),
                    )
                    .when_some(self.repo.as_ref().filter(|_| !reviewing), |el, repo| {
                        let target = CatalogContext {
                            root: repo.root.clone(),
                            directory: PathBuf::new(),
                            file: None,
                        };
                        el.child(
                            div().debug_selector(|| "new-root-file".into()).child(
                                Button::new("new-root-file")
                                    .ghost()
                                    .small()
                                    .icon(gpui_component::Icon::empty().path("icons/file-plus.svg"))
                                    .tooltip("New file in project root")
                                    .disabled(!self.can_create_file(&target))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.open_new_file_dialog(target.clone(), window, cx)
                                    })),
                            ),
                        )
                    })
                    .when(self.catalog() && self.selected.is_some(), |el| {
                        el.child(
                            Button::new("reveal-current-file")
                                .ghost()
                                .small()
                                .icon(gpui_component::Icon::empty().path("icons/locate.svg"))
                                .tooltip("Show current file in tree")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.reveal_current_file(window, cx)
                                })),
                        )
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .capture_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, window, cx| {
                        clear_context_copy(this, event, window, cx);
                        if event.button == MouseButton::Right {
                            this.context_catalog = this.catalog_context(None);
                        }
                        if event.button == MouseButton::Left {
                            this.focus_left = true;
                            this.focus.focus(window);
                        }
                    }))
                    .when(self.switching_tree, |el| {
                        let muted = theme::current().colors.muted;
                        el.child(
                            div()
                                .p_4()
                                .flex()
                                .items_center()
                                .gap_2()
                                .text_color(rgb(muted))
                                .child(crate::rcli_pulse::spinner("tree-loading", 14., muted))
                                .child(if self.catalog() {
                                    "Loading catalog…"
                                } else {
                                    "Loading changes…"
                                }),
                        )
                    })
                    .when(!self.switching_tree && !self.tree.is_empty(), |el| {
                        el.child(
                            uniform_list(
                                "files",
                                self.tree.len(),
                                cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                                    range
                                        .map(|index| {
                                            let row = &this.tree[index];
                                            let selected = this.tree_cursor == Some(index) || row.path().is_some_and(|p| this.change_selection.contains(p));
                                            let navigable = row.navigable();
                                            let (icon, color, badge) = match &row.kind {
                                                RowKind::Directory { expanded, .. } => (
                                                    if *expanded {
                                                        "folder-open"
                                                    } else {
                                                        "folder"
                                                    },
                                                    theme::current().colors.folder,
                                                    String::new(),
                                                ),
                                                RowKind::File(file) => {
                                                    let ext = file
                                                        .path
                                                        .extension()
                                                        .unwrap_or_default()
                                                        .to_string_lossy();
                                                    let icon = match ext.as_ref() {
                                                        "rs" | "go" | "ts" | "js" | "py" => "code",
                                                        "md" => "markdown",
                                                        "toml" | "json" | "yaml" | "yml" => {
                                                            "config"
                                                        }
                                                        _ => "file",
                                                    };
                                                    let color = match ext.as_ref() {
                                                        "rs" => theme::current().colors.rust,
                                                        "go" => theme::current().colors.go,
                                                        "md" => theme::current().colors.markdown,
                                                        "toml" | "json" | "yaml" | "yml" => {
                                                            theme::current().colors.config
                                                        }
                                                        _ => theme::current().colors.muted,
                                                    };
                                                    let badge = if this.review_branch.is_some() {
                                                        file.index.to_string()
                                                    } else if file.ignored() {
                                                        "!".into()
                                                    } else if file.clean() {
                                                        String::new()
                                                    } else if file.untracked() {
                                                        "U".into()
                                                    } else if file.index == 'D'
                                                        || file.worktree == 'D'
                                                    {
                                                        "D".into()
                                                    } else if file.staged() && !file.unstaged() {
                                                        "●".into()
                                                    } else {
                                                        "M".into()
                                                    };
                                                    (icon, color, badge)
                                                }
                                                _ => ("file", theme::current().colors.muted, String::new()),
                                            };
                                            let name_color = match &row.kind {
                                                _ if row.ignored => theme::current().colors.brand,
                                                RowKind::File(file) => file_name_color(file),
                                                // Catalog folders holding changes are tinted.
                                                RowKind::Directory { .. }
                                                    if row.changed && this.catalog() =>
                                                {
                                                    theme::current().colors.modified
                                                }
                                                _ if navigable => theme::current().colors.text,
                                                _ => theme::current().colors.muted,
                                            };
                                            div()
                                                .id(index)
                                                .h(px(TREE_HEIGHT))
                                                .w_full()
                                                .pl_3()
                                                .pr_3()
                                                .flex()
                                                .items_center()
                                                .bg(rgb(if selected { theme::current().colors.selected } else { theme::current().colors.panel }))
                                                .when(row.ignored, |el| {
                                                    el.tooltip(|window, cx| {
                                                        Tooltip::new("Ignored by Git").build(window, cx)
                                                    })
                                                })
                                                .when(navigable, |el| {
                                                    el.cursor_pointer()
                                                        .hover(|el| el.bg(rgb(theme::current().colors.surface)))
                                                        .on_mouse_down(
                                                            MouseButton::Right,
                                                            cx.listener(move |this, _, window, cx| {
                                                                this.tree_context(index, window, cx)
                                                            }),
                                                        )
                                                        .on_click(cx.listener(
                                                            move |this, event: &ClickEvent, window, cx| {
                                                                this.open_row(
                                                                    index,
                                                                    event.modifiers().secondary(),
                                                                    event.modifiers().shift,
                                                                    window,
                                                                    cx,
                                                                );
                                                                if matches!(
                                                                    this.tree[index].kind,
                                                                    RowKind::Directory { .. }
                                                                ) {
                                                                    this.activate_row(window, cx);
                                                                }
                                                            },
                                                        ))
                                                })
                                                .when(matches!(row.kind, RowKind::Divider), |el| {
                                                    el.child(
                                                        div().w_full().h(px(1.)).bg(rgb(theme::current().colors.border)),
                                                    )
                                                })
                                                .when(!matches!(row.kind, RowKind::Divider), |el| {
                                                    el.when(navigable, |el| {
                                                        el.child(div().h_full().flex().children(
                                                            (0..row.depth).map(|_| {
                                                                div()
                                                                    .w(px(16.))
                                                                    .h_full()
                                                                    .border_l_1()
                                                                    .border_color(rgb(theme::current().colors.guide))
                                                            }),
                                                        ))
                                                        .child(
                                                            div().w(px(14.)).flex_shrink_0().when(
                                                                matches!(
                                                                    row.kind,
                                                                    RowKind::Directory { .. }
                                                                ),
                                                                |el| {
                                                                    el.child(ui_icon(
                                                                        if matches!(
                                                                            row.kind,
                                                                            RowKind::Directory {
                                                                                expanded: true,
                                                                                ..
                                                                            }
                                                                        ) {
                                                                            "chevron-down"
                                                                        } else {
                                                                            "chevron-right"
                                                                        },
                                                                        10.,
                                                                        theme::current().colors.muted,
                                                                    ))
                                                                },
                                                            ),
                                                        )
                                                        .child(ui_icon(icon, 15., color))
                                                    })
                                                    .child(
                                                        div()
                                                            .ml_2()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .truncate()
                                                            .text_size(px(if navigable {
                                                                13.
                                                            } else {
                                                                10.
                                                            }))
                                                            .text_color(rgb(name_color))
                                                            .child(
                                                                if this.review_branch.is_some()
                                                                    && row.kind == RowKind::Section
                                                                {
                                                                    "BRANCH CHANGES".into()
                                                                } else {
                                                                    row.label.clone()
                                                                },
                                                            ),
                                                    )
                                                    .when(!badge.is_empty(), |el| {
                                                        el.child(
                                                            div()
                                                                .ml_2()
                                                                .text_size(px(10.))
                                                                .text_color(rgb(if row.ignored {
                                                                    theme::current().colors.brand
                                                                } else if row.untracked {
                                                                    theme::current().colors.green
                                                                } else {
                                                                    theme::current().colors.yellow
                                                                }))
                                                                .child(badge),
                                                        )
                                                    })
                                                })
                                        })
                                        .collect::<Vec<_>>()
                                }),
                            )
                            .track_scroll(self.files_scroll.clone())
                            .h_full(),
                        )
                    })
                    .when(!self.switching_tree && self.tree.is_empty(), |el| {
                        el.child(
                            div()
                                .p_4()
                                .text_color(rgb(if self.review_error.is_some() {
                                    theme::current().colors.red
                                } else {
                                    theme::current().colors.muted
                                }))
                                .child(if let Some(step) = self.review_step {
                                    step.to_owned()
                                } else if let Some(error) = &self.review_error {
                                    error.clone()
                                } else if reviewing {
                                    "No changes in this branch".to_owned()
                                } else if self.catalog() {
                                    "No files".to_owned()
                                } else {
                                    "No changed files".to_owned()
                                }),
                        )
                    })
                    .context_menu(move |menu, _, cx| Self::context_menu(&view, menu, cx)),
            )
            .when(reviewing, |el| {
                el.child(
                    div()
                        .border_t_1()
                        .border_color(rgb(theme::current().colors.border))
                        .px_3()
                        .py_2()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .text_size(px(11.))
                        .text_color(rgb(theme::current().colors.muted))
                        .child(
                            div()
                                .text_color(rgb(theme::current().colors.text))
                                .child(if self.review_step.is_some() {
                                    "Loading review…".to_owned()
                                } else {
                                    self.review
                                        .as_ref()
                                        .map(|review| review.status())
                                        .unwrap_or_default()
                                }),
                        )
                        .child("Read-only review · Exit review returns to local changes"),
                )
            })
            .when(!reviewing, |el| {
                el.child(
                    div()
                        .border_t_1()
                        .border_color(rgb(theme::current().colors.border))
                        .p_1p5()
                        .child(
                            Button::new("commit-toggle")
                                .ghost()
                                .small()
                                .w_full()
                                .label(format!("Commit · {staged} staged"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.commit_open = !this.commit_open;
                                    if this.commit_open {
                                        this.commit_input.update(cx, |input, cx| {
                                            input.focus(window, cx)
                                        });
                                    }
                                    cx.notify();
                                })),
                        )
                        .when(self.commit_open, |el| {
                            el.child(
                                div()
                                    .pt_2()
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                                    .child(
                                        Input::new(&self.commit_input).small().disabled(self.busy || self.opening),
                                    )
                                    .child(
                                        DropdownButton::new("commit-actions")
                                            .primary()
                                            .small()
                                            .w_full()
                                            .disabled(!can_commit)
                                            .button(
                                                Button::new("commit")
                                                    .flex_1()
                                                    .min_w_0()
                                                    .label(if self.busy { "Working…" } else { "Commit" })
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.commit(&Commit, window, cx)
                                                    })),
                                            )
                                            .dropdown_menu_with_anchor(Corner::BottomRight, {
                                                let view = cx.entity().downgrade();
                                                move |menu, _, _| {
                                                    let view = view.clone();
                                                    menu.item(PopupMenuItem::new("Commit + Push").on_click(move |_, window, cx| {
                                                        let _ = view.update(cx, |this, cx| this.commit_changes(true, window, cx));
                                                    }))
                                                }
                                            }),
                                    ),
                            )
                        }),
                )
            });
        // Each context menu keeps its state under its ancestors' ids.
        div()
            .id("sidebar")
            .flex()
            .w(px(self.sidebar_width))
            .flex_shrink_0()
            .h_full()
            .bg(rgb(theme::current().colors.panel))
            .child(content)
            .child(
                div()
                    .id("sidebar-resize")
                    .w(px(4.))
                    .h_full()
                    .flex_shrink_0()
                    .cursor_col_resize()
                    .border_r_1()
                    .border_color(rgb(theme::current().colors.border))
                    .hover(|el| el.border_color(rgb(theme::current().colors.accent)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.sidebar_dragging = true;
                            cx.stop_propagation();
                        }),
                    ),
            )
    }

    fn preview_bottom_padding(&self) -> usize {
        if self.change_index.is_none() {
            return 0;
        }
        let height = self.diff_scroll.0.borrow().base_handle.bounds().size.height;
        (f32::from(height) / settings::preview_line_height() / 2.).max(1.) as usize
    }

    fn drag_overview(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(grab) = self.scrollbar_drag else {
            return;
        };
        let bounds = self.scrollbar_bounds.get();
        let y = f32::from(event.position.y - bounds.origin.y);
        let height = f32::from(bounds.size.height);
        let state = self.diff_scroll.0.borrow();
        let visible =
            f32::from(state.base_handle.bounds().size.height) / settings::preview_line_height();
        let total = self.diff.lines.len() + self.preview_bottom_padding();
        if let Some((_, size)) = scrollbar::thumb_with_minimum(total, visible, 0., height, 12.) {
            let percent = ((y - grab) / (height - size).max(1.)).clamp(0., 1.);
            let offset =
                percent * (total as f32 - visible).max(0.) * settings::preview_line_height();
            let x = state.base_handle.offset().x;
            state.base_handle.set_offset(point(x, -px(offset)));
        }
        cx.notify();
    }

    fn overview(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let bounds_cell = self.scrollbar_bounds.clone();
        let scroll = self.diff_scroll.clone();
        let changes = self.changes.clone();
        let total = self.diff.lines.len() + self.preview_bottom_padding();
        div()
            .id("change-overview")
            .w(px(14.))
            .h_full()
            .flex_shrink_0()
            .bg(rgb(theme::current().colors.scrollbar_track))
            .cursor_pointer()
            .border_l_1()
            .border_color(rgb(theme::current().colors.border))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    let bounds = this.scrollbar_bounds.get();
                    let y = f32::from(event.position.y - bounds.origin.y);
                    let height = f32::from(bounds.size.height);
                    let state = this.diff_scroll.0.borrow();
                    let visible = f32::from(state.base_handle.bounds().size.height)
                        / settings::preview_line_height();
                    let offset =
                        -f32::from(state.base_handle.offset().y) / settings::preview_line_height();
                    let total = this.diff.lines.len() + this.preview_bottom_padding();
                    let thumb = scrollbar::thumb_with_minimum(total, visible, offset, height, 12.);
                    drop(state);
                    if let Some(line) = scrollbar::nearest_change(&this.changes, total, height, y) {
                        this.preview_cursor = line;
                        this.change_index = preview::change_blocks(&this.diff.lines)
                            .iter()
                            .rposition(|start| *start <= line);
                        this.diff_scroll
                            .scroll_to_item_strict(line, ScrollStrategy::Center);
                        this.focus_left = false;
                        this.focus.focus(window);
                    } else if let Some((start, size)) = thumb
                        && y >= start
                        && y <= start + size
                    {
                        this.scrollbar_drag = Some(y - start);
                    } else if total > 0 {
                        let line = ((y / height.max(1.)).clamp(0., 1.) * total as f32) as usize;
                        this.diff_scroll.scroll_to_item_strict(
                            line.min(this.diff.lines.len().saturating_sub(1)),
                            ScrollStrategy::Center,
                        );
                    }
                    cx.notify();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.scrollbar_drag = None),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.scrollbar_drag = None),
            )
            .child(
                canvas(
                    move |bounds, _, _| {
                        bounds_cell.set(bounds);
                    },
                    move |bounds, _, window, _| {
                        let height = f32::from(bounds.size.height);
                        let state = scroll.0.borrow();
                        let visible = f32::from(state.base_handle.bounds().size.height)
                            / settings::preview_line_height();
                        let offset = -f32::from(state.base_handle.offset().y)
                            / settings::preview_line_height();
                        if let Some((start, size)) =
                            scrollbar::thumb_with_minimum(total, visible, offset, height, 12.)
                        {
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(bounds.left() + px(3.), bounds.top() + px(start)),
                                    gpui::size(px(7.), px(size)),
                                ),
                                rgb(theme::current().colors.scrollbar_thumb),
                            ));
                        }
                        // Merge marks that map to the same pixels; a large changed block
                        // becomes one strip rather than thousands of paint operations.
                        let mut run: Option<(f32, f32)> = None;
                        let paint = |start: f32, end: f32, window: &mut Window| {
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(bounds.left() + px(2.), bounds.top() + px(start)),
                                    gpui::size(
                                        px(9.),
                                        px((end - start + 2.).min(height - start).max(1.)),
                                    ),
                                ),
                                rgb(theme::current().colors.green),
                            ));
                        };
                        for line in changes.iter() {
                            let y = scrollbar::marker_position(*line, total, height);
                            match run {
                                Some((start, end)) if y <= end + 2. => run = Some((start, y)),
                                Some((start, end)) => {
                                    paint(start, end, window);
                                    run = Some((y, y));
                                }
                                None => run = Some((y, y)),
                            }
                        }
                        if let Some((start, end)) = run {
                            paint(start, end, window);
                        }
                    },
                )
                .size_full(),
            )
    }

    /// The tab strip over the preview: the agent's reply, when open, then the files.
    fn preview_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .h(px(35.))
            .flex_shrink_0()
            .flex()
            .bg(rgb(theme::current().colors.panel))
            .border_b_1()
            .border_color(rgb(theme::current().colors.border))
            .when(
                self.tabs.is_empty() && self.reply.is_none() && self.saved_tabs.is_empty(),
                |el| {
                    el.child(
                        div()
                            .px_4()
                            .h_full()
                            .flex()
                            .items_center()
                            .gap_2()
                            .bg(rgb(theme::current().colors.background))
                            .border_r_1()
                            .border_color(rgb(theme::current().colors.border))
                            .border_b_2()
                            .text_size(px(13.))
                            .child(ui_icon("code", 14., theme::current().colors.accent))
                            .child("Review"),
                    )
                },
            )
            .child(
                div()
                    .id("preview-tabs")
                    .flex()
                    .min_w_0()
                    .overflow_x_scroll()
                    .when_some(self.reply.as_ref(), |el, reply| {
                        el.child(self.reply_tab(reply, cx))
                    })
                    .children(
                        self.saved_tabs
                            .iter()
                            .enumerate()
                            .map(|(index, tab)| self.saved_tab(index, tab, cx)),
                    )
                    .children(self.tabs.iter().enumerate().map(|(index, path)| {
                        let active = !self.reply_active && self.selected.as_ref() == Some(path);
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        div()
                            .id(("preview-tab", index))
                            .pl_4()
                            .pr_2()
                            .h_full()
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap_2()
                            .bg(rgb(if active {
                                theme::current().colors.background
                            } else {
                                theme::current().colors.panel
                            }))
                            .border_r_1()
                            .border_color(rgb(theme::current().colors.border))
                            .when(active, |el| el.border_b_2())
                            .when(!active, |el| {
                                el.cursor_pointer()
                                    .hover(|el| el.bg(rgb(theme::current().colors.surface)))
                            })
                            .text_size(px(13.))
                            .text_color(rgb(if active {
                                theme::current().colors.text
                            } else {
                                theme::current().colors.muted
                            }))
                            .child(ui_icon(
                                "code",
                                14.,
                                if active {
                                    theme::current().colors.accent
                                } else {
                                    theme::current().colors.muted
                                },
                            ))
                            .child(name)
                            .child(
                                Button::new(("close-preview", index))
                                    .ghost()
                                    .xsmall()
                                    .label("×")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.close_tab(index, window, cx)
                                    })),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.activate_tab(index, window, cx)
                            }))
                    })),
            )
    }

    fn reply_tab(
        &self,
        reply: &Entity<agent_reply_view::AgentReply>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = &theme::current().colors;
        let active = self.reply_active && self.shown_saved.is_none();
        div()
            .id("reply-tab")
            .debug_selector(|| "agent-reply-tab".into())
            .pl_4()
            .pr_2()
            .h_full()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap_2()
            .bg(rgb(if active {
                colors.background
            } else {
                colors.panel
            }))
            .border_r_1()
            .border_color(rgb(colors.border))
            .when(active, |el| el.border_b_2())
            .when(!active, |el| {
                el.cursor_pointer()
                    .hover(|el| el.bg(rgb(theme::current().colors.surface)))
            })
            .text_size(px(13.))
            .text_color(rgb(if active { colors.text } else { colors.muted }))
            .tooltip(|window, cx| Tooltip::new("Agent's last reply · ⌘⇧L").build(window, cx))
            .child(ui_icon(
                "eye",
                14.,
                if active { colors.accent } else { colors.muted },
            ))
            .child(reply.read(cx).tab_label())
            // A newer reply arrived while another tab was shown.
            .when(self.reply_unseen, |el| {
                el.child(
                    div()
                        .debug_selector(|| "agent-reply-unseen".into())
                        .size(px(7.))
                        .rounded_full()
                        .bg(rgb(colors.accent)),
                )
            })
            .child(
                Button::new("close-reply")
                    .ghost()
                    .xsmall()
                    .label("×")
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.close_reply(window, cx)
                    })),
            )
            .on_click(cx.listener(|this, _, window, cx| this.activate_reply(window, cx)))
    }

    fn saved_tab(
        &self,
        index: usize,
        tab: &Entity<agent_reply_view::AgentReply>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let colors = &theme::current().colors;
        let tab = tab.read(cx);
        let id = tab.saved_id().unwrap_or_default();
        let active = self.reply_active && self.shown_saved == Some(id);
        let label = tab.tab_label();
        div()
            .id(("saved-tab", index))
            .debug_selector(move || format!("saved-reply-tab-{index}"))
            .pl_4()
            .pr_2()
            .h_full()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap_2()
            .bg(rgb(if active {
                colors.background
            } else {
                colors.panel
            }))
            .border_r_1()
            .border_color(rgb(colors.border))
            .when(active, |el| el.border_b_2())
            .when(!active, |el| {
                el.cursor_pointer()
                    .hover(|el| el.bg(rgb(theme::current().colors.surface)))
            })
            .text_size(px(13.))
            .text_color(rgb(if active { colors.text } else { colors.muted }))
            .tooltip({
                let label = label.clone();
                move |window, cx| Tooltip::new(format!("Saved reply · {label}")).build(window, cx)
            })
            .child(ui_icon(
                "bookmark",
                14.,
                if active { colors.accent } else { colors.muted },
            ))
            .child(div().max_w(px(220.)).truncate().child(label))
            .child(
                Button::new(("close-saved", index))
                    .ghost()
                    .xsmall()
                    .label("×")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.close_saved(id, window, cx)
                    })),
            )
            .on_click(cx.listener(move |this, _, window, cx| this.activate_saved(id, window, cx)))
    }

    fn preview(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if let Some(reply) = self.shown_reply(cx) {
            return div()
                .id("preview")
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .h_full()
                .bg(rgb(theme::current().colors.background))
                .child(self.preview_tabs(cx))
                .child(div().flex_1().min_h_0().child(reply.clone()))
                .into_any_element();
        }
        let rendered = self.rendered();
        let path = self
            .selected
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let unstage = self
            .snapshot
            .files
            .iter()
            .find(|f| Some(&f.path) == self.selected.as_ref())
            .is_some_and(|f| f.staged() && !f.unstaged());
        let view = cx.entity().downgrade();
        div()
            .id("preview")
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(rgb(theme::current().colors.background))
            .child(self.preview_tabs(cx))
            .child(
                div()
                    .h(px(36.))
                    .flex_shrink_0()
                    .px_4()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .bg(rgb(theme::current().colors.preview_header))
                    .border_b_1()
                    .border_color(rgb(theme::current().colors.border))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(rgb(theme::current().colors.muted))
                            .child(path),
                    )
                    .when(self.selected.is_some(), |el| {
                        el.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .when(self.has_source_toggle(), |el| {
                                    el.child(
                                        Button::new("source")
                                            .ghost()
                                            .xsmall()
                                            .label(if self.show_source {
                                                "Rendered"
                                            } else {
                                                "Source"
                                            })
                                            .on_click(
                                                cx.listener(|this, _, _, cx| {
                                                    this.toggle_source(cx)
                                                }),
                                            ),
                                    )
                                })
                                .when(rendered.is_none(), |el| {
                                    el.child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(rgb(theme::current().colors.green))
                                            .child(format!("+{}", self.diff.additions)),
                                    )
                                    .child(
                                        div()
                                            .mr_2()
                                            .text_size(px(11.))
                                            .text_color(rgb(theme::current().colors.red))
                                            .child(format!("−{}", self.diff.deletions)),
                                    )
                                    .child(
                                        Button::new("deletions")
                                            .ghost()
                                            .xsmall()
                                            .label(if self.show_deletions {
                                                if self.terminal_visible {
                                                    "− D"
                                                } else {
                                                    "Hide deletions  D"
                                                }
                                            } else {
                                                if self.terminal_visible {
                                                    "+ D"
                                                } else {
                                                    "Show deletions  D"
                                                }
                                            })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.toggle_deletions(cx)
                                            })),
                                    )
                                    .child(
                                        Button::new("next-change")
                                            .ghost()
                                            .xsmall()
                                            .label("Next ↓")
                                            .on_click(
                                                cx.listener(|this, _, _, cx| this.next_change(cx)),
                                            ),
                                    )
                                })
                                .when(self.review_branch.is_none(), |el| {
                                    el.child(
                                        Button::new("stage-file")
                                            .ghost()
                                            .xsmall()
                                            .label(if unstage { "Unstage" } else { "Stage" })
                                            .disabled(self.busy || self.opening)
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.mutate(false, window, cx)
                                            })),
                                    )
                                }),
                        )
                    }),
            )
            .when(self.find.read(cx).visible, |el| el.child(self.find.clone()))
            .when(!self.preview_loading && self.selected.is_none(), |el| {
                let branch = self.review_branch.clone().unwrap_or_default();
                el.child(if let Some(step) = self.review_step {
                    empty_state(format!("Reviewing {branch}"), step, false)
                } else if let Some(error) = &self.review_error {
                    empty_state(format!("Could not review {branch}"), error.clone(), false)
                } else if self.review.as_ref().is_some_and(|r| r.files.is_empty()) {
                    empty_state(
                        format!("{branch} has no changes"),
                        "The branch matches its base.",
                        false,
                    )
                } else {
                    empty_state(
                        "Select a changed file",
                        "Browse the tree to review the full file and its changes.",
                        false,
                    )
                })
            })
            .when(
                self.selected.is_some() && rendered == Some(Rendered::Markdown),
                |el| el.child(self.markdown_view(window, cx)),
            )
            .when(
                self.selected.is_some() && rendered == Some(Rendered::Image),
                |el| el.child(self.image_view()),
            )
            .when(self.selected.is_some() && rendered.is_none(), |el| {
                el.when_some(self.diff.notice.clone(), |el, notice| {
                    el.child(
                        div()
                            .px_4()
                            .py_2()
                            .text_size(px(11.))
                            .text_color(rgb(theme::current().colors.muted))
                            .child(notice),
                    )
                })
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_h_0()
                        .min_w_0()
                        .capture_any_mouse_down(cx.listener(clear_context_copy))
                        .child(
                            uniform_list(
                                "diff",
                                self.diff.lines.len() + self.preview_bottom_padding(),
                                cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                                    this.ensure_syntax(range.clone(), cx);
                                    this.text_layouts.retain(|row, _| range.contains(row));
                                    range
                                        .map(|index| {
                                            let Some(line) = this.diff.lines.get(index) else {
                                                return div()
                                                    .id(index)
                                                    .h(px(settings::preview_line_height()))
                                                    .min_w_full();
                                            };
                                            let bg = match line.kind {
                                                LineKind::Added => theme::current().colors.diff_added,
                                                LineKind::Removed => theme::current().colors.diff_removed,
                                                _ if !this.focus_left
                                                    && this.preview_cursor == index =>
                                                {
                                                    theme::current().colors.cursor_line
                                                }
                                                _ => theme::current().colors.background,
                                            };
                                            let selected =
                                                this.text_selection.and_then(|selection| {
                                                    selection.range(index, &line.text)
                                                });
                                            let fallback = vec![preview::Highlight {
                                                range: 0..line.text.len(),
                                                color: give::theme::SyntaxColor::Text,
                                            }];
                                            let syntax = this
                                                .syntax
                                                .get(index)
                                                .and_then(|row| row.get())
                                                .unwrap_or(&fallback);
                                            let first_match = this
                                                .find_matches
                                                .partition_point(|m| m.row < index);
                                            let row_matches: Vec<_> = this
                                                .find_matches
                                                .iter()
                                                .enumerate()
                                                .skip(first_match)
                                                .take_while(|(_, m)| m.row == index)
                                                .collect();
                                            let mut spans = Vec::new();
                                            for span in syntax {
                                                let mut edges =
                                                    vec![span.range.start, span.range.end];
                                                if let Some(selection) = &selected {
                                                    edges.extend([
                                                        selection.start.clamp(
                                                            span.range.start,
                                                            span.range.end,
                                                        ),
                                                        selection.end.clamp(
                                                            span.range.start,
                                                            span.range.end,
                                                        ),
                                                    ]);
                                                }
                                                for (_, m) in &row_matches {
                                                    edges.extend([
                                                        m.range.start.clamp(
                                                            span.range.start,
                                                            span.range.end,
                                                        ),
                                                        m.range.end.clamp(
                                                            span.range.start,
                                                            span.range.end,
                                                        ),
                                                    ]);
                                                }
                                                edges.sort_unstable();
                                                edges.dedup();
                                                for edge in edges.windows(2) {
                                                    let range = edge[0]..edge[1];
                                                    spans.push((
                                                        range.clone(),
                                                        HighlightStyle {
                                                            color: Some(rgb(span.color.resolve(&theme::current().colors)).into()),
                                                            background_color: selected
                                                                .as_ref()
                                                                .filter(|selection| {
                                                                    selection.contains(&range.start)
                                                                })
                                                                .map(|_| rgb(theme::current().colors.selection).into())
                                                                .or_else(|| {
                                                                    row_matches
                                                                        .iter()
                                                                        .find(|(_, m)| {
                                                                            m.range.contains(
                                                                                &range.start,
                                                                            )
                                                                        })
                                                                        .map(|(match_index, _)| {
                                                                            rgb(
                                                                                if Some(
                                                                                    *match_index,
                                                                                ) == this
                                                                                    .find_current
                                                                                {
                                                                                    theme::current().colors.search_active
                                                                                } else {
                                                                                    theme::current().colors.search_match
                                                                                },
                                                                            )
                                                                            .into()
                                                                        })
                                                                }),
                                                            ..Default::default()
                                                        },
                                                    ));
                                                }
                                            }
                                            let code = StyledText::new(line.text.clone())
                                                .with_highlights(spans);
                                            this.text_layouts.insert(index, code.layout().clone());
                                            div()
                                                .id(index)
                                                .h(px(settings::preview_line_height()))
                                                .min_w_full()
                                                .flex()
                                                .items_center()
                                                .bg(rgb(bg))
                                                .font_family(settings::font_family())
                                                .text_size(px(settings::current().preview_font_size))
                                                .line_height(px(settings::preview_line_height()))
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(move |this, event, window, cx| {
                                                        this.start_selection(
                                                            index, event, window, cx,
                                                        )
                                                    }),
                                                )
                                                .on_mouse_down(
                                                    MouseButton::Right,
                                                    cx.listener(move |this, _, _, _| {
                                                        this.preview_context(index)
                                                    }),
                                                )
                                                .when(
                                                    this.show_deletions
                                                        || this.review_branch.is_some(),
                                                    |el| {
                                                        el.child(
                                                            div()
                                                                .w(px(54.))
                                                                .flex_shrink_0()
                                                                .pr_2()
                                                                .text_right()
                                                                .text_color(rgb(theme::current().colors.muted))
                                                                .child(
                                                                    line.old
                                                                        .map(|n| n.to_string())
                                                                        .unwrap_or_default(),
                                                                ),
                                                        )
                                                    },
                                                )
                                                .child(
                                                    div()
                                                        .w(px(62.))
                                                        .flex_shrink_0()
                                                        .pr_4()
                                                        .text_right()
                                                        .text_color(rgb(
                                                            if !this.focus_left
                                                                && this.preview_cursor == index
                                                            {
                                                                theme::current().colors.accent
                                                            } else {
                                                                theme::current().colors.muted
                                                            },
                                                        ))
                                                        .child(
                                                            line.new
                                                                .map(|n| n.to_string())
                                                                .unwrap_or_default(),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .w(px(16.))
                                                        .flex_shrink_0()
                                                        .text_color(rgb(match line.kind {
                                                            LineKind::Added => theme::current().colors.green,
                                                            LineKind::Removed => theme::current().colors.red,
                                                            _ => theme::current().colors.muted,
                                                        }))
                                                        .child(match line.kind {
                                                            LineKind::Added => "+",
                                                            LineKind::Removed => "−",
                                                            _ => "",
                                                        }),
                                                )
                                                .child(div().whitespace_nowrap().pr_6().child(code))
                                        })
                                        .collect::<Vec<_>>()
                                }),
                            )
                            .with_horizontal_sizing_behavior(
                                ListHorizontalSizingBehavior::Unconstrained,
                            )
                            .with_width_from_item(Some(self.widest_line))
                            .track_scroll(self.diff_scroll.clone())
                            .flex_1()
                            .min_w_0()
                            .min_h_0(),
                        )
                        .child(self.overview(cx))
                        .context_menu(move |menu, _, cx| Self::context_menu(&view, menu, cx)),
                )
            })
            .into_any_element()
    }

    fn markdown_view(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let id = format!(
            "markdown-{}",
            self.selected
                .as_ref()
                .map(|path| path.to_string_lossy())
                .unwrap_or_default()
        );
        let style = agent_reply_view::reading_style(cx);
        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .text_size(px(agent_reply_view::READING_TEXT_SIZE))
            .line_height(relative(agent_reply_view::READING_LINE_HEIGHT))
            .text_color(rgb(theme::current().colors.text))
            .child(
                TextView::markdown(SharedString::from(id), self.markdown_text(), window, cx)
                    .style(style)
                    .selectable(true)
                    .scrollable(true)
                    .flex_1()
                    .min_h_0()
                    .px_8()
                    .py_6(),
            )
    }

    fn image_view(&self) -> impl IntoElement {
        let content = match self.image.as_ref().map(|(_, state)| state) {
            Some(ImageState::Ready(decoded)) => div()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .w_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .child(
                    img(ImageSource::Render(decoded.image.clone()))
                        .w(px(decoded.width))
                        .h(px(decoded.height))
                        .max_w_full()
                        .max_h_full()
                        .flex_shrink()
                        .min_h_0()
                        .object_fit(ObjectFit::Contain),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(11.))
                        .text_color(rgb(theme::current().colors.muted))
                        .child(format!(
                            "{} × {}",
                            decoded.width.round(),
                            decoded.height.round()
                        )),
                ),
            Some(ImageState::Failed(error)) => {
                empty_state("Image preview unavailable", error.clone(), false)
            }
            _ => empty_state("Loading image…", "", false),
        };
        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .p_6()
            .child(content)
    }

    fn publish_selection(&mut self, window: &Window) {
        let changed = self
            .accessible_diff
            .as_ref()
            .is_none_or(|diff| !Arc::ptr_eq(diff, &self.diff));
        if changed {
            self.accessibility.set_value(
                self.diff
                    .lines
                    .iter()
                    .map(|line| line.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
            self.accessible_diff = Some(self.diff.clone());
        }
        if changed || self.accessible_selection != self.text_selection {
            let (text, range) = if let Some(selection) = self.text_selection {
                let (start, _) = selection.ordered();
                let prefix = self
                    .diff
                    .lines
                    .iter()
                    .take(start.row)
                    .map(|line| line.text.encode_utf16().count() + 1)
                    .sum::<usize>()
                    + self.diff.lines.get(start.row).map_or(0, |line| {
                        line.text[..text_selection::boundary(&line.text, start.byte)]
                            .encode_utf16()
                            .count()
                    });
                let text = selection.text(&self.diff.lines);
                let end = prefix + text.encode_utf16().count();
                (text, prefix..end)
            } else {
                (String::new(), 0..0)
            };
            self.accessibility.set_selection(text, range);
            self.accessible_selection = self.text_selection;
        }
        let bounds = self.diff_scroll.0.borrow().base_handle.bounds();
        self.accessibility.publish(
            0,
            "Source preview",
            !self.focus_left && self.focus.is_focused(window),
            self.selected.is_some(),
            bounds,
            window,
        );
    }

    fn branch_picker(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.picker_rows();
        let reserved = if self.picker_note.is_some() {
            400.
        } else {
            280.
        };
        let max_height = (f32::from(window.viewport_size().height) - reserved).max(60.);
        let height = ((rows.len().clamp(1, 11) as f32) * 30.).min(max_height);
        let switching = self.picker_mode == BranchPickerMode::Switch;
        let working = self.picker_mode != BranchPickerMode::Review;
        let title = match self.picker_mode {
            BranchPickerMode::Switch => "Branches".to_owned(),
            BranchPickerMode::Review => "Review branch".to_owned(),
            BranchPickerMode::PullFrom => {
                format!("Pull a remote branch → {}", self.snapshot.branch)
            }
            BranchPickerMode::Push => format!("Push {} → remote", self.snapshot.branch),
        };
        let hint = match self.picker_mode {
            BranchPickerMode::Switch => "Select a branch to see its available actions.",
            BranchPickerMode::Review => {
                "Fetches all remotes, then compares with the open GitLab MR or the merge-base with main."
            }
            BranchPickerMode::PullFrom => {
                "Choose the remote source. Fast-forward only; saves upstream tracking after success."
            }
            BranchPickerMode::Push => {
                "Choose a remote. Publishes the current branch with the same name and sets upstream tracking."
            }
        };
        let keys = match self.picker_mode {
            BranchPickerMode::Switch => "↑↓ choose · Enter / → actions · Esc close",
            BranchPickerMode::Review => "↑↓ choose · Enter review · Esc close",
            BranchPickerMode::PullFrom => "↑↓ choose · Enter pull · Esc close",
            BranchPickerMode::Push => "↑↓ choose · Enter push · Esc close",
        };
        let panel_bounds = self.branch_panel_bounds.clone();
        let panel = div()
            .relative()
            .key_context("BranchPicker")
            .on_action(cx.listener(|this, _: &PickerUp, _, cx| this.move_picker(-1, cx)))
            .on_action(cx.listener(|this, _: &PickerDown, _, cx| this.move_picker(1, cx)))
            .on_action(
                cx.listener(|this, _: &PickerCancel, window, cx| this.close_picker(window, cx)),
            )
            .on_action(cx.listener(|this, _: &PickerOpenActions, window, cx| {
                this.open_branch_actions(window, cx)
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .w(px(if switching { 440. } else { 560. }))
            .h_auto()
            .flex()
            .flex_col()
            .bg(rgb(theme::current().colors.panel))
            .border_1()
            .border_color(rgb(theme::current().colors.popup_border))
            .rounded(px(8.))
            .shadow_lg()
            .overflow_hidden()
            .child(
                div()
                    .px_4()
                    .pt_3()
                    .pb_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(theme::current().colors.muted))
                            .child(hint),
                    ),
            )
            .when(switching, |el| {
                el.child(
                    div()
                        .px_3()
                        .pb_2()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            Button::new("fetch-branches")
                                .ghost()
                                .xsmall()
                                .label("Fetch all remotes")
                                .disabled(
                                    self.busy
                                        || self.branches_loading
                                        || self.review_step.is_some(),
                                )
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.branch_operation(BranchOperation::Fetch, window, cx)
                                })),
                        )
                        .child(
                            Button::new("abort-merge")
                                .ghost()
                                .xsmall()
                                .label("Abort merge")
                                .disabled(self.busy || self.review_branch.is_some())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.branch_operation(BranchOperation::AbortMerge, window, cx)
                                })),
                        ),
                )
            })
            .when(working && !switching, |el| {
                el.child(
                    div().px_3().pb_2().flex().gap_2().child(
                        Button::new("back-to-branches")
                            .ghost()
                            .xsmall()
                            .label("Back to branches")
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.show_branch_picker(BranchPickerMode::Switch, window, cx)
                            })),
                    ),
                )
            })
            .child(div().px_3().pb_2().child(
                Input::new(&self.branch_input).small().prefix(ui_icon(
                    "branch",
                    13.,
                    theme::current().colors.muted,
                )),
            ))
            .child(
                div()
                    .border_t_1()
                    .border_color(rgb(theme::current().colors.border))
                    .h(px(height))
                    .when(rows.is_empty(), |el| {
                        el.child(
                            div()
                                .h_full()
                                .px_4()
                                .flex()
                                .items_center()
                                .text_color(rgb(theme::current().colors.muted))
                                .child(if self.branches_loading {
                                    "Loading branches…"
                                } else if self.picker_mode == BranchPickerMode::Push {
                                    "No remotes. Configure a Git remote first."
                                } else {
                                    "No matching branches. Clear the filter or fetch remotes."
                                }),
                        )
                    })
                    .when(!rows.is_empty(), |el| {
                        el.child(
                            uniform_list(
                                "branches",
                                rows.len(),
                                cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                                    let rows = this.picker_rows();
                                    range
                                        .filter_map(|index| {
                                            let row = *rows.get(index)?;
                                            Some(this.picker_row(index, row, cx))
                                        })
                                        .collect::<Vec<_>>()
                                }),
                            )
                            .track_scroll(self.branch_scroll.clone())
                            .h_full(),
                        )
                    }),
            )
            .when_some(self.picker_note.as_ref(), |el, note| {
                el.child(
                    div()
                        .id("branch-operation-error")
                        .max_h(px(120.))
                        .overflow_y_scroll()
                        .px_4()
                        .py_2()
                        .text_size(px(11.))
                        .text_color(rgb(theme::current().colors.red))
                        .child(note.chars().take(1800).collect::<String>()),
                )
            })
            .child(
                div()
                    .h(px(28.))
                    .px_4()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .border_t_1()
                    .border_color(rgb(theme::current().colors.border))
                    .text_size(px(10.))
                    .text_color(rgb(theme::current().colors.muted))
                    .child(div().flex_1().min_w_0().truncate().child(if self.busy {
                        self.notice.clone()
                    } else if self.branches_loading {
                        "Loading branches…".to_owned()
                    } else {
                        format!(
                            "{} {}",
                            rows.len(),
                            if self.picker_mode == BranchPickerMode::Push {
                                "remotes"
                            } else {
                                "branches"
                            }
                        )
                    }))
                    .child(keys),
            )
            .child(
                canvas(
                    move |bounds, _, _| panel_bounds.set(bounds),
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            );

        let backdrop = div()
            .id("branch-picker-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.close_picker(window, cx)),
            );
        if working {
            let bounds = self.branch_button_bounds.get();
            let mut group = div().flex().items_start().gap_1().child(panel);
            if let Some(menu) = &self.branch_menu {
                let panel_bounds = self.branch_panel_bounds.get();
                let row_bounds = self
                    .branch_row_bounds
                    .borrow()
                    .get(&self.branch_cursor)
                    .copied();
                let offset = row_bounds
                    .map(|row| row.top() - panel_bounds.top())
                    .unwrap_or(px(0.));
                let menu_height = px(70. + menu.actions.len() as f32 * 32.);
                let offset = offset
                    .max(px(0.))
                    .min((panel_bounds.size.height - menu_height).max(px(0.)));
                group = group.child(div().mt(offset).child(self.branch_actions_menu(menu, cx)));
            }
            backdrop.child(
                anchored()
                    .position(point(bounds.left(), bounds.bottom() + px(4.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(group),
            )
        } else {
            backdrop
                .flex()
                .justify_center()
                .pt(px(88.))
                .bg(hsla(0., 0., 0., 0.35))
                .child(panel)
        }
    }

    fn picker_row(&self, index: usize, row: PickerRow, cx: &mut Context<Self>) -> Stateful<Div> {
        let selected = index == self.branch_cursor;
        let row_bounds = self.branch_row_bounds.clone();
        let (name, tag, current) = match row {
            PickerRow::Branch(i) => {
                let branch = &self.branches[i];
                (
                    branch.name.clone(),
                    if branch.remote.is_some() {
                        "remote"
                    } else {
                        "local"
                    },
                    branch.current,
                )
            }
            PickerRow::Remote(i) => (
                format!(
                    "{} → {}/{}",
                    self.snapshot.branch, self.branch_remotes[i], self.snapshot.branch
                ),
                "remote",
                false,
            ),
            PickerRow::Typed => (format!("Review “{}”", self.branch_query), "", false),
        };
        div()
            .id(index)
            .relative()
            .when(self.busy || self.review_step.is_some(), |el| {
                el.opacity(0.55)
            })
            .h(px(30.))
            .w_full()
            .px_4()
            .flex()
            .items_center()
            .gap_2()
            .cursor_pointer()
            .bg(rgb(if selected {
                theme::current().colors.selected
            } else {
                theme::current().colors.panel
            }))
            .hover(|el| el.bg(rgb(theme::current().colors.surface)))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.branch_cursor = index;
                this.confirm_branch(window, cx);
            }))
            .child(ui_icon(
                "branch",
                13.,
                if tag == "remote" {
                    theme::current().colors.muted
                } else {
                    theme::current().colors.accent
                },
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(13.))
                    .child(name),
            )
            .when(current, |el| {
                el.child(
                    div()
                        .text_size(px(10.))
                        .text_color(rgb(theme::current().colors.green))
                        .child("current"),
                )
            })
            .when(!tag.is_empty(), |el| {
                el.child(
                    div()
                        .text_size(px(10.))
                        .text_color(rgb(theme::current().colors.muted))
                        .child(tag),
                )
            })
            .when(self.picker_mode == BranchPickerMode::Switch, |el| {
                el.child(ui_icon("chevron-right", 12., theme::current().colors.muted))
            })
            .child(
                canvas(
                    move |bounds, _, _| {
                        row_bounds.borrow_mut().insert(index, bounds);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
    }

    fn branch_actions_menu(&self, menu: &BranchMenu, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("branch-actions")
            .key_context("BranchActions")
            .track_focus(&self.branch_menu_focus)
            .on_action(cx.listener(|this, _: &PickerUp, _, cx| this.move_branch_action(-1, cx)))
            .on_action(cx.listener(|this, _: &PickerDown, _, cx| this.move_branch_action(1, cx)))
            .on_action(
                cx.listener(|this, _: &PickerAccept, window, cx| {
                    this.run_branch_action(window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &PickerBack, window, cx| {
                    this.close_branch_actions(window, cx)
                }),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .w(px(400.))
            .py_1()
            .bg(rgb(theme::current().colors.panel))
            .border_1()
            .border_color(rgb(theme::current().colors.popup_border))
            .rounded(px(8.))
            .shadow_lg()
            .text_size(px(13.))
            .child(
                div()
                    .px_3()
                    .py_2()
                    .text_size(px(11.))
                    .text_color(rgb(theme::current().colors.muted))
                    .truncate()
                    .child(menu.branch.name.clone()),
            )
            .children(menu.actions.iter().enumerate().map(|(index, action)| {
                let label = match action {
                    BranchAction::Checkout => {
                        if menu.branch.remote.is_some() {
                            "Checkout with tracking".to_owned()
                        } else {
                            "Checkout".to_owned()
                        }
                    }
                    BranchAction::Review => "Review branch".to_owned(),
                    BranchAction::Merge => format!("Merge into ‘{}’", self.snapshot.branch),
                    BranchAction::Pull => "Update · pull from upstream".to_owned(),
                    BranchAction::PullFrom if menu.branch.remote.is_some() => {
                        format!("Pull into ‘{}’", self.snapshot.branch)
                    }
                    BranchAction::PullFrom => "Pull from…".to_owned(),
                    BranchAction::Push => "Push…".to_owned(),
                };
                div()
                    .id(("branch-action", index))
                    .h(px(32.))
                    .mx_1()
                    .px_3()
                    .flex()
                    .items_center()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .bg(rgb(if menu.cursor == index {
                        theme::current().colors.selected
                    } else {
                        theme::current().colors.panel
                    }))
                    .hover(|el| el.bg(rgb(theme::current().colors.surface)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(menu) = &mut this.branch_menu {
                            menu.cursor = index;
                        }
                        this.run_branch_action(window, cx);
                    }))
                    .child(div().truncate().child(label))
            }))
            .child(
                div()
                    .px_3()
                    .pt_2()
                    .pb_1()
                    .text_size(px(10.))
                    .text_color(rgb(theme::current().colors.muted))
                    .child("↑↓ choose · Enter run · ← / Esc back"),
            )
    }

    fn welcome(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_6()
            .bg(rgb(theme::current().colors.background))
            .child(brand_wordmark(84.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_center()
                    .gap_2()
                    .child(
                        Button::new("welcome-open")
                            .primary()
                            .label(if self.opening {
                                "Opening…"
                            } else {
                                "Open a Git repository"
                            })
                            .disabled(self.project_navigation_busy())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_picker(&OpenRepository, window, cx)
                            })),
                    )
                    .child(
                        div().debug_selector(|| "welcome-responses".into()).child(
                            Button::new("welcome-responses")
                                .label("All Responses")
                                .icon(gpui_component::Icon::empty().path("icons/bookmark.svg"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.show_saved_replies(window, cx)
                                })),
                        ),
                    )
                    .child(
                        Button::new("welcome-connections")
                            .label(self.connections_label())
                            .disabled(self.project_navigation_busy())
                            .on_click(
                                cx.listener(|this, _, window, cx| this.rcli_open_panel(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("welcome-create")
                            .label("Create Project")
                            .disabled(self.project_navigation_busy())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.pick_project(true, window, cx)
                            })),
                    ),
            )
            .children(self.welcome_projects(
                "Connections",
                "welcome-connection",
                self.cached_projects().iter().map(|project| &project.root),
                cx,
            ))
            .children(
                self.welcome_projects(
                    "Recent projects",
                    "welcome-recent-project",
                    self.recent
                        .iter()
                        .filter(|path| {
                            !self
                                .cached_projects()
                                .iter()
                                .any(|project| &project.root == *path)
                        })
                        .take(5),
                    cx,
                ),
            )
    }

    fn welcome_projects<'a>(
        &self,
        title: &'static str,
        selector: &'static str,
        paths: impl Iterator<Item = &'a std::path::PathBuf>,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let mut paths = paths.peekable();
        paths.peek()?;
        let busy = self.project_navigation_busy();
        let theme = theme::current();
        Some(
            div()
                .w(px(520.))
                .max_w_full()
                .flex()
                .flex_col()
                .min_h_0()
                .gap_1()
                .child(
                    div()
                        .px_3()
                        .pb_1()
                        .text_size(px(11.))
                        .text_color(rgb(theme.colors.muted))
                        .child(title),
                )
                .child(
                    div()
                        .id(selector)
                        .max_h(px(240.))
                        .overflow_y_scroll()
                        .children(paths.enumerate().map(|(ix, path)| {
                            let target = path.clone();
                            div()
                                .id((selector, ix))
                                .debug_selector(move || selector.into())
                                .px_3()
                                .py_1p5()
                                .rounded(px(5.))
                                .when(!busy, |el| {
                                    el.cursor_pointer()
                                        .hover(|el| el.bg(rgb(theme.colors.surface)))
                                })
                                .when(busy, |el| el.opacity(0.5))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if !this.project_navigation_busy() {
                                        this.request_open(target.clone(), window, cx);
                                    }
                                }))
                                .child(project_label(path, self.is_connected_folder(path)))
                        })),
                ),
        )
    }
}

impl Render for Give {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let preferences = settings::current();
        if self.applied_settings != preferences {
            if self.applied_settings.show_deletions != preferences.show_deletions {
                self.show_deletions = preferences.show_deletions;
                self.load_diff(false, cx);
            }
            if self.applied_settings.recent_limit != preferences.recent_limit {
                if let Some(file) = recent::store() {
                    self.recent = recent::load(&file);
                }
                crate::update_dock_menu(&self.recent, cx);
            }
            self.text_layouts.clear();
            self.applied_settings = preferences;
            self.rcli_settings_changed(window, cx);
        }
        // With no file left to show, the reply tab comes forward rather than hiding.
        // A shown saved tab that went is replaced by the live reply or another one.
        if self.reply_active && self.shown_reply(cx).is_none() {
            self.reply_active = false;
            self.shown_saved = None;
        }
        if self.selected.is_none() && !self.reply_active {
            if self.reply.is_some() {
                self.reply_active = true;
                self.reply_unseen = false;
            } else if let Some(id) = self
                .saved_tabs
                .first()
                .and_then(|tab| tab.read(cx).saved_id())
            {
                self.reply_active = true;
                self.shown_saved = Some(id);
            }
        }
        // The last tab can also disappear during a background refresh.
        if self.repo.is_some() && !self.preview_open() && !self.terminal_visible {
            self.terminal_visible = true;
            self.activate_project_terminal(window, cx);
        }
        let history_target = if self.review_branch.is_some() && self.review.is_none() {
            None
        } else {
            self.repo.as_ref().map(|repo| {
                (
                    repo.root.clone(),
                    self.review
                        .as_ref()
                        .map_or_else(|| "HEAD".to_owned(), |review| review.head.clone()),
                    self.review_branch
                        .clone()
                        .unwrap_or_else(|| self.snapshot.branch.clone()),
                )
            })
        };
        self.history.update(cx, |history, cx| {
            history.configure(history_target, self.history_visible, cx)
        });
        if self.find.read(cx).visible
            && self
                .find_diff
                .as_ref()
                .is_none_or(|diff| !Arc::ptr_eq(diff, &self.diff))
        {
            self.search_preview(cx);
        }
        self.publish_selection(window);
        div()
            .key_context("Give")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::open_picker))
            .on_action(cx.listener(Self::commit))
            .on_action(cx.listener(Self::copy_diff))
            .on_action(cx.listener(Self::copy_path))
            .on_action(cx.listener(Self::paste_files))
            .on_action(cx.listener(Self::open_find))
            .on_action(cx.listener(Self::select_all_text))
            .on_action(cx.listener(|this, _: &SelectLeft, _, cx| this.extend_selection(0, -1, cx)))
            .on_action(cx.listener(|this, _: &SelectRight, _, cx| this.extend_selection(0, 1, cx)))
            .on_action(cx.listener(|this, _: &SelectUp, _, cx| this.extend_selection(-1, 0, cx)))
            .on_action(cx.listener(|this, _: &SelectDown, _, cx| this.extend_selection(1, 0, cx)))
            .on_mouse_move(cx.listener(Self::drag_ui))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.terminal_dragging = false;
                    this.sidebar_dragging = false;
                    this.history_dragging = false;
                    this.preview_selecting = false;
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.terminal_dragging = false;
                    this.sidebar_dragging = false;
                    this.history_dragging = false;
                    this.preview_selecting = false;
                }),
            )
            .on_action(cx.listener(|this, _: &OpenRcli, window, cx| this.rcli_open_panel(window, cx)))
            // Quitting from this window asks about an agent in its terminal first.
            .on_action(cx.listener(|this, _: &Quit, window, cx| {
                if this.rcli_may_close(window, cx, |_, cx| cx.quit()) {
                    cx.quit();
                }
            }))
            .on_action(cx.listener(Self::toggle_terminal))
            .on_action(cx.listener(Self::toggle_sidebar))
            .on_action(cx.listener(Self::toggle_history))
            .on_action(cx.listener(Self::close_preview))
            .on_action(cx.listener(|this, _: &ShowAgentReply, window, cx| {
                this.show_agent_reply(window, cx)
            }))
            .on_action(cx.listener(|this, _: &ShowSavedReplies, window, cx| {
                this.show_saved_replies(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &Refresh, window, cx| this.manual_refresh(window, cx)),
            )
            .on_action(cx.listener(Self::open_branch_picker))
            .on_action(
                cx.listener(|this, _: &ExitReview, window, cx| this.exit_review(window, cx)),
            )
            .on_action(cx.listener(|this, _: &NextFile, window, cx| this.navigate(1, window, cx)))
            .on_action(
                cx.listener(|this, _: &PreviousFile, window, cx| this.navigate(-1, window, cx)),
            )
            .on_action(cx.listener(|this, _: &SwitchPane, window, cx| {
                this.focus_left = !this.focus_left;
                this.focus.focus(window);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleDeletions, _, cx| this.toggle_deletions(cx)))
            .on_action(cx.listener(|this, _: &NextChange, _, cx| this.next_change(cx)))
            .on_action(
                cx.listener(|this, _: &ActivateRow, window, cx| this.activate_row(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &CollapseRow, window, cx| this.tree_arrow(false, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ExpandRow, window, cx| this.tree_arrow(true, window, cx)),
            )
            .on_action(cx.listener(|this, _: &PageDown, window, cx| this.page(1, window, cx)))
            .on_action(cx.listener(|this, _: &PageUp, window, cx| this.page(-1, window, cx)))
            .on_action(
                cx.listener(|this, _: &FirstRow, window, cx| this.navigate(isize::MIN, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &LastRow, window, cx| this.navigate(isize::MAX, window, cx)),
            )
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(theme::current().colors.background))
            .text_color(rgb(theme::current().colors.text))
            .font_family(".SystemUIFont")
            .text_size(px(12.))
            // The rcli line lies over the title bar's lower edge: it takes no room,
            // so nothing moves when a wait starts or ends.
            .child(
                div()
                    .relative()
                    .flex_shrink_0()
                    .child(self.toolbar(window, cx))
                    .children(
                        self.rcli_line()
                            .map(|line| div().absolute().bottom_0().left_0().right_0().child(line)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .when(self.repo.is_some(), |el| {
                        el.when(self.sidebar_visible, |el| el.child(self.sidebar(cx)))
                            .when(self.preview_open(), |el| {
                                el.child(self.preview(window, cx))
                            })
                    })
                    // Without a project a saved reply still opens, in place of the welcome.
                    .when(self.repo.is_none(), |el| {
                        el.child(if self.reply_active {
                            self.preview(window, cx)
                        } else {
                            self.welcome(cx).into_any_element()
                        })
                    })
                    .when(self.terminal_visible, |el| {
                        el.child(self.terminal_panel(window, cx))
                    }),
            )
            .when(self.history_visible && self.repo.is_some(), |el| el.child(
                div().flex().flex_col().flex_shrink_0()
                    .h(px(self.history_height.min((f32::from(window.viewport_size().height) - 180.).max(150.))))
                    .min_h_0().overflow_hidden()
                    .child(div().id("history-resize").h(px(4.)).w_full().flex_shrink_0()
                        .cursor_row_resize().bg(rgb(theme::current().colors.border)).hover(|el| el.bg(rgb(theme::current().colors.accent)))
                        .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                            this.history_dragging = true;
                            cx.stop_propagation();
                        })))
                    .child(div().flex_1().min_h_0().child(self.history.clone()))
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .h(px(25.))
                    .flex_shrink_0()
                    .px_4()
                    .border_t_1()
                    .border_color(rgb(theme::current().colors.border))
                    .bg(rgb(theme::current().colors.panel))
                    .text_size(px(10.))
                    .text_color(rgb(theme::current().colors.muted))
                    .child(div().id("toggle-history").flex().items_center().gap_1().h_full().px_2()
                        .cursor_pointer().rounded_sm()
                        .bg(rgb(if self.history_visible { theme::current().colors.surface } else { theme::current().colors.panel }))
                        .hover(|el| el.bg(rgb(theme::current().colors.surface)))
                        .tooltip(|window, cx| Tooltip::new("Git history").build(window, cx))
                        .on_click(cx.listener(|this, _, window, cx| this.toggle_history(&ToggleHistory, window, cx)))
                        .child(ui_icon("history", 13., if self.history_visible { theme::current().colors.accent } else { theme::current().colors.muted }))
                        .child("Git"))
                    .child({
                        // While rcli is awaited its call replaces the notice, which
                        // says the same in fewer words; an error stays beside it.
                        let waiting = self.rcli_status();
                        let notice = self.error || waiting.is_none();
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_3()
                            .when(self.footer_agent_working, |el| el.child(
                                div().flex().items_center().gap_1().flex_shrink_0()
                                    .child(crate::rcli_pulse::spinner("agent-turn", 10., theme::current().colors.muted))
                                    .child("Agent working")
                            ))
                            .children(waiting)
                            .when(notice, |el| el.child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(rgb(if self.error { theme::current().colors.red } else { theme::current().colors.muted }))
                                    .child(self.notice.clone()),
                            ))
                    })
                    .child(
                        "Tab focus · ↑↓ / J K move · D deletions · Space / Ctrl+N next change · ⌘⇧R review branch",
                    ),
            )
            .when(self.picker_open, |el| el.child(self.branch_picker(window, cx)))
            .children(gpui_component::Root::render_dialog_layer(window, cx))
    }
}

/// A new right-click starts without the previous row's "Copy path".
fn clear_context_copy(
    this: &mut Give,
    event: &MouseDownEvent,
    _: &mut Window,
    _: &mut Context<Give>,
) {
    if event.button == MouseButton::Right {
        this.context_copy = None;
        this.context_catalog = None;
        this.context_new_file = None;
        this.context_revert = None;
    }
}

fn load_slot(
    slot: &Slot,
    repo: &Repository,
    file: &ChangedFile,
    review: Option<&Review>,
) -> Result<give::preview_cache::Pair, String> {
    match review {
        Some(review) => slot.load_with(|| review.preview_pair(repo, file)),
        None => slot.load(repo, file),
    }
}

/// Untracked (not yet added to Git) is red, deleted grey, newly added green, otherwise
/// modified blue. Unchanged catalog files keep the plain text color.
fn file_name_color(file: &ChangedFile) -> u32 {
    if file.ignored() {
        theme::current().colors.brand
    } else if file.clean() {
        theme::current().colors.text
    } else if file.untracked() || file.conflicted() {
        theme::current().colors.untracked
    } else if file.index == 'D' || file.worktree == 'D' {
        theme::current().colors.deleted
    } else if file.index == 'A' {
        theme::current().colors.added
    } else {
        theme::current().colors.modified
    }
}

fn brand_wordmark(size: f32) -> Div {
    let theme = theme::current();
    div()
        .flex()
        .font_family("Georgia")
        .italic()
        .flex_shrink_0()
        .text_size(px(size))
        .line_height(relative(1.))
        .font_weight(FontWeight::BOLD)
        .text_color(rgb(theme.colors.text))
        .child("give")
        .child(div().text_color(rgb(theme.colors.brand)).child("."))
}

fn brand_icon(side: f32) -> impl IntoElement {
    img(ImageSource::Resource(Resource::Embedded(
        "give-master.png".into(),
    )))
    .size(px(side))
    .object_fit(ObjectFit::Contain)
}

fn empty_state(title: impl Into<SharedString>, detail: impl Into<SharedString>, icon: bool) -> Div {
    div()
        .flex_1()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_3()
        .when(icon, |el| el.child(brand_icon(72.)))
        .child(
            div()
                .text_size(px(18.))
                .text_color(rgb(theme::current().colors.text))
                .child(title.into()),
        )
        .child(
            div()
                .max_w(px(560.))
                .text_center()
                .text_size(px(12.))
                .text_color(rgb(theme::current().colors.muted))
                .child(detail.into()),
        )
}

fn project_label(path: &std::path::Path, connected: bool) -> Div {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    div()
        .flex()
        .items_center()
        .gap_2()
        .min_w_0()
        .child(
            div()
                .relative()
                .flex_none()
                .size(px(14.))
                .child(ui_icon("folder", 14., theme::current().colors.muted))
                .when(connected, |folder| {
                    folder.child(
                        div()
                            .debug_selector(|| "welcome-connected-dot".into())
                            .absolute()
                            .right(px(-3.))
                            .bottom(px(-2.))
                            .size(px(9.))
                            .rounded_full()
                            .border_1()
                            .border_color(rgb(theme::current().colors.background))
                            .bg(rgb(theme::current().colors.green)),
                    )
                }),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(theme::current().colors.text))
                        .truncate()
                        .child(name),
                )
                .child(
                    div()
                        .text_size(px(10.))
                        .text_color(rgb(theme::current().colors.muted))
                        .truncate()
                        .child(recent::display(path)),
                ),
        )
}

fn ui_icon(name: &'static str, side: f32, color: u32) -> impl IntoElement {
    svg()
        .path(format!("icons/{name}.svg"))
        .size(px(side))
        .flex_shrink_0()
        .text_color(rgb(color))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_component::{Root, WindowExt};
    // The GPUI glob also exports a `test` macro; the generated attribute needs Rust's.
    use std::prelude::v1::test;

    #[gpui::test]
    fn shift_selection_and_context_menu_use_visible_files(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::terminal_view::init(cx);
            crate::find_view::init(cx);
        });
        let (view, cx) = cx.add_window_view(|window, cx| Give::new(None, None, window, cx));
        cx.update(|window, cx| {
            view.update(cx, |give, cx| {
                let files = give::git::parse_status(b" M a\0 M b\0?? c\0?? d\0").unwrap();
                give.tree = tree::build_tree(&files, &HashSet::new());
                give.snapshot.versions = files.iter().map(|f| (f.path.clone(), 1)).collect();
                let row = |name: &str| {
                    give.tree
                        .iter()
                        .position(|r| r.path() == Some(std::path::Path::new(name)))
                        .unwrap()
                };
                let (a, b, c, d) = (row("a"), row("b"), row("c"), row("d"));
                give.select_change_range(c, false);
                give.select_change_range(a, true);
                give.tree_context(b, window, cx);
                assert_eq!(give.context_revert.as_ref().unwrap().len(), 3);
                give.select_change_range(b, true);
                assert_eq!(
                    give.change_selection,
                    HashSet::from(["b".into(), "c".into()])
                );
                give.tree_context(d, window, cx);
                let targets = give.context_revert.as_ref().unwrap();
                assert_eq!(targets.len(), 1);
                assert_eq!(targets[0].0.path, std::path::Path::new("d"));
            })
        });
    }

    #[gpui::test]
    fn tree_switch_waits_for_the_latest_tree_even_in_an_empty_repo(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::terminal_view::init(cx);
            crate::find_view::init(cx);
        });
        let directory = tempfile::tempdir().unwrap();
        let repo = Repository::init(directory.path()).unwrap();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut give = Give::new(None, None, window, cx);
            give.repo = Some(repo);
            give
        });
        for mode in [TreeMode::Catalog, TreeMode::Changes] {
            cx.update(|_, cx| {
                view.update(cx, |give, cx| {
                    give.set_tree_mode(mode, cx);
                    assert!(give.switching_tree);
                    if give.catalog() {
                        assert!(give.refreshing);
                        give.rebuild_tree(true, cx);
                    }
                });
            });
            cx.run_until_parked();
            view.read_with(cx, |give, _| {
                assert!(give.tree_mode == mode);
                assert!(!give.switching_tree);
                assert!(give.tree.is_empty());
            });
        }
    }

    #[gpui::test]
    fn reveal_current_file_expands_the_path_and_clears_the_filter(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::terminal_view::init(cx);
            crate::find_view::init(cx);
        });
        let (view, cx) = cx.add_window_view(|window, cx| Give::new(None, None, window, cx));
        let target = PathBuf::from("src/ui/views/main.rs");
        cx.update(|window, cx| {
            view.update(cx, |give, cx| {
                give.tree_mode = TreeMode::Catalog;
                give.snapshot.catalog = ["src/lib.rs", "src/ui/views/main.rs", "docs/help.md"]
                    .into_iter()
                    .map(|name| ChangedFile {
                        path: name.into(),
                        directory: false,
                        original_path: None,
                        index: ' ',
                        worktree: ' ',
                    })
                    .collect();
                give.show_file(target.clone(), false);
                give.catalog_expanded.insert("docs".into());
                give.filter_input
                    .update(cx, |input, cx| input.set_value("help", window, cx));
            });
        });
        cx.update(|window, cx| {
            view.update(cx, |give, cx| {
                assert_eq!(give.filter, "help");
                give.reveal_current_file(window, cx);
            });
        });
        cx.run_until_parked();
        view.read_with(cx, |give, cx| {
            assert!(give.filter_input.read(cx).value().is_empty());
            assert!(give.catalog_expanded.contains(std::path::Path::new("docs")));
            assert_eq!(
                give.tree[give.tree_cursor.unwrap()].path(),
                Some(target.as_path())
            );
            assert_eq!(give.tabs, [target]);
        });
    }

    #[gpui::test]
    fn catalog_menu_targets_the_clicked_row_and_rejects_other_modes(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::terminal_view::init(cx);
            crate::find_view::init(cx);
        });
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().to_owned();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut give = Give::new(None, None, window, cx);
            give.repo = Some(Repository { root: root.clone() });
            give.tree_mode = TreeMode::Catalog;
            let file = ChangedFile {
                path: "assets/photo.png".into(),
                directory: false,
                original_path: None,
                index: ' ',
                worktree: ' ',
            };
            give.tree = tree::build_catalog(&[file], &HashSet::from(["assets".into()]), false);
            give
        });
        cx.update(|window, cx| {
            view.update(cx, |give, cx| {
                give.focus_left = false;
                give.tree_context(1, window, cx);
                assert_eq!(give.tree_cursor, Some(1));
                assert!(give.focus_left);
                assert!(
                    give.selected.is_none(),
                    "right-click must not open a preview"
                );
                let target = give.context_catalog.clone().unwrap();
                assert_eq!(target.directory, std::path::Path::new("assets"));
                assert_eq!(
                    target.file.as_deref(),
                    Some(std::path::Path::new("assets/photo.png"))
                );
                assert!(give.can_edit_catalog(&target));

                give.tree_context(0, window, cx);
                let folder = give.context_catalog.as_ref().unwrap();
                assert_eq!(folder.directory, std::path::Path::new("assets"));
                assert!(folder.file.is_none(), "folders do not offer file deletion");
                assert!(
                    give.catalog_context(None)
                        .unwrap()
                        .directory
                        .as_os_str()
                        .is_empty()
                );

                give.busy = true;
                assert!(!give.can_edit_catalog(&target));
                give.busy = false;
                give.tree_mode = TreeMode::Changes;
                assert!(give.catalog_context(Some(1)).is_none());
                assert!(!give.can_edit_catalog(&target));
                give.tree_mode = TreeMode::Catalog;
                give.review_branch = Some("review".into());
                assert!(give.catalog_context(Some(1)).is_none());
                assert!(!give.can_edit_catalog(&target));
                give.review_branch = None;
                give.repo = Some(Repository {
                    root: root.join("another-project"),
                });
                assert!(
                    !give.can_edit_catalog(&target),
                    "stale menu must not edit another project"
                );
            });
        });
    }

    #[gpui::test]
    fn project_choice_preserves_workspace_until_replacement(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::terminal_view::init(cx);
            crate::find_view::init(cx);
        });
        let directory = tempfile::tempdir().unwrap();
        let current = directory.path().to_path_buf();
        let missing = current.join("missing project");
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let give = cx.new(|cx| Give::new(None, None, window, cx));
            give.update(cx, |give, cx| {
                give.recent = vec![missing.clone()];
                cx.notify();
            });
            view = Some(give.clone());
            Root::new(give, window, cx)
        });
        let view = view.unwrap();

        // The welcome screen opens directly in this process, without a prompt.
        cx.refresh().unwrap();
        let row = cx.debug_bounds("welcome-recent-project").unwrap();
        cx.simulate_click(row.center(), Modifiers::default());
        cx.run_until_parked();
        assert!(!cx.has_pending_prompt());
        view.read_with(cx, |give, _| {
            assert!(give.repo.is_none());
            assert!(give.error, "the repository loader ran without confirmation");
            assert!(!give.project_open_pending);
        });

        cx.update(|window, cx| {
            view.update(cx, |give, cx| {
                give.repo = Some(Repository {
                    root: current.clone(),
                });
                give.tabs = vec![PathBuf::from("draft.md")];
                give.selected = Some(PathBuf::from("draft.md"));
                give.commit_input.update(cx, |input, cx| {
                    input.set_value("Unfinished commit", window, cx)
                });
                give.request_open(missing.clone(), window, cx);
                // Repeated requests must not stack sheets or change the target.
                give.request_open(current.clone(), window, cx);
            });
        });
        assert!(cx.pending_prompt().unwrap().1.contains("missing project"));
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert!(!cx.has_pending_prompt());
        view.read_with(cx, |give, cx| {
            assert_eq!(give.repo.as_ref().unwrap().root, current);
            assert_eq!(give.tabs, [PathBuf::from("draft.md")]);
            assert_eq!(give.commit_input.read(cx).value(), "Unfinished commit");
            assert!(!give.project_open_pending);
        });

        // A failed launch reports an error without replacing the current workspace.
        cx.update(|window, cx| {
            view.update(cx, |give, cx| {
                give.request_open(missing.clone(), window, cx)
            });
        });
        cx.simulate_prompt_answer("Open in New Process");
        cx.run_until_parked();
        view.read_with(cx, |give, _| {
            assert_eq!(give.repo.as_ref().unwrap().root, current);
            assert_eq!(give.tabs, [PathBuf::from("draft.md")]);
            assert!(give.error);
            assert!(give.notice.contains("Could not open a new give process"));
            assert!(!give.opening);
            assert!(!give.project_open_pending);
        });

        // Replacement invokes the regular repository loader only after confirmation.
        cx.update(|window, cx| {
            view.update(cx, |give, cx| {
                give.request_open(missing.clone(), window, cx)
            });
        });
        cx.simulate_prompt_answer("Replace Current Project");
        cx.run_until_parked();
        view.read_with(cx, |give, _| {
            assert!(give.error);
            assert!(!give.notice.contains("new give process"));
            assert!(!give.project_open_pending);
        });
        assert!(!cx.has_pending_prompt());

        cx.update(|window, cx| {
            view.update(cx, |give, cx| give.close_project(window, cx));
        });
        cx.run_until_parked();
        assert!(!cx.has_pending_prompt());
        view.read_with(cx, |give, _| {
            assert!(give.repo.is_none());
            assert!(give.tabs.is_empty());
            assert!(give.selected.is_none());
            assert!(!give.terminal_visible);
        });
        cx.refresh().unwrap();
        assert!(cx.debug_bounds("welcome-recent-project").is_some());
    }

    #[gpui::test]
    fn folder_menu_and_toolbar_create_files_in_changes(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::terminal_view::init(cx);
            crate::find_view::init(cx);
        });
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().to_owned();
        std::fs::create_dir(root.join("src")).unwrap();
        std::fs::write(root.join("src/a.rs"), "").unwrap();
        let give = Rc::new(RefCell::new(None));
        let (_, cx) = cx.add_window_view({
            let give = give.clone();
            let root = root.clone();
            move |window, cx| {
                let view = cx.new(|cx| {
                    let mut give = Give::new(None, None, window, cx);
                    give.repo = Some(Repository { root: root.clone() });
                    let files = give::git::parse_status(b"?? src/a.rs\0").unwrap();
                    give.tree = tree::build_tree(&files, &HashSet::new());
                    give
                });
                *give.borrow_mut() = Some(view.clone());
                Root::new(view, window, cx)
            }
        });
        let view = give.borrow().clone().unwrap();
        cx.update(|window, cx| {
            view.update(cx, |give, cx| {
                let folder = give
                    .tree
                    .iter()
                    .position(|row| matches!(row.kind, RowKind::Directory { .. }))
                    .unwrap();
                let file = give
                    .tree
                    .iter()
                    .position(|row| matches!(row.kind, RowKind::File(_)))
                    .unwrap();
                give.tree_context(file, window, cx);
                assert!(
                    give.context_new_file.is_none(),
                    "files do not offer New file"
                );
                give.tree_context(folder, window, cx);
                let target = give.context_new_file.clone().unwrap();
                assert_eq!(target.directory, std::path::Path::new("src"));
                give.open_new_file_dialog(target, window, cx);
            })
        });
        cx.run_until_parked();
        assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
        assert!(cx.debug_bounds("new-file-content").is_some());

        cx.simulate_input("notes.md");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
        assert_eq!(
            std::fs::read_to_string(root.join("src/notes.md")).unwrap(),
            ""
        );
        view.read_with(cx, |give, _| {
            assert!(
                give.snapshot
                    .file(std::path::Path::new("src/notes.md"))
                    .is_some()
            );
        });

        // The toolbar always targets the root, even after using a folder menu.
        view.update(cx, |give, cx| {
            give.busy = false;
            cx.notify();
        });
        cx.refresh().unwrap();
        let button = cx.debug_bounds("new-root-file").unwrap();
        cx.simulate_click(button.center(), Modifiers::default());
        cx.run_until_parked();
        assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
        cx.simulate_input("notes.md");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
        assert_eq!(std::fs::read_to_string(root.join("notes.md")).unwrap(), "");

        // A taken name keeps the modal open and leaves the file untouched.
        std::fs::write(root.join("src/notes.md"), "kept").unwrap();
        cx.update(|window, cx| {
            view.update(cx, |give, cx| {
                give.busy = false;
                give.open_new_file_dialog(
                    CatalogContext {
                        root: root.clone(),
                        directory: "src".into(),
                        file: None,
                    },
                    window,
                    cx,
                )
            })
        });
        cx.run_until_parked();
        cx.simulate_input("notes.md");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
        assert_eq!(
            std::fs::read_to_string(root.join("src/notes.md")).unwrap(),
            "kept"
        );
    }

    #[gpui::test]
    fn agent_reply_tab_renders_source_copies_and_takes_new_replies(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::terminal_view::init(cx);
            crate::find_view::init(cx);
        });
        let markdown = "# Done\n\n- first\n- second\n\n```rust\nfn main() {}\n```\n";
        let give = Rc::new(RefCell::new(None));
        let (_, cx) = cx.add_window_view({
            let give = give.clone();
            move |window, cx| {
                let view = cx.new(|cx| Give::new(None, None, window, cx));
                *give.borrow_mut() = Some(view.clone());
                Root::new(view, window, cx)
            }
        });
        let view = give.borrow().clone().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let repo = Repository::init(directory.path()).unwrap();
        cx.update(|window, cx| {
            view.update(cx, |give, cx| {
                give.repo = Some(repo);
                let origin = give::saved_replies::Origin {
                    agent: "Claude".into(),
                    ..Default::default()
                };
                give.open_agent_reply(origin, markdown.into(), window, cx)
            })
        });
        cx.run_until_parked();
        // A tab beside the terminal, not a dialog over it.
        assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
        assert!(cx.debug_bounds("agent-reply-tab").is_some());
        let content = cx
            .debug_bounds("agent-reply-content")
            .expect("the reply tab is rendered");
        assert!(content.size.width > px(300.) && content.size.height > px(200.));

        let code = cx.debug_bounds("agent-reply-copy-code").unwrap();
        cx.simulate_click(code.center(), Modifiers::default());
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
            Some("fn main() {}".to_owned())
        );

        let source = cx.debug_bounds("agent-reply-source").unwrap();
        cx.simulate_click(source.center(), Modifiers::default());
        cx.run_until_parked();

        let copy = cx.debug_bounds("agent-reply-copy").unwrap();
        cx.simulate_click(copy.center(), Modifiers::default());
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
            Some(markdown.to_owned())
        );

        // A newer reply goes into the tab; in the background it is marked unread.
        let client = |markdown: &str| give::rcli::Client {
            agent: "claude".into(),
            active: true,
            markdown: markdown.into(),
            ..give::rcli::Client::default()
        };
        cx.update(|_, cx| {
            view.update(cx, |give, cx| {
                give.show_file(PathBuf::from("notes.md"), true);
                assert!(!give.reply_active);
                give.update_reply_tab(&[client("Second reply")], cx);
                assert!(give.reply_unseen);
                assert_eq!(
                    give.reply.as_ref().unwrap().read(cx).markdown().as_ref(),
                    "Second reply"
                );
            })
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("agent-reply-unseen").is_some());
        let tab = cx.debug_bounds("agent-reply-tab").unwrap();
        cx.simulate_click(tab.center(), Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            view.update(cx, |give, cx| {
                assert!(give.reply_active && !give.reply_unseen);
                // Closing the reply shows the file that waited behind it.
                give.close_preview(&ClosePreview, window, cx);
                assert!(give.reply.is_none() && !give.reply_active);
                assert_eq!(give.selected, Some(PathBuf::from("notes.md")));
            })
        });
    }

    #[gpui::test]
    fn saved_replies_save_list_open_without_a_project_rename_and_delete(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::terminal_view::init(cx);
            crate::find_view::init(cx);
        });
        let give = Rc::new(RefCell::new(None));
        let (_, cx) = cx.add_window_view({
            let give = give.clone();
            move |window, cx| {
                let view = cx.new(|cx| Give::new(None, None, window, cx));
                *give.borrow_mut() = Some(view.clone());
                Root::new(view, window, cx)
            }
        });
        let view = give.borrow().clone().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let store = give::saved_replies::Store::new(
            directory.path().to_owned(),
            Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/response_fixture.py")),
        );
        let origin = give::saved_replies::Origin {
            agent: "Claude".into(),
            session: "give-1".into(),
            project: directory.path().display().to_string(),
        };
        // No project is open: the live reply is saved from its tab.
        cx.update(|window, cx| {
            view.update(cx, |give, cx| {
                give.saved_store = Some(store.clone());
                give.open_agent_reply(origin.clone(), "# Plan\n\nShip it".into(), window, cx);
                let reply = give.reply.clone().unwrap();
                reply.update(cx, |reply, cx| {
                    reply.save_as("Release plan", cx).unwrap();
                    assert!(matches!(
                        reply.kind(),
                        agent_reply_view::Kind::Live { saved: Some(_) }
                    ));
                });
                give.close_reply(window, cx);
                assert!(give.reply.is_none() && !give.reply_active);
            })
        });
        cx.run_until_parked();

        // The list opens from the title bar without a project and finds the reply.
        let button = cx.debug_bounds("welcome-responses").unwrap();
        cx.simulate_click(button.center(), Modifiers::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("saved-replies").is_some());
        let row = cx.debug_bounds("saved-reply-row-0").unwrap();
        cx.simulate_click(row.center(), Modifiers::default());
        cx.run_until_parked();
        assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
        assert!(cx.debug_bounds("saved-reply-tab-0").is_some());
        let content = cx.debug_bounds("agent-reply-content").unwrap();
        assert!(content.size.width > px(300.));
        let id = cx.update(|_, cx| {
            view.update(cx, |give, cx| {
                assert!(give.reply_active && give.shown_saved.is_some());
                let tab = give.saved_tabs[0].read(cx);
                assert_eq!(tab.tab_label().as_ref(), "Release plan");
                assert_eq!(tab.markdown().as_ref(), "# Plan\n\nShip it");
                tab.saved_id().unwrap()
            })
        });

        // Renaming and deleting from the list reach the open tab.
        cx.update(|window, cx| {
            view.update(cx, |give, cx| {
                give::saved_replies::rename(&store, id, "Renamed").unwrap();
                give.saved_changed(id, Some("Renamed".into()), window, cx);
                assert_eq!(give.saved_tabs[0].read(cx).tab_label().as_ref(), "Renamed");
                give::saved_replies::delete(&store, id).unwrap();
                give.saved_changed(id, None, window, cx);
                assert!(give.saved_tabs.is_empty() && !give.reply_active);
            })
        });
        cx.run_until_parked();
        cx.refresh().unwrap();
        // GPUI 0.2 retains old debug bounds across frames. Verify that the
        // welcome button really receives the click after the last tab closes.
        let button = cx.debug_bounds("welcome-responses").unwrap();
        cx.simulate_click(button.center(), Modifiers::default());
        cx.run_until_parked();
        assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
    }

    #[gpui::test]
    fn manual_response_from_project(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::terminal_view::init(cx);
            crate::find_view::init(cx);
        });
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().to_owned();
        let store = give::saved_replies::Store::new(
            root.clone(),
            Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/response_fixture.py")),
        );
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| Give::new(None, None, window, cx));
            Root::new(view, window, cx)
        });
        cx.update(|window, cx| {
            crate::saved_replies_view::open_library(
                Some(root.clone()),
                Rc::new(|_, _| {}),
                Some(store.clone()),
                Rc::new(|_, _, _| {}),
                Rc::new(|_, _, _, _| {}),
                window,
                cx,
            );
        });
        cx.run_until_parked();
        let button = cx.debug_bounds("new-response").unwrap();
        cx.simulate_click(button.center(), Modifiers::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("response-body").is_some());
        cx.simulate_input("# Мой план");
        let submit = cx.debug_bounds("response-submit").unwrap();
        cx.simulate_click(submit.center(), Modifiers::default());
        cx.run_until_parked();
        let rows = give::saved_replies::list(&store, "мой план").unwrap();
        assert_eq!(rows.len(), 1);
        assert!(
            rows[0]
                .title
                .ends_with(root.file_name().unwrap().to_str().unwrap())
        );
        assert_eq!(rows[0].origin.project, "test-id");
        let saved = give::saved_replies::get(&store, rows[0].id)
            .unwrap()
            .unwrap();
        assert_eq!(saved.markdown, "# Мой план");
        assert!(cx.debug_bounds("saved-reply-row-0").is_some());
    }

    #[gpui::test]
    fn saved_reply_list_renames_and_deletes_rows(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::terminal_view::init(cx);
            crate::find_view::init(cx);
        });
        let directory = tempfile::tempdir().unwrap();
        let store = give::saved_replies::Store::new(
            directory.path().to_owned(),
            Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/response_fixture.py")),
        );
        let origin = give::saved_replies::Origin {
            project: directory.path().display().to_string(),
            ..Default::default()
        };
        let id = give::saved_replies::save(&store, "First", &origin, "alpha").unwrap();
        give::saved_replies::save(&store, "Second", &origin, "beta").unwrap();
        let changes = Rc::new(RefCell::new(Vec::new()));
        // Give draws the dialog layer; it opens with no project.
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| Give::new(None, None, window, cx));
            Root::new(view, window, cx)
        });
        cx.update({
            let changes = changes.clone();
            let store = store.clone();
            move |window, cx| {
                let _ = crate::saved_replies_view::open_library(
                    None,
                    Rc::new(|_, _| {}),
                    Some(store),
                    Rc::new(|_, _, _| {}),
                    Rc::new(move |id, title, _, _| changes.borrow_mut().push((id, title))),
                    window,
                    cx,
                );
            }
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("response-day-0").is_some());
        assert!(cx.debug_bounds("response-day-1").is_none());
        // Newest first: the first reply is the second row.
        let rename = cx.debug_bounds("saved-reply-rename-1").unwrap();
        cx.simulate_click(rename.center(), Modifiers::default());
        cx.run_until_parked();
        cx.simulate_keystrokes("cmd-a");
        cx.simulate_input("Renamed");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(
            give::saved_replies::get(&store, id).unwrap().unwrap().title,
            "Renamed"
        );
        // Delete asks once more before it deletes.
        let delete = cx.debug_bounds("saved-reply-delete-1").unwrap();
        cx.simulate_click(delete.center(), Modifiers::default());
        cx.run_until_parked();
        assert!(give::saved_replies::get(&store, id).unwrap().is_some());
        cx.simulate_click(delete.center(), Modifiers::default());
        cx.run_until_parked();
        assert!(give::saved_replies::get(&store, id).unwrap().is_none());
        assert_eq!(
            *changes.borrow(),
            [(id, Some("Renamed".to_owned())), (id, None)]
        );
    }

    #[gpui::test]
    fn terminal_file_link_loads_catalog_source_and_repositions_an_open_tab(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::terminal_view::init(cx);
            crate::find_view::init(cx);
        });
        let directory = tempfile::tempdir().unwrap();
        let repo = Repository::init(directory.path()).unwrap();
        std::fs::write(repo.root.join(".gitignore"), "notes.md\n").unwrap();
        std::fs::write(repo.root.join("notes.md"), "# Notes\none\ntwo\n").unwrap();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut give = Give::new(None, None, window, cx);
            give.repo = Some(repo);
            give.tree_mode = TreeMode::Changes;
            give.terminal_visible = true;
            give.activate_project_terminal(window, cx);
            give
        });
        for (line, row) in [(Some(3), 2), (None, 0)] {
            cx.update(|_, cx| {
                let terminal = view.read(cx).terminal.clone().unwrap();
                terminal.update(cx, |_, cx| {
                    cx.emit(crate::terminal_link::Location {
                        path: "notes.md".into(),
                        line,
                    })
                });
            });
            cx.run_until_parked();
            view.read_with(cx, |give, _| {
                assert_eq!(give.tabs, [PathBuf::from("notes.md")]);
                assert!(give.show_source);
                assert_eq!(give.preview_cursor, row);
                assert_eq!(give.diff.lines[row].new, Some(row + 1));
            });
        }
    }

    #[gpui::test]
    fn quick_terminal_button_displays_modal(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::terminal_view::init(cx);
            crate::find_view::init(cx);
        });
        let directory = tempfile::tempdir().unwrap();
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| Give::new(None, None, window, cx));
            view.update(cx, |view, cx| {
                view.repo = Some(Repository {
                    root: directory.path().to_owned(),
                });
                view.terminal_visible = true;
                view.activate_project_terminal(window, cx);
            });
            Root::new(view, window, cx)
        });
        cx.refresh().unwrap();
        cx.run_until_parked();
        let button = cx
            .debug_bounds("quick-terminal-launcher")
            .expect("terminal launcher is rendered");
        let main_focus = cx.update(|window, cx| window.focused(cx));
        cx.simulate_click(button.center(), Modifiers::default());
        cx.run_until_parked();
        assert!(
            cx.update(|window, cx| window.has_active_dialog(cx)),
            "click opens a dialog"
        );
        let modal = cx
            .debug_bounds("quick-terminal-content")
            .expect("quick terminal modal must be rendered after clicking its launcher");
        assert!(modal.size.width > px(400.) && modal.size.height > px(200.));
        assert_ne!(cx.update(|window, cx| window.focused(cx)), main_focus);

        cx.simulate_keystrokes("enter escape");
        assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
        cx.simulate_keystrokes("cmd-w");
        cx.refresh().unwrap();
        cx.run_until_parked();
        assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
        assert_eq!(cx.update(|window, cx| window.focused(cx)), main_focus);

        cx.simulate_click(button.center(), Modifiers::default());
        cx.run_until_parked();
        assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
        assert!(cx.debug_bounds("quick-terminal-content").is_some());
        cx.simulate_click(point(px(20.), px(100.)), Modifiers::default());
        cx.run_until_parked();
        assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
        assert_eq!(cx.update(|window, cx| window.focused(cx)), main_focus);
    }
}
