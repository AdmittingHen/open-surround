// SPDX-License-Identifier: AGPL-3.0-only
//! In-app updates.
//!
//! Every release publishes `update.json` next to its installers: version,
//! build number, commit, release notes and a SHA-256 per file. The app
//! reads the one for its channel (beta builds the rolling `beta` release,
//! regular builds the latest release), and when it's newer offers to
//! update.
//!
//! Updating downloads the right file for how this copy was installed,
//! checks its SHA-256, installs it beside the running copy while that keeps
//! playing, then starts the new copy, which takes over from this one (see
//! [`crate::single`]) and removes what's left of the old version.

pub mod install;

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};

const REPO: &str = "https://github.com/AdmittingHen/open-surround";

/// Build number of this copy (the Installers run it came from; 0 for a
/// local build).
pub fn build() -> u64 {
    env!("OPENSURROUND_BUILD_NUMBER").parse().unwrap_or(0)
}

/// Short commit of this copy, if it was built by CI.
pub fn commit() -> Option<&'static str> {
    Some(env!("OPENSURROUND_COMMIT")).filter(|c| !c.is_empty())
}

/// This copy's version for people: "0.1.0 beta (build 212, 165465a)".
pub fn current_label() -> String {
    let mut s = crate::APP_VERSION.to_owned();
    match (build(), commit()) {
        (0, _) => s.push_str(" (local build)"),
        (b, Some(c)) => s.push_str(&format!(" (build {b}, {c})")),
        (b, None) => s.push_str(&format!(" (build {b})")),
    }
    s
}

/// Where this channel's manifest lives. `OPENSURROUND_UPDATE_URL`
/// overrides it (testing).
pub fn manifest_url() -> String {
    if let Ok(u) = std::env::var("OPENSURROUND_UPDATE_URL") {
        return u;
    }
    if cfg!(beta_channel) {
        format!("{REPO}/releases/download/beta/update.json")
    } else {
        format!("{REPO}/releases/latest/download/update.json")
    }
}

