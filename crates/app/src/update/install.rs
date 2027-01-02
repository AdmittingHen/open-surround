// SPDX-License-Identifier: AGPL-3.0-only
//! Putting a downloaded update in place, beside the running copy, and
//! handing over to it.
//!
//! The running copy keeps playing the whole time. Files it has open are
//! moved aside (Windows lets a running program be renamed; Linux and macOS
//! keep the old file alive until it closes), the new ones go where the old
//! ones were, and the new copy is started. It takes over from this one
//! (see [`crate::single::take_over`]) and then removes what's left of the
//! old version ([`cleanup_after_update`]).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::InstallKind;

/// Argument the new copy is started with.
pub const AFTER_UPDATE: &str = "--after-update";
/// Ending of files and folders moved aside during an update.
const OLD: &str = ".old";
/// Folder an update is unpacked into before it's moved in place.
const NEW_DIR: &str = ".update-new";

/// What happens once the update is in place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cutover {
    /// Start this; it takes over from the running copy.
    Launch {
        program: PathBuf,
        args: Vec<OsString>,
    },
    /// A helper finishes installing once this copy has quit, then starts
    /// the new one (Windows .msi, whose files can't be replaced while the
    /// app runs).
    QuitNow,
}

impl Cutover {
    fn app(program: PathBuf) -> Self {
        Self::Launch {
            program,
            args: vec![AFTER_UPDATE.into()],
        }
    }
}

/// Install `file` (already downloaded and checked) for this kind of
/// install. Blocks until it's in place (may wait on a permission prompt).
pub fn install(kind: &InstallKind, file: &Path) -> Result<Cutover, String> {
    let exe = super::exe().ok_or("can't tell where Open Surround is installed")?;
    let exe_name = exe
        .file_name()
        .map(PathBuf::from)
        .ok_or("can't tell where Open Surround is installed")?;
    match kind {
        InstallKind::WindowsSetup { dir } => {
            windows_setup(dir, file)?;
            Ok(Cutover::app(dir.join(exe_name)))
        }
        InstallKind::WindowsMsi => {
            windows_msi(file, &exe)?;
            Ok(Cutover::QuitNow)
        }
        InstallKind::WindowsPortable { dir } => {
            let new = fresh_dir(&dir.join(NEW_DIR))?;
            unzip(file, &new)?;
            replace_files(dir, &new)?;
            let _ = std::fs::remove_dir_all(&new);
            Ok(Cutover::app(dir.join(exe_name)))
        }
        InstallKind::Tarball { dir } => {
            let new = fresh_dir(&dir.join(NEW_DIR))?;
            untar(file, &new)?;
            replace_files(dir, &new)?;
            let _ = std::fs::remove_dir_all(&new);
            Ok(Cutover::app(dir.join(exe_name)))
        }
        InstallKind::AppImage { path } => {
            replace_appimage(path, file)?;
            Ok(Cutover::app(path.clone()))
        }
        InstallKind::Deb => {
            let apt = Path::new("/usr/bin/apt-get").exists();
            let f = file.as_os_str();
            if apt {
                run_as_admin_unix(
                    &[
                        "apt-get",
                        "install",
                        "-y",
                        "--reinstall",
                        "--allow-downgrades",
                    ],
                    f,
                )?;
            } else {
                run_as_admin_unix(&["dpkg", "-i"], f)?;
            }
            Ok(Cutover::app(exe))
        }
        InstallKind::Rpm => {
            run_as_admin_unix(&["rpm", "-U", "--replacepkgs"], file.as_os_str())?;
            Ok(Cutover::app(exe))
        }
        InstallKind::Flatpak { id, system } => {
            let scope = if *system { "--system" } else { "--user" };
            let out = Command::new("flatpak-spawn")
                .args([
                    "--host",
                    "flatpak",
                    "install",
                    scope,
                    "-y",
                    "--noninteractive",
                    "--reinstall",
                    "--bundle",
                ])
                .arg(file)
                .stdin(Stdio::null())
                .output()
                .map_err(|e| format!("couldn't run Flatpak: {e}"))?;
            if !out.status.success() {
                return Err(format!(
                    "Flatpak couldn't install the update: {}",
                    last_line(&out.stderr)
                ));
            }
            Ok(Cutover::Launch {
                program: "flatpak-spawn".into(),
                args: ["--host", "flatpak", "run", id.as_str(), AFTER_UPDATE]
                    .map(OsString::from)
                    .to_vec(),
            })
        }
        InstallKind::MacPkg { app } => {
            mac_pkg(file)?;
            Ok(Cutover::Launch {
                program: "/usr/bin/open".into(),
                args: vec![
                    "-n".into(),
                    app.into(),
                    "--args".into(),
                    AFTER_UPDATE.into(),
                ],
            })
        }
        InstallKind::Arch | InstallKind::Unknown => {
            Err("this kind of install can't be updated from the app".into())
        }
    }
}

