//! Ordinary launches use the executable's folder or TMR_HOME for configs, results, logs and settings. Elevated launches use a separate
//! administrator-controlled home, established before either frontend opens those files. An explicitly named input is resolved from the
//! working directory first.

use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

mod admin;
mod switch_mode;

pub(crate) use admin::{check_companion_helper, check_companion_install, companion_temp, precheck_companion_helper, program_files};
pub use switch_mode::{UNPROTECTED_SWITCH_MODE, check_unprotected_as_administrator, unprotected_switch_main};

pub use crate::memory::privileges::elevation;

struct Home {
    path: PathBuf,
    admin_sid: Option<String>,
}
static HOME: OnceLock<Result<Home, String>> = OnceLock::new();
#[cfg(any(test, feature = "test-support"))]
static TEST_HOME: OnceLock<PathBuf> = OnceLock::new();

fn selected() -> Result<&'static Home, String> {
    #[cfg(test)]
    use_test_home();
    HOME.get_or_init(|| {
        if !elevation().map_err(|e| format!("Cannot determine process elevation: {e}"))? {
            return Ok(Home { path: ordinary_home(), admin_sid: None });
        }
        let requested = from_var();
        let sid = crate::memory::lsa::Token::read()?.user.to_string();
        admin::load_saved_waiver(requested.as_deref(), &sid);
        let path = admin::open(requested.as_deref()).map_err(|e| {
            e.context(|e| format!("{e}\nYou can run TMR as a standard user and use already-running companions.")).explained()
        })?;
        Ok(Home { path, admin_sid: Some(sid) })
    })
    .as_ref()
    .map_err(Clone::clone)
}

/// The engine tests and the frontend fixtures use a fresh, process-wide temporary home, including when the test runner is elevated.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn use_test_home() {
    extern "C" fn clean() {
        if let Some(dir) = TEST_HOME.get() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
    unsafe extern "C" {
        fn atexit(callback: extern "C" fn()) -> i32;
    }
    let home = HOME.get_or_init(|| {
        // SAFETY: the CRT calls this static function at process exit, once all the libtest threads have finished using their shared home.
        if unsafe { atexit(clean) } != 0 {
            return Err("Couldn't register temporary test-home cleanup".into());
        }
        let elevated = elevation().map_err(|e| e.to_string())?;
        let base = if elevated { admin::test_parent()? } else { std::env::temp_dir() };
        // SAFETY: CoCreateGuid returns the new GUID by value and needs no COM apartment.
        let id = unsafe { windows::Win32::System::Com::CoCreateGuid() }.map_err(|e| e.to_string())?;
        let path = base.join(format!("tmr-test-home-{id:?}"));
        if elevated {
            admin::create_private_directory(&path)?;
        } else {
            std::fs::create_dir(&path).map_err(|e| e.to_string())?;
        }
        TEST_HOME.set(path.clone()).expect("only this initializer owns the freshly created temporary directory");
        let admin_sid = if elevated {
            admin::open(Some(&path))?;
            Some(crate::memory::lsa::Token::read()?.user.to_string())
        } else {
            None
        };
        Ok(Home { path, admin_sid })
    });
    home.as_ref().expect("initialize temporary test home");
    assert!(TEST_HOME.get().is_some(), "a frontend fixture used the installed home before selecting test storage");
}

/// Called before either frontend reads settings or opens a log. Failure stops startup.
pub fn initialize() -> Result<(), String> {
    selected().map(drop)
}

/// Whether this process selected protected storage for an elevated run.
pub fn elevated() -> bool {
    selected().expect("TMR home must be available before use").admin_sid.is_some()
}

/// Elevated window preferences are per home and Windows account.
pub fn window_settings_name() -> String {
    selected().expect("TMR home must be available before use").window_settings_name()
}

pub(crate) fn notification_settings_path() -> Result<PathBuf, String> {
    let home = selected()?;
    home.notification_settings_path(|| {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(test) = TEST_HOME.get() {
            return Ok(test.join("LocalAppData"));
        }
        admin::known_folder(&windows::Win32::UI::Shell::FOLDERID_LocalAppData)
    })
}

pub(crate) fn check_notification_command(path: &Path) -> Result<(), String> {
    if selected()?.admin_sid.is_some() {
        admin::check_command(path)
    } else if path.is_file() {
        Ok(())
    } else {
        Err(format!("Command file not found: {}", path.display()))
    }
}

