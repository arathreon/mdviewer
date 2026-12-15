//! Opening Markdown files from File Explorer (the "file association"): the decisions.
//!
//! mdviewer asks the user one time, with a bar at the top of the page, whether it should
//! open Markdown files. The answer is saved in `settings.ini` ([`FileAssociation`]), and
//! then mdviewer never asks again. `mdviewer --register` and `mdviewer --unregister` change
//! the decision later. The registry work is in `platform` (on Windows, only keys below
//! `HKEY_CURRENT_USER`, so no administrator rights are necessary).
//!
//! The rules:
//! - Only release builds ask, and only release builds update a registration. Thus,
//!   `cargo run` and the tests never show the question, and a debug build never moves the
//!   registration to `target\debug`.
//! - A program cannot make itself the default program on Windows; the user selects it in
//!   the Windows settings. "Yes" registers mdviewer and then opens that page.
//! - The program is a zip file, so the user can move its folder. If the user said yes and
//!   the registration names another path, mdviewer updates its own keys at the start.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

use crate::platform;
use crate::settings::FileAssociation;

/// The command line option that registers mdviewer.
pub const REGISTER: &str = "--register";

/// The command line option that removes the registration.
pub const UNREGISTER: &str = "--unregister";

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    /// Show a file in the window, or the start page if no file is given.
    Show(Option<PathBuf>),
    /// Register mdviewer for Markdown files (`--register`).
    Register,
    /// Remove the registration (`--unregister`).
    Unregister,
}

/// Reads the command line (without the program name). Only the first argument counts, as
/// before. A file with the name `--register` can still be opened as `.\--register`.
pub fn parse_command(args: &[OsString]) -> Command {
    match args.first() {
        Some(arg) if arg == REGISTER => Command::Register,
        Some(arg) if arg == UNREGISTER => Command::Unregister,
        Some(arg) => Command::Show(Some(PathBuf::from(arg))),
        None => Command::Show(None),
    }
}

/// Whether the page shows the question bar: only in a release build, and only if the
/// user has not answered yet.
pub fn should_ask(setting: FileAssociation, release_build: bool) -> bool {
    release_build && setting == FileAssociation::Ask
}

/// Whether the registration must get the path of this program again: the user said yes,
/// mdviewer is registered, but for another path (the folder was moved, or a new version
/// is in another folder). Only release builds do this.
///
/// `registered` is the program in the registration (`None`: not registered). A missing
/// registration is not made again: the user can have removed it on purpose.
pub fn needs_new_path(
    setting: FileAssociation,
    release_build: bool,
    registered: Option<&Path>,
    current: &Path,
) -> bool {
    release_build
        && setting == FileAssociation::Yes
        && registered.is_some_and(|registered| {
            !platform::same_name(registered.as_os_str(), current.as_os_str())
        })
}

/// The path of this program, as the registration names it (without a `\\?\` prefix).
pub fn current_program() -> io::Result<PathBuf> {
    std::env::current_exe().map(platform::normal_form)
}

/// The message after `--register` or "Yes": what the user must do now.
pub const REGISTERED_TEXT: &str = "mdviewer is registered for Markdown files.\n\n\
    Windows lets only you choose the default program. In the Windows settings that open \
    now, select mdviewer for .md files. You can also right-click a .md file and use \
    \"Open with\".";

/// The message after `--unregister`.
pub const UNREGISTERED_TEXT: &str = "The registration of mdviewer for Markdown files is \
    removed. mdviewer does not ask again.";

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn the_command_line_gives_a_file_or_an_option() {
        assert_eq!(parse_command(&args(&[])), Command::Show(None));
        assert_eq!(
            parse_command(&args(&[r"D:\Notes\a.md"])),
            Command::Show(Some(PathBuf::from(r"D:\Notes\a.md")))
        );
        assert_eq!(parse_command(&args(&["--register"])), Command::Register);
        assert_eq!(parse_command(&args(&["--unregister"])), Command::Unregister);
        // Only the first argument counts, as for files.
        assert_eq!(
            parse_command(&args(&["--register", "a.md"])),
            Command::Register
        );
        // The options are exact; other text is a file name.
        for other in ["--Register", "-register", "/register", r".\--register"] {
            assert_eq!(
                parse_command(&args(&[other])),
                Command::Show(Some(PathBuf::from(other))),
                "{other}"
            );
        }
    }

    #[test]
    fn only_a_release_build_asks_and_only_before_an_answer() {
        assert!(should_ask(FileAssociation::Ask, true));
        assert!(!should_ask(FileAssociation::Ask, false));
        for answered in [FileAssociation::Yes, FileAssociation::No] {
            assert!(!should_ask(answered, true));
            assert!(!should_ask(answered, false));
        }
    }

    #[test]
    fn a_moved_program_updates_only_its_own_registration() {
        let current = Path::new(r"D:\Tools\mdviewer-0.2.0\mdviewer.exe");
        let old = Path::new(r"C:\Users\Example\Downloads\mdviewer-0.1.0\mdviewer.exe");
        let yes = FileAssociation::Yes;
        assert!(needs_new_path(yes, true, Some(old), current));
        // The same path, also with other letter case: nothing to do.
        assert!(!needs_new_path(yes, true, Some(current), current));
        let other_case = Path::new(r"d:\tools\MDVIEWER-0.2.0\mdviewer.EXE");
        assert!(!needs_new_path(yes, true, Some(other_case), current));
        // Not registered (perhaps removed by the user): not made again.
        assert!(!needs_new_path(yes, true, None, current));
        // No "yes", or a debug build: never.
        assert!(!needs_new_path(
            FileAssociation::Ask,
            true,
            Some(old),
            current
        ));
        assert!(!needs_new_path(
            FileAssociation::No,
            true,
            Some(old),
            current
        ));
        assert!(!needs_new_path(yes, false, Some(old), current));
    }
}