/// Start the new copy (it outlives this one).
pub fn launch(c: &Cutover) -> Result<(), String> {
    let Cutover::Launch { program, args } = c else {
        return Ok(());
    };
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // The new AppImage sets these up for itself.
    for v in ["APPIMAGE", "APPDIR", "ARGV0", "OWD"] {
        cmd.env_remove(v);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP
        cmd.creation_flags(0x0000_0008 | 0x0000_0200);
    }
    cmd.spawn()
        .map(drop)
        .map_err(|e| format!("couldn't start the new version: {e}"))
}

/// In the new copy, once it has taken over: remove the old version's
/// leftovers and the download.
pub fn cleanup_after_update() {
    if let Some(dir) = super::exe().and_then(|e| e.parent().map(Path::to_path_buf)) {
        remove_leftovers(&dir);
    }
    let _ = std::fs::remove_dir_all(super::staging_dir());
}

fn remove_leftovers(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name();
        let name = name.to_string_lossy();
        if name.ends_with(OLD) || name == NEW_DIR {
            let p = e.path();
            // Ignore failures: in Program Files the installer does this.
            let _ = if p.is_dir() {
                std::fs::remove_dir_all(&p)
            } else {
                std::fs::remove_file(&p)
            };
        }
    }
}

fn fresh_dir(p: &Path) -> Result<PathBuf, String> {
    let _ = std::fs::remove_dir_all(p);
    std::fs::create_dir_all(p)
        .map_err(|e| format!("can't write next to the app ({}): {e}", p.display()))?;
    Ok(p.to_path_buf())
}

/// Move every entry of `new` into `dir`, setting aside what it replaces
/// as `name.old` (removed after the hand-over). Undoes itself on failure.
pub(crate) fn replace_files(dir: &Path, new: &Path) -> Result<(), String> {
    let entries: Vec<_> = std::fs::read_dir(new)
        .map_err(|e| format!("can't read the update: {e}"))?
        .flatten()
        .map(|e| e.file_name())
        .collect();
    if entries.is_empty() {
        return Err("the update is empty".into());
    }
    replace_named(dir, new, &entries)
}

fn replace_named(dir: &Path, new: &Path, entries: &[OsString]) -> Result<(), String> {
    let mut done: Vec<(PathBuf, Option<PathBuf>)> = Vec::new();
    let mut fail = None;
    for name in entries {
        let target = dir.join(name);
        let mut aside = None;
        if target.exists() {
            let mut old = name.clone();
            old.push(OLD);
            let old = dir.join(old);
            let _ = if old.is_dir() {
                std::fs::remove_dir_all(&old)
            } else {
                std::fs::remove_file(&old)
            };
            if let Err(e) = std::fs::rename(&target, &old) {
                fail = Some(format!("can't move {} aside: {e}", target.display()));
                break;
            }
            aside = Some(old);
        }
        if let Err(e) = std::fs::rename(new.join(name), &target) {
            if let Some(old) = &aside {
                let _ = std::fs::rename(old, &target);
            }
            fail = Some(format!("can't put {} in place: {e}", target.display()));
            break;
        }
        done.push((target, aside));
    }
    if let Some(e) = fail {
        // Put the old version back as it was.
        for (target, aside) in done.into_iter().rev() {
            let _ = if target.is_dir() {
                std::fs::remove_dir_all(&target)
            } else {
                std::fs::remove_file(&target)
            };
            if let Some(old) = aside {
                let _ = std::fs::rename(old, &target);
            }
        }
        return Err(e);
    }
    Ok(())
}

