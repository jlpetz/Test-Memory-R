//! Elevated storage. Check the ancestry on a fixed local drive. A custom root may already be administrator-controlled;
//! the default root and managed subfolders require TMR's private descriptor. Window consent is a checked file in private settings.
//! `--allow-unprotected`, or the account's switch beside that consent, waives the owner and permission checks for the process. The path's
//! shape, its drive and the refusal of links still apply. The switch is read before the home opens, so its own checks are never waived.
use std::ffi::OsString;
use std::fs::OpenOptions;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
    GetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT,
};
use windows::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, GetAce, INHERIT_ONLY_ACE, OWNER_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
};
use windows::Win32::Storage::FileSystem::{
    CreateDirectoryW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
    FILE_SHARE_WRITE, READ_CONTROL,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::SystemServices::{ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE};
use windows::Win32::UI::Shell::{FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
use windows::core::{GUID, HSTRING, PWSTR};

// Owner Rights gets read-control only. Otherwise the creator of a child could implicitly change its DACL under a filtered token.
const PRIVATE: &str = "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;RC;;;OW)";
const TRUSTED_INSTALLER: &str = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
/// This launch's `--allow-unprotected`
static LAUNCH_WAIVER: AtomicBool = AtomicBool::new(false);
/// The account's switch, or a Yes to its question, this launch. Settings or a reset turning the switch off clears it.
static SAVED_WAIVER: AtomicBool = AtomicBool::new(false);
const UNPROTECTED_HINT: &str = "To use it anyway, start TMR as administrator with --allow-unprotected, then turn on Settings \u{2192} Allow \
     unprotected locations in the window to keep that for your account. Only do this if you trust every account that can change these \
     locations: TMR uses, and runs as administrator, what they put there.";

/// Whether owner and permission checks are waived for this process
fn waived() -> bool {
    LAUNCH_WAIVER.load(Ordering::Relaxed) || SAVED_WAIVER.load(Ordering::Relaxed)
}

pub(super) fn waive_for_launch() {
    LAUNCH_WAIVER.store(true, Ordering::Relaxed);
}

pub(super) fn set_saved_waiver(on: bool) {
    SAVED_WAIVER.store(on, Ordering::Relaxed);
}

/// The account's saved switch as last loaded or set, which is what applies (`load_saved_waiver`)
pub(super) fn saved_waiver_on() -> bool {
    SAVED_WAIVER.load(Ordering::Relaxed)
}

/// Read the account's switch before the home opens. It must pass every check of its own, with nothing waived, except those of the folders
/// above the home, which are what it waives: an account that can change one of those still can't make a folder owned by Administrators.
/// It only ever turns the waiver on: a Yes earlier in the launch stands until Settings or a reset turns it off.
pub(super) fn load_saved_waiver(requested: Option<&Path>, sid: &str) {
    if saved_waiver(requested, sid) {
        set_saved_waiver(true);
    }
}

fn saved_waiver(requested: Option<&Path>, sid: &str) -> bool {
    let Ok(home) = home_path(requested) else { return false };
    // The folders above may be unprotected, which the switch waives, but never links (`check_as` waived keeps that)
    local_path(&home).is_ok_and(|parents| parents.into_iter().all(|parent| check_as(parent, Access::Ancestor, true).is_ok()))
        && check_as(&home, root_access(requested), false).is_ok()
        && check_as(&home.join("settings"), Access::Private, false).is_ok()
        && consent_as(&Switch::Unprotected.path(&home, sid), Switch::Unprotected, false)
}

/// Why a location was refused. A refusal of who can change it is waivable: `--allow-unprotected` or its switch accepts it.
#[derive(Debug)]
pub(super) struct Refusal {
    message: String,
    waivable: bool,
}

impl Refusal {
    pub(super) fn context(self, add: impl FnOnce(String) -> String) -> Self {
        Self { message: add(self.message), ..self }
    }

    /// The message, and after a waivable refusal how to accept it anyway, and what that risks
    pub(super) fn explained(self) -> String {
        if self.waivable { format!("{}\n{UNPROTECTED_HINT}", self.message) } else { self.message }
    }
}

impl From<String> for Refusal {
    fn from(message: String) -> Self {
        Self { message, waivable: false }
    }
}

impl From<&str> for Refusal {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

impl From<Refusal> for String {
    fn from(refusal: Refusal) -> Self {
        refusal.message
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

struct Local(HLOCAL);
impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: the Windows security routines allocate this result with LocalAlloc, and this guard owns it.
        unsafe {
            LocalFree(Some(self.0));
        }
    }
}

pub(super) fn known_folder(id: &GUID) -> Result<PathBuf, String> {
    // SAFETY: a known-folder ID, using the current token. The returned string is copied before it is freed.
    unsafe {
        let ptr = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).map_err(|e| e.to_string())?;
        let path = PathBuf::from(OsString::from_wide(ptr.as_wide()));
        CoTaskMemFree(Some(ptr.0.cast()));
        Ok(path)
    }
}

fn home_path(requested: Option<&Path>) -> Result<PathBuf, String> {
    Ok(match requested {
        Some(path) => path.to_owned(),
        None => known_folder(&FOLDERID_ProgramFiles)?.join("TMR Admin"),
    })
}

fn root_access(requested: Option<&Path>) -> Access {
    if requested.is_some() { Access::CustomHome } else { Access::Private }
}

fn location(requested: Option<&Path>) -> Result<(PathBuf, Access), Refusal> {
    let path = home_path(requested)?;
    validate_location(&path).map_err(|e| e.context(|e| format!("Cannot use administrator storage \"{}\". {e}", path.display())))?;
    Ok((path, root_access(requested)))
}

/// Help and version queries can read an existing preference, including when they cannot create any files.
pub(super) fn existing(requested: Option<&Path>) -> Result<PathBuf, Refusal> {
    let (path, access) = location(requested)?;
    check(&path, access)?;
    check(&path.join("settings"), Access::Private)?;
    Ok(path)
}

pub(super) fn open(requested: Option<&Path>) -> Result<PathBuf, Refusal> {
    let (path, root_access) = location(requested)?;
    directory(&path, root_access, false).and_then(|()| create_children(&path)).map_err(|e| e.context(|e| remedy(requested, &path, e)))?;
    Ok(path)
}

fn remedy(requested: Option<&Path>, path: &Path, e: String) -> String {
    if requested.is_some() {
        format!("{e}. Set TMR_HOME to a fresh administrator-controlled folder or unset it for the default.")
    } else {
        format!(
            "{e}. Close TMR and rename the existing {} folder to preserve its contents. Restart TMR to create a fresh home.",
            path.display()
        )
    }
}

/// What `open` would refuse that a waiver would accept, found without creating anything: the location, then the home and those of its
/// folders that exist. `None` when nothing is refused, something else is, or the checks are already waived.
pub(super) fn waivable_refusal(requested: Option<&Path>) -> Option<String> {
    if waived() {
        return None;
    }
    let probe = || -> Result<(), Refusal> {
        let (path, root_access) = location(requested)?;
        let folders = [(path.clone(), root_access)].into_iter().chain(CHILDREN.map(|child| (path.join(child), Access::Private)));
        for (folder, access) in folders.filter(|(folder, _)| std::fs::symlink_metadata(folder).is_ok()) {
            check(&folder, access).map_err(|e| e.context(|e| remedy(requested, &path, e)))?;
        }
        Ok(())
    };
    probe().err().filter(|refusal| refusal.waivable).map(String::from)
}

fn validate_location(path: &Path) -> Result<(), Refusal> {
    for parent in local_path(path)? {
        check(parent, Access::Ancestor)?;
    }
    Ok(())
}

/// An absolute path on a fixed local drive, with no '..' components: its folders from the drive root, the path itself excluded
fn local_path(path: &Path) -> Result<Vec<&Path>, String> {
    if !matches!(path.components().next(), Some(std::path::Component::Prefix(p)) if matches!(p.kind(), std::path::Prefix::Disk(_)))
        || !path.is_absolute()
        || path.file_name().is_none()
        || path.components().any(|c| match c {
            std::path::Component::ParentDir => true,
            std::path::Component::Normal(name) => {
                let name = name.to_string_lossy();
                name.ends_with(['.', ' ']) || name.contains(':')
            }
            _ => false,
        })
    {
        return Err("Expected an absolute path on a fixed local drive, with no '..' components.".into());
    }
    let mut ancestors: Vec<_> = path.ancestors().skip(1).collect();
    ancestors.reverse();
    // SAFETY: the HSTRING holds the absolute drive root with its trailing separator for this call. DRIVE_FIXED is 3 in WinBase.h.
    if unsafe { windows::Win32::Storage::FileSystem::GetDriveTypeW(&HSTRING::from(ancestors[0].as_os_str())) } != 3 {
        return Err("Expected a fixed local drive.".into());
    }
    Ok(ancestors)
}

/// Check every component from the fixed drive root. The immediate directory must also prevent planting a DLL next to an executable.
pub(super) fn check_command(path: &Path) -> Result<(), String> {
    let context =
        |e: Refusal| e.context(|e| format!("Cannot use administrator notification command \"{}\". {e}", path.display())).explained();
    validate_location(path).map_err(context)?;
    let parent = path.parent().ok_or("The command requires an absolute path")?;
    check(parent, Access::CustomHome).map_err(context)?;
    let file = open_plain_setting(path).map_err(|e| context(e.to_string().into()))?;
    setting_permissions(&file, waived()).map_err(context)
}

pub(crate) fn program_files() -> Result<PathBuf, String> {
    known_folder(&FOLDERID_ProgramFiles)
}

/// An elevated provider can load DLLs, plugins and configuration beside its executable. Check the entire installation before launch.
pub(crate) fn check_companion_install(root: &Path) -> Result<(), String> {
    companion_install(root).map_err(Refusal::explained)
}

fn companion_install(root: &Path) -> Result<(), Refusal> {
    check_install(root, false).map_err(|e| e.context(|e| format!("Cannot use companion installation \"{}\". {e}", root.display())))
}

/// The all-users installation gives desktop accounts write access to its four data directories. The helper uses none of them.
pub(crate) fn check_companion_helper(exe: &Path) -> Result<(), String> {
    let (root, installed) = helper_install(exe)?;
    // No hint: the helper's refusal reaches nobody, and its question (`waivable_companion_refusal`) comes before this check
    Ok(helper_protection(&root, &installed)?)
}

/// The standard process's check before it asks Windows to elevate the helper. A refusal of who can change a location is left to the
/// helper, which alone can read the administrator's switch or ask: this check, at the standard process's rights, protects nothing.
pub(crate) fn precheck_companion_helper(exe: &Path) -> Result<(), String> {
    let (root, installed) = helper_install(exe)?;
    leave_waivable(helper_protection(&root, &installed))
}

fn leave_waivable(checked: Result<(), Refusal>) -> Result<(), String> {
    match checked {
        Err(refusal) if !refusal.waivable => Err(refusal.into()),
        _ => Ok(()),
    }
}

/// What the companion helper's question is about: a waivable refusal of its own installation, a companion's or the default home. The
/// parent's identity and any other refusal of the helper's own installation stop it first, so neither asks. `None` when the checks are
/// waived or nothing is refused only for who can change it (another refusal of a companion stops that companion at its own check).
pub(crate) fn companion_question(exe: &Path, installs: &[PathBuf]) -> Result<Option<String>, String> {
    let (root, installed) = helper_install(exe)?;
    if waived() {
        return Ok(None);
    }
    let own = helper_protection(&root, &installed);
    if let Err(refusal) = &own
        && !refusal.waivable
    {
        return Err(refusal.to_string());
    }
    let installs = installs.iter().map(|install| companion_install(install));
    Ok(first_waivable(std::iter::once(own).chain(installs)).or_else(|| waivable_refusal(None)))
}

fn first_waivable(checks: impl IntoIterator<Item = Result<(), Refusal>>) -> Option<String> {
    checks.into_iter().find_map(|checked| checked.err().filter(|refusal| refusal.waivable)).map(String::from)
}

/// The installed copy the helper must be, and its folder. Its identity is never waived.
fn helper_install(exe: &Path) -> Result<(PathBuf, PathBuf), String> {
    let root = program_files()?.join("TMR");
    let installed = root.join("tmr.exe");
    if !std::fs::canonicalize(exe).and_then(|actual| std::fs::canonicalize(&installed).map(|expected| actual == expected)).unwrap_or(false)
    {
        return Err("To authorize companion startup from a desktop, install TMR for all users in Program Files\\TMR.".into());
    }
    Ok((root, installed))
}

fn helper_protection(root: &Path, installed: &Path) -> Result<(), Refusal> {
    check_install(root, true)
        .and_then(|()| check(installed, Access::InstallFile))
        .map_err(|e| e.context(|e| format!("Cannot authorize the companion helper \"{}\". {e}", installed.display())))
}

pub(crate) fn companion_temp() -> Result<PathBuf, String> {
    let dir = open(None)?.join("companion-temp");
    private_directory(&dir)?;
    Ok(dir)
}

fn check_install(root: &Path, tmr_data: bool) -> Result<(), Refusal> {
    validate_location(root)?;
    let mut pending = vec![root.to_owned()];
    while let Some(dir) = pending.pop() {
        check(&dir, Access::CustomHome)?;
        for entry in std::fs::read_dir(&dir).map_err(|e| format!("Cannot inspect {}: {e}", dir.display()))? {
            let entry = entry.map_err(|e| e.to_string())?;
            if entry.file_type().map_err(|e| e.to_string())?.is_dir() {
                if tmr_data
                    && dir == root
                    && ["settings", "configs", "logs", "results"]
                        .iter()
                        .any(|n| entry.file_name().eq_ignore_ascii_case(std::ffi::OsStr::new(n)))
                {
                    continue;
                }
                pending.push(entry.path());
            } else {
                check(&entry.path(), Access::InstallFile)?;
            }
        }
    }
    Ok(())
}

pub(super) fn create_private_directory(path: &Path) -> Result<(), String> {
    validate_location(path)?;
    Ok(directory(path, Access::Private, true)?)
}

/// Where an elevated test process makes its throwaway home: `%ProgramFiles%\TMR Tests`, made with TMR's own permissions and left in
/// place, each process's home in it removed at exit. Program Files is administrator-controlled on a standard Windows, as the default
/// home needs; `C:\Windows\Temp` isn't on GitHub's runners (CI, 2026-11-25: every elevated test's home was refused there).
#[cfg(any(test, feature = "test-support"))]
pub(super) fn test_parent() -> Result<PathBuf, String> {
    let parent = known_folder(&FOLDERID_ProgramFiles)?.join("TMR Tests");
    validate_location(&parent)?;
    private_directory(&parent)?;
    Ok(parent)
}

const CHILDREN: [&str; 4] = ["settings", "configs", "results", "logs"];

fn create_children(home: &Path) -> Result<(), Refusal> {
    for child in CHILDREN {
        private_directory(&home.join(child))?;
    }
    Ok(())
}

/// A per-account switch in the protected `settings\`: a file of its own, holding only its record, written only by its toggle
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Switch {
    /// Administrator runs without asking
    Window,
    /// `--allow-unprotected`, saved
    Unprotected,
}

impl Switch {
    pub(super) fn path(self, home: &Path, sid: &str) -> PathBuf {
        let name = match self {
            Self::Window => "allow-window",
            Self::Unprotected => "allow-unprotected",
        };
        home.join("settings").join(format!("{name}-{sid}.consent"))
    }

    fn record(self) -> &'static [u8] {
        match self {
            Self::Window => b"TMR administrator window consent v1\n",
            Self::Unprotected => b"TMR unprotected locations consent v1\n",
        }
    }
}

pub(super) fn consent(path: &Path, switch: Switch) -> bool {
    consent_as(path, switch, waived())
}

fn consent_as(path: &Path, switch: Switch, waive: bool) -> bool {
    use std::io::Read;
    let Ok(mut file) = open_setting_as(path, waive) else { return false };
    let expected = switch.record();
    let mut record = vec![0; expected.len()];
    file.metadata().is_ok_and(|m| m.len() == record.len() as u64) && file.read_exact(&mut record).is_ok() && record == expected
}

pub(super) fn set_consent(path: &Path, switch: Switch, on: bool) -> Result<(), String> {
    if on {
        crate::atomic_file::write(path, switch.record()).map(drop)?;
        return if consent(path, switch) { Ok(()) } else { Err(format!("Could not confirm the permissions of {}", path.display())) };
    }
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("Couldn't clear {}: {e}", path.display())),
    }
}