impl Home {
    fn notification_settings_path(&self, local_app_data: impl FnOnce() -> Result<PathBuf, String>) -> Result<PathBuf, String> {
        match &self.admin_sid {
            Some(sid) => Ok(self.path.join(crate::settings_file::FOLDER).join(format!("notifications-{sid}.json"))),
            None => Ok(local_app_data()?.join("TMR").join("notifications.json")),
        }
    }

    fn window_settings_name(&self) -> String {
        self.admin_sid.as_ref().map_or_else(|| "window.json".into(), |sid| format!("window-{sid}.json"))
    }

    fn window_preferences(&self, path: &Path) -> Option<serde_json::Map<String, serde_json::Value>> {
        let read = |p: &Path| read_settings_file(p, self.admin_sid.is_some());
        let bytes = match read(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
            other => other,
        };
        bytes
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .or_else(|| serde_json::from_slice(&read(&crate::settings_file::backup_of(path)).ok()?).ok())
    }
}

/// Run preferences use the same settings path, legacy import and backup as the window.
pub(crate) fn run_window_settings() -> Option<serde_json::Map<String, serde_json::Value>> {
    let home = selected().ok()?;
    home.window_preferences(&crate::settings_file::path(&home.window_settings_name()))
}

/// A presentation preference may be read before `initialize`, including by a bare help invocation.
/// Reuse an initialized home or check existing directories. Never create, migrate or repair a file just to display help.
pub(crate) fn existing_window_settings() -> Option<serde_json::Map<String, serde_json::Value>> {
    let existing = |home: &Home| home.window_preferences(&home.path.join(crate::settings_file::FOLDER).join(home.window_settings_name()));
    if let Some(home) = HOME.get() {
        return existing(home.as_ref().ok()?);
    }
    let home = if elevation().ok()? {
        let (requested, sid) = (from_var(), crate::memory::lsa::Token::read().ok()?.user.to_string());
        admin::load_saved_waiver(requested.as_deref(), &sid);
        Home { path: admin::existing(requested.as_deref()).ok()?, admin_sid: Some(sid) }
    } else {
        Home { path: ordinary_home(), admin_sid: None }
    };
    existing(&home)
}

fn switch_path(switch: admin::Switch) -> Option<PathBuf> {
    let home = selected().ok()?;
    Some(switch.path(&home.path, home.admin_sid.as_ref()?))
}

pub(crate) fn consent_path() -> Option<PathBuf> {
    switch_path(admin::Switch::Window)
}

/// Read the per-account administrator-window switch afresh. An absent or invalid record requires a prompt.
pub fn window_consent() -> bool {
    consent_path().is_some_and(|p| admin::consent(&p, admin::Switch::Window))
}

/// An explicit change in Settings or a full preferences reset can revoke this switch.
pub fn set_window_consent(on: bool) -> Result<(), String> {
    let path = consent_path().ok_or("Administrator window settings require an elevated launch")?;
    let _held = crate::settings_file::lock_sidecar(&path)?;
    admin::set_consent(&path, admin::Switch::Window, on)
}

/// The flag that lets an elevated TMR use locations that other accounts can change, for one launch
pub const UNPROTECTED_FLAG: &str = "--allow-unprotected";

/// Take `--allow-unprotected` out of `args` and, in an elevated process, apply it. tmr.exe does this before either frontend starts. The
/// companion helper never does: a standard process supplies its arguments. Without elevation it does nothing: only the helper's checks
/// would see it, and they follow the administrator's switch alone.
pub fn take_unprotected_flag(args: &mut Vec<String>) {
    if take_flag(args, UNPROTECTED_FLAG) && elevation().unwrap_or(false) {
        admin::waive_for_launch();
    }
}

fn take_flag(args: &mut Vec<String>, flag: &str) -> bool {
    let len = args.len();
    args.retain(|arg| arg != flag);
    args.len() != len
}

pub(crate) fn unprotected_consent_path() -> Option<PathBuf> {
    switch_path(admin::Switch::Unprotected)
}

/// The per-account switch that keeps `--allow-unprotected` for this home, read afresh for display. Startup reads it with full checks.
pub fn unprotected_consent() -> bool {
    unprotected_consent_path().is_some_and(|p| admin::consent(&p, admin::Switch::Unprotected))
}

