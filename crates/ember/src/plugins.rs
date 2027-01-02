// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Adding Ember's own editor plugins (`editors/`) to the editors on this computer.
//!
//! - **VS Code and editors built on it.** The extension is plain JavaScript, so
//!   this program carries it, packs it into a `.vsix` and gives that to the
//!   editor's own command line. Nothing is downloaded.
//! - **JetBrains editors and Android Studio.** The plugin has to be compiled, so
//!   each release publishes it. It is downloaded from the release of *this*
//!   version, checked against SHA256SUMS, and put in each editor's plugin folder.
//!
//! An editor is only touched if you have used it (it has its folder in your home).

use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use crate::{store, update};

/// The names `ember setup` takes for the two kinds of plugin.
pub const VSCODE: &str = "vscode";
pub const JETBRAINS: &str = "jetbrains";

pub fn is_target(name: &str) -> bool {
    name == VSCODE || name == JETBRAINS
}

/// What the plugins record, said before asking to add them.
pub const RECORDS: &str = "Editor plugins count the time you type and run code by hand. \
                           They never send your code or file names.";

/// The VS Code extension's id: `publisher.name` in its `package.json`.
const EXTENSION_ID: &str = "ember.ember-time";

/// The JetBrains plugin's file, in a release and in an editor's plugin folder.
const JAR: &str = "ember-jetbrains.jar";

/// The folder a plugin unzipped by hand lands in (`editors/jetbrains/README.md`).
const JAR_BY_HAND: &str = "ember-jetbrains";

/// Where the plugins look for `ember` when it isn't on PATH or where the
/// installer puts it, such as the desktop app's binary.
const PROGRAM_NOTE: &str = "program";

/// How long an editor's command line may take.
const WAIT: Duration = Duration::from_secs(120);

macro_rules! extension_file {
    ($path:literal) => {
        (
            concat!("extension/", $path),
            include_bytes!(concat!("../../../editors/vscode/", $path)) as &[u8],
        )
    };
}

/// Everything in the extension, as `.vscodeignore` leaves it.
const EXTENSION: &[(&str, &[u8])] = &[
    extension_file!("package.json"),
    extension_file!("README.md"),
    extension_file!("media/ember.svg"),
    extension_file!("src/cli.js"),
    extension_file!("src/edits.js"),
    extension_file!("src/extension.js"),
    extension_file!("src/panel.js"),
    extension_file!("src/readcheck.js"),
    extension_file!("src/reads.js"),
    extension_file!("src/runs.js"),
    extension_file!("src/typing.js"),
    (
        "extension/LICENSE.txt",
        include_bytes!("../../../LICENSE") as &[u8],
    ),
];

/// One editor built on VS Code.
struct Code {
    name: &'static str,
    /// Its command line, as on PATH.
    cli: &'static str,
    /// The folder in your home it keeps extensions in.
    home: &'static str,
    /// Its app on a Mac.
    mac: &'static str,
    /// Its command line under `Programs` on Windows.
    windows: &'static str,
}

const CODE: &[Code] = &[
    Code {
        name: "VS Code",
        cli: "code",
        home: ".vscode",
        mac: "Visual Studio Code.app",
        windows: "Microsoft VS Code/bin/code.cmd",
    },
    Code {
        name: "VS Code Insiders",
        cli: "code-insiders",
        home: ".vscode-insiders",
        mac: "Visual Studio Code - Insiders.app",
        windows: "Microsoft VS Code Insiders/bin/code-insiders.cmd",
    },
    Code {
        name: "VSCodium",
        cli: "codium",
        home: ".vscode-oss",
        mac: "VSCodium.app",
        windows: "VSCodium/bin/codium.cmd",
    },
    Code {
        name: "Cursor",
        cli: "cursor",
        home: ".cursor",
        mac: "Cursor.app",
        windows: "cursor/resources/app/bin/cursor.cmd",
    },
    Code {
        name: "Windsurf",
        cli: "windsurf",
        home: ".windsurf",
        mac: "Windsurf.app",
        windows: "Windsurf/bin/windsurf.cmd",
    },
];

/// Where to look, taken from the environment once so tests can give their own.
pub struct Places {
    pub home: PathBuf,
    path: Option<OsString>,
    /// Folders that hold apps: `/Applications` on a Mac, `Programs` on Windows.
    apps: Vec<PathBuf>,
    /// Where JetBrains editors keep settings, and where they keep plugins.
    config: PathBuf,
    data: PathBuf,
}

