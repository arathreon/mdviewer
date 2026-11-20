//! Registers mdviewer for Markdown files in the Windows registry, and removes the
//! registration. The decisions (when, and for which program) are in
//! `file_association.rs`; this file only writes and reads the keys.
//!
//! All keys are below `HKEY_CURRENT_USER\Software`, so no administrator rights are
//! necessary, and other users of the computer do not see a change:
//!
//! | Key (below `Software`) | Purpose |
//! |---|---|
//! | `Classes\mdviewer.md`, `...\shell\open\command` | The file type of mdviewer: `"<exe>" "%1"`. |
//! | `Classes\.md\OpenWithProgids`, value `mdviewer.md` (each extension) | mdviewer in "Open with". |
//! | `Classes\Applications\<exe name>` | The name "mdviewer" in "Open with", and the supported types. |
//! | `mdviewer\Capabilities` | The file types for Windows "Default apps". |
//! | `RegisteredApplications`, value `mdviewer` | Makes mdviewer appear in "Default apps". |
//!
//! Never changed: the default value of `Classes\.md` (it belongs to Windows and the other
//! programs) and the Windows choice of the user (`UserChoice`). Windows protects that
//! choice with a hash; only the user sets it, in the page that
//! [`choose_default_program`] opens.

use std::io;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegDeleteKeyW, RegDeleteTreeW,
    RegGetValueW, RegSetKeyValueW,
};
use windows::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify, ShellExecuteW};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR, w};

use crate::page::MARKDOWN_EXTENSIONS;

/// The registry root of the program: `HKEY_CURRENT_USER\Software`. The tests use a
/// temporary key below it instead.
const ROOT: &str = "Software";

/// The id of the Markdown file type of mdviewer (a "ProgID").
const PROG_ID: &str = "mdviewer.md";

/// The name of mdviewer in `RegisteredApplications` and in the "Default apps" link.
const APP: &str = "mdviewer";

/// The name that Windows shows for the program.
const FRIENDLY_NAME: &str = "mdviewer";

/// The name that Windows shows for the file type.
const TYPE_NAME: &str = "Markdown file";

/// The description in Windows "Default apps".
const DESCRIPTION: &str = "A fast, read-only Markdown viewer.";

/// The Windows settings page where the user selects mdviewer as the default program.
/// On older Windows versions, the parameter is ignored and the general page opens.
const DEFAULT_APPS_PAGE: &str = "ms-settings:defaultapps?registeredAppUser=mdviewer";

/// One registry value to write: the key (below `HKEY_CURRENT_USER`), the value name
/// (`None`: the default value of the key) and the text.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    /// The key, for example `Software\Classes\mdviewer.md`.
    key: String,
    /// The value name, or `None` for the default value of the key.
    name: Option<String>,
    /// The text (`REG_SZ`).
    value: String,
}

/// What the unregistration removes: whole keys with all their content, and single
/// values in keys that other programs share.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Owned {
    /// Keys that only mdviewer uses. They are deleted with all their content.
    keys: Vec<String>,
    /// (key, value name) in shared keys. Only the value is deleted.
    values: Vec<(String, String)>,
}

/// The command that Windows runs for a file: the program in quotes, then the file.
fn command_for(exe: &Path) -> String {
    format!("\"{}\" \"%1\"", exe.display())
}

/// The program in a command from [`command_for`], or `None` for another form.
fn program_of(command: &str) -> Option<PathBuf> {
    let rest = command.strip_prefix('"')?;
    let (program, _) = rest.split_once('"')?;
    (!program.is_empty()).then(|| PathBuf::from(program))
}