fn private_directory(path: &Path) -> Result<(), Refusal> {
    directory(path, Access::Private, false)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Ancestor,
    CustomHome,
    Private,
    SettingsFile,
    InstallFile,
}

fn directory(path: &Path, access: Access, must_be_new: bool) -> Result<(), Refusal> {
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: the descriptor allocated from constant SDDL is kept until CreateDirectoryW returns. The attributes are supplied on creation.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(&HSTRING::from(PRIVATE), SDDL_REVISION_1, &mut descriptor, None)
            .map_err(|e| e.to_string())?;
        let _descriptor = Local(HLOCAL(descriptor.0));
        let attrs = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            ..Default::default()
        };
        if let Err(e) = CreateDirectoryW(&HSTRING::from(path.as_os_str()), Some(&attrs))
            && (must_be_new || e.code() != ERROR_ALREADY_EXISTS.to_hresult())
        {
            return Err(format!("Cannot create {}: {e}", path.display()).into());
        }
    }
    check(path, access)
}

fn check(path: &Path, access: Access) -> Result<(), Refusal> {
    check_as(path, access, waived())
}

/// `waive` skips the owner and permission checks, never the path's own: a plain directory or file, no link, the actual volume root.
fn check_as(path: &Path, access: Access, waive: bool) -> Result<(), Refusal> {
    let context = |e| format!("Protection check failed for \"{}\": {e}", path.display());
    let open = || -> Result<std::fs::File, String> {
        let file = OpenOptions::new()
            .access_mode(READ_CONTROL.0)
            .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(path)
            .map_err(|e| e.to_string())?;
        let metadata = file.metadata().map_err(|e| e.to_string())?;
        let expected_type = if access == Access::InstallFile { metadata.is_file() } else { metadata.is_dir() };
        if !expected_type || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            return Err(if access == Access::InstallFile { "expected a plain file" } else { "expected a plain directory" }.into());
        }
        if path.parent().is_none() {
            use windows::Win32::Storage::FileSystem::{GetFinalPathNameByHandleW, VOLUME_NAME_NONE};
            let mut relative = [0u16; 2];
            // SAFETY: the open directory handle and output buffer live through the call. Relative to the volume, a real drive root is "\".
            let len = unsafe { GetFinalPathNameByHandleW(HANDLE(file.as_raw_handle()), &mut relative, VOLUME_NAME_NONE) };
            if len != 1 || relative[0] != u16::from(b'\\') {
                return Err("expected the actual volume root; use the full drive path".into());
            }
        }
        Ok(file)
    };
    let file = open().map_err(|e| Refusal::from(context(e)))?;
    if waive {
        return Ok(());
    }
    permissions(&file, access).map_err(|e| Refusal { message: context(e), waivable: true })
}