/// Settings' switch. It applies to this process at once, and to the account's later elevated starts in this home.
pub fn set_unprotected_consent(on: bool) -> Result<(), String> {
    let path = unprotected_consent_path().ok_or("Administrator window settings require an elevated launch")?;
    let _held = crate::settings_file::lock_sidecar(&path)?;
    admin::set_consent(&path, admin::Switch::Unprotected, on)?;
    admin::set_saved_waiver(on);
    Ok(())
}

/// The window's question when only other accounts' access to a location stops an elevated start (tmr.exe's `allow_unprotected_if_asked`)
pub const UNPROTECTED_QUESTION: &str = "Allow unprotected locations for your account, and start TMR?\n\nYes: TMR, as administrator, uses and \
     runs what any account that can change these locations puts there. Settings \u{2192} Allow unprotected locations turns this off \
     again.\nNo: TMR exits.";

/// Before the home is selected, the elevated home's refusal when only `--allow-unprotected` or its saved switch would accept it. It reads,
/// and creates nothing. `None` when TMR isn't elevated, the home is already selected, or it would open or fail for another reason.
pub fn waivable_startup_refusal() -> Option<String> {
    if HOME.get().is_some() {
        return None;
    }
    load_unprotected_switch()?;
    admin::waivable_refusal(from_var().as_deref())
}

/// The companion helper's question when the TMR that asked for it isn't elevated (`UNPROTECTED_COMPANION_QUESTION`), before it connects:
/// asked when its installation, a companion's or its home is refused only for who can change it, and the account's switch is off. Yes
/// waives the checks for the helper and saves the switch, as the window's question does. `Ok(false)` is No: no companion starts.
/// The helper keeps to the default administrator home, as for its temporary files (`companion_temp`): it reads and saves the switch
/// there, never in a `TMR_HOME` the standard account's environment could name.
pub(crate) fn companion_helper_allows(exe: &Path, installs: &[PathBuf], ask: &dyn Fn(&str) -> bool) -> Result<bool, String> {
    let sid = crate::memory::lsa::Token::read()?.user.to_string();
    admin::load_saved_waiver(None, &sid);
    let Some(refusal) = admin::companion_question(exe, installs)? else { return Ok(true) };
    if !ask(&format!("{refusal}\n\n{UNPROTECTED_COMPANION_QUESTION}")) {
        return Ok(false);
    }
    admin::set_saved_waiver(true);
    let path = admin::Switch::Unprotected.path(&admin::open(None)?, &sid);
    let _held = crate::settings_file::lock_sidecar(&path)?;
    admin::set_consent(&path, admin::Switch::Unprotected, true)?;
    Ok(true)
}

/// The companion helper's question, after the refusal it is about
pub const UNPROTECTED_COMPANION_QUESTION: &str = "Allow unprotected locations for your account, and start the companions?\n\nYes: TMR, as \
     administrator, uses and runs what any account that can change these locations puts there. Settings \u{2192} Allow unprotected \
     locations turns this off again.\nNo: TMR doesn't start them.";

/// Read the account's saved switch in an elevated process that hasn't selected its home yet: the window's question, the companion helper
/// and the Settings check. `None` when the process isn't elevated.
fn load_unprotected_switch() -> Option<()> {
    if !elevation().ok()? {
        return None;
    }
    let sid = crate::memory::lsa::Token::read().ok()?.user.to_string();
    admin::load_saved_waiver(from_var().as_deref(), &sid);
    Some(())
}

/// The window's yes to `UNPROTECTED_QUESTION`: waive the checks, open the home and save the account's switch there. The waiver is the
/// switch's, not the launch flag's, so turning the switch off in Settings ends it in this process too.
pub fn allow_unprotected_and_remember() -> Result<(), String> {
    admin::set_saved_waiver(true);
    initialize()?;
    set_unprotected_consent(true)
}

/// A full preferences reset removed the switch: stop applying it to this process.
pub(crate) fn unprotected_consent_cleared() {
    admin::set_saved_waiver(false);
}

/// Settings files belonging to the elevated home are read with their security descriptor checked on the open handle.
pub(crate) fn protected_setting(path: &Path) -> bool {
    selected().is_ok_and(|h| h.admin_sid.is_some() && path.parent() == Some(h.path.join("settings").as_path()))
}

/// Read the same handle whose permissions were checked for protected settings, including their backup.
pub fn read_settings(path: &Path) -> std::io::Result<Vec<u8>> {
    read_settings_file(path, protected_setting(path))
}