/// A path inside an archive, made safe: relative, no `..`; `strip` leading
/// parts dropped.
#[cfg(any(target_os = "linux", windows, test))]
fn safe_relative(p: &Path, strip: usize) -> Option<PathBuf> {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in p.components().skip(strip) {
        match c {
            Component::Normal(x) => out.push(x),
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

#[cfg(target_os = "linux")]
pub(crate) fn untar(file: &Path, into: &Path) -> Result<(), String> {
    let f = std::fs::File::open(file).map_err(|e| format!("can't open the update: {e}"))?;
    let mut a = tar::Archive::new(flate2::read::GzDecoder::new(f));
    a.set_preserve_permissions(true);
    let entries = a
        .entries()
        .map_err(|e| format!("the update is damaged: {e}"))?;
    for entry in entries {
        let mut entry = entry.map_err(|e| format!("the update is damaged: {e}"))?;
        let path = entry
            .path()
            .map_err(|e| format!("the update is damaged: {e}"))?;
        // The tarball holds one top folder (open-surround-0.1.0/…).
        let Some(rel) = safe_relative(&path, 1) else {
            continue;
        };
        let dest = into.join(rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("can't unpack the update: {e}"))?;
        }
        entry
            .unpack(&dest)
            .map_err(|e| format!("can't unpack the update: {e}"))?;
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn untar(_: &Path, _: &Path) -> Result<(), String> {
    Err("tarballs are for Linux".into())
}

#[cfg(windows)]
fn unzip(file: &Path, into: &Path) -> Result<(), String> {
    let f = std::fs::File::open(file).map_err(|e| format!("can't open the update: {e}"))?;
    let mut z = zip::ZipArchive::new(f).map_err(|e| format!("the update is damaged: {e}"))?;
    for i in 0..z.len() {
        let mut entry = z
            .by_index(i)
            .map_err(|e| format!("the update is damaged: {e}"))?;
        // Compress-Archive writes "\" separators; enclosed_name checks
        // for "..".
        let Some(rel) = entry.enclosed_name().and_then(|p| safe_relative(&p, 0)) else {
            continue;
        };
        let dest = into.join(rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&dest).map_err(|e| format!("can't unpack the update: {e}"))?;
            continue;
        }
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("can't unpack the update: {e}"))?;
        }
        let mut out =
            std::fs::File::create(&dest).map_err(|e| format!("can't unpack the update: {e}"))?;
        std::io::copy(&mut entry, &mut out).map_err(|e| format!("can't unpack the update: {e}"))?;
    }
    Ok(())
}

#[cfg(not(windows))]
fn unzip(_: &Path, _: &Path) -> Result<(), String> {
    Err("zip updates are for Windows".into())
}

fn replace_appimage(path: &Path, file: &Path) -> Result<(), String> {
    let dir = path.parent().ok_or("can't tell where the AppImage is")?;
    let name = path.file_name().ok_or("can't tell where the AppImage is")?;
    let mut tmp = OsString::from(".");
    tmp.push(name);
    tmp.push(".new");
    let tmp = dir.join(tmp);
    // Copy (the download may be on another drive), then swap in one step:
    // the running AppImage keeps its old file until it quits.
    std::fs::copy(file, &tmp).map_err(|e| format!("can't write next to the AppImage: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("can't make the new AppImage runnable: {e}"))?;
    }
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("can't replace the AppImage: {e}")
    })
}

fn last_line(bytes: &[u8]) -> String {
    let s = String::from_utf8_lossy(bytes);
    s.lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("no details")
        .trim()
        .to_owned()
}

/// Run a package tool as root through polkit (a password prompt).
fn run_as_admin_unix(cmd: &[&str], file: &std::ffi::OsStr) -> Result<(), String> {
    let out = Command::new("pkexec")
        .args(cmd)
        .arg(file)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("couldn't ask for permission (pkexec): {e}"))?;
    match out.status.code() {
        Some(0) => Ok(()),
        // pkexec: dismissed, or not allowed.
        Some(126 | 127) => Err("the update was cancelled (no permission given)".into()),
        _ => Err(format!(
            "the package manager couldn't install the update: {}",
            last_line(&out.stderr)
        )),
    }
}