/// Release page for people (notes, manual download).
pub fn release_page() -> String {
    if cfg!(beta_channel) {
        format!("{REPO}/releases/tag/beta")
    } else {
        format!("{REPO}/releases/latest")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Manifest {
    pub version: String,
    pub build: u64,
    #[serde(default)]
    pub commit: String,
    #[serde(default)]
    pub published: String,
    #[serde(default)]
    pub notes: String,
    /// Earlier releases' notes, newest first (this one included).
    #[serde(default)]
    pub history: Vec<Release>,
    pub files: Vec<FileEntry>,
}

/// One release's notes, in a manifest's history.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Release {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub build: u64,
    #[serde(default)]
    pub commit: String,
    #[serde(default)]
    pub notes: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FileEntry {
    pub name: String,
    pub sha256: String,
    pub size: u64,
}

impl Manifest {
    /// "0.1.0 beta (build 215, 1a2b3c4)".
    pub fn label(&self) -> String {
        let mut s = self.version.clone();
        if cfg!(beta_channel) {
            s.push_str(" beta");
        }
        if self.commit.is_empty() {
            s.push_str(&format!(" (build {})", self.build));
        } else {
            let c = self.commit.get(..7).unwrap_or(&self.commit);
            s.push_str(&format!(" (build {}, {c})", self.build));
        }
        s
    }

    /// Newer than this copy: a higher version, or the same version from a
    /// later build. A copy built outside the release builds (build 0: Arch
    /// packages, or from source) can't compare build numbers: it counts
    /// as out of date when its commit differs from the release's, and
    /// never when it doesn't know its commit.
    pub fn is_newer(&self) -> bool {
        let cur = env!("CARGO_PKG_VERSION");
        if build() == 0 {
            let ahead = version_parts(&self.version) > version_parts(cur);
            return ahead
                || commit()
                    .is_some_and(|c| !self.commit.is_empty() && !self.commit.starts_with(c));
        }
        is_newer(&self.version, self.build, cur, build())
    }

    /// What changed since this copy: the notes of every release newer
    /// than it (just this release's when that can't be told).
    pub fn notes_since_current(&self) -> String {
        self.notes_since(build(), commit())
    }

    fn notes_since(&self, cur_build: u64, cur_commit: Option<&str>) -> String {
        let newer: Vec<&Release> = if self.history.is_empty() {
            Vec::new()
        } else if cur_build > 0 {
            self.history
                .iter()
                .filter(|r| r.build > cur_build)
                .collect()
        } else if let Some(c) = cur_commit {
            // Builds without a number: everything after our commit, if the
            // history reaches back that far.
            match self.history.iter().position(|r| r.commit.starts_with(c)) {
                Some(i) => self.history[..i].iter().collect(),
                None => Vec::new(),
            }
        } else {
            Vec::new()
        };
        if newer.len() <= 1 {
            return self.notes.trim().to_owned();
        }
        newer
            .iter()
            .filter(|r| !r.notes.trim().is_empty())
            .map(|r| format!("Build {}:\n{}", r.build, r.notes.trim()))
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// Download URL of one of its files (they sit beside the manifest).
    pub fn url_of(&self, manifest_url: &str, name: &str) -> String {
        let base = manifest_url
            .rsplit_once('/')
            .map_or(manifest_url, |(b, _)| b);
        format!("{base}/{name}")
    }
}

fn version_parts(v: &str) -> Vec<u64> {
    v.split(['.', '-', '+'])
        .map_while(|p| p.parse::<u64>().ok())
        .collect()
}

/// `(version, build)` pairs compared: version first, then build.
pub fn is_newer(new_v: &str, new_b: u64, cur_v: &str, cur_b: u64) -> bool {
    let (a, b) = (version_parts(new_v), version_parts(cur_v));
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (
            a.get(i).copied().unwrap_or(0),
            b.get(i).copied().unwrap_or(0),
        );
        if x != y {
            return x > y;
        }
    }
    new_b > cur_b
}

fn agent() -> ureq::Agent {
    // rustls needs a crypto provider. ring builds everywhere without C
    // build tools; rustls deprecates it only for lacking post-quantum key
    // exchange, which protects secrecy, and release files are public (and
    // checked against the manifest's SHA-256). Installing twice is
    // harmless: the second one is ignored.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    ureq::Agent::config_builder()
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_body(Some(Duration::from_secs(120)))
        .user_agent(format!("{}/{}", crate::APP_ID, env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

/// Fetch and parse the manifest.
pub fn fetch_manifest(url: &str) -> Result<Manifest, String> {
    let mut resp = agent()
        .get(url)
        .call()
        .map_err(|e| format!("couldn't reach the update server: {e}"))?;
    let body = resp
        .body_mut()
        .with_config()
        .limit(1 << 20)
        .read_to_string()
        .map_err(|e| format!("couldn't read the update info: {e}"))?;
    serde_json::from_str(&body).map_err(|e| format!("the update info is not valid: {e}"))
}

/// Download `url` to `dest`, checking size and SHA-256. `done` counts
/// bytes as they arrive (for a progress bar).
pub fn download(url: &str, entry: &FileEntry, dest: &Path, done: &AtomicU64) -> Result<(), String> {
    let part = dest.with_extension("part");
    let result = (|| {
        let mut resp = agent()
            .get(url)
            .call()
            .map_err(|e| format!("download failed: {e}"))?;
        let mut body = resp
            .body_mut()
            .with_config()
            .limit(entry.size.saturating_add(1024))
            .reader();
        let mut file =
            std::fs::File::create(&part).map_err(|e| format!("can't save the download: {e}"))?;
        let mut hash = Sha256::new();
        let mut buf = vec![0u8; 64 * 1024];
        let mut total = 0u64;
        loop {
            let n = body
                .read(&mut buf)
                .map_err(|e| format!("download failed: {e}"))?;
            if n == 0 {
                break;
            }
            hash.update(&buf[..n]);
            file.write_all(&buf[..n])
                .map_err(|e| format!("can't save the download: {e}"))?;
            total += n as u64;
            done.store(total, Ordering::Relaxed);
        }
        file.sync_all()
            .map_err(|e| format!("can't save the download: {e}"))?;
        if total != entry.size {
            return Err(format!(
                "the download is incomplete ({total} of {} bytes)",
                entry.size
            ));
        }
        let got = hex(&hash.finalize());
        if !got.eq_ignore_ascii_case(entry.sha256.trim()) {
            return Err("the download is damaged (its checksum doesn't match)".into());
        }
        std::fs::rename(&part, dest).map_err(|e| format!("can't save the download: {e}"))
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Folder for downloads (cleared after an update).
pub fn staging_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            if cfg!(windows) {
                std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
            } else if cfg!(target_os = "macos") {
                std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Caches"))
            } else {
                std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache"))
            }
        })
        .unwrap_or_else(std::env::temp_dir);
    base.join(crate::APP_ID).join("update")
}

/// How this copy was installed: decides which file to download and how to
/// put it in place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallKind {
    /// Windows Setup.exe (Program Files; one admin prompt).
    WindowsSetup {
        dir: PathBuf,
    },
    /// Windows .msi.
    WindowsMsi,
    /// Windows portable zip, unpacked anywhere.
    WindowsPortable {
        dir: PathBuf,
    },
    /// Linux AppImage (this path).
    AppImage {
        path: PathBuf,
    },
    /// Linux portable tarball, unpacked in this folder.
    Tarball {
        dir: PathBuf,
    },
    Deb,
    Rpm,
    /// Arch package built from the PKGBUILD: rebuilt by hand.
    Arch,
    Flatpak {
        id: String,
        system: bool,
    },
    /// macOS .pkg (the app in /Applications).
    MacPkg {
        app: PathBuf,
    },
    /// Can't tell (running from a build folder, say).
    Unknown,
}

impl InstallKind {
    /// The release file to install, by its name's ending.
    pub fn pick<'a>(&self, files: &'a [FileEntry]) -> Option<&'a FileEntry> {
        let arch = std::env::consts::ARCH;
        let deb_arch = match arch {
            "x86_64" => "amd64",
            "aarch64" => "arm64",
            a => a,
        };
        let ending = match self {
            Self::WindowsSetup { .. } => "-Windows-Setup.exe".to_owned(),
            Self::WindowsMsi => "-Windows.msi".to_owned(),
            Self::WindowsPortable { .. } => "-Windows-portable.zip".to_owned(),
            Self::AppImage { .. } => format!("-{arch}.AppImage"),
            Self::Tarball { .. } => format!("-linux-{arch}.tar.gz"),
            Self::Deb => format!("_{deb_arch}.deb"),
            Self::Rpm => format!(".{arch}.rpm"),
            Self::Flatpak { .. } => format!("-{arch}.flatpak"),
            Self::MacPkg { .. } => "-macOS.pkg".to_owned(),
            Self::Arch | Self::Unknown => return None,
        };
        files.iter().find(|f| f.name.ends_with(&ending))
    }

    /// Plain-words description for the Updates section.
    pub fn describe(&self) -> &'static str {
        match self {
            Self::WindowsSetup { .. } => "Windows installer (asks for admin permission once)",
            Self::WindowsMsi => {
                "Windows .msi package (asks for admin permission; sound pauses briefly)"
            }
            Self::WindowsPortable { .. } => "Windows portable folder",
            Self::AppImage { .. } => "AppImage",
            Self::Tarball { .. } => "portable folder",
            Self::Deb => ".deb package (asks for your password)",
            Self::Rpm => ".rpm package (asks for your password)",
            Self::Arch => "Arch package (rebuild it to update)",
            Self::Flatpak { .. } => "Flatpak",
            Self::MacPkg { .. } => "macOS installer (asks for your password)",
            Self::Unknown => "not installed from a release (a development build?)",
        }
    }

    /// For installs the app can't update itself: what to run instead.
    pub fn manual_command(&self) -> Option<String> {
        match self {
            Self::Arch => {
                let (branch, folder) = if cfg!(beta_channel) {
                    ("beta", "arch-beta")
                } else {
                    ("main", "arch")
                };
                Some(format!(
                    "git clone -b {branch} {REPO}.git /tmp/open-surround-update && \
                     cd /tmp/open-surround-update/packaging/linux/{folder} && makepkg -si"
                ))
            }
            _ => None,
        }
    }
}

/// The running program's path, captured at start (on Linux the file may
/// be replaced under it during an update).
static EXE: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();

/// Call once, early in `main`.
pub fn remember_exe() {
    EXE.get_or_init(|| std::env::current_exe().ok());
}

pub(crate) fn exe() -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(p) = TEST_EXE.lock().expect("test exe").clone() {
        return Some(p);
    }
    EXE.get_or_init(|| std::env::current_exe().ok()).clone()
}