/// The file name of the program (`mdviewer.exe`), for the `Applications` key.
fn exe_name(exe: &Path) -> String {
    exe.file_name().map_or_else(
        || "mdviewer.exe".to_owned(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// All values of the registration of `exe`, below `root`.
fn entries(root: &str, exe: &Path) -> Vec<Entry> {
    let entry = |key: String, name: Option<&str>, value: &str| Entry {
        key,
        name: name.map(str::to_owned),
        value: value.to_owned(),
    };
    let command = command_for(exe);
    let prog_id = format!(r"{root}\Classes\{PROG_ID}");
    let application = format!(r"{root}\Classes\Applications\{}", exe_name(exe));
    let capabilities = format!(r"{root}\{APP}\Capabilities");
    let mut list = vec![
        entry(prog_id.clone(), None, TYPE_NAME),
        entry(
            format!(r"{prog_id}\shell\open"),
            Some("FriendlyAppName"),
            FRIENDLY_NAME,
        ),
        entry(format!(r"{prog_id}\shell\open\command"), None, &command),
        entry(application.clone(), Some("FriendlyAppName"), FRIENDLY_NAME),
        entry(format!(r"{application}\shell\open\command"), None, &command),
        entry(capabilities.clone(), Some("ApplicationName"), FRIENDLY_NAME),
        entry(
            capabilities.clone(),
            Some("ApplicationDescription"),
            DESCRIPTION,
        ),
    ];
    for extension in MARKDOWN_EXTENSIONS {
        list.push(entry(
            format!(r"{root}\Classes\.{extension}\OpenWithProgids"),
            Some(PROG_ID),
            "",
        ));
        list.push(entry(
            format!(r"{application}\SupportedTypes"),
            Some(&format!(".{extension}")),
            "",
        ));
        list.push(entry(
            format!(r"{capabilities}\FileAssociations"),
            Some(&format!(".{extension}")),
            PROG_ID,
        ));
    }
    // The path of the Capabilities key, relative to HKEY_CURRENT_USER.
    list.push(entry(
        format!(r"{root}\RegisteredApplications"),
        Some(APP),
        &capabilities,
    ));
    list
}

/// What the unregistration removes, below `root`. `exe_names` are the file names of
/// the programs whose `Applications` key is removed (the registered one and this one).
fn owned(root: &str, exe_names: &[String]) -> Owned {
    let mut keys = vec![
        format!(r"{root}\Classes\{PROG_ID}"),
        format!(r"{root}\{APP}"),
    ];
    for name in exe_names {
        let key = format!(r"{root}\Classes\Applications\{name}");
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    let mut values: Vec<(String, String)> = MARKDOWN_EXTENSIONS
        .iter()
        .map(|extension| {
            (
                format!(r"{root}\Classes\.{extension}\OpenWithProgids"),
                PROG_ID.to_owned(),
            )
        })
        .collect();
    values.push((format!(r"{root}\RegisteredApplications"), APP.to_owned()));
    Owned { keys, values }
}

/// An `io::Error` for a registry result, or `Ok` for success.
fn check(status: WIN32_ERROR) -> io::Result<()> {
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status.0 as i32))
    }
}

/// Like [`check`], but a missing key or value is also success (nothing to remove).
fn check_removed(status: WIN32_ERROR) -> io::Result<()> {
    if status == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        check(status)
    }
}

/// Writes one text value. Missing keys are made.
fn write(entry: &Entry) -> io::Result<()> {
    let key = HSTRING::from(entry.key.as_str());
    let name = entry.name.as_deref().map(HSTRING::from);
    let name = name
        .as_ref()
        .map_or(PCWSTR::null(), |name| PCWSTR(name.as_ptr()));
    // REG_SZ: UTF-16 with the closing zero; the size is in bytes.
    let data: Vec<u16> = entry.value.encode_utf16().chain([0]).collect();
    let bytes = u32::try_from(data.len() * 2).map_err(io::Error::other)?;
    // SAFETY: all strings and `data` live until the call returns.
    check(unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            name,
            REG_SZ.0,
            Some(data.as_ptr().cast()),
            bytes,
        )
    })
}

/// Reads a text value (`name` `None`: the default value), or `None` if it is missing.
fn read(key: &str, name: Option<&str>) -> Option<String> {
    let key = HSTRING::from(key);
    let name = name.map(HSTRING::from);
    let name = name
        .as_ref()
        .map_or(PCWSTR::null(), |name| PCWSTR(name.as_ptr()));
    let mut buffer = vec![0u16; 1024];
    let mut bytes = u32::try_from(buffer.len() * 2).ok()?;
    // SAFETY: the buffer has `bytes` bytes; all strings live until the call returns.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            name,
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&raw mut bytes),
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    // The size includes the closing zero.
    let length = (bytes as usize / 2).saturating_sub(1);
    Some(String::from_utf16_lossy(&buffer[..length]))
}

/// Deletes a key with all its subkeys and values. A missing key is no error.
fn delete_key(key: &str) -> io::Result<()> {
    let key = HSTRING::from(key);
    // SAFETY: the string lives until the calls return.
    unsafe {
        // RegDeleteTreeW removes the content; RegDeleteKeyW then removes the empty key.
        check_removed(RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr())))?;
        check_removed(RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr())))
    }
}