pub(super) fn open_setting(path: &Path) -> std::io::Result<std::fs::File> {
    open_setting_as(path, waived())
}

fn open_setting_as(path: &Path, waive: bool) -> std::io::Result<std::fs::File> {
    let file = open_plain_setting(path)?;
    setting_permissions(&file, waive).map_err(|e| std::io::Error::other(e.message))?;
    Ok(file)
}

fn open_plain_setting(path: &Path) -> std::io::Result<std::fs::File> {
    use windows::Win32::Foundation::GENERIC_READ;
    let file = OpenOptions::new().access_mode(GENERIC_READ.0 | READ_CONTROL.0).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0).open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err(std::io::Error::other("expected a plain settings file"));
    }
    Ok(file)
}

fn setting_permissions(file: &std::fs::File, waive: bool) -> Result<(), Refusal> {
    if waive {
        return Ok(());
    }
    permissions(file, Access::SettingsFile).map_err(|message| Refusal { message, waivable: true })
}

fn permissions(file: &std::fs::File, access: Access) -> Result<(), String> {
    let info = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
    let (mut descriptor, mut owner, mut acl) = (PSECURITY_DESCRIPTOR::default(), PSID::default(), std::ptr::null_mut::<ACL>());
    // SAFETY: GetSecurityInfo returns the owner and ACL inside the LocalAlloc buffer kept alive through all inspections below.
    unsafe {
        GetSecurityInfo(
            HANDLE(file.as_raw_handle()),
            SE_FILE_OBJECT,
            info,
            Some(&mut owner),
            None,
            Some(&mut acl),
            None,
            Some(&mut descriptor),
        )
        .ok()
        .map_err(|e| e.to_string())?;
        let _descriptor = Local(HLOCAL(descriptor.0));
        if owner.0.is_null() || acl.is_null() {
            return Err("missing owner or permissions".into());
        }
        if access == Access::Private {
            let mut string = PWSTR::null();
            ConvertSecurityDescriptorToStringSecurityDescriptorW(descriptor, SDDL_REVISION_1, info, &mut string, None)
                .map_err(|e| e.to_string())?;
            let _string = Local(HLOCAL(string.0.cast()));
            let sddl = string.to_string().map_err(|e| e.to_string())?;
            if sddl.replace("D:PAI(", "D:P(") != PRIVATE {
                return Err("expected TMR's administrator-only permissions".into());
            }
        } else {
            let mut owner_limited = false;
            let trusted_owner = trusted(owner)?;
            if access != Access::SettingsFile && !trusted_owner {
                return Err("directory owner can change its permissions".into());
            }
            for i in 0..(*acl).AceCount {
                let mut entry = std::ptr::null_mut();
                GetAce(acl, i.into(), &mut entry).map_err(|e| e.to_string())?;
                let header = &*entry.cast::<ACE_HEADER>();
                if u32::from(header.AceFlags) & INHERIT_ONLY_ACE.0 != 0 || u32::from(header.AceType) == ACCESS_DENIED_ACE_TYPE {
                    continue;
                }
                if u32::from(header.AceType) != ACCESS_ALLOWED_ACE_TYPE {
                    return Err("unsupported permission entry on parent".into());
                }
                let allow = &*entry.cast::<ACCESS_ALLOWED_ACE>();
                // List/read/traverse and creating a sibling do not allow changing or replacing an existing child. Each child is checked.
                const SAFE: u32 = 0x0012_00af; // READ_CONTROL, SYNCHRONIZE, read attributes/EA/data, execute, add file/subdirectory
                let principal = sid_string(PSID((&raw const allow.SidStart).cast_mut().cast()))?;
                owner_limited |= principal == "S-1-3-4";
                let safe = if access == Access::Ancestor { SAFE } else { SAFE & !6 };
                if allow.Mask & !safe != 0 && !trusted_name(&principal) {
                    return Err(rejected_grant(&principal, allow.Mask));
                }
            }
            if access == Access::SettingsFile && !trusted_owner && !owner_limited {
                return Err("untrusted file owner can change its permissions".into());
            }
        }
    }
    Ok(())
}