/// Tests: pretend the app runs from here.
#[cfg(test)]
pub(crate) static TEST_EXE: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// Work out how this copy was installed.
pub fn detect() -> InstallKind {
    let Some(exe) = exe() else {
        return InstallKind::Unknown;
    };
    detect_at(&exe)
}

#[cfg(windows)]
fn detect_at(exe: &Path) -> InstallKind {
    let Some(dir) = exe.parent().map(Path::to_path_buf) else {
        return InstallKind::Unknown;
    };
    if dir.join("Uninstall.exe").is_file() {
        return InstallKind::WindowsSetup { dir };
    }
    let in_program_files = ["ProgramFiles", "ProgramW6432"]
        .iter()
        .filter_map(std::env::var_os)
        .any(|p| dir.starts_with(p));
    if in_program_files {
        return InstallKind::WindowsMsi;
    }
    // A portable copy: the unpacked zip's files sit beside the app.
    if dir.join("opensurround-direct.exe").is_file() && dir.join("LICENSE.txt").is_file() {
        return InstallKind::WindowsPortable { dir };
    }
    InstallKind::Unknown
}

#[cfg(target_os = "macos")]
fn detect_at(exe: &Path) -> InstallKind {
    // …/Open Surround.app/Contents/MacOS/open-surround
    let app = exe
        .ancestors()
        .find(|p| p.extension().is_some_and(|e| e == "app"));
    match app {
        Some(app) if app.starts_with("/Applications") => InstallKind::MacPkg {
            app: app.to_path_buf(),
        },
        _ => InstallKind::Unknown,
    }
}