/// Deletes one value. A missing key or value is no error.
fn delete_value(key: &str, name: &str) -> io::Result<()> {
    let key = HSTRING::from(key);
    let name = HSTRING::from(name);
    // SAFETY: the strings live until the call returns.
    check_removed(unsafe {
        RegDeleteKeyValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(name.as_ptr()),
        )
    })
}

/// Writes the registration of `exe` below `root`.
fn register_in(root: &str, exe: &Path) -> io::Result<()> {
    entries(root, exe).iter().try_for_each(write)
}

/// The program of the registration below `root`, or `None` if it is not registered.
fn registered_in(root: &str) -> Option<PathBuf> {
    let command = read(
        &format!(r"{root}\Classes\{PROG_ID}\shell\open\command"),
        None,
    )?;
    program_of(&command)
}

/// Removes the registration below `root`. All items are tried, also after an error;
/// the first error is given.
fn unregister_in(root: &str, exe: &Path) -> io::Result<()> {
    let mut names = vec![exe_name(exe)];
    if let Some(registered) = registered_in(root) {
        names.push(exe_name(&registered));
    }
    let owned = owned(root, &names);
    let results = owned
        .keys
        .iter()
        .map(|key| delete_key(key))
        .chain(
            owned
                .values
                .iter()
                .map(|(key, name)| delete_value(key, name)),
        )
        .collect::<Vec<_>>();
    results.into_iter().collect()
}

/// Tells File Explorer that the file types changed, so that it shows them at once.
fn notify_explorer() {
    // SAFETY: SHCNE_ASSOCCHANGED takes no items.
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
}

/// Registers `exe` for Markdown files (see the top of this file).
pub fn register_markdown_files(exe: &Path) -> io::Result<()> {
    let result = register_in(ROOT, exe);
    notify_explorer();
    result
}

/// Removes the registration of mdviewer. `exe` is this program; the registered program
/// is read from the registry, so that a moved program is also removed.
pub fn unregister_markdown_files(exe: &Path) -> io::Result<()> {
    let result = unregister_in(ROOT, exe);
    notify_explorer();
    result
}

/// The program that is registered for Markdown files, or `None` if mdviewer is not
/// registered.
pub fn registered_program() -> Option<PathBuf> {
    registered_in(ROOT)
}

/// Opens the Windows settings page where the user selects the default program.
pub fn choose_default_program() -> Result<(), String> {
    let page = HSTRING::from(DEFAULT_APPS_PAGE);
    // SAFETY: all strings live until the call returns.
    let result = unsafe { ShellExecuteW(None, w!("open"), &page, None, None, SW_SHOWNORMAL) };
    // ShellExecute gives a value above 32 on success.
    if result.0 as isize > 32 {
        Ok(())
    } else {
        Err(format!(
            "cannot open the Windows settings: code {}",
            result.0 as isize
        ))
    }
}