fn read_settings_file(path: &Path, protected: bool) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut file = open_settings_with_retry(|| if protected { admin::open_setting(path) } else { std::fs::File::open(path) })?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// A primary or backup may be replaced while it is being opened. Retry the checked open before any bytes are read.
fn open_settings_with_retry(mut open: impl FnMut() -> std::io::Result<std::fs::File>) -> std::io::Result<std::fs::File> {
    let mut file = open();
    for millis in [1, 5, 20] {
        if !file.as_ref().is_err_and(crate::atomic_file::replacement_may_be_busy) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(millis));
        file = open();
    }
    file
}

/// The environment variable that names another home
pub const HOME_VAR: &str = "TMR_HOME";

/// The protected home when elevated. Otherwise, `TMR_HOME` when it is set (a relative one from the current folder), else the folder of the real exe.
/// `current_exe` gives the path the exe was started by, which can be a symlink or a short (8.3) name, so it is resolved first, and taken
/// as it is when it can't be. The current folder only when even `current_exe` fails.
pub fn dir() -> &'static Path {
    &selected().expect("TMR home must be available before use").path
}

fn ordinary_home() -> PathBuf {
    if let Some(home) = from_var() {
        return std::path::absolute(&home).unwrap_or(home);
    }
    std::env::current_exe()
        .ok()
        .map(|exe| std::fs::canonicalize(&exe).unwrap_or(exe))
        .and_then(|exe| exe.parent().map(without_verbatim_prefix))
        .unwrap_or_else(|| std::path::absolute(".").unwrap_or_else(|_| PathBuf::from(".")))
}

/// `TMR_HOME`, when it is set and not empty
fn from_var() -> Option<PathBuf> {
    std::env::var_os(HOME_VAR).filter(|home| !home.is_empty()).map(PathBuf::from)
}

/// The configs the user keeps, which a relative `config=` is looked for in after the current folder
pub fn configs() -> PathBuf {
    dir().join("configs")
}

/// The run's results files
pub fn results() -> PathBuf {
    dir().join("results")
}

/// A fresh bundle workspace. Elevated windows stage only beneath the checked administrator home.
pub fn new_bundle_directory() -> Result<PathBuf, String> {
    let home = selected()?;
    let elevated = home.admin_sid.is_some();
    let parent = if elevated { home.path.join("results") } else { admin::known_folder(&windows::Win32::UI::Shell::FOLDERID_LocalAppData)? };
    let id = windows::core::GUID::new().map_err(|e| e.to_string())?;
    let path = parent.join(format!("tmr-run-bundle-{id:?}"));
    if elevated {
        admin::create_private_directory(&path)?;
    } else {
        std::fs::create_dir(&path).map_err(|e| e.to_string())?;
    }
    Ok(path)
}

/// The run's log files
pub fn logs() -> PathBuf {
    dir().join("logs")
}

/// Makes the home's folders, and checks TMR can write in the two a run writes to, `results\` and `logs\`: a session calls it before it
/// allocates, so a home TMR can't write to (a tmr.exe copied into Program Files) stops it then, not at the end of a run with no results.
/// `configs\` is only the user's: a run never writes there, so one that can't be made stops nothing.
pub fn prepare() -> Result<(), String> {
    if let Err(e) = std::fs::create_dir_all(configs()) {
        log::debug!("Couldn't make {}: {e}", configs().display());
    }
    for folder in [results(), logs()] {
        std::fs::create_dir_all(&folder).and_then(|()| probe(&folder)).map_err(|e| cant_write(&folder, &e))?;
    }
    Ok(())
}

/// Whether TMR can save `path` in its home: write the file when it is there (one writable by users in a folder that isn't, as an
/// install for all users made `tmr-cfg.json` beside tmr.exe), or make a new one in its folder when it isn't, the folder made first, as
/// a save makes it (`settings\`). Opening an existing file to write it, without truncating, changes nothing; a calibration checks it
/// before it measures, rather than finding out after.
pub(crate) fn can_save(path: &Path) -> Result<(), String> {
    let checked = if path.exists() {
        std::fs::OpenOptions::new().write(true).open(path).map(drop)
    } else {
        path.parent().map_or(Ok(()), |folder| std::fs::create_dir_all(folder).and_then(|()| probe(folder)))
    };
    checked.map_err(|e| cant_write(path, &e))
}