impl Places {
    pub fn here(home: &Path) -> Places {
        let var = |k: &str| {
            std::env::var_os(k)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
        };
        let apps = if cfg!(target_os = "macos") {
            vec![PathBuf::from("/Applications"), home.join("Applications")]
        } else if cfg!(windows) {
            var("LOCALAPPDATA")
                .map(|d| d.join("Programs"))
                .into_iter()
                .chain(var("ProgramFiles"))
                .collect()
        } else {
            Vec::new()
        };
        let (config, data) = if cfg!(target_os = "macos") {
            let support = home.join("Library/Application Support");
            (support.clone(), support)
        } else if cfg!(windows) {
            let roaming = var("APPDATA").unwrap_or_else(|| home.join("AppData/Roaming"));
            (roaming.clone(), roaming)
        } else {
            (
                var("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config")),
                var("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share")),
            )
        };
        Places {
            home: home.to_path_buf(),
            path: std::env::var_os("PATH"),
            apps,
            config,
            data,
        }
    }

    /// The editor's command line, on PATH or inside its app.
    fn command_line(&self, code: &Code) -> Option<PathBuf> {
        let names: Vec<String> = if cfg!(windows) {
            vec![format!("{}.cmd", code.cli), format!("{}.exe", code.cli)]
        } else {
            vec![code.cli.to_string()]
        };
        let on_path = self.path.iter().flat_map(std::env::split_paths);
        for dir in on_path.filter(|d| d.is_absolute()) {
            if let Some(found) = names.iter().map(|n| dir.join(n)).find(|p| p.is_file()) {
                return Some(found);
            }
        }
        self.apps.iter().find_map(|apps| {
            let found = if cfg!(target_os = "macos") {
                apps.join(code.mac)
                    .join("Contents/Resources/app/bin")
                    .join(code.cli)
            } else {
                apps.join(code.windows)
            };
            found.is_file().then_some(found)
        })
    }

    /// The VS Code editors you have used, with their command lines.
    fn code_editors(&self) -> Vec<(&'static Code, PathBuf)> {
        CODE.iter()
            .filter(|c| self.home.join(c.home).is_dir())
            .filter_map(|c| Some((c, self.command_line(c)?)))
            .collect()
    }

    /// The editor's own list of extensions names ours.
    fn has_extension(&self, code: &Code) -> bool {
        fs::read_to_string(self.home.join(code.home).join("extensions/extensions.json"))
            .is_ok_and(|list| list.to_ascii_lowercase().contains(EXTENSION_ID))
    }

    /// The JetBrains editors you have used: a name to show and the plugin folder.
    fn jetbrains_editors(&self) -> Vec<(String, PathBuf)> {
        let mut found = Vec::new();
        for vendor in ["JetBrains", "Google"] {
            let Ok(dirs) = fs::read_dir(self.config.join(vendor)) else {
                continue;
            };
            for dir in dirs.flatten().filter(|d| d.path().is_dir()) {
                let folder = dir.file_name().to_string_lossy().into_owned();
                let Some(name) = jetbrains_name(vendor, &folder) else {
                    continue;
                };
                let plugins = if cfg!(any(windows, target_os = "macos")) {
                    dir.path().join("plugins")
                } else {
                    self.data.join(vendor).join(&folder)
                };
                found.push((name, plugins));
            }
        }
        found.sort();
        found
    }
}

/// `IdeaIC2024.3` as "IntelliJ IDEA 2024.3". None for a folder that is no
/// editor, or one older than the plugin supports (2024.2).
fn jetbrains_name(vendor: &str, folder: &str) -> Option<String> {
    let split = folder.find(|c: char| c.is_ascii_digit())?;
    let (product, version) = folder.split_at(split);
    let (year, release) = version.split_once('.')?;
    if (year.parse::<u32>().ok()?, release.parse::<u32>().ok()?) < (2024, 2) {
        return None;
    }
    let product = match (vendor, product) {
        ("Google", "AndroidStudio") => "Android Studio",
        ("JetBrains", "IntelliJIdea" | "IdeaIC") => "IntelliJ IDEA",
        ("JetBrains", "PyCharm" | "PyCharmCE") => "PyCharm",
        (
            "JetBrains",
            p @ ("WebStorm" | "CLion" | "GoLand" | "PhpStorm" | "RubyMine" | "Rider" | "RustRover"
            | "DataGrip" | "DataSpell" | "Aqua"),
        ) => p,
        _ => return None,
    };
    Some(format!("{product} {version}"))
}

