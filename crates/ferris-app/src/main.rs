//! ferris-git desktop app entry point.

mod about_window;
mod accounts;
mod actions;
mod assets;
mod blame_view;
mod clone_dialog;
mod command_log;
mod commit_form;
mod commit_menu;
mod confirm;
mod controls;
mod custom_actions;
mod details;
mod diff_view;
mod discarded;
mod external;
mod file_history;
mod file_menu;
mod file_status;
mod fonts;
mod format;
mod graph;
mod highlight;
mod issue_links;
mod job_progress;
mod logs;
mod merge_view;
mod op_banner;
mod op_dialog;
mod rebase_dialog;
mod repo_browser;
mod repo_scan;
mod repo_settings;
mod repo_view;
mod resolve;
mod search_view;
mod settings;
mod settings_window;
mod side_menu;
mod sidebar;
mod sign_in;
#[cfg(feature = "snapshot")]
mod snapshot;
mod ssh_keys;
mod state;
#[allow(dead_code)] // State-tag and diff tokens are used from M1-18/19.
mod theme;
mod toolbar;
mod virtual_list;
mod workspace;

use gpui_kit::*;

fn main() {
    // Started by git or ssh as the askpass program: forward the prompt to
    // the running app and print its answer, without opening a window.
    if std::env::var_os(ferris_service::askpass::MODE_VAR).is_some() {
        let prompt = std::env::args().nth(1).unwrap_or_default();
        std::process::exit(ferris_service::askpass::run_client(&prompt));
    }
    logs::init();
    tracing::info!("ferris-git {} starting", env!("CARGO_PKG_VERSION"));
    // Folders dropped on the Dock icon arrive as file URLs, before or after
    // launch. (The bundle's Info.plist must list folders as a document type.)
    let (dock_tx, dock_rx) = std::sync::mpsc::channel::<Vec<String>>();
    let app = application().with_assets(assets::AppAssets);
    app.on_open_urls(move |urls| {
        dock_tx.send(urls).ok();
    });
    app.run(move |cx| {
        gpui_kit::init(cx);
        settings::init(cx);
        actions::bind_keys(cx);
        cx.set_menus(actions::menus(&settings::get(cx).custom_actions));
        cx.observe_global::<settings::Settings>(|cx| {
            cx.set_menus(actions::menus(&settings::get(cx).custom_actions))
        })
        .detach();
        if let Err(err) = fonts::load(cx) {
            eprintln!("failed to load bundled fonts: {err:#}");
        }
        let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("ferris-git".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(14.), px(14.))),
            }),
            ..Default::default()
        };
        // Repository paths on the command line open after the saved tabs.
        let paths: Vec<std::path::PathBuf> = std::env::args_os()
            .skip(1)
            .map(std::path::PathBuf::from)
            .collect();
        let (window, workspace) = match open_window(options, cx, |_window, cx| {
            #[cfg(feature = "snapshot")]
            if !snapshot::settings_screen() {
                snapshot::schedule(_window);
            }
            cx.new(|cx| workspace::Workspace::new(paths, _window, cx))
        }) {
            Ok(opened) => opened,
            Err(err) => {
                eprintln!("failed to open window: {err:#}");
                cx.quit();
                return;
            }
        };
        let dock_rx = std::sync::Arc::new(std::sync::Mutex::new(dock_rx));
        cx.spawn(async move |cx| {
            loop {
                let rx = dock_rx.clone();
                // A blocking receive, so it waits on a background thread.
                let Ok(urls) = cx
                    .background_executor()
                    .spawn(async move { rx.lock().map_err(|_| ())?.recv().map_err(|_| ()) })
                    .await
                else {
                    break;
                };
                let opened = cx.update_window(window, |_, window, cx| {
                    for path in urls.iter().filter_map(|u| workspace::path_from_file_url(u)) {
                        workspace.update(cx, |ws, cx| ws.open_path(path, window, cx));
                    }
                    window.activate_window();
                });
                if opened.is_err() {
                    break;
                }
            }
        })
        .detach();
        #[cfg(feature = "snapshot")]
        if snapshot::settings_screen() {
            settings_window::open(cx);
        }
        // Snapshot runs stay in the background so they never take the keyboard.
        if !(cfg!(feature = "snapshot") && std::env::var_os("FERRIS_SNAPSHOT").is_some()) {
            cx.activate(true);
        }
    });
}