/// Whether two names are the same for Windows (used by the tests).
#[cfg(test)]
fn same(a: &str, b: &str) -> bool {
    super::same_name(std::ffi::OsStr::new(a), std::ffi::OsStr::new(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = r"D:\Tools\mdviewer 'é&\mdviewer.exe";

    #[test]
    fn the_command_quotes_the_program_and_the_file() {
        let command = command_for(Path::new(EXE));
        assert_eq!(command, format!("\"{EXE}\" \"%1\""));
        assert_eq!(program_of(&command), Some(PathBuf::from(EXE)));
        // Other forms are not ours.
        for other in ["", "\"\" \"%1\"", r"D:\x.exe %1", "\"D:\\x.exe"] {
            assert_eq!(program_of(other), None, "{other}");
        }
    }

    #[test]
    fn the_registration_never_changes_the_default_of_a_file_type() {
        for entry in entries(ROOT, Path::new(EXE)) {
            assert!(entry.key.starts_with(r"Software\"), "{entry:?}");
            // Classes\.md itself (its default value) belongs to Windows and others.
            if entry.key.starts_with(r"Software\Classes\.") {
                assert!(entry.key.ends_with(r"\OpenWithProgids"), "{entry:?}");
                assert_eq!(entry.name.as_deref(), Some(PROG_ID), "{entry:?}");
            }
            // No UserChoice: only the user sets the default program.
            assert!(!entry.key.contains("UserChoice"), "{entry:?}");
        }
    }

    #[test]
    fn the_registration_names_each_markdown_extension() {
        let list = entries(ROOT, Path::new(EXE));
        for extension in MARKDOWN_EXTENSIONS {
            let open_with = format!(r"Software\Classes\.{extension}\OpenWithProgids");
            assert!(
                list.iter().any(|entry| entry.key == open_with),
                "{extension}"
            );
            let dotted = format!(".{extension}");
            assert!(
                list.iter()
                    .any(|entry| entry.key.ends_with(r"\FileAssociations")
                        && entry.name.as_deref() == Some(&dotted)
                        && entry.value == PROG_ID),
                "{extension}"
            );
        }
        let registered = list
            .iter()
            .find(|entry| entry.key == r"Software\RegisteredApplications")
            .unwrap();
        assert_eq!(registered.name.as_deref(), Some(APP));
        assert_eq!(registered.value, r"Software\mdviewer\Capabilities");
        assert!(DEFAULT_APPS_PAGE.ends_with(&format!("registeredAppUser={APP}")));
    }

    #[test]
    fn unregistration_removes_everything_that_registration_writes() {
        let list = entries(ROOT, Path::new(EXE));
        let owned = owned(ROOT, &[exe_name(Path::new(EXE))]);
        for entry in &list {
            let in_owned_key = owned.keys.iter().any(|key| {
                same(&entry.key, key)
                    || entry
                        .key
                        .to_lowercase()
                        .starts_with(&format!("{}\\", key.to_lowercase()))
            });
            let owned_value = owned.values.iter().any(|(key, name)| {
                same(&entry.key, key) && entry.name.as_deref() == Some(name.as_str())
            });
            assert!(in_owned_key || owned_value, "not removed: {entry:?}");
        }
        // Shared keys are never deleted as a whole.
        for key in &owned.keys {
            assert!(!key.contains(r"\Classes\."), "{key}");
            assert!(!key.ends_with("RegisteredApplications"), "{key}");
        }
    }

    #[test]
    fn a_moved_program_also_loses_its_old_applications_key() {
        let two_programs = owned(ROOT, &["mdviewer.exe".to_owned(), "md.exe".to_owned()]);
        let keys = &two_programs.keys;
        assert!(keys.contains(&r"Software\Classes\Applications\mdviewer.exe".to_owned()));
        assert!(keys.contains(&r"Software\Classes\Applications\md.exe".to_owned()));
        // The same name two times gives one key.
        let same_program = owned(
            ROOT,
            &["mdviewer.exe".to_owned(), "mdviewer.exe".to_owned()],
        );
        let applications = same_program
            .keys
            .iter()
            .filter(|key| key.contains(r"\Applications\"))
            .count();
        assert_eq!(applications, 1);
    }

    /// A registry root for one test, below `HKEY_CURRENT_USER\Software`. It is deleted
    /// when the test ends, also after a failed assertion.
    struct TestRoot(String);

    impl TestRoot {
        fn new(name: &str) -> TestRoot {
            let root = format!(r"Software\mdviewer test 'é& {name}-{}", std::process::id());
            delete_key(&root).unwrap();
            TestRoot(root)
        }
    }

    impl Drop for TestRoot {
        fn drop(&mut self) {
            let _ = delete_key(&self.0);
        }
    }

    #[test]
    fn register_read_and_unregister_in_the_real_registry() {
        let root = TestRoot::new("registry");
        let exe = Path::new(EXE);
        assert_eq!(registered_in(&root.0), None);

        register_in(&root.0, exe).unwrap();
        assert_eq!(registered_in(&root.0), Some(exe.to_path_buf()));
        for entry in entries(&root.0, exe) {
            assert_eq!(
                read(&entry.key, entry.name.as_deref()).as_deref(),
                Some(entry.value.as_str()),
                "{entry:?}"
            );
        }

        // The program moved: a new registration replaces the command.
        let moved = Path::new(r"E:\Other\mdviewer.exe");
        register_in(&root.0, moved).unwrap();
        assert_eq!(registered_in(&root.0), Some(moved.to_path_buf()));

        // A value of another program in a shared key stays.
        let other = Entry {
            key: format!(r"{}\Classes\.md\OpenWithProgids", root.0),
            name: Some("Other.Program".to_owned()),
            value: String::new(),
        };
        write(&other).unwrap();

        unregister_in(&root.0, exe).unwrap();
        assert_eq!(registered_in(&root.0), None);
        for entry in entries(&root.0, exe).iter().chain(&entries(&root.0, moved)) {
            assert_eq!(read(&entry.key, entry.name.as_deref()), None, "{entry:?}");
        }
        assert_eq!(read(&other.key, other.name.as_deref()), Some(String::new()));

        // A second unregistration finds nothing and is no error.
        unregister_in(&root.0, exe).unwrap();
    }
}