/// `'…'` for PowerShell.
#[cfg(any(windows, test))]
fn ps_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

#[cfg(windows)]
fn hidden(cmd: &mut Command) -> &mut Command {
    use std::os::windows::process::CommandExt;
    // CREATE_NO_WINDOW
    cmd.creation_flags(0x0800_0000)
}

/// Windows Setup.exe in update mode, as admin (one prompt). It moves the
/// running files aside, writes the new ones, marks `update-ready` with our
/// process id, then waits for this copy to quit and removes the old files.
#[cfg(windows)]
fn windows_setup(dir: &Path, file: &Path) -> Result<(), String> {
    use std::time::{Duration, Instant};
    let pid = std::process::id();
    let marker = dir.join("update-ready");
    let script = format!(
        "$p = Start-Process -FilePath {} -ArgumentList '/S','/UPDATE','/PID={pid}' -Verb RunAs -PassThru; \
         if ($p) {{ $p.WaitForExit(); exit $p.ExitCode }} else {{ exit 1 }}",
        ps_quote(&file.to_string_lossy())
    );
    let mut child = hidden(Command::new("powershell.exe").args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        &script,
    ]))
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::piped())
    .spawn()
    .map_err(|e| format!("couldn't start the installer: {e}"))?;
    let started = Instant::now();
    loop {
        if std::fs::read_to_string(&marker).is_ok_and(|s| s.trim() == pid.to_string()) {
            return Ok(());
        }
        if let Ok(Some(status)) = child.try_wait() {
            if std::fs::read_to_string(&marker).is_ok_and(|s| s.trim() == pid.to_string()) {
                return Ok(());
            }
            let mut err = String::new();
            if let Some(mut e) = child.stderr.take() {
                let _ = std::io::Read::read_to_string(&mut e, &mut err);
            }
            return Err(if err.to_lowercase().contains("cancel") {
                "the update was cancelled (no admin permission given)".into()
            } else {
                format!(
                    "the installer stopped (code {:?}): {}",
                    status.code(),
                    last_line(err.as_bytes())
                )
            });
        }
        if started.elapsed() > Duration::from_secs(600) {
            return Err("the installer took too long".into());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[cfg(not(windows))]
fn windows_setup(_: &Path, _: &Path) -> Result<(), String> {
    Err("Windows only".into())
}

/// .msi: files in use can't be replaced, so a small hidden helper waits
/// for this copy to quit, runs the package as admin, then starts the app
/// again (the old one, unchanged, if the prompt was declined).
#[cfg(windows)]
fn windows_msi(file: &Path, exe: &Path) -> Result<(), String> {
    let pid = std::process::id();
    let script = format!(
        "Wait-Process -Id {pid} -ErrorAction SilentlyContinue; \
         try {{ Start-Process msiexec.exe -ArgumentList '/i',{},'/qn','/norestart' -Verb RunAs -Wait }} catch {{}}; \
         Start-Process -FilePath {} -ArgumentList '{}'",
        ps_quote(&format!("\"{}\"", file.display())),
        ps_quote(&exe.to_string_lossy()),
        AFTER_UPDATE
    );
    use std::os::windows::process::CommandExt;
    Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            &script,
        ])
        // CREATE_NO_WINDOW | DETACHED_PROCESS is not allowed together;
        // CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP keeps it running
        // after we quit.
        .creation_flags(0x0800_0000 | 0x0000_0200)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(drop)
        .map_err(|e| format!("couldn't start the installer: {e}"))
}

#[cfg(not(windows))]
fn windows_msi(_: &Path, _: &Path) -> Result<(), String> {
    Err("Windows only".into())
}

