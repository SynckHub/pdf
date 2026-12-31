//! SynckHub PDF on the shared shell and PdfCraft.
// A released Windows app opens no console window beside its own.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
extern crate gpui_kit as gpui;

use std::path::PathBuf;

use gpui_kit::{prelude::*, *};
use shell::{account::Account, app::Request, metrics, settings::Interface, statistics, updates};

use crate::{
    l10n::tr,
    workspace::{
        ActualSize, Back, CheckForUpdates, CloseTab, CommandPalette, CompareWith, CopyPdfText,
        FindText, FitPage, FitWidth, Forward, GoToPage, NewTab, NextMatch, NextTab, OpenFile,
        OpenFolder, PreviousMatch, PreviousTab, Print, QuickOpen, Quit, Redo, RotateView, Save,
        SaveAs, SearchFiles, SelectAllPdfText, ShowExplorer, ShowSettings, ToggleRibbon, Undo,
        Workspace, ZoomIn, ZoomOut,
    },
};

mod agent_tools;
#[cfg(all(target_os = "macos", feature = "layout-capture"))]
mod capture;
mod l10n;
mod ocr;
mod reader;
mod settings;
mod tool;
mod workspace;

const RELEASE: updates::Release = updates::Release {
    name: "SynckHub PDF",
    app: "pdf",
    version: env!("CARGO_PKG_VERSION"),
    key: option_env!("APP_UPDATE_PUBLIC_KEY"),
    feed: "https://github.com/synckhub/pdf/releases/latest/download/appcast-windows-x64.xml",
};

/// The reader's assets are the shell's icon library.
struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<std::borrow::Cow<'static, [u8]>>> {
        Ok(shell::icons::load(path))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(shell::icons::list(path).collect())
    }
}

fn install_menus(undo: SharedString, redo: SharedString, cx: &App) {
    cx.set_menus(menus(undo, redo));
}

fn menus(undo: SharedString, redo: SharedString) -> Vec<Menu> {
    vec![
        Menu::new(tr("app-name")).items([
            MenuItem::action(tr("check-for-updates"), CheckForUpdates),
            MenuItem::action(tr("settings"), ShowSettings),
            MenuItem::action(tr("quit"), Quit),
        ]),
        Menu::new(tr("file-menu")).items([
            MenuItem::action(tr("new-tab"), NewTab),
            MenuItem::action(tr("open-pdf"), OpenFile),
            MenuItem::action(tr("open-folder"), OpenFolder),
            MenuItem::action(tr("quick-open"), QuickOpen),
            MenuItem::action(tr("compare-with"), CompareWith),
            MenuItem::action(tr("save-pdf"), Save),
            MenuItem::action(tr("save-pdf-as"), SaveAs),
            MenuItem::action(tr("print"), Print),
            MenuItem::action(tr("close-tab"), CloseTab),
        ]),
        Menu::new(tr("edit-menu")).items([
            MenuItem::action(undo, Undo),
            MenuItem::action(redo, Redo),
            MenuItem::separator(),
            MenuItem::action(tr("copy-pdf-text"), CopyPdfText),
            MenuItem::action(tr("select-all-pdf-text"), SelectAllPdfText),
            MenuItem::action(tr("find-in-pdf"), FindText),
            MenuItem::action(tr("search-all-files"), SearchFiles),
            MenuItem::action(tr("find-next"), NextMatch),
            MenuItem::action(tr("find-previous"), PreviousMatch),
        ]),
        Menu::new(tr("view-menu")).items([
            MenuItem::action(tr("command-palette"), CommandPalette),
            MenuItem::action(tr("zoom-in"), ZoomIn),
            MenuItem::action(tr("zoom-out"), ZoomOut),
            MenuItem::action(tr("actual-size"), ActualSize),
            MenuItem::action(tr("fit-width"), FitWidth),
            MenuItem::action(tr("fit-page"), FitPage),
            MenuItem::action(tr("rotate-view"), RotateView),
            MenuItem::action(tr("go-to-page"), GoToPage),
        ]),
        Menu::new(tr("window-menu")).items([
            MenuItem::action(tr("next-tab"), NextTab),
            MenuItem::action(tr("previous-tab"), PreviousTab),
        ]),
    ]
}

fn bind_zoom_keys(cx: &mut App) {
    let (plus, equals, minus, zero) = if cfg!(target_os = "macos") {
        ("cmd-+", "cmd-=", "cmd--", "cmd-0")
    } else {
        ("ctrl-+", "ctrl-=", "ctrl--", "ctrl-0")
    };
    cx.bind_keys([
        KeyBinding::new(plus, ZoomIn, Some("PdfReader")),
        KeyBinding::new(equals, ZoomIn, Some("PdfReader")),
        KeyBinding::new(minus, ZoomOut, Some("PdfReader")),
        KeyBinding::new(zero, ActualSize, Some("PdfReader")),
    ]);
}