/// One kind of plugin, in the editors it applies to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// [`VSCODE`] or [`JETBRAINS`].
    pub target: &'static str,
    /// Every editor it goes into, by name.
    pub editors: Vec<String>,
    /// All of them have it already.
    pub installed: bool,
}

/// What could be added, without running or downloading anything.
pub fn found(places: &Places) -> Vec<Found> {
    let mut out = Vec::new();
    let code = places.code_editors();
    if !code.is_empty() {
        out.push(Found {
            target: VSCODE,
            installed: code.iter().all(|(c, _)| places.has_extension(c)),
            editors: code.iter().map(|(c, _)| c.name.to_string()).collect(),
        });
    }
    let jetbrains = places.jetbrains_editors();
    if !jetbrains.is_empty() {
        out.push(Found {
            target: JETBRAINS,
            installed: jetbrains
                .iter()
                .all(|(_, p)| p.join(JAR).is_file() || p.join(JAR_BY_HAND).is_dir()),
            editors: jetbrains.into_iter().map(|(name, _)| name).collect(),
        });
    }
    out
}

/// What `ember setup <target>` without `--write` says it would do.
pub fn plan(target: &str, editors: &[String]) -> String {
    let names = editors.join(", ");
    if target == VSCODE {
        format!("add its extension to {names}")
    } else {
        format!("add its plugin to {names} (downloaded from Ember's release)")
    }
}

/// Add the plugin for `target` to every editor it fits. Returns the names of
/// the editors it went into.
pub fn install(target: &str, places: &Places) -> Result<Vec<String>, String> {
    // First, so the editors that do get the plugin can use it if another fails.
    note_program(&store::data_dir()?, &store::self_path())?;
    if target == VSCODE {
        install_vscode(places)
    } else {
        install_jetbrains(places, &update::UreqHttp, update::current_version())
    }
}

/// Tell the plugins where this program is.
fn note_program(dir: &Path, exe: &str) -> Result<(), String> {
    store::create_private_dir(dir).map_err(|e| format!("cannot make {}: {e}", dir.display()))?;
    let path = dir.join(PROGRAM_NOTE);
    fs::write(&path, exe).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

fn install_vscode(places: &Places) -> Result<Vec<String>, String> {
    let editors = places.code_editors();
    if editors.is_empty() {
        return Ok(Vec::new());
    }
    let mut random = [0; 8];
    getrandom::fill(&mut random).map_err(|e| e.to_string())?;
    let tmp = std::env::temp_dir().join(format!("ember-{:016x}.vsix", u64::from_le_bytes(random)));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    options
        .open(&tmp)
        .and_then(|mut f| std::io::Write::write_all(&mut f, &vsix()?))
        .map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    let each = each_editor(&editors, |cli| {
        run(
            cli,
            &[
                "--install-extension".as_ref(),
                tmp.as_os_str(),
                "--force".as_ref(),
            ],
        )
    });
    let _ = fs::remove_file(&tmp);
    each
}

/// What a plugin command did: the editors it worked for, or what went wrong,
/// naming the ones it did work for.
fn outcome(done: Vec<String>, failed: Vec<String>) -> Result<Vec<String>, String> {
    if failed.is_empty() {
        Ok(done)
    } else if done.is_empty() {
        Err(failed.join("; "))
    } else {
        Err(format!(
            "done for {}, but not {}",
            done.join(", "),
            failed.join("; ")
        ))
    }
}

/// Do `f` for every editor; one that fails doesn't stop the others.
fn each_editor(
    editors: &[(&'static Code, PathBuf)],
    f: impl Fn(&Path) -> Result<(), String>,
) -> Result<Vec<String>, String> {
    let mut done = Vec::new();
    let mut failed = Vec::new();
    for (code, cli) in editors {
        match f(cli) {
            Ok(()) => done.push(code.name.to_string()),
            Err(e) => failed.push(format!("{}: {e}", code.name)),
        }
    }
    outcome(done, failed)
}

/// Run an editor's command line, giving up after [`WAIT`].
fn run(program: &Path, args: &[&std::ffi::OsStr]) -> Result<(), String> {
    let mut command = store::outside(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = command
        .spawn()
        .map_err(|e| format!("cannot run {}: {e}", program.display()))?;
    let mut stderr = child.stderr.take();
    let (send, said) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut text = Vec::new();
        if let Some(pipe) = &mut stderr {
            let _ = pipe.read_to_end(&mut text);
        }
        let _ = send.send(String::from_utf8_lossy(&text).into_owned());
    });
    let deadline = Instant::now() + WAIT;
    loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) if status.success() => return Ok(()),
            Some(status) => {
                let text = said
                    .recv_timeout(Duration::from_secs(2))
                    .unwrap_or_default();
                let last = text.lines().rev().find(|l| !l.trim().is_empty());
                return Err(last.map_or_else(|| status.to_string(), |l| l.trim().to_string()));
            }
            None if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(100)),
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("it did not answer".into());
            }
        }
    }
}

