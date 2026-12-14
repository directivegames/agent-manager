//! agent-manager: Finds and shows the session transcripts of Claude Code and other coding agents.

// A release build is a GUI program: no console window on Windows. Output
// still reaches a pipe or file the caller redirects, as for `--version`.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod cleanup;
mod confirm;

use agent_manager_core::settings::Settings;
use gpui_kit::*;

/// Agent Manager as the updater knows it (`app-spec.rs`, shared with `cargo
/// xtask dist`).
pub const SPEC: dg_update::AppSpec = include!("../../../app-spec.rs");

const USAGE: &str = "Usage: agent-manager [options]

Opens Agent Manager.

  -V, --version  print the version
  --update       install the latest release, if newer, and exit
  -h, --help     print this help

AGENT_MANAGER_HOME names the folder for settings instead of the default.";

fn main() {
    if let Some(arg) = std::env::args().nth(1) {
        if arg.starts_with('-') {
            attach_console();
        }
        match arg.as_str() {
            "-V" | "--version" => {
                println!("agent-manager {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--update" => {
                if let Err(err) = dg_update::update_cli(&SPEC) {
                    eprintln!("agent-manager: {err}");
                    std::process::exit(1);
                }
                return;
            }
            "-h" | "--help" => {
                println!("{USAGE}");
                return;
            }
            other => {
                eprintln!("agent-manager: unknown option {other}\n\n{USAGE}");
                std::process::exit(2);
            }
        }
    }
    gpui_kit::application()
        .with_assets(AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            app::bind_keys(cx);
            // The themes, and the user's pick, which dg-ui keeps in theme.json.
            dg_ui::theme::init(
                agent_manager_core::data_dir().join(dg_ui::theme::FILE),
                || None,
                cx,
            );
            // The UI size (Ctrl or Cmd with plus, minus and zero), which
            // dg-ui keeps in zoom.json.
            dg_ui::zoom::init(
                agent_manager_core::data_dir().join(dg_ui::zoom::FILE),
                || None,
                cx,
            );
            add_menu(cx);
            let settings = Settings::load(&Settings::default_file());
            let options = WindowOptions {
                window_bounds: Some(app::window_bounds(&settings, cx)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Agent Manager".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            // GPUI Kit opens the window in a task; a failure is logged.
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| app::MainView::new(settings, window, cx))
            })
            .detach_and_log_err(cx);
        });
}

actions!(agent_manager, [Quit]);

// The icons the app uses beyond GPUI Kit's defaults. An icon that is in
// neither set draws blank.
gpui_kit::assets::icon_assets!(
    ExtraIcons,
    [
        BrushCleaning,
        ClockArrowDown,
        ClockArrowUp,
        Copy,
        CopyCheck,
        CornerDownRight,
        GitBranch,
        GitFork,
        IterationCw,
        Link,
        RefreshCw,
        Wrench
    ]
);

/// Icons the app draws itself: the folder in the tree, filled, as in the
/// other apps, and each agent's own mark (see `assets/agents/LICENSE.txt`).
const OWN_ICONS: &[(&str, &[u8])] = &[
    (
        "icons/folder-solid.svg",
        include_bytes!("../assets/icons/folder-solid.svg"),
    ),
    (
        "agents/claude.svg",
        include_bytes!("../assets/agents/claude.svg"),
    ),
    (
        "agents/codex.svg",
        include_bytes!("../assets/agents/codex.svg"),
    ),
    (
        "agents/cursor.svg",
        include_bytes!("../assets/agents/cursor.svg"),
    ),
    (
        "agents/gemini.svg",
        include_bytes!("../assets/agents/gemini.svg"),
    ),
    (
        "agents/antigravity.svg",
        include_bytes!("../assets/agents/antigravity.svg"),
    ),
];

/// GPUI Kit's default icons, [`ExtraIcons`] and [`OWN_ICONS`].
struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<std::borrow::Cow<'static, [u8]>>> {
        if let Some((_, bytes)) = OWN_ICONS.iter().find(|(name, _)| *name == path) {
            return Ok(Some(std::borrow::Cow::Borrowed(bytes)));
        }
        if let Some(bytes) = ExtraIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(ExtraIcons.list(path)?);
        paths.extend(
            OWN_ICONS
                .iter()
                .filter(|(name, _)| name.starts_with(path))
                .map(|(name, _)| SharedString::from(*name)),
        );
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

/// The app menu, on macOS: Check for Updates… and Quit (Command+Q). Windows
/// has no app menu; the status bar's button checks, and closing the window
/// quits.
fn add_menu(cx: &mut App) {
    if !cfg!(target_os = "macos") {
        return;
    }
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
    cx.set_menus([Menu {
        name: "Agent Manager".into(),
        items: vec![
            MenuItem::action("Check for Updates…", dg_ui::update::CheckForUpdates),
            MenuItem::separator(),
            MenuItem::action("Quit Agent Manager", Quit),
        ],
        disabled: false,
    }]);
}

/// Release builds have no console of their own. In a command-line mode,
/// write to the console of the terminal that started the program, if any
/// (output that is redirected to a file or pipe is left alone).
fn attach_console() {
    #[cfg(all(windows, not(debug_assertions)))]
    {
        unsafe extern "system" {
            fn GetStdHandle(which: u32) -> isize;
            fn AttachConsole(process: u32) -> i32;
        }
        const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
        const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
        // SAFETY: plain Win32 calls with constant arguments.
        unsafe {
            let handle = GetStdHandle(STD_OUTPUT_HANDLE);
            if handle == 0 || handle == -1 {
                AttachConsole(ATTACH_PARENT_PROCESS);
            }
        }
    }
}