/// The name of SynckHub PDF at SynckHub, and the start of the links that bring a sign-in back.
const CLIENT: &str = "synckhub-pdf";

fn main() -> Result<()> {
    shell::agent::serve_if_asked(|folder, input, output| {
        agent_tools::Tools::open(folder)?.serve(input, output)
    });
    #[cfg(debug_assertions)]
    let ax_profile = shell::accessibility::fixture::profile()?;
    #[cfg(not(debug_assertions))]
    let ax_profile: Option<PathBuf> = None;
    #[cfg(debug_assertions)]
    if let Some(profile) = &ax_profile
        && std::env::var_os("SHELL_AX_SMOKE").is_some()
    {
        let profile = profile.clone();
        gpui_kit::application().run(move |cx| shell::accessibility::fixture::open(cx, profile));
        return Ok(());
    }
    #[cfg(all(target_os = "macos", feature = "layout-capture"))]
    let capture = std::env::var_os("PDF_LAYOUT_CAPTURE").map(PathBuf::from);
    #[cfg(all(target_os = "macos", feature = "layout-capture"))]
    let benchmark = std::env::var_os("PDF_BENCH").is_some();
    #[cfg(all(target_os = "macos", feature = "layout-capture"))]
    let foreground = capture.is_none() && !benchmark;
    #[cfg(not(all(target_os = "macos", feature = "layout-capture")))]
    let foreground = {
        if std::env::var_os("PDF_LAYOUT_CAPTURE").is_some() {
            return Err(std::io::Error::other(tr("pdf-capture-unavailable").to_string()).into());
        }
        true
    };
    let foreground = foreground && ax_profile.is_none();
    #[cfg(target_os = "macos")]
    shell::app::register_font_smoothing_default();
    let directory = if ax_profile.is_some() {
        ax_profile.clone()
    } else if foreground {
        Some(
            shell::fs::data_directory("SynckHub PDF")
                .ok_or_else(|| std::io::Error::other(tr("missing-data-directory").to_string()))?,
        )
    } else {
        None
    };
    let (send_request, requests) = async_channel::unbounded();
    let paths: Vec<_> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    #[cfg(target_os = "windows")]
    if let Some(directory) = directory.as_ref().filter(|_| foreground) {
        // The installer runs `pdf-reader.exe --close`.
        let request = if paths == [PathBuf::from("--close")] {
            Request::Close
        } else {
            Request::Open(paths)
        };
        if shell::instance::hand_over(directory, request, &send_request) {
            return Ok(());
        }
        shell::instance::mark_running("SynckHub PDF");
    }
    #[cfg(not(target_os = "windows"))]
    send_request
        .try_send(Request::Open(paths))
        .expect("queue command-line paths");
    let app = gpui_kit::application().with_assets(Assets);
    app.on_open_urls(move |urls| {
        let paths: Vec<_> = urls
            .iter()
            .filter_map(|url| {
                let is_link = url
                    .split_once(':')
                    .is_some_and(|(scheme, _)| scheme == CLIENT);
                let link = || is_link.then(|| PathBuf::from(url));
                shell::app::file_url_path(url).or_else(link)
            })
            .collect();
        if !paths.is_empty() {
            let _ = send_request.try_send(Request::Open(paths));
        }
    });
    app.run(move |cx| {
        if !foreground {
            cx.set_activation_policy(ActivationPolicy::Accessory);
        }
        gpui_kit::init(cx);
        if foreground {
            shell::agent::Assistants::go_live(cx);
            if let Some(directory) = &directory {
                Account::go_live(CLIENT, tr("app-name"), directory, cx);
            }
        }
        Workspace::bind_form_keys(cx);
        shell::app::register_interface_fonts(cx).expect("register interface fonts");
        if let Some(directory) = &directory {
            settings::initialize(directory, cx);
        } else {
            let interface = Interface {
                appearance: if std::env::var("PDF_CAPTURE_THEME").as_deref() == Ok("dark") {
                    shell::settings::Appearance::Dark
                } else {
                    shell::settings::Appearance::Light
                },
                author: tr("capture-signer").to_string(),
                ..settings::interface()
            };
            interface.apply(cx.window_appearance(), cx);
        }
        let (new_tab, open, close, quit) = if cfg!(target_os = "macos") {
            ("cmd-t", "cmd-o", "cmd-w", "cmd-q")
        } else {
            ("ctrl-t", "ctrl-o", "ctrl-w", "alt-f4")
        };
        cx.bind_keys([
            KeyBinding::new(new_tab, NewTab, Some("PdfReader")),
            KeyBinding::new(open, OpenFile, Some("PdfReader")),
            KeyBinding::new(close, CloseTab, Some("PdfReader")),
            KeyBinding::new("ctrl-tab", NextTab, Some("PdfReader")),
            KeyBinding::new("ctrl-shift-tab", PreviousTab, Some("PdfReader")),
            KeyBinding::new(quit, Quit, None),
        ]);
        bind_zoom_keys(cx);
        let (save, save_as, undo, redo) = if cfg!(target_os = "macos") {
            ("cmd-s", "cmd-shift-s", "cmd-z", "cmd-shift-z")
        } else {
            ("ctrl-s", "ctrl-shift-s", "ctrl-z", "ctrl-y")
        };
        cx.bind_keys([
            KeyBinding::new(save, Save, Some("PdfReader")),
            KeyBinding::new(save_as, SaveAs, Some("PdfReader")),
            KeyBinding::new(undo, Undo, Some("PdfReader")),
            KeyBinding::new(redo, Redo, Some("PdfReader")),
        ]);
        let (settings, folder, print, palette, quick, back, forward, ribbon, explorer) =
            if cfg!(target_os = "macos") {
                (
                    "cmd-,",
                    "cmd-shift-o",
                    "cmd-p",
                    "cmd-shift-p",
                    "cmd-alt-p",
                    "cmd-alt-left",
                    "cmd-alt-right",
                    "cmd-alt-r",
                    "cmd-shift-e",
                )
            } else {
                (
                    "ctrl-,",
                    "ctrl-shift-o",
                    "ctrl-p",
                    "ctrl-shift-p",
                    "ctrl-alt-p",
                    "ctrl-alt-left",
                    "ctrl-alt-right",
                    "ctrl-f1",
                    "ctrl-shift-e",
                )
            };
        cx.bind_keys([
            KeyBinding::new(settings, ShowSettings, Some("PdfReader")),
            KeyBinding::new(folder, OpenFolder, Some("PdfReader")),
            KeyBinding::new(print, Print, Some("PdfReader")),
            KeyBinding::new(palette, CommandPalette, Some("PdfReader")),
            KeyBinding::new(quick, QuickOpen, Some("PdfReader")),
            KeyBinding::new(back, Back, Some("PdfReader")),
            KeyBinding::new(forward, Forward, Some("PdfReader")),
            KeyBinding::new(ribbon, ToggleRibbon, Some("PdfReader")),
            KeyBinding::new(explorer, ShowExplorer, Some("PdfReader")),
        ]);
        let (find, files, next, previous, copy, select_all, page, back_jump, forward_jump) =
            if cfg!(target_os = "macos") {
                (
                    "cmd-f",
                    "cmd-shift-f",
                    "cmd-g",
                    "cmd-shift-g",
                    "cmd-c",
                    "cmd-a",
                    "cmd-l",
                    "cmd-[",
                    "cmd-]",
                )
            } else {
                (
                    "ctrl-f",
                    "ctrl-shift-f",
                    "ctrl-g",
                    "ctrl-shift-g",
                    "ctrl-c",
                    "ctrl-a",
                    "ctrl-l",
                    "ctrl-[",
                    "ctrl-]",
                )
            };
        cx.bind_keys([
            KeyBinding::new(find, FindText, Some("PdfReader")),
            KeyBinding::new(files, SearchFiles, Some("PdfReader")),
            KeyBinding::new(next, NextMatch, Some("PdfReader")),
            KeyBinding::new(previous, PreviousMatch, Some("PdfReader")),
            KeyBinding::new(copy, CopyPdfText, Some("PdfReader")),
            KeyBinding::new(select_all, SelectAllPdfText, Some("PdfReader")),
            KeyBinding::new(page, GoToPage, Some("PdfReader")),
            KeyBinding::new(back_jump, Back, Some("PdfReader")),
            KeyBinding::new(forward_jump, Forward, Some("PdfReader")),
        ]);
        install_menus(tr("undo-pdf"), tr("redo-pdf"), cx);
        let window_size = metrics::WINDOW;
        #[cfg(all(target_os = "macos", feature = "layout-capture"))]
        let window_size = if foreground {
            window_size
        } else {
            size(px(1440.), px(840.))
        };
        let bounds = Bounds::centered(None, window_size, cx);
        #[cfg(all(target_os = "macos", feature = "layout-capture"))]
        let open_started = std::rc::Rc::new(std::cell::Cell::new(None));
        let queued = requests.clone();
        #[cfg(all(target_os = "macos", feature = "layout-capture"))]
        let started = open_started.clone();
        #[cfg(all(target_os = "macos", feature = "layout-capture"))]
        let staged = capture.is_some();
        let opened = gpui_kit::open_window(
            WindowOptions {
                focus: foreground,
                show: foreground || ax_profile.is_some(),
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(metrics::WINDOW_MIN),
                titlebar: Some(TitlebarOptions {
                    title: Some(tr("app-name")),
                    appears_transparent: true,
                    traffic_light_position: Some(metrics::TRAFFIC_LIGHT_POSITION),
                }),
                ..WindowOptions::default()
            },
            cx,
            move |window, cx| {
                if foreground {
                    settings::SettingsFile::observe_appearance(window).detach();
                }
                cx.new(|cx| {
                    let mut workspace = Workspace::new(window, cx);
                    let is_installed =
                        foreground && shell::restart::Installation::running().is_some();
                    if let Some(directory) = &directory
                        && is_installed
                    {
                        let shared = shell::fs::shared_directory();
                        statistics::start("pdf", &RELEASE, directory, shared, |_| Vec::new(), cx);
                    }
                    if let Some(directory) = directory {
                        workspace.restore_workspace(directory, window, cx);
                    }
                    if is_installed {
                        updates::start(RELEASE, cx);
                        workspace.watch_releases(window, cx);
                    }
                    #[cfg(all(target_os = "macos", feature = "layout-capture"))]
                    started.set(Some(std::time::Instant::now()));
                    while let Ok(Request::Open(paths)) = queued.try_recv() {
                        #[cfg(all(target_os = "macos", feature = "layout-capture"))]
                        if staged && !benchmark {
                            for path in paths {
                                match path.is_dir() {
                                    true => workspace.queue_open([path], cx),
                                    false => workspace.open_path(path, cx),
                                }
                            }
                            continue;
                        }
                        workspace.queue_open(Account::without_links(paths, cx), cx);
                    }
                    #[cfg(all(target_os = "macos", feature = "layout-capture"))]
                    if staged && !benchmark {
                        workspace.stage_capture(window, cx);
                    }
                    workspace.restore_drafts(window, cx);
                    Workspace::attach_window_close(window, cx);
                    workspace
                })
            },
        );
        cx.spawn(async move |cx| {
            let (window, workspace) = opened.await.expect("open the reader window");
            cx.update(|cx| {
                #[cfg(debug_assertions)]
                if let Some(profile) = ax_profile {
                    if std::env::var_os("SHELL_AX_PICKER").is_some() {
                        let _ = window.update(cx, |_, window, _| {
                            window.on_next_frame(|window, cx| {
                                window.dispatch_action(Box::new(workspace::CommandPalette), cx);
                            });
                        });
                    }
                    shell::accessibility::fixture::dump_tree(window, profile, cx);
                }
                #[cfg(all(target_os = "macos", feature = "layout-capture"))]
                if let Some(path) = capture {
                    capture::start(path, window, workspace.clone(), cx);
                }
                #[cfg(all(target_os = "macos", feature = "layout-capture"))]
                if benchmark {
                    capture::benchmark(window, workspace.clone(), open_started.get().unwrap(), cx);
                }
                let workspace = workspace.downgrade();
                let quitting = workspace.clone();
                cx.on_action(move |_: &Quit, cx| {
                    let quitting = quitting.clone();
                    // The window that the key or the menu went to is in use until then.
                    cx.defer(move |cx| {
                        let _ = window.update(cx, |_, window, cx| {
                            quitting.update(cx, |workspace, cx| workspace.quit(window, cx))
                        });
                    });
                });
                #[cfg(target_os = "macos")]
                if foreground {
                    let quitting = workspace.clone();
                    shell::app::before_the_system_quits(cx, move |cx| {
                        let may_quit = window.update(cx, |_, window, cx| {
                            quitting.update(cx, |workspace, cx| workspace.may_quit(window, cx))
                        });
                        // Without a window there is nothing left to save.
                        may_quit.ok().and_then(Result::ok).unwrap_or(true)
                    });
                }
                cx.spawn(async move |cx| {
                    while let Ok(request) = requests.recv().await {
                        let opened = cx.update_window(window, |_, window, cx| {
                            workspace.update(cx, |workspace, cx| {
                                if foreground {
                                    window.activate_window();
                                }
                                match request {
                                    Request::Open(paths) => {
                                        workspace.queue_open(Account::without_links(paths, cx), cx);
                                    }
                                    #[cfg(target_os = "windows")]
                                    Request::Close => {
                                        updates::discard(cx);
                                        workspace.quit(window, cx);
                                    }
                                }
                            })
                        });
                        if opened.is_err() {
                            break;
                        }
                    }
                })
                .detach();
                cx.on_window_closed(|cx, _| {
                    if cx.windows().is_empty() {
                        cx.quit();
                    }
                })
                .detach();
                if foreground {
                    cx.activate(true);
                }
            });
        })
        .detach();
    });
    Ok(())
}
