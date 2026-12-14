#![cfg_attr(
    all(windows, feature = "gui", not(debug_assertions)),
    windows_subsystem = "windows"
)]

//! `gitrust-app` binary entrypoint.
//!
//! Launches the native GPUI 3-column desktop cockpit under the default `gui` feature, or runs
//! headless core diagnostics with `--no-default-features`.

use std::process::ExitCode;

use gitrust_app::workspace::model::RepoSummary;
use gitrust_core::platform::default_app_data_dir;
use gitrust_core::{
    PreferencesStore, RegistryHandle, active_locale, probe_git_executable, resolve_git_executable,
};

fn install_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info.location().map_or_else(
            || "unknown location".to_owned(),
            |loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()),
        );
        let payload = info
            .payload()
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| info.payload().downcast_ref::<String>().map(String::as_str))
            .unwrap_or("non-string panic payload");
        let backtrace = std::backtrace::Backtrace::force_capture();
        let report =
            format!("[GitRust panic] at {location}\n{payload}\n\nBacktrace:\n{backtrace}\n");
        let log_dir = default_app_data_dir();
        let _ = std::fs::create_dir_all(&log_dir);
        let _ = std::fs::write(log_dir.join("panic.log"), report);
        default_hook(info);
    }));
}

fn main() -> ExitCode {
    install_panic_hook();

    #[cfg(feature = "gui")]
    {
        match launch_gui() {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                let locale = active_locale();
                let user_msg = err.user_message(locale);
                let tech_msg = err.technical_detail();
                eprintln!("[GitRust] {user_msg}");
                eprintln!("[GitRust detail] {tech_msg}");
                let log_dir = default_app_data_dir();
                let _ = std::fs::create_dir_all(&log_dir);
                let _ = std::fs::write(
                    log_dir.join("startup-error.log"),
                    format!("[GitRust] {user_msg}\n[GitRust detail] {tech_msg}\n"),
                );
                ExitCode::FAILURE
            }
        }
    }

    #[cfg(not(feature = "gui"))]
    {
        match bootstrap_headless() {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                let locale = active_locale();
                let user_msg = err.user_message(locale);
                let tech_msg = err.technical_detail();
                eprintln!("[GitRust] {user_msg}");
                eprintln!("[GitRust detail] {tech_msg}");
                let log_dir = default_app_data_dir();
                let _ = std::fs::create_dir_all(&log_dir);
                let _ = std::fs::write(
                    log_dir.join("startup-error.log"),
                    format!("[GitRust] {user_msg}\n[GitRust detail] {tech_msg}\n"),
                );
                ExitCode::FAILURE
            }
        }
    }
}

#[cfg(feature = "gui")]
fn launch_gui() -> gitrust_core::CoreResult<()> {
    use gpui::{
        AppContext, Bounds, QuitMode, TitlebarOptions, WindowBounds, WindowOptions, px, size,
    };

    let data_dir = default_app_data_dir();
    let prefs_path = data_dir.join("preferences.toml");
    let db_path = data_dir.join("registry.db");

    let prefs_store = PreferencesStore::open(&prefs_path)?;
    let git_bin = resolve_git_executable(None);
    let _ = probe_git_executable(&git_bin);
    let registry = RegistryHandle::open(&db_path)?;
    let mut worktrees = registry.list_worktrees().unwrap_or_default();
    if worktrees.is_empty()
        && let Ok(cwd) = std::env::current_dir()
        && gitrust_core::add_local_repo(&registry, &cwd).is_ok()
    {
        worktrees = registry.list_worktrees().unwrap_or_default();
    }
    let initial_repos: Vec<RepoSummary> = worktrees
        .iter()
        .map(RepoSummary::from_worktree_record)
        .collect();

    let mut prefs_slot = Some(prefs_store);
    let mut registry_slot = Some(registry);
    let mut repos_slot = Some(initial_repos);

    gpui_platform::application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .with_assets(gitrust_app::components::ui_icons::EmbeddedSvgAssets)
        .run(move |cx| {
            gitrust_app::keymap::gpui_actions::register_keybindings(cx);
            gitrust_app::app_menu::install_app_menus(cx, active_locale());
            cx.on_action(|_: &gitrust_app::keymap::gpui_actions::Quit, cx| {
                cx.quit();
            });

            let bounds = Bounds::centered(None, size(px(1360.0), px(860.0)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("GitRust".into()),
                    appears_transparent: true,
                    traffic_light_position: if cfg!(target_os = "macos") {
                        Some(gpui::point(px(12.0), px(13.0)))
                    } else {
                        None
                    },
                }),
                window_min_size: Some(size(px(720.0), px(500.0))),
                ..WindowOptions::default()
            };

            let prefs_for_win = prefs_slot.take();
            let registry_for_win = registry_slot.take();
            let repos_for_win = repos_slot.take().unwrap_or_default();

            let opening = cx.open_window(options, move |window, cx| {
                let store = prefs_for_win.unwrap_or_else(|| {
                    PreferencesStore::open(default_app_data_dir().join("preferences.toml"))
                        .expect("reopen preferences")
                });
                let reg = registry_for_win.unwrap_or_else(|| {
                    RegistryHandle::open(default_app_data_dir().join("registry.db"))
                        .expect("reopen registry")
                });
                cx.new(|cx| {
                    gitrust_app::workspace::CockpitWorkspace::new(
                        store,
                        reg,
                        repos_for_win,
                        window,
                        cx,
                    )
                })
            });
            cx.spawn(async move |cx| {
                if let Err(err) = opening.await {
                    let log_dir = default_app_data_dir();
                    let _ = std::fs::create_dir_all(&log_dir);
                    let _ = std::fs::write(
                        log_dir.join("startup-error.log"),
                        format!("[GitRust] Failed to open window: {err}\n"),
                    );
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();

            cx.activate(true);
        });

    Ok(())
}

#[cfg(not(feature = "gui"))]
fn bootstrap_headless() -> gitrust_core::CoreResult<()> {
    use gitrust_core::{CoreRuntime, Locale};

    let data_dir = default_app_data_dir();
    let prefs_path = data_dir.join("preferences.toml");
    let db_path = data_dir.join("registry.db");

    let prefs_store = PreferencesStore::open(&prefs_path)?;
    let locale = active_locale();

    let git_bin = resolve_git_executable(None);
    let probe = probe_git_executable(&git_bin)?;
    let registry = RegistryHandle::open(&db_path)?;
    let worktrees = registry.list_worktrees()?;
    let repos: Vec<RepoSummary> = worktrees
        .iter()
        .map(RepoSummary::from_worktree_record)
        .collect();
    let mut runtime = CoreRuntime::with_defaults();

    match locale {
        Locale::Tr => {
            println!("GitRust (headless) başlatıldı.");
            println!(
                "  Dil        : {} ({})",
                locale.native_name(),
                locale.code()
            );
            println!(
                "  Git        : {} ({})",
                probe.version.tuple,
                probe.executable.display()
            );
            println!("  Kayıtlar   : {} çalışma ağacı", repos.len());
        }
        Locale::En => {
            println!("GitRust (headless) initialized.");
            println!(
                "  Locale     : {} ({})",
                locale.native_name(),
                locale.code()
            );
            println!(
                "  Git        : {} ({})",
                probe.version.tuple,
                probe.executable.display()
            );
            println!("  Registry   : {} worktrees", repos.len());
        }
    }

    prefs_store.flush()?;
    runtime.shutdown();
    Ok(())
}
