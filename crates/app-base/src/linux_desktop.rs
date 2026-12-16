//! Desktop integration on Linux: the install folder (`~/.local/share/rusty-teams`),
//! the `.desktop` entry and the menu icon.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// Matches the window's app id, so KDE pairs the window with the entry.
pub const DESKTOP_ID: &str = "rusty-teams";
/// Name the `.desktop` entry, the tray and `hicolor` use for the icon.
pub const ICON_NAME: &str = "rusty-teams";
pub const BINARY_FILE_NAME: &str = "teams";
pub const ICON_SIZES: [u32; 7] = [256, 128, 64, 48, 32, 24, 16];
const INSTALL_FOLDER: &str = "rusty-teams";
/// Marks the hidden entries written for `--account` instances, so uninstall finds them.
const ACCOUNT_ENTRY_KEY: &str = "X-Rusty-Teams-Account";
const DONT_ASK_META_KEY: &str = "linux.install.dont_ask";

/// Cargo marks its target folder with `CACHEDIR.TAG`; a binary in
/// `target/<profile>/` is build output and is copied, not moved, on install.
pub fn is_build_output(executable: &Path) -> bool {
    executable
        .parent()
        .and_then(Path::parent)
        .is_some_and(|target| target.join("CACHEDIR.TAG").is_file())
}

/// Paths below the XDG data folder (`~/.local/share`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    data_dir: PathBuf,
}

impl Layout {
    pub fn new(data_dir: impl Into<PathBuf>) -> Layout {
        Layout {
            data_dir: data_dir.into(),
        }
    }

    pub fn current() -> Option<Layout> {
        directories::BaseDirs::new().map(|base| Layout::new(base.data_dir()))
    }

    pub fn applications_dir(&self) -> PathBuf {
        self.data_dir.join("applications")
    }

    pub fn install_dir(&self) -> PathBuf {
        self.data_dir.join(INSTALL_FOLDER)
    }

    pub fn installed_binary(&self) -> PathBuf {
        self.install_dir().join(BINARY_FILE_NAME)
    }

    pub fn desktop_file(&self) -> PathBuf {
        self.applications_dir()
            .join(format!("{DESKTOP_ID}.desktop"))
    }

    /// The hidden entry of a named account. Its file name matches the instance's Wayland app
    /// id (`rusty-teams-<name>`), which is how GNOME and KDE find a window's icon.
    pub fn account_desktop_file(&self, account: &str) -> PathBuf {
        self.applications_dir().join(format!(
            "{}.desktop",
            store::account::scoped_for(DESKTOP_ID, Some(account))
        ))
    }

    pub fn icons_dir(&self) -> PathBuf {
        self.data_dir.join("icons").join("hicolor")
    }

    /// Where the tray's one-colour glyphs go, see `notify::platform::linux_tray`.
    pub fn tray_glyph_file(&self, name: &str) -> PathBuf {
        self.icons_dir()
            .join("symbolic")
            .join("apps")
            .join(format!("{name}.svg"))
    }

    pub fn icon_file(&self, size: u32) -> PathBuf {
        self.icons_dir()
            .join(format!("{size}x{size}"))
            .join("apps")
            .join(format!("{ICON_NAME}.png"))
    }

    /// Present while the user's `hicolor` holds an app icon they chose over the default;
    /// the AppImage's AppRun then leaves those icons alone.
    pub fn chosen_icon_marker(&self) -> PathBuf {
        self.install_dir().join("chosen-app-icon")
    }

    pub fn largest_icon(&self) -> PathBuf {
        self.icon_file(ICON_SIZES[0])
    }
}

pub fn is_installed(executable: &Path, layout: &Layout) -> bool {
    let install_dir = layout.install_dir();
    let canonical = |path: &Path| fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    executable
        .parent()
        .is_some_and(|parent| canonical(parent) == canonical(&install_dir))
}