/// macOS: the .pkg through `installer`, as admin (password prompt).
fn mac_pkg(file: &Path) -> Result<(), String> {
    let path = file
        .to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    let script = format!(
        "do shell script \"/usr/sbin/installer -pkg \" & quoted form of \"{path}\" & \" -target /\" with administrator privileges"
    );
    let out = Command::new("/usr/bin/osascript")
        .args(["-e", &script])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("couldn't start the installer: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let err = String::from_utf8_lossy(&out.stderr);
    Err(
        if err.contains("-128") || err.to_lowercase().contains("cancel") {
            "the update was cancelled (no permission given)".into()
        } else {
            format!(
                "the installer couldn't install the update: {}",
                last_line(&out.stderr)
            )
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("os-update-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn files_are_swapped_and_the_old_ones_set_aside_then_removed() {
        let dir = tmp("swap");
        std::fs::write(dir.join("app"), "old").unwrap();
        std::fs::create_dir(dir.join("driver")).unwrap();
        std::fs::write(dir.join("driver/a.inf"), "old").unwrap();
        std::fs::write(dir.join("settings-i-keep"), "mine").unwrap();
        let new = dir.join(NEW_DIR);
        std::fs::create_dir_all(new.join("driver")).unwrap();
        std::fs::write(new.join("app"), "new").unwrap();
        std::fs::write(new.join("driver/a.inf"), "new").unwrap();
        std::fs::write(new.join("added"), "new").unwrap();

        replace_files(&dir, &new).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("app")).unwrap(), "new");
        assert_eq!(
            std::fs::read_to_string(dir.join("driver/a.inf")).unwrap(),
            "new"
        );
        assert_eq!(std::fs::read_to_string(dir.join("app.old")).unwrap(), "old");
        assert_eq!(
            std::fs::read_to_string(dir.join("settings-i-keep")).unwrap(),
            "mine"
        );

        remove_leftovers(&dir);
        assert!(!dir.join("app.old").exists());
        assert!(!dir.join("driver.old").exists());
        assert!(!dir.join(NEW_DIR).exists());
        assert!(dir.join("added").exists() && dir.join("settings-i-keep").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_swap_puts_the_old_version_back() {
        let dir = tmp("rollback");
        std::fs::write(dir.join("a"), "old a").unwrap();
        std::fs::write(dir.join("b"), "old b").unwrap();
        let new = dir.join(NEW_DIR);
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(new.join("a"), "new a").unwrap();
        // "b" is missing from the update: putting it in place fails after
        // "a" was already swapped.
        let names = [OsString::from("a"), OsString::from("b")];
        assert!(replace_named(&dir, &new, &names).is_err());
        assert_eq!(std::fs::read_to_string(dir.join("a")).unwrap(), "old a");
        assert_eq!(std::fs::read_to_string(dir.join("b")).unwrap(), "old b");
        assert!(!dir.join("a.old").exists() && !dir.join("b.old").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn archive_paths_cannot_escape() {
        assert_eq!(
            safe_relative(Path::new("open-surround-0.1.0/open-surround"), 1),
            Some(PathBuf::from("open-surround"))
        );
        assert_eq!(safe_relative(Path::new("top/../../etc/passwd"), 1), None);
        assert_eq!(safe_relative(Path::new("/etc/passwd"), 0), None);
        assert_eq!(safe_relative(Path::new("top"), 1), None);
    }

    #[test]
    fn powershell_quoting() {
        assert_eq!(
            ps_quote(r"C:\Users\O'Brien\x.exe"),
            r"'C:\Users\O''Brien\x.exe'"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn tarball_unpacks_without_its_top_folder() {
        let dir = tmp("tar");
        let src = dir.join("open-surround-beta-0.1.0");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("open-surround"), "bin").unwrap();
        std::fs::write(src.join("LICENSE"), "l").unwrap();
        let tgz = dir.join("x.tar.gz");
        {
            let f = std::fs::File::create(&tgz).unwrap();
            let gz = flate2::write::GzEncoder::new(f, flate2::Compression::fast());
            let mut t = tar::Builder::new(gz);
            t.append_dir_all("open-surround-beta-0.1.0", &src).unwrap();
            t.into_inner().unwrap().finish().unwrap();
        }
        let out = dir.join("out");
        std::fs::create_dir_all(&out).unwrap();
        untar(&tgz, &out).unwrap();
        assert_eq!(
            std::fs::read_to_string(out.join("open-surround")).unwrap(),
            "bin"
        );
        assert!(out.join("LICENSE").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