fn trusted_name(sid: &str) -> bool {
    matches!(sid, "S-1-5-18" | "S-1-5-32-544" | TRUSTED_INSTALLER)
}

/// Describe the rejected allow entry. Account lookup is best effort and happens only after refusing the entry.
fn rejected_grant(sid: &str, mask: u32) -> String {
    use windows::Win32::Storage::FileSystem::{
        DELETE, FILE_ALL_ACCESS, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE, READ_CONTROL, SYNCHRONIZE,
    };

    const MODIFY: u32 = FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0 | FILE_GENERIC_EXECUTE.0 | DELETE.0;
    const FULL: u32 = FILE_ALL_ACCESS.0;
    const WRITE: u32 = FILE_GENERIC_WRITE.0;
    const WRITE_DATA_AND_ATTRIBUTES: u32 = WRITE & !READ_CONTROL.0;
    let rights = match mask | SYNCHRONIZE.0 {
        MODIFY => "Modify access".into(),
        FULL => "Full control".into(),
        WRITE | WRITE_DATA_AND_ATTRIBUTES => "Write access".into(),
        _ => format!("custom access (mask 0x{mask:08X})"),
    };
    let account = sid.parse().ok().and_then(|sid| crate::memory::lsa::account_name(&sid).ok());
    let account = account.map_or_else(|| sid.to_owned(), |account| format!("{} ({sid})", account.name));
    format!("Windows permission entry grants {rights} to {account}")
}