/// Installed by a deb/rpm (under `/usr` or `/opt`), a Flatpak (under `/app`), Nix (under
/// `/nix/store`) or started from an AppImage, whose runtime sets `APPIMAGE`. Those bring their
/// own menu entry and updates, so the app does not offer to install itself (and, outside the
/// install folder, never updates itself).
pub fn is_packaged(executable: &Path, appimage: Option<&std::ffi::OsStr>) -> bool {
    appimage.is_some_and(|path| !path.is_empty())
        || executable.starts_with("/usr")
        || executable.starts_with("/opt")
        || executable.starts_with("/app")
        || executable.starts_with("/nix/store")
}

pub fn should_offer_install(executable: &Path, layout: &Layout, dont_ask: bool) -> bool {
    !dont_ask && !is_installed(executable, layout)
}

pub fn dont_ask_again(store: &store::Store) -> bool {
    store.meta(DONT_ASK_META_KEY).ok().flatten().as_deref() == Some("1")
}

pub fn set_dont_ask_again(store: &store::Store) {
    let _ = store.set_meta(DONT_ASK_META_KEY, "1");
}

/// Brings the install question back on the next start.
pub fn ask_again(store: &store::Store) {
    let _ = store.set_meta(DONT_ASK_META_KEY, "0");
}

/// The tray's one-colour glyphs in the user's `hicolor`: plain, and with the unread dot.
pub const TRAY_GLYPH_NAMES: [&str; 2] = [
    "rusty-teams-tray-symbolic",
    "rusty-teams-tray-unread-symbolic",
];

/// Removes the menu entry and the installed binary (with a staged update). Sign-in
/// and cache stay. A running installed copy keeps running.
pub fn uninstall(layout: &Layout) -> io::Result<()> {
    remove(layout.chosen_icon_marker())?;
    remove(layout.desktop_file())?;
    remove_account_desktop_entries(layout)?;
    let install_dir = layout.install_dir();
    remove(layout.installed_binary())?;
    remove(install_dir.join(format!("{BINARY_FILE_NAME}.old")))?;
    if install_dir.join("update").is_dir() {
        fs::remove_dir_all(install_dir.join("update"))?;
    }
    for size in ICON_SIZES {
        remove(layout.icon_file(size))?;
    }
    for name in TRAY_GLYPH_NAMES {
        remove(layout.tray_glyph_file(name))?;
    }
    // Only when empty: anything else in there belongs to the user.
    let _ = fs::remove_dir(&install_dir);
    refresh_desktop_caches(layout);
    Ok(())
}