/// Writes a new file in `folder` and deletes it. A name of this process's own, and only a new file: in an install for all users these
/// folders are writable by every user, and TMR may run elevated, so it never opens a file someone else put there, a link among them.
/// Deleted by its handle when it closes, not by its name.
fn probe(folder: &Path) -> std::io::Result<()> {
    use windows::Win32::Foundation::GENERIC_WRITE;
    use windows::Win32::Storage::FileSystem::{DELETE, FILE_FLAG_DELETE_ON_CLOSE};
    let name = format!(".tmr-write-check-{}", std::process::id());
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .access_mode(GENERIC_WRITE.0 | DELETE.0)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE.0)
        .open(folder.join(name))
        .map(drop)
}

fn cant_write(path: &Path, e: &std::io::Error) -> String {
    if elevated() {
        return format!("TMR couldn't write to its administrator home at {}: {e}", path.display());
    }
    match from_var() {
        Some(home) => format!(
            "TMR can't write to {} ({e}). {HOME_VAR} is {}: set it to a folder you can write to, or unset it to keep TMR's files beside \
             tmr.exe.",
            path.display(),
            home.display()
        ),
        None => format!(
            "TMR can't write to {} ({e}). It keeps its files beside tmr.exe: move tmr.exe to a folder you can write to, install it with \
             its installer, or set {HOME_VAR} to such a folder.",
            path.display()
        ),
    }
}

/// Resolve a test config the same way for the loader and a window's saved invocation.
pub fn config_path(name: &str) -> Result<PathBuf, String> {
    find(name, &configs()).or_else(|looked| {
        // The installer stages its examples beside the executable, outside the shared writable data folders.
        let typed = Path::new(name);
        if !elevated()
            && typed.components().count() == 1
            && let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
        {
            let example = dir.join("examples").join(typed);
            if example.is_file() {
                return Ok(example);
            }
        }
        Err(looked)
    })
}

/// The file `path` names, and where it was looked for when it isn't found: as typed, from the current folder; then, when `path` is
/// relative, in `folder` (the home's `configs\` or `results\`), and in the home, as TMR shows its own files (`results\TMR_….json`).
pub(crate) fn find(path: &str, folder: &Path) -> Result<PathBuf, String> {
    let typed = Path::new(path);
    if typed.exists() {
        return Ok(typed.to_path_buf());
    }
    if typed.is_relative() {
        for place in [folder, dir()] {
            let found = place.join(typed);
            if found.exists() {
                return Ok(found);
            }
        }
        return Err(format!("looked in the current folder, {} and {}", folder.display(), dir().display()));
    }
    Err("looked where it says".to_string())
}