#[cfg(target_os = "linux")]
fn detect_at(exe: &Path) -> InstallKind {
    if let Ok(id) = std::env::var("FLATPAK_ID") {
        let info = std::fs::read_to_string("/.flatpak-info").unwrap_or_default();
        // System installs live under /var/lib/flatpak; user ones in ~.
        let system = info
            .lines()
            .any(|l| l.starts_with("app-path=/var/lib/flatpak"));
        return InstallKind::Flatpak { id, system };
    }
    if let Some(p) = std::env::var_os("APPIMAGE") {
        return InstallKind::AppImage { path: p.into() };
    }
    if exe.starts_with("/usr") {
        let owns = |cmd: &str, args: &[&str]| {
            std::process::Command::new(cmd)
                .args(args)
                .arg(exe)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        };
        if owns("pacman", &["-Qqo"]) {
            return InstallKind::Arch;
        }
        if owns("dpkg", &["-S"]) {
            return InstallKind::Deb;
        }
        if owns("rpm", &["-qf"]) {
            return InstallKind::Rpm;
        }
        return InstallKind::Unknown;
    }
    // An unpacked tarball: the notices sit beside the program.
    match exe.parent() {
        Some(dir) if dir.join("THIRD_PARTY_NOTICES.md").is_file() && !dir.ends_with("release") => {
            InstallKind::Tarball {
                dir: dir.to_path_buf(),
            }
        }
        _ => InstallKind::Unknown,
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn detect_at(_: &Path) -> InstallKind {
    InstallKind::Unknown
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newer_by_version_then_build() {
        assert!(is_newer("0.1.0", 215, "0.1.0", 212));
        assert!(!is_newer("0.1.0", 212, "0.1.0", 212));
        assert!(!is_newer("0.1.0", 200, "0.1.0", 212));
        assert!(is_newer("0.2.0", 1, "0.1.9", 500));
        assert!(!is_newer("0.1.9", 900, "0.2.0", 1));
        assert!(is_newer("1.0", 0, "0.9.9", 0));
    }

    #[test]
    fn manifest_parses_and_links_files() {
        let m: Manifest = serde_json::from_str(
            r#"{"version":"0.1.0","build":215,"commit":"abcdef1234","notes":"- Fix",
                "files":[{"name":"Open-Surround-Beta-0.1.0-Windows-Setup.exe","sha256":"00","size":5}]}"#,
        )
        .unwrap();
        assert_eq!(
            m.url_of(
                "https://example.org/releases/download/beta/update.json",
                &m.files[0].name
            ),
            "https://example.org/releases/download/beta/Open-Surround-Beta-0.1.0-Windows-Setup.exe"
        );
        assert!(m.label().contains("build 215, abcdef1"));
    }

    #[test]
    fn each_install_kind_picks_its_file() {
        let names = [
            "open-surround-beta-0.1.0-1.x86_64.rpm",
            "open-surround-beta-0.1.0-linux-x86_64.tar.gz",
            "Open-Surround-Beta-0.1.0-Windows-portable.zip",
            "Open-Surround-Beta-0.1.0-Windows-Setup.exe",
            "Open-Surround-Beta-0.1.0-Windows.msi",
            "Open-Surround-Beta-0.1.0-x86_64.AppImage",
            "Open-Surround-Beta-0.1.0-x86_64.flatpak",
            "open-surround-beta_0.1.0-1_amd64.deb",
            "Open-Surround-Beta-0.1.0-macOS.pkg",
        ];
        let files: Vec<FileEntry> = names
            .iter()
            .map(|n| FileEntry {
                name: (*n).into(),
                sha256: String::new(),
                size: 0,
            })
            .collect();
        if std::env::consts::ARCH != "x86_64" {
            return;
        }
        let pick = |k: InstallKind| k.pick(&files).map(|f| f.name.clone());
        let p = PathBuf::from("/x");
        assert_eq!(
            pick(InstallKind::WindowsSetup { dir: p.clone() }).unwrap(),
            names[3]
        );
        assert_eq!(pick(InstallKind::WindowsMsi).unwrap(), names[4]);
        assert_eq!(
            pick(InstallKind::WindowsPortable { dir: p.clone() }).unwrap(),
            names[2]
        );
        assert_eq!(
            pick(InstallKind::AppImage { path: p.clone() }).unwrap(),
            names[5]
        );
        assert_eq!(pick(InstallKind::Tarball { dir: p }).unwrap(), names[1]);
        assert_eq!(pick(InstallKind::Deb).unwrap(), names[7]);
        assert_eq!(pick(InstallKind::Rpm).unwrap(), names[0]);
        assert_eq!(
            pick(InstallKind::Flatpak {
                id: "x".into(),
                system: false
            })
            .unwrap(),
            names[6]
        );
        assert_eq!(
            pick(InstallKind::MacPkg {
                app: PathBuf::from("/Applications/x.app")
            })
            .unwrap(),
            names[8]
        );
        assert_eq!(pick(InstallKind::Arch), None);
    }

    /// Serves `files` (path → body) over plain HTTP on a local port, for
    /// as many requests as come; returns the base URL.
    #[cfg(target_os = "linux")]
    fn serve(files: Vec<(String, Vec<u8>)>) -> String {
        use std::io::{BufRead, BufReader};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut line = String::new();
                let _ = r.read_line(&mut line);
                let path = line.split_whitespace().nth(1).unwrap_or("").to_owned();
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                        break;
                    }
                }
                let mut s = s;
                match files.iter().find(|(p, _)| *p == path) {
                    Some((_, body)) => {
                        let _ = write!(
                            s,
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = s.write_all(body);
                    }
                    None => {
                        let _ = write!(
                            s,
                            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                    }
                }
            }
        });
        base
    }

    /// The whole flow on a Linux portable folder: read the manifest, pick
    /// the tarball, download and check it, put it beside the "running"
    /// copy, start the new one; then the new one's tidy-up.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_portable_folder_updates_end_to_end() {
        let work = std::env::temp_dir().join(format!("os-update-e2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&work);
        // The installed copy.
        let app = work.join("app");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(app.join("open-surround"), "#!/bin/sh\necho old\n").unwrap();
        std::fs::write(app.join("THIRD_PARTY_NOTICES.md"), "old").unwrap();
        // The new release: a tarball whose program records how it was
        // started.
        let src = work.join("src/open-surround-0.1.0");
        std::fs::create_dir_all(&src).unwrap();
        let marker = work.join("started-with");
        std::fs::write(
            src.join("open-surround"),
            format!("#!/bin/sh\necho \"$@\" > '{}'\n", marker.display()),
        )
        .unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(
                src.join("open-surround"),
                std::fs::Permissions::from_mode(0o755),
            )
            .unwrap();
        }
        std::fs::write(src.join("THIRD_PARTY_NOTICES.md"), "new").unwrap();
        let mut tgz = Vec::new();
        {
            let gz = flate2::write::GzEncoder::new(&mut tgz, flate2::Compression::fast());
            let mut t = tar::Builder::new(gz);
            t.append_dir_all("open-surround-0.1.0", &src).unwrap();
            t.into_inner().unwrap().finish().unwrap();
        }
        let name = "open-surround-0.1.0-linux-x86_64.tar.gz".to_owned();
        let arch_name = name.replace("x86_64", std::env::consts::ARCH);
        let manifest = format!(
            r#"{{"version":"9.0.0","build":999,"commit":"abcdef0","notes":"- New","files":[{{"name":"{arch_name}","sha256":"{}","size":{}}}]}}"#,
            hex(&Sha256::digest(&tgz)),
            tgz.len()
        );
        let base = serve(vec![
            ("/r/update.json".into(), manifest.into_bytes()),
            (format!("/r/{arch_name}"), tgz.clone()),
        ]);
        let url = format!("{base}/r/update.json");

        // Check.
        let m = fetch_manifest(&url).unwrap();
        assert!(m.is_newer());
        *TEST_EXE.lock().unwrap() = Some(app.join("open-surround"));
        let kind = detect();
        assert_eq!(kind, InstallKind::Tarball { dir: app.clone() });
        // Download and check.
        let entry = kind.pick(&m.files).unwrap().clone();
        let file = work.join(&entry.name);
        let done = AtomicU64::new(0);
        download(&m.url_of(&url, &entry.name), &entry, &file, &done).unwrap();
        assert_eq!(done.load(Ordering::Relaxed), tgz.len() as u64);
        // A damaged download is refused.
        let mut bad = entry.clone();
        bad.sha256 = "00".repeat(32);
        assert!(download(&m.url_of(&url, &entry.name), &bad, &work.join("bad"), &done).is_err());
        assert!(!work.join("bad").exists() && !work.join("bad.part").exists());

        // Install beside the running copy, and start the new one.
        let cut = install::install(&kind, &file).unwrap();
        assert_eq!(
            std::fs::read_to_string(app.join("THIRD_PARTY_NOTICES.md")).unwrap(),
            "new"
        );
        assert!(app.join("open-surround.old").exists(), "old copy set aside");
        install::launch(&cut).unwrap();
        let t = std::time::Instant::now();
        while !marker.exists() {
            assert!(
                t.elapsed() < Duration::from_secs(5),
                "new version didn't start"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(
            std::fs::read_to_string(&marker).unwrap().trim(),
            install::AFTER_UPDATE
        );
        // The new copy tidies up.
        install::cleanup_after_update();
        assert!(!app.join("open-surround.old").exists());
        assert!(!app.join(".update-new").exists());
        *TEST_EXE.lock().unwrap() = None;
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn notes_cover_every_release_since_this_copy() {
        let r = |build: u64, commit: &str, notes: &str| Release {
            version: "0.1.0".into(),
            build,
            commit: commit.into(),
            notes: notes.into(),
        };
        let m = Manifest {
            version: "0.1.0".into(),
            build: 30,
            commit: "ccc".into(),
            published: String::new(),
            notes: "- third".into(),
            history: vec![
                r(30, "ccc", "- third"),
                r(20, "bbb", "- second"),
                r(10, "aaa", "- first"),
            ],
            files: Vec::new(),
        };
        // One release behind: just its notes.
        assert_eq!(m.notes_since(20, None), "- third");
        // Two behind: both, newest first.
        assert_eq!(
            m.notes_since(10, None),
            "Build 30:\n- third\n\nBuild 20:\n- second"
        );
        // A build without a number, known by its commit.
        assert_eq!(
            m.notes_since(0, Some("aaa")),
            "Build 30:\n- third\n\nBuild 20:\n- second"
        );
        assert_eq!(m.notes_since(0, None), "- third");
    }

    /// Against the real beta release (network; run by hand with
    /// `cargo test -p open-surround -- --ignored real_beta`).
    #[test]
    #[ignore = "needs the network"]
    fn real_beta_release_downloads_and_checks_out() {
        let url = format!("{REPO}/releases/download/beta/update.json");
        let m = fetch_manifest(&url).expect("manifest");
        assert!(m.build > 0 && !m.files.is_empty());
        let f = m.files.iter().min_by_key(|f| f.size).unwrap().clone();
        let dest = std::env::temp_dir().join(format!("os-real-{}", f.name));
        let done = AtomicU64::new(0);
        download(&m.url_of(&url, &f.name), &f, &dest, &done).expect("download");
        assert_eq!(std::fs::metadata(&dest).unwrap().len(), f.size);
        eprintln!(
            "build {}: {} ({} bytes) checks out",
            m.build, f.name, f.size
        );
        let _ = std::fs::remove_file(&dest);
    }
}