fn install_jetbrains(
    places: &Places,
    http: &dyn update::Http,
    version: &str,
) -> Result<Vec<String>, String> {
    let editors: Vec<_> = places
        .jetbrains_editors()
        .into_iter()
        .filter(|(_, plugins)| !plugins.join(JAR_BY_HAND).is_dir())
        .collect();
    if editors.is_empty() {
        return Ok(Vec::new());
    }
    let jar = update::release_binary(http, version, JAR)
        .map_err(|e| format!("could not get the plugin from release v{version}: {e}"))?;
    let mut done = Vec::new();
    let mut failed = Vec::new();
    for (name, plugins) in editors {
        // Written beside, then renamed: an editor never reads half a file.
        let part = plugins.join(format!("{JAR}.part"));
        let written = fs::create_dir_all(&plugins)
            .and_then(|()| fs::write(&part, &jar))
            .and_then(|()| fs::rename(&part, plugins.join(JAR)));
        match written {
            Ok(()) => done.push(name),
            Err(e) => {
                let _ = fs::remove_file(&part);
                failed.push(format!(
                    "{name} (cannot write in {}: {e}; close it and try again)",
                    plugins.display()
                ));
            }
        }
    }
    outcome(done, failed)
}

/// Take Ember's plugin for `target` out again (or only say which editors have
/// it). Returns their names.
pub fn remove(target: &str, places: &Places, write: bool) -> Result<Vec<String>, String> {
    if target == VSCODE {
        let editors: Vec<_> = places
            .code_editors()
            .into_iter()
            .filter(|(c, _)| places.has_extension(c))
            .collect();
        if !write {
            return Ok(editors.iter().map(|(c, _)| c.name.to_string()).collect());
        }
        return each_editor(&editors, |cli| {
            run(
                cli,
                &["--uninstall-extension".as_ref(), EXTENSION_ID.as_ref()],
            )
        });
    }
    let mut done = Vec::new();
    let mut failed = Vec::new();
    for (name, plugins) in places.jetbrains_editors() {
        let jar = plugins.join(JAR);
        if !jar.is_file() {
            continue;
        }
        match if write { fs::remove_file(&jar) } else { Ok(()) } {
            Ok(()) => done.push(name),
            Err(e) => failed.push(format!(
                "{name} (cannot remove {}: {e}; close it and try again)",
                jar.display()
            )),
        }
    }
    outcome(done, failed)
}

/// The extension as a `.vsix`: a zip with a manifest beside the files.
fn vsix() -> std::io::Result<Vec<u8>> {
    let package: serde_json::Value = serde_json::from_slice(EXTENSION[0].1)?;
    let text = |key: &str| {
        package[key]
            .as_str()
            .unwrap_or_default()
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    };
    let engine = package["engines"]["vscode"].as_str().unwrap_or_default();
    let manifest = format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<PackageManifest Version="2.0.0" xmlns="http://schemas.microsoft.com/developer/vsx-schema/2011">
  <Metadata>
    <Identity Language="en-US" Id="{name}" Version="{version}" Publisher="{publisher}"/>
    <DisplayName>{title}</DisplayName>
    <Description xml:space="preserve">{description}</Description>
    <Properties>
      <Property Id="Microsoft.VisualStudio.Code.Engine" Value="{engine}"/>
      <Property Id="Microsoft.VisualStudio.Code.ExtensionKind" Value="workspace"/>
    </Properties>
  </Metadata>
  <Installation><InstallationTarget Id="Microsoft.VisualStudio.Code"/></Installation>
  <Dependencies/>
  <Assets><Asset Type="Microsoft.VisualStudio.Code.Manifest" Path="extension/package.json" Addressable="true"/></Assets>
</PackageManifest>
"#,
        name = text("name"),
        version = text("version"),
        publisher = text("publisher"),
        title = text("displayName"),
        description = text("description"),
    );
    let types = r#"<?xml version="1.0" encoding="utf-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension=".json" ContentType="application/json"/><Default Extension=".js" ContentType="application/javascript"/><Default Extension=".md" ContentType="text/markdown"/><Default Extension=".svg" ContentType="image/svg+xml"/><Default Extension=".txt" ContentType="text/plain"/><Default Extension=".vsixmanifest" ContentType="text/xml"/></Types>