/// `path` as Explorer shows it: `canonicalize` gives a drive path as `\\?\C:\...` and a share as `\\?\UNC\server\share\...`.
fn without_verbatim_prefix(path: &Path) -> PathBuf {
    let Some(text) = path.to_str() else { return path.to_path_buf() };
    if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{share}"))
    } else if let Some(drive) = text.strip_prefix(r"\\?\").filter(|rest| rest.as_bytes().get(1) == Some(&b':')) {
        PathBuf::from(drive)
    } else {
        path.to_path_buf()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transient_windows_errors_retry_the_settings_open() {
        use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_DELETE_PENDING, ERROR_SHARING_VIOLATION};
        let dir = crate::results::TempDir::new("settings-open");
        let path = dir.file("window.json");
        std::fs::write(&path, b"{}").unwrap();
        let mut errors = [ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION, ERROR_DELETE_PENDING].into_iter();
        open_settings_with_retry(|| match errors.next() {
            Some(code) => Err(std::io::Error::from_raw_os_error(code.0 as i32)),
            None => std::fs::File::open(&path),
        })
        .unwrap();
    }

    #[test]
    fn a_settings_open_returns_persistent_and_unrelated_errors() {
        use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND};
        for (code, expected_calls) in [(Some(ERROR_ACCESS_DENIED), 4), (Some(ERROR_FILE_NOT_FOUND), 1), (None, 1)] {
            let mut calls = 0;
            let error = open_settings_with_retry(|| {
                calls += 1;
                Err(match code {
                    Some(code) => std::io::Error::from_raw_os_error(code.0 as i32),
                    None => std::io::Error::other("expected a plain settings file"),
                })
            })
            .unwrap_err();
            assert_eq!(calls, expected_calls);
            assert_eq!(error.raw_os_error(), code.map(|code| code.0 as i32));
        }
    }

    /// `take_unprotected_flag` applies it to the process, which no test may do: the other elevated tests check refusals.
    #[test]
    fn the_unprotected_flag_is_taken_wherever_it_is_given() {
        let mut args: Vec<String> = ["tmr", UNPROTECTED_FLAG, "plan=quick", UNPROTECTED_FLAG].map(String::from).into();
        assert!(take_flag(&mut args, UNPROTECTED_FLAG));
        assert_eq!(args, ["tmr", "plan=quick"]);
        assert!(!take_flag(&mut args, UNPROTECTED_FLAG));
    }

    #[test]
    fn notification_profiles_use_the_account_and_elevation() {
        let path = PathBuf::from(r"C:\portable");
        let ordinary = Home { path: path.clone(), admin_sid: None };
        assert_eq!(
            ordinary.notification_settings_path(|| Ok(r"C:\user\Local".into())).unwrap(),
            Path::new(r"C:\user\Local\TMR\notifications.json")
        );
        for sid in ["S-1-5-21-100", "S-1-5-21-101"] {
            let admin = Home { path: path.clone(), admin_sid: Some(sid.into()) };
            assert_eq!(
                admin.notification_settings_path(|| panic!("an elevated profile never looks in LocalAppData")).unwrap(),
                path.join("settings").join(format!("notifications-{sid}.json"))
            );
        }
    }

    /// A canonical path loses the `\\?\` prefix a user never typed, a drive's and a share's; any other path is kept as it is.
    #[test]
    fn a_home_reads_as_explorer_shows_it() {
        for (canonical, shown) in [
            (r"\\?\C:\Program Files\TMR", r"C:\Program Files\TMR"),
            (r"\\?\UNC\server\share\tmr", r"\\server\share\tmr"),
            (r"C:\tools", r"C:\tools"),
            (r"\\?\Volume{0e5b}\tmr", r"\\?\Volume{0e5b}\tmr"),
        ] {
            assert_eq!(without_verbatim_prefix(Path::new(canonical)), PathBuf::from(shown), "{canonical}");
        }
    }

    /// A file named as typed is found from the current folder first; a relative name not there, in the folder given; an absolute one
    /// only where it says. One found nowhere says where it was looked for.
    #[test]
    fn a_typed_path_is_found_here_then_in_the_home() {
        let dir = crate::results::TempDir::new("home-find");
        let folder = Path::new(&dir.file("configs")).to_path_buf();
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("mine.cfg"), b"").unwrap();
        assert_eq!(find("mine.cfg", &folder), Ok(folder.join("mine.cfg")), "in the folder");
        assert_eq!(find("Cargo.toml", &folder), Ok(PathBuf::from("Cargo.toml")), "here first");
        assert!(find("absent.cfg", &folder).unwrap_err().contains(&folder.display().to_string()), "says where it looked");
        let absolute = folder.join("mine.cfg").display().to_string();
        assert_eq!(find(&absolute, &folder), Ok(PathBuf::from(&absolute)));
        assert!(find(&folder.join("absent.cfg").display().to_string(), &folder).is_err());
    }

    /// The write check leaves nothing behind, and a file already there in an existing one's place doesn't stop it.
    #[test]
    fn the_write_check_leaves_no_file() {
        let dir = crate::results::TempDir::new("home-probe");
        let folder = Path::new(&dir.file("results")).to_path_buf();
        std::fs::create_dir_all(&folder).unwrap();
        probe(&folder).unwrap();
        probe(&folder).unwrap();
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0, "the probe's file is gone");
        let saved = folder.join("tmr-cfg.json");
        assert!(can_save(&saved).is_ok(), "a new file in a folder TMR can write");
        std::fs::write(&saved, b"{}").unwrap();
        assert!(can_save(&saved).is_ok(), "the file there");
        assert_eq!(std::fs::read(&saved).unwrap(), b"{}", "untouched by the check");
        let settings = folder.join(crate::settings_file::FOLDER);
        assert!(can_save(&settings.join("tmr-cfg.json")).is_ok(), "settings\\ not made yet");
        assert_eq!(std::fs::read_dir(&settings).unwrap().count(), 0, "made, and empty");
    }
}