fn trusted(sid: PSID) -> Result<bool, String> {
    Ok(trusted_name(&sid_string(sid)?))
}

fn sid_string(sid: PSID) -> Result<String, String> {
    let mut string = PWSTR::null();
    // SAFETY: the SID comes from the descriptor held by check. The allocated string is valid until its guard drops.
    unsafe {
        ConvertSidToStringSidW(sid, &mut string).map_err(|e| e.to_string())?;
        let _string = Local(HLOCAL(string.0.cast()));
        string.to_string().map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejected_grant_reports_the_permission_and_preserves_an_unresolved_sid() {
        let sid = "S-1-5-32-4294967295";
        assert_eq!(rejected_grant(sid, 0x0013_01bf), format!("Windows permission entry grants Modify access to {sid}"));
        assert_eq!(rejected_grant(sid, 0x0000_0040), format!("Windows permission entry grants custom access (mask 0x00000040) to {sid}"));
    }

    #[test]
    fn companion_launch_checks_nested_dependencies() {
        if !crate::memory::privileges::is_elevated() {
            return;
        }
        let root = crate::home::dir().join("checked-companion");
        let plugins = root.join("plugins");
        private_directory(&root).unwrap();
        private_directory(&plugins).unwrap();
        let dll = plugins.join("fixture.dll");
        std::fs::write(&dll, b"fixture").unwrap();
        assert!(check_companion_install(&root).is_ok());
        // A directory link cannot supply trusted DLLs, even when it points back into this protected tree.
        std::os::windows::fs::symlink_dir(&plugins, root.join("redirected")).unwrap();
        assert!(check_companion_install(&root).is_err());
    }

    #[test]
    fn elevated_override_requires_an_absolute_local_folder() {
        for path in [r".", r"D:relative", r"D:\", r"D:\storage\..\tmr", r"\\server\share\data"] {
            assert!(open(Some(Path::new(path))).unwrap_err().to_string().contains("absolute path"), "{path}");
        }
    }

    #[test]
    fn writable_ancestor_reports_the_requested_home_and_rejected_grant() {
        if !crate::memory::privileges::is_elevated() {
            return;
        }
        let parent = crate::home::dir().join("parent-permission-report");
        private_directory(&parent).unwrap();
        crate::atomic_file::icacls(&parent, &["/grant", "*S-1-5-32-545:(M)"]);
        let requested = parent.join("storage");
        let refusal = open(Some(&requested)).unwrap_err();
        assert!(refusal.waivable, "{refusal}");
        let message = refusal.explained();
        assert!(message.contains(&format!("administrator storage \"{}\"", requested.display())), "{message}");
        assert!(message.contains(&format!("Protection check failed for \"{}\"", parent.display())), "{message}");
        assert!(message.contains("Modify access to ") && message.contains("S-1-5-32-545"), "{message}");
        assert!(!requested.exists());
    }

    #[test]
    fn protected_override_directories_can_be_reopened() {
        if !crate::memory::privileges::is_elevated() {
            return;
        }
        let home = crate::home::dir().join("alternate");
        for _ in 0..2 {
            assert_eq!(open(Some(&home)).unwrap(), home);
            for child in ["settings", "configs", "results", "logs"] {
                check(&home.join(child), Access::Private).unwrap();
            }
        }
    }

    #[test]
    fn administrator_commands_require_a_protected_file_and_directory() {
        if !crate::memory::privileges::is_elevated() {
            return;
        }
        let dir = crate::home::dir().join("notification-scripts");
        private_directory(&dir).unwrap();
        let script = dir.join("notify.ps1");
        std::fs::write(&script, b"# test fixture").unwrap();
        check_command(&script).unwrap();
        let link = dir.join("linked.ps1");
        if crate::atomic_file::symlink(&script, &link) {
            assert!(check_command(&link).is_err());
        }
        crate::atomic_file::icacls(&script, &["/grant", "*S-1-5-32-545:(W)"]);
        let message = check_command(&script).unwrap_err();
        assert!(message.contains(&script.display().to_string()) && message.contains("Write access to "), "{message}");
        assert!(message.contains("S-1-5-32-545"), "{message}");
        crate::atomic_file::icacls(&script, &["/remove:g", "*S-1-5-32-545"]);
        check_command(&script).unwrap();
        crate::atomic_file::icacls(&dir, &["/grant", "*S-1-5-32-545:(WD)"]);
        assert!(check_command(&script).is_err(), "Users can plant a DLL beside an executable");
    }

    #[test]
    fn damaged_admin_settings_are_reported_and_preserved_in_place() {
        use std::io::Write;

        use crate::app_config::AppConfig;
        use crate::{home, settings_file};
        if !crate::memory::privileges::is_elevated() {
            return;
        }
        assert!(home::dir().starts_with(test_parent().unwrap()));
        let p = home::dir().join("settings").join(format!("test-corrupt-{}.json", std::process::id()));
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&p).unwrap();
        file.write_all(b"invalid JSON").unwrap();
        drop(file);
        assert!(AppConfig::load_for_setup(&p).1.is_some());
        assert!(AppConfig::default().save(&p).is_err());
        assert!(settings_file::keep_aside(&p).is_err());
        assert!(!p.with_added_extension("unreadable").exists());
        assert_eq!(home::read_settings(&p).unwrap(), b"invalid JSON");
        std::fs::remove_file(p).unwrap();
    }

    #[test]
    fn consent_requires_a_protected_file_and_revocation_survives_a_settings_save() {
        if !crate::memory::privileges::is_elevated() {
            return;
        }
        let settings = crate::home::dir().join("consent-test");
        private_directory(&settings).unwrap();
        private_directory(&settings).unwrap();
        let switch = settings.join("allow-window");
        let prefs = settings.join("window.json");
        assert!(!consent(&switch, Switch::Window));
        set_consent(&switch, Switch::Window, true).unwrap();
        assert!(consent(&switch, Switch::Window));
        assert!(!consent(&switch, Switch::Unprotected), "each switch has its own record");
        set_consent(&switch, Switch::Window, false).unwrap();
        crate::settings_file::save(&prefs, b"{}").unwrap();
        assert_eq!(crate::home::read_settings_file(&prefs, true).unwrap(), b"{}");
        assert!(!consent(&switch, Switch::Window));
        // A directory with precisely the administrator-home descriptor is still just a directory.
        private_directory(&switch).unwrap();
        assert!(!consent(&switch, Switch::Window));
        assert!(set_consent(&switch, Switch::Window, true).is_err());
    }

    #[test]
    fn only_a_refusal_of_who_can_change_a_location_offers_the_override() {
        assert_eq!(Refusal::from("Expected a fixed local drive.").explained(), "Expected a fixed local drive.");
        let grant = Refusal { message: "Protection check failed".into(), waivable: true }.context(|e| format!("Cannot use X. {e}"));
        let text = grant.explained();
        assert!(text.starts_with("Cannot use X. Protection check failed\n") && text.contains("--allow-unprotected"), "{text}");
    }

    /// The standard TMR leaves a refusal of who can change a location to its helper, which can ask; the helper asks about the first one.
    #[test]
    fn only_the_helper_decides_on_installs_other_accounts_can_change() {
        if !crate::memory::privileges::is_elevated() {
            return;
        }
        let open = crate::home::dir().join("companion-open");
        let install = open.join("Companion");
        private_directory(&open).unwrap();
        private_directory(&install).unwrap();
        std::fs::write(install.join("companion.exe"), b"fixture").unwrap();
        crate::atomic_file::icacls(&open, &["/grant", "*S-1-5-32-545:(M)"]);
        assert_eq!(leave_waivable(companion_install(&install)), Ok(()));
        let asked = first_waivable([Ok(()), companion_install(&install)]).unwrap();
        assert!(asked.contains("Cannot use companion installation") && asked.contains("Modify access to "), "{asked}");
        let linked = crate::home::dir().join("companion-linked");
        private_directory(&linked).unwrap();
        std::os::windows::fs::symlink_dir(&install, linked.join("plugins")).unwrap();
        let refused = leave_waivable(companion_install(&linked)).unwrap_err();
        assert!(refused.contains("expected a plain"), "{refused}");
        assert_eq!(first_waivable([companion_install(&linked)]), None, "a link is no question: it is refused");
    }

    #[test]
    fn a_waiver_skips_owner_and_permission_checks_but_never_accepts_a_link() {
        if !crate::memory::privileges::is_elevated() {
            return;
        }
        let parent = crate::home::dir().join("waived-parent");
        private_directory(&parent).unwrap();
        crate::atomic_file::icacls(&parent, &["/grant", "*S-1-5-32-545:(M)"]);
        assert!(check_as(&parent, Access::Ancestor, false).unwrap_err().waivable);
        check_as(&parent, Access::Ancestor, true).unwrap();
        let link = crate::home::dir().join("waived-link");
        std::os::windows::fs::symlink_dir(&parent, &link).unwrap();
        let refusal = check_as(&link, Access::Ancestor, true).unwrap_err();
        assert!(!refusal.waivable && refusal.to_string().contains("expected a plain directory"), "{refusal}");
    }

    /// The saved switch is read past the folders above the home, which it waives, but never from a home or record that fails its own check.
    #[test]
    fn the_saved_waiver_needs_a_protected_home_but_not_protected_parents() {
        if !crate::memory::privileges::is_elevated() {
            return;
        }
        let sid = "S-1-5-21-1-2-3-1001";
        let parent = crate::home::dir().join("waiver-parent");
        let linked = crate::home::dir().join("waiver-linked-parent");
        let home = parent.join("home");
        let settings = home.join("settings");
        private_directory(&parent).unwrap();
        private_directory(&home).unwrap();
        private_directory(&settings).unwrap();
        crate::atomic_file::icacls(&parent, &["/grant", "*S-1-5-32-545:(M)"]);
        assert!(open(Some(&home)).unwrap_err().waivable, "the parent grant refuses the home");
        assert!(!saved_waiver(Some(&home), sid), "no switch saved");
        set_consent(&Switch::Window.path(&home, sid), Switch::Window, true).unwrap();
        assert!(!saved_waiver(Some(&home), sid), "the administrator switch is not this one");
        set_consent(&Switch::Unprotected.path(&home, sid), Switch::Unprotected, true).unwrap();
        assert!(saved_waiver(Some(&home), sid));
        assert!(!saved_waiver(Some(&home), "S-1-5-21-1-2-3-1002"), "another account's");
        std::os::windows::fs::symlink_dir(&parent, &linked).unwrap();
        assert!(!saved_waiver(Some(&linked.join("home")), sid), "the same home reached through a link above it");
        crate::atomic_file::icacls(&settings, &["/grant", "*S-1-5-32-545:(M)"]);
        assert!(!saved_waiver(Some(&home), sid), "a settings folder others can change");
    }
}