/// Deletes a file; one that is already gone is fine.
fn remove(path: PathBuf) -> io::Result<()> {
    match fs::remove_file(&path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Puts the binary into the install folder (copied when it is build output, moved
/// otherwise), writes the `.desktop` entry and returns the new path. An older
/// installed binary is replaced.
pub fn install_binary(executable: &Path, layout: &Layout) -> io::Result<PathBuf> {
    let target = layout.installed_binary();
    fs::create_dir_all(layout.install_dir())?;
    if fs::canonicalize(executable).ok() != fs::canonicalize(&target).ok() {
        if is_build_output(executable) {
            copy_file(executable, &target)?;
        } else {
            move_file(executable, &target)?;
        }
    }
    make_executable(&target)?;
    install_icon(layout, crate::appearance::AppIcon::RustyTeams.png()).map_err(io::Error::other)?;
    write_desktop_entry(layout, &target)?;
    refresh_desktop_caches(layout);
    Ok(target)
}

/// `rename`, or copy and delete when the source is on another file system.
fn move_file(from: &Path, to: &Path) -> io::Result<()> {
    if fs::rename(from, to).is_ok() {
        return Ok(());
    }
    copy_file(from, to)?;
    let _ = fs::remove_file(from);
    Ok(())
}

/// Copies through a temporary file and renames it into place, so a running older
/// binary at `to` is replaced instead of written over.
fn copy_file(from: &Path, to: &Path) -> io::Result<()> {
    let partial = to.with_extension("partial");
    fs::copy(from, &partial)?;
    fs::rename(&partial, to).inspect_err(|_| {
        let _ = fs::remove_file(&partial);
    })
}

fn make_executable(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let mut permissions = fs::metadata(path)?.permissions();
    permissions.set_mode(permissions.mode() | 0o755);
    fs::set_permissions(path, permissions)
}

/// Quotes a path for the `Exec` key of a desktop entry.
fn exec_quoted(path: &Path) -> String {
    let mut quoted = String::from("\"");
    for character in path.display().to_string().chars() {
        if matches!(character, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        if character == '%' {
            quoted.push('%');
        }
        quoted.push(character);
    }
    quoted.push('"');
    quoted
}

pub fn desktop_entry(executable: &Path) -> String {
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name={name}\n\
         GenericName=Microsoft Teams client\n\
         Comment=A fast, native Microsoft Teams chat client\n\
         Exec={exec}\n\
         TryExec={try_exec}\n\
         Icon={ICON_NAME}\n\
         StartupWMClass={DESKTOP_ID}\n\
         Terminal=false\n\
         Categories=Network;InstantMessaging;Chat;\n\
         Keywords=Teams;Chat;Microsoft;\n",
        name = crate::APP_NAME,
        exec = exec_quoted(executable),
        try_exec = executable.display(),
    )
}

/// The entry of a `--account` instance: hidden from the menu (`NoDisplay`), it only gives the
/// instance's windows, whose app id is `rusty-teams-<name>`, the app's icon and name in the
/// dock and task switcher. `Exec` starts the same account again from a pinned dock icon.
pub fn account_desktop_entry(executable: &Path, account: &str) -> String {
    let app_id = store::account::scoped_for(DESKTOP_ID, Some(account));
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name={name} ({account})\n\
         Exec={exec} --account {account}\n\
         Icon={ICON_NAME}\n\
         StartupWMClass={app_id}\n\
         NoDisplay=true\n\
         Terminal=false\n\
         {ACCOUNT_ENTRY_KEY}={account}\n",
        name = crate::APP_NAME,
        exec = exec_quoted(executable),
    )
}

/// What a desktop entry should start: the AppImage file (the running binary sits in a mount
/// that is gone after exit), the bare name for Nix (the store path changes with every update)
/// or the running binary. `APPIMAGE` counts only while the binary runs from the AppImage's
/// mount (`APPDIR`): a copy started from a process the AppImage launched inherits both.
pub fn launch_executable(
    executable: PathBuf,
    appimage: Option<&std::ffi::OsStr>,
    appdir: Option<&std::ffi::OsStr>,
) -> PathBuf {
    if let Some(appimage) = appimage.filter(|path| !path.is_empty())
        && appdir.is_some_and(|appdir| !appdir.is_empty() && executable.starts_with(appdir))
    {
        return PathBuf::from(appimage);
    }
    match executable.file_name() {
        Some(name) if executable.starts_with("/nix/store") => name.into(),
        _ => executable,
    }
}

/// Whether the `rusty-teams` icon is installed, for the user or system-wide; without it an entry
/// cannot give a window the icon.
pub fn icon_installed(layout: &Layout) -> bool {
    let system = Layout::new("/usr/share");
    ICON_SIZES
        .iter()
        .any(|size| layout.icon_file(*size).is_file() || system.icon_file(*size).is_file())
}

/// Writes the account's hidden entry unless it is already there as it would be written.
/// Returns whether it wrote one.
pub fn ensure_account_desktop_entry(
    layout: &Layout,
    executable: &Path,
    account: &str,
) -> io::Result<bool> {
    let path = layout.account_desktop_file(account);
    let entry = account_desktop_entry(executable, account);
    if fs::read_to_string(&path).is_ok_and(|current| current == entry) {
        return Ok(false);
    }
    fs::create_dir_all(layout.applications_dir())?;
    fs::write(path, entry)?;
    Ok(true)
}

/// Removes every entry `ensure_account_desktop_entry` wrote, and nothing else.
fn remove_account_desktop_entries(layout: &Layout) -> io::Result<()> {
    let entries = match fs::read_dir(layout.applications_dir()) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let prefix = format!("{DESKTOP_ID}-");
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(file_name) = file_name.to_str() else {
            continue;
        };
        let ours = file_name.starts_with(&prefix)
            && file_name.ends_with(".desktop")
            && fs::read_to_string(entry.path()).is_ok_and(|text| {
                text.lines()
                    .any(|line| line.starts_with(&format!("{ACCOUNT_ENTRY_KEY}=")))
            });
        if ours {
            remove(entry.path())?;
        }
    }
    Ok(())
}

pub fn write_desktop_entry(layout: &Layout, executable: &Path) -> io::Result<()> {
    fs::create_dir_all(layout.applications_dir())?;
    fs::write(layout.desktop_file(), desktop_entry(executable))
}

/// Lets the menu and task manager pick up a new entry or icon right away. Every tool
/// is optional; whatever is missing is skipped.
pub fn refresh_desktop_caches(layout: &Layout) {
    let applications = layout.applications_dir();
    let icons = layout.icons_dir();
    std::thread::spawn(move || {
        let run = |program: &str, arguments: &[&std::ffi::OsStr]| {
            let _ = std::process::Command::new(program)
                .args(arguments)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        };
        run("update-desktop-database", &[applications.as_os_str()]);
        run(
            "gtk-update-icon-cache",
            &["-f".as_ref(), "-t".as_ref(), icons.as_os_str()],
        );
        run("kbuildsycoca6", &[]);
        run("kbuildsycoca5", &[]);
    });
}

/// GNOME and KDE draw the dock and app grid from the `.desktop` entry's icon, which a
/// Wayland window cannot replace, so the chosen app icon goes into the user's `hicolor`.
/// Writes run one at a time and only the latest choice is applied.
pub fn show_app_icon(bytes: &'static [u8], is_default: bool) {
    static LATEST: AtomicU64 = AtomicU64::new(0);
    static WRITING: Mutex<()> = Mutex::new(());
    // A Flatpak's data folder and icon name are its own; nothing reads a copy written there.
    if std::env::var_os("FLATPAK_ID").is_some() {
        return;
    }
    let Some(layout) = Layout::current() else {
        return;
    };
    let request = LATEST.fetch_add(1, Ordering::SeqCst) + 1;
    std::thread::spawn(move || {
        let _writing = WRITING
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if LATEST.load(Ordering::SeqCst) != request {
            return;
        }
        let plan = icon_plan(&layout, bytes, is_default);
        let applied = match plan {
            IconPlan::Keep => true,
            IconPlan::Write => install_icon(&layout, bytes).is_ok(),
            IconPlan::Remove => ICON_SIZES
                .iter()
                .all(|size| remove(layout.icon_file(*size)).is_ok()),
        };
        let changed = applied && plan != IconPlan::Keep;
        let marker = layout.chosen_icon_marker();
        if is_default {
            if applied {
                let _ = remove(marker);
            }
        } else if fs::create_dir_all(layout.install_dir()).is_ok() {
            let _ = fs::write(marker, b"");
        }
        if changed {
            refresh_desktop_caches(&layout);
        }
    });
}

#[derive(Debug, PartialEq, Eq)]
enum IconPlan {
    Keep,
    Write,
    Remove,
}

/// A chosen icon is written when the user's copy differs. For the default icon only a copy
/// this app wrote (one of the `alternatives`) is replaced: the installers (AppRun, self-install) put
/// their own default there, and a package (deb, rpm) ships it system-wide, where a user
/// copy would hide its updates, so then the copy is removed instead.
fn icon_plan(layout: &Layout, bytes: &[u8], is_default: bool) -> IconPlan {
    if !is_default {
        let current = fs::read(layout.largest_icon()).ok();
        return match (current, resized_png(bytes, ICON_SIZES[0])) {
            (Some(current), Some(wanted)) if current == wanted => IconPlan::Keep,
            _ => IconPlan::Write,
        };
    }
    // The marker outlives icons that no longer exist (the removed Microsoft Teams one).
    let ours = layout.chosen_icon_marker().exists();
    match ours {
        false => IconPlan::Keep,
        true if layout.desktop_file().exists() => IconPlan::Write,
        true => IconPlan::Remove,
    }
}

fn resized_png(bytes: &[u8], size: u32) -> Option<Vec<u8>> {
    let decoded = image::load_from_memory(bytes).ok()?;
    let resized = decoded.resize_exact(size, size, image::imageops::FilterType::Lanczos3);
    let mut png = Vec::new();
    resized
        .write_to(&mut io::Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    Some(png)
}

/// Writes the menu icon into `hicolor` in every size of [`ICON_SIZES`].
pub fn install_icon(layout: &Layout, bytes: &[u8]) -> Result<(), String> {
    image::load_from_memory(bytes).map_err(|error| error.to_string())?;
    for size in ICON_SIZES {
        let png = resized_png(bytes, size).ok_or("the icon could not be resized")?;
        let path = layout.icon_file(size);
        if let Some(directory) = path.parent() {
            fs::create_dir_all(directory).map_err(|error| error.to_string())?;
        }
        let partial = path.with_extension("partial");
        fs::write(&partial, &png).map_err(|error| error.to_string())?;
        fs::rename(&partial, &path).map_err(|error| error.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(size: u32) -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(size, size, image::Rgba([80, 90, 200, 255]));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut io::Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        bytes
    }

    #[test]
    fn layout_follows_the_xdg_data_folder() {
        let layout = Layout::new("/home/a/.local/share");
        assert_eq!(
            layout.installed_binary(),
            Path::new("/home/a/.local/share/rusty-teams/teams")
        );
        assert_eq!(
            layout.desktop_file(),
            Path::new("/home/a/.local/share/applications/rusty-teams.desktop")
        );
        assert_eq!(
            layout.icon_file(48),
            Path::new("/home/a/.local/share/icons/hicolor/48x48/apps/rusty-teams.png")
        );
    }

    #[test]
    fn package_and_appimage_installs_count_as_packaged() {
        use std::ffi::OsStr;
        assert!(is_packaged(Path::new("/usr/bin/teams"), None));
        assert!(is_packaged(Path::new("/opt/rusty-teams/teams"), None));
        assert!(is_packaged(Path::new("/app/bin/teams"), None));
        assert!(is_packaged(
            Path::new("/nix/store/0c9yrd3m1s3jvw0fsgnmj4bz4ga7bykq-rusty-teams-0.7.0/bin/teams"),
            None
        ));
        assert!(!is_packaged(Path::new("/nix/storeroom/teams"), None));
        assert!(is_packaged(
            Path::new("/tmp/.mount_teamsAbc/usr/bin/teams"),
            Some(OsStr::new("/home/a/Apps/rusty-teams.AppImage"))
        ));
        assert!(!is_packaged(Path::new("/home/a/Downloads/teams"), None));
        assert!(!is_packaged(
            Path::new("/home/a/.local/share/rusty-teams/teams"),
            Some(OsStr::new(""))
        ));
        assert!(!is_packaged(Path::new("/usrlocal/teams"), None));
    }

    #[test]
    fn the_entry_starts_the_binary_and_matches_the_window() {
        let entry = desktop_entry(Path::new("/home/a/my apps/te\"a$ms"));
        assert!(entry.starts_with("[Desktop Entry]\n"));
        assert!(entry.contains("Exec=\"/home/a/my apps/te\\\"a\\$ms\"\n"));
        assert!(entry.contains("Icon=rusty-teams\n"));
        assert!(entry.contains("StartupWMClass=rusty-teams\n"));
    }

    fn assert_installed(installed: &Path, layout: &Layout, content: &[u8]) {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(installed, layout.installed_binary());
        assert_eq!(fs::read(installed).unwrap(), content);
        assert_eq!(
            fs::metadata(installed).unwrap().permissions().mode() & 0o111,
            0o111
        );
        let entry = fs::read_to_string(layout.desktop_file()).unwrap();
        assert!(entry.contains(&installed.display().to_string()));
        assert!(!should_offer_install(installed, layout, false));
    }

    #[test]
    fn install_moves_a_downloaded_binary_and_writes_the_entry() {
        let home = tempfile::tempdir().unwrap();
        let downloads = home.path().join("Downloads");
        fs::create_dir_all(&downloads).unwrap();
        let binary = downloads.join("teams");
        fs::write(&binary, b"v1").unwrap();
        let layout = Layout::new(home.path().join("share"));
        assert!(should_offer_install(&binary, &layout, false));
        assert!(!should_offer_install(&binary, &layout, true));

        let installed = install_binary(&binary, &layout).unwrap();

        assert!(!binary.exists());
        assert_installed(&installed, &layout, b"v1");
        assert_eq!(install_binary(&installed, &layout).unwrap(), installed);
        assert_eq!(fs::read(&installed).unwrap(), b"v1");
    }

    #[test]
    fn install_copies_build_output_and_replaces_an_older_install() {
        let home = tempfile::tempdir().unwrap();
        let target = home.path().join("repo").join("target");
        fs::create_dir_all(target.join("release")).unwrap();
        fs::write(
            target.join("CACHEDIR.TAG"),
            b"Signature: 8a477f597d28d172789f06886806bc55",
        )
        .unwrap();
        let binary = target.join("release").join("teams");
        let layout = Layout::new(home.path().join("share"));
        fs::write(&binary, b"v1").unwrap();
        install_binary(&binary, &layout).unwrap();
        fs::write(&binary, b"v2").unwrap();

        let installed = install_binary(&binary, &layout).unwrap();

        assert!(is_build_output(&binary));
        assert!(binary.exists());
        assert_installed(&installed, &layout, b"v2");
        assert!(!layout.install_dir().join("teams.partial").exists());
    }

    #[test]
    fn an_account_entry_is_hidden_and_matches_the_account_window() {
        let entry = account_desktop_entry(Path::new("/home/a/my apps/teams"), "work");
        assert!(entry.contains("Exec=\"/home/a/my apps/teams\" --account work\n"));
        assert!(entry.contains("Icon=rusty-teams\n"));
        assert!(entry.contains("StartupWMClass=rusty-teams-work\n"));
        assert!(entry.contains("NoDisplay=true\n"));
        assert!(entry.contains("Name=Rusty Teams (work)\n"));
        let layout = Layout::new("/home/a/.local/share");
        assert_eq!(
            layout.account_desktop_file("work"),
            Path::new("/home/a/.local/share/applications/rusty-teams-work.desktop")
        );
    }

    #[test]
    fn an_account_entry_is_written_once_and_again_when_it_changes() {
        let home = tempfile::tempdir().unwrap();
        let layout = Layout::new(home.path());
        let binary = Path::new("/opt/teams");
        assert!(ensure_account_desktop_entry(&layout, binary, "work").unwrap());
        assert!(!ensure_account_desktop_entry(&layout, binary, "work").unwrap());
        assert!(
            ensure_account_desktop_entry(&layout, Path::new("/opt/new/teams"), "work").unwrap()
        );
        let written = fs::read_to_string(layout.account_desktop_file("work")).unwrap();
        assert!(written.contains("Exec=\"/opt/new/teams\" --account work\n"));
    }

    #[test]
    fn a_desktop_entry_starts_the_appimage_or_the_nix_name() {
        let running = PathBuf::from("/tmp/.mount_teamsX/usr/bin/teams");
        let appimage = Some("/home/a/Teams.AppImage".as_ref());
        let appdir = Some("/tmp/.mount_teamsX".as_ref());
        assert_eq!(
            launch_executable(running.clone(), appimage, appdir),
            Path::new("/home/a/Teams.AppImage")
        );
        assert_eq!(
            launch_executable(running.clone(), Some("".as_ref()), appdir),
            running
        );
        // Inherited from an AppImage-launched process by a copy that does not run from it.
        let installed = PathBuf::from("/home/a/.local/share/rusty-teams/teams");
        assert_eq!(
            launch_executable(installed.clone(), appimage, appdir),
            installed
        );
        assert_eq!(
            launch_executable(installed.clone(), appimage, None),
            installed
        );
        assert_eq!(
            launch_executable(
                PathBuf::from("/nix/store/abc-rusty-teams/bin/teams"),
                None,
                None
            ),
            Path::new("teams")
        );
    }

    #[test]
    fn the_icon_counts_as_installed_in_the_user_hicolor() {
        let home = tempfile::tempdir().unwrap();
        let layout = Layout::new(home.path());
        let user_icon = layout.icon_file(48);
        let installed_before = icon_installed(&layout);
        fs::create_dir_all(user_icon.parent().unwrap()).unwrap();
        fs::write(&user_icon, b"png").unwrap();
        assert!(icon_installed(&layout));
        // Without the user icon only a system-wide one counts.
        fs::remove_file(&user_icon).unwrap();
        assert_eq!(icon_installed(&layout), installed_before);
    }

    #[test]
    fn uninstall_removes_the_account_entries_it_wrote_and_nothing_else() {
        let home = tempfile::tempdir().unwrap();
        let layout = Layout::new(home.path());
        ensure_account_desktop_entry(&layout, Path::new("/opt/teams"), "work").unwrap();
        ensure_account_desktop_entry(&layout, Path::new("/opt/teams"), "home").unwrap();
        let foreign = layout.applications_dir().join("rusty-teams-custom.desktop");
        fs::write(&foreign, "[Desktop Entry]\nName=Mine\n").unwrap();
        uninstall(&layout).unwrap();
        assert!(!layout.account_desktop_file("work").exists());
        assert!(!layout.account_desktop_file("home").exists());
        assert!(foreign.is_file());
    }

    #[test]
    fn uninstall_removes_entry_binary_and_update_but_keeps_other_files() {
        let home = tempfile::tempdir().unwrap();
        let layout = Layout::new(home.path().join("share"));
        let downloads = home.path().join("Downloads");
        fs::create_dir_all(&downloads).unwrap();
        fs::write(downloads.join("teams"), b"v1").unwrap();
        install_binary(&downloads.join("teams"), &layout).unwrap();
        fs::create_dir_all(layout.install_dir().join("update")).unwrap();
        fs::write(layout.install_dir().join("update").join("teams"), b"v2").unwrap();

        uninstall(&layout).unwrap();

        assert!(!layout.desktop_file().exists());
        assert!(!layout.install_dir().exists());
        assert!(!layout.largest_icon().exists());
        uninstall(&layout).unwrap();

        fs::create_dir_all(layout.install_dir()).unwrap();
        fs::write(layout.install_dir().join("notes.txt"), b"mine").unwrap();
        uninstall(&layout).unwrap();
        assert!(layout.install_dir().join("notes.txt").exists());
    }

    #[test]
    fn a_chosen_icon_is_written_only_when_it_differs() {
        let folder = tempfile::tempdir().unwrap();
        let layout = Layout::new(folder.path());
        let red = colored_png([200, 60, 40, 255]);
        assert_eq!(icon_plan(&layout, &red, false), IconPlan::Write);
        install_icon(&layout, &red).unwrap();
        assert_eq!(icon_plan(&layout, &red, false), IconPlan::Keep);
    }

    #[test]
    fn the_default_icon_replaces_only_a_copy_this_app_wrote() {
        let folder = tempfile::tempdir().unwrap();
        let layout = Layout::new(folder.path());
        let (blue, red) = (png(300), colored_png([200, 60, 40, 255]));
        // Nothing there, or the installer's own default: left alone.
        assert_eq!(icon_plan(&layout, &blue, true), IconPlan::Keep);
        install_icon(&layout, &colored_png([10, 200, 10, 255])).unwrap();
        assert_eq!(icon_plan(&layout, &blue, true), IconPlan::Keep);
        // A chosen icon from before: removed for a package, restored for a self-install.
        install_icon(&layout, &red).unwrap();
        fs::create_dir_all(layout.install_dir()).unwrap();
        fs::write(layout.chosen_icon_marker(), b"").unwrap();
        assert_eq!(icon_plan(&layout, &blue, true), IconPlan::Remove);
        fs::create_dir_all(layout.applications_dir()).unwrap();
        fs::write(layout.desktop_file(), "[Desktop Entry]\n").unwrap();
        assert_eq!(icon_plan(&layout, &blue, true), IconPlan::Write);
    }

    fn colored_png(rgba: [u8; 4]) -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(300, 300, image::Rgba(rgba));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut io::Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        bytes
    }

    #[test]
    fn the_icon_lands_in_every_size() {
        let home = tempfile::tempdir().unwrap();
        let layout = Layout::new(home.path());
        install_icon(&layout, &png(300)).unwrap();
        for size in ICON_SIZES {
            let written = image::open(layout.icon_file(size)).unwrap();
            assert_eq!((written.width(), written.height()), (size, size));
        }
        assert!(install_icon(&layout, b"not an image").is_err());
    }
}
