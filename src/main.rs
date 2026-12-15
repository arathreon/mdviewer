//! The `mdviewer` program: `mdviewer [file.md]`, `mdviewer --register` or
//! `mdviewer --unregister`.
//!
//! It starts the log, reads the settings, makes the first page and opens the window.
//! The two options register mdviewer for Markdown files or remove the registration
//! (see `file_association.rs`), show the result in a message box and stop.
//! All other code is in the library (`src/lib.rs`), so that tests can use it.

// Release builds are window programs without a console. Debug builds keep the
// console, so that `cargo run` shows errors directly.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::{Path, PathBuf};
use std::time::Instant;

use mdviewer::dialect::choices::FolderChoices;
use mdviewer::file_association::{self, Command};
use mdviewer::page::{APP_NAME, Page};
use mdviewer::settings::{FileAssociation, Settings};
use mdviewer::{embed, paths, platform, viewer};

/// Release builds ask the question and update a moved registration; debug builds
/// (`cargo run`, tests) never do (see `file_association.rs`).
const RELEASE_BUILD: bool = !cfg!(debug_assertions);

fn main() {
    let started = Instant::now();
    let log_file = mdviewer::logging::init();
    if cfg!(debug_assertions) {
        match &log_file {
            Some(path) => eprintln!("log file: {}", path.display()),
            None => eprintln!("logging is off or not available"),
        }
    }

    let args: Vec<_> = std::env::args_os().skip(1).collect();
    log::info!(
        "mdviewer {} started, args: {args:?}",
        env!("CARGO_PKG_VERSION")
    );

    let settings_path = paths::settings_file_from_env();
    let mut settings = settings_path
        .as_deref()
        .map(Settings::load)
        .unwrap_or_default();
    log::debug!("settings: {settings:?}");

    let file = match file_association::parse_command(&args) {
        Command::Register => {
            std::process::exit(register(&mut settings, settings_path.as_deref()));
        }
        Command::Unregister => {
            std::process::exit(unregister(&mut settings, settings_path.as_deref()));
        }
        Command::Show(file) => file,
    };
    follow_moved_program(settings.file_association);

    // The dialect that the user chose for each folder ("Dialect" in the toolbar).
    let dialects_path = paths::dialects_file_from_env();
    let dialects = dialects_path
        .as_deref()
        .map(FolderChoices::load)
        .unwrap_or_default();
    log::debug!("dialect choices for {} folders", dialects.len());

    let page = match file {
        Some(path) => Page::from_file(&path, &dialects, embed::Limits::of(&settings)),
        None => {
            log::warn!("no file given");
            Page::message(
                APP_NAME,
                "No file",
                "Click \"Open…\" at the top right or press Ctrl+O to open a Markdown file.\n\
                 You can also open .md files with mdviewer from File Explorer.",
            )
        }
    };

    let ask_file_association =
        file_association::should_ask(settings.file_association, RELEASE_BUILD);
    if let Err(error) = viewer::run(
        page,
        viewer::Saved {
            settings,
            settings_path,
            dialects,
            dialects_path,
            ask_file_association,
        },
        started,
    ) {
        // For example, the WebView2 Runtime is not installed.
        log::error!("cannot show the window: {error}");
        std::process::exit(1);
    }

    log::info!("mdviewer finished");
}

/// `mdviewer --register`: registers this program for Markdown files, saves "yes", shows
/// what the user must do now, then opens the Windows page for the default program.
/// Gives the exit code.
fn register(settings: &mut Settings, settings_path: Option<&Path>) -> i32 {
    let result = file_association::current_program()
        .and_then(|exe| platform::register_markdown_files(&exe).map(|()| exe));
    match result {
        Ok(exe) => {
            log::info!("registered for Markdown files: {}", exe.display());
            save_answer(settings, FileAssociation::Yes, settings_path);
            platform::show_message(APP_NAME, file_association::REGISTERED_TEXT, false);
            if let Err(error) = platform::choose_default_program() {
                log::warn!("{error}");
            }
            0
        }
        Err(error) => {
            log::error!("cannot register for Markdown files: {error}");
            platform::show_message(
                APP_NAME,
                &format!("Cannot register mdviewer for Markdown files: {error}"),
                true,
            );
            1
        }
    }
}

/// `mdviewer --unregister`: removes the registration (also of a moved program), saves
/// "no" so that mdviewer does not ask again, and shows the result. Gives the exit code.
fn unregister(settings: &mut Settings, settings_path: Option<&Path>) -> i32 {
    // Without the own path, the registered program is still found and removed.
    let exe = file_association::current_program().unwrap_or_else(|_| PathBuf::from("mdviewer.exe"));
    match platform::unregister_markdown_files(&exe) {
        Ok(()) => {
            log::info!("registration for Markdown files removed");
            save_answer(settings, FileAssociation::No, settings_path);
            platform::show_message(APP_NAME, file_association::UNREGISTERED_TEXT, false);
            0
        }
        Err(error) => {
            log::error!("cannot remove the registration for Markdown files: {error}");
            platform::show_message(
                APP_NAME,
                &format!("Cannot remove the registration of mdviewer: {error}"),
                true,
            );
            1
        }
    }
}

/// Saves the answer to the question in the settings file. Errors go to the log only:
/// the registration itself is already done.
fn save_answer(settings: &mut Settings, answer: FileAssociation, settings_path: Option<&Path>) {
    settings.file_association = answer;
    if let Some(path) = settings_path
        && let Err(error) = settings.save(path)
    {
        log::warn!("cannot save {}: {error}", path.display());
    }
}

/// If the user said yes and the registration names another path (the folder was moved,
/// or a new version is in another folder), registers this path. Only release builds;
/// in all other cases, the registry is not read.
fn follow_moved_program(setting: FileAssociation) {
    if !RELEASE_BUILD || setting != FileAssociation::Yes {
        return;
    }
    let Ok(exe) = file_association::current_program() else {
        return;
    };
    let registered = platform::registered_program();
    if file_association::needs_new_path(setting, RELEASE_BUILD, registered.as_deref(), &exe) {
        match platform::register_markdown_files(&exe) {
            Ok(()) => log::info!(
                "registration moved from {} to {}",
                registered.unwrap_or_default().display(),
                exe.display()
            ),
            Err(error) => log::warn!("cannot update the registration: {error}"),
        }
    }
}