"#;
    let mut files: Vec<(&str, &[u8])> = vec![
        ("extension.vsixmanifest", manifest.as_bytes()),
        ("[Content_Types].xml", types.as_bytes()),
    ];
    files.extend_from_slice(EXTENSION);
    Ok(zip(&files))
}

/// A zip that stores its files as they are. Enough for a few small ones.
fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut index = Vec::new();
    for (name, data) in files {
        let at = out.len() as u32;
        // Version needed, flags, method (stored), time, date (1980-01-01).
        let mut common = Vec::new();
        for n in [20u16, 0, 0, 0, 0x21] {
            common.extend(n.to_le_bytes());
        }
        let size = data.len() as u32;
        for n in [crc32(data), size, size] {
            common.extend(n.to_le_bytes());
        }
        common.extend((name.len() as u16).to_le_bytes());
        common.extend(0u16.to_le_bytes()); // no extra field

        out.extend(0x0403_4b50u32.to_le_bytes());
        out.extend(&common);
        out.extend(name.as_bytes());
        out.extend(*data);

        index.extend(0x0201_4b50u32.to_le_bytes());
        index.extend(20u16.to_le_bytes()); // made by
        index.extend(&common);
        // Comment length, disk, internal and external attributes.
        index.extend([0; 10]);
        index.extend(at.to_le_bytes());
        index.extend(name.as_bytes());
    }
    let start = out.len() as u32;
    out.extend(&index);
    out.extend(0x0605_4b50u32.to_le_bytes());
    let count = files.len() as u16;
    for n in [0, 0, count, count] {
        out.extend(n.to_le_bytes());
    }
    out.extend((index.len() as u32).to_le_bytes());
    out.extend(start.to_le_bytes());
    out.extend(0u16.to_le_bytes()); // no comment
    out
}

fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |crc, byte| {
        (0..8).fold(crc ^ u32::from(*byte), |c, _| {
            (c >> 1) ^ (0xEDB8_8320 & (c & 1).wrapping_neg())
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    fn places(name: &str) -> Places {
        let home =
            std::env::temp_dir().join(format!("ember-plugins-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home).unwrap();
        Places {
            path: Some(home.join("bin").into_os_string()),
            apps: Vec::new(),
            config: home.join("config"),
            data: home.join("data"),
            home,
        }
    }

    #[test]
    fn the_extension_carries_every_source_file() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../editors/vscode");
        for dir in ["src", "media"] {
            for file in fs::read_dir(root.join(dir)).unwrap() {
                let name = format!("extension/{dir}/{}", file.unwrap().file_name().display());
                assert!(
                    EXTENSION.iter().any(|(n, _)| *n == name),
                    "{name} is missing"
                );
            }
        }
        let package: serde_json::Value = serde_json::from_slice(EXTENSION[0].1).unwrap();
        let id = format!(
            "{}.{}",
            package["publisher"].as_str().unwrap(),
            package["name"].as_str().unwrap()
        );
        assert_eq!(id, EXTENSION_ID);
    }

    #[test]
    fn the_release_publishes_the_jar() {
        let yml = include_str!("../../../.github/workflows/release.yml");
        assert!(yml.contains(&format!("dist/{JAR}")));
    }

    #[test]
    fn zip_checksum_is_the_standard_one() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn only_editors_you_have_used_are_found() {
        let p = places("found");
        assert!(found(&p).is_empty());
        fs::create_dir_all(p.home.join("bin")).unwrap();
        let cli = if cfg!(windows) { "code.cmd" } else { "code" };
        fs::write(p.home.join("bin").join(cli), "").unwrap();
        // A command line alone isn't enough.
        assert!(found(&p).is_empty());
        fs::create_dir_all(p.home.join(".vscode/extensions")).unwrap();
        fs::create_dir_all(p.config.join("JetBrains/IdeaIC2024.3")).unwrap();
        fs::create_dir_all(p.config.join("JetBrains/PyCharm2023.3")).unwrap();
        fs::create_dir_all(p.config.join("JetBrains/consentOptions")).unwrap();
        fs::create_dir_all(p.config.join("Google/AndroidStudio2025.1")).unwrap();
        let f = found(&p);
        assert_eq!(f[0].editors, ["VS Code"]);
        assert_eq!(
            f[1].editors,
            ["Android Studio 2025.1", "IntelliJ IDEA 2024.3"]
        );
        assert!(!f[0].installed && !f[1].installed);
        fs::write(
            p.home.join(".vscode/extensions/extensions.json"),
            r#"[{"identifier":{"id":"ember.ember-time"}}]"#,
        )
        .unwrap();
        assert!(found(&p)[0].installed);
    }

    /// A release with the plugin in it.
    struct Release(Vec<u8>);

    impl update::Http for Release {
        fn get(&self, url: &str, _max: usize) -> Result<Vec<u8>, String> {
            let base = "https://github.com/ims-asb/ember/releases/download/v9.9.9";
            if url.ends_with("/releases/tags/v9.9.9") {
                let asset =
                    |n: &str| format!(r#"{{"name":"{n}","browser_download_url":"{base}/{n}"}}"#);
                Ok(format!(
                    r#"{{"tag_name":"v9.9.9","assets":[{},{}]}}"#,
                    asset(JAR),
                    asset("SHA256SUMS")
                )
                .into_bytes())
            } else if url.ends_with("SHA256SUMS") {
                let hash: String = Sha256::digest(b"the plugin")
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                Ok(format!("{hash}  {JAR}\n").into_bytes())
            } else {
                Ok(self.0.clone())
            }
        }
    }

    #[test]
    fn the_jetbrains_plugin_is_checked_installed_and_removed() {
        let p = places("jar");
        fs::create_dir_all(p.config.join("JetBrains/WebStorm2024.2")).unwrap();
        let jar = p.jetbrains_editors()[0].1.join(JAR);
        assert!(install_jetbrains(&p, &Release(b"changed".to_vec()), "9.9.9").is_err());
        assert!(!jar.exists());
        let done = install_jetbrains(&p, &Release(b"the plugin".to_vec()), "9.9.9").unwrap();
        assert_eq!(done, ["WebStorm 2024.2"]);
        assert_eq!(fs::read(&jar).unwrap(), b"the plugin");
        assert!(found(&p)[0].installed);
        assert_eq!(remove(JETBRAINS, &p, false).unwrap(), done);
        assert!(jar.exists());
        assert_eq!(remove(JETBRAINS, &p, true).unwrap(), done);
        assert!(!jar.exists());
    }

    #[test]
    fn one_editor_that_cannot_be_written_does_not_stop_the_others() {
        let p = places("locked");
        fs::create_dir_all(p.config.join("JetBrains/CLion2024.3")).unwrap();
        fs::create_dir_all(p.config.join("JetBrains/WebStorm2024.3")).unwrap();
        let clion = p.jetbrains_editors()[0].1.clone();
        // A folder where the jar goes: the rename fails, as on a locked file.
        fs::create_dir_all(clion.join(JAR)).unwrap();
        let err = install_jetbrains(&p, &Release(b"the plugin".to_vec()), "9.9.9").unwrap_err();
        assert!(
            err.starts_with("done for WebStorm 2024.3, but not CLion"),
            "{err}"
        );
        assert!(err.contains("close it and try again"), "{err}");
        assert!(!clion.join(format!("{JAR}.part")).exists());
        assert!(p.jetbrains_editors()[1].1.join(JAR).is_file());
    }

    #[cfg(unix)]
    #[test]
    fn the_note_makes_a_folder_only_you_can_open() {
        use std::os::unix::fs::PermissionsExt;
        let dir = places("note").home.join(".ember");
        note_program(&dir, "/opt/ember").unwrap();
        let mode = fs::metadata(&dir).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[cfg(unix)]
    #[test]
    fn the_editors_own_command_line_gets_the_vsix() {
        use std::os::unix::fs::PermissionsExt;
        let p = places("vsix");
        fs::create_dir_all(p.home.join(".cursor")).unwrap();
        fs::create_dir_all(p.home.join("bin")).unwrap();
        let cli = p.home.join("bin/cursor");
        let got = p.home.join("got");
        fs::write(
            &cli,
            format!(
                "#!/bin/sh\ncp \"$2\" '{}'\n[ \"$3\" = --force ]\n",
                got.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&cli, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(install_vscode(&p).unwrap(), ["Cursor"]);
        assert_eq!(fs::read(&got).unwrap(), vsix().unwrap());
    }
}
