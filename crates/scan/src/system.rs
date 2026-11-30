//! System space: what takes room on the disk without showing up as ordinary files in a scan
//! (snapshots, swap, a staged OS update, purgeable space, VM disk images, phone backups,
//! simulator runtimes, logs) plus Docker's own accounting. Read-only except [`prune`], which
//! only runs one of Docker's prune commands the user picked and confirmed twice.
//!
//! External commands go through a [`Runner`] (argv, no shell, with a timeout) so tests never run
//! real tools; every output is parsed by a pure function.
use crate::{Options, Progress};
use std::ffi::OsStr;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const PROBE: Duration = Duration::from_secs(10);
const DOCKER_DF: Duration = Duration::from_secs(30);
const DOCKER_PRUNE: Duration = Duration::from_secs(15 * 60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunError {
    /// The program isn't installed (or isn't executable).
    NotFound,
    TimedOut,
    /// It ran and failed; stderr (or the exit status) as the tool printed it.
    Failed(String),
}

/// Runs a program with arguments (never through a shell) and returns its stdout.
pub trait Runner: Sync {
    fn run(&self, program: &Path, args: &[&str], timeout: Duration) -> Result<String, RunError>;
}

/// The real [`Runner`]: `std::process::Command`, killed when the timeout passes.
pub struct Commands;

impl Runner for Commands {
    fn run(&self, program: &Path, args: &[&str], timeout: Duration) -> Result<String, RunError> {
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    RunError::NotFound
                } else {
                    RunError::Failed(e.to_string())
                }
            })?;
        let pipe = |r: Option<Box<dyn std::io::Read + Send>>| {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                if let Some(mut r) = r {
                    let _ = r.read_to_end(&mut buf);
                }
                String::from_utf8_lossy(&buf).into_owned()
            })
        };
        let out = pipe(child.stdout.take().map(|s| Box::new(s) as _));
        let err = pipe(child.stderr.take().map(|s| Box::new(s) as _));
        let start = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(s)) => break s,
                Ok(None) if start.elapsed() < timeout => {
                    std::thread::sleep(Duration::from_millis(40))
                }
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    // the readers are left behind: a grandchild may still hold the pipes open
                    return Err(RunError::TimedOut);
                }
                Err(e) => return Err(RunError::Failed(e.to_string())),
            }
        };
        let (out, err) = (
            out.join().unwrap_or_default(),
            err.join().unwrap_or_default(),
        );
        if status.success() {
            Ok(out)
        } else {
            Err(RunError::Failed(if err.trim().is_empty() {
                status.to_string()
            } else {
                err.trim().to_string()
            }))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Mac,
    Linux,
    Windows,
}

impl Os {
    pub fn current() -> Os {
        if cfg!(target_os = "macos") {
            Os::Mac
        } else if cfg!(windows) {
            Os::Windows
        } else {
            Os::Linux
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ItemKind {
    TimeMachineSnapshots,
    Swap,
    StagedUpdate,
    Purgeable,
    DockerImage,
    OrbStackImage,
    IosBackups,
    SimulatorRuntimes,
    UnifiedLogs,
    Journal,
}

impl ItemKind {
    /// A command the user can run themselves (diskmap never runs it).
    pub fn command(self) -> Option<&'static str> {
        match self {
            ItemKind::TimeMachineSnapshots => Some("tmutil deletelocalsnapshots /"),
            ItemKind::Swap => None,
            ItemKind::StagedUpdate => Some("softwareupdate --list"),
            ItemKind::Purgeable => None,
            ItemKind::DockerImage | ItemKind::OrbStackImage => Some("docker system df"),
            ItemKind::IosBackups => None,
            ItemKind::SimulatorRuntimes => Some("xcrun simctl runtime list"),
            ItemKind::UnifiedLogs => Some("sudo log erase --all"),
            ItemKind::Journal => Some("sudo journalctl --vacuum-size=200M"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub kind: ItemKind,
    /// Space taken, when it can be known (snapshots only have a count).
    pub bytes: Option<u64>,
    /// Snapshots, runtimes, backups…
    pub count: u64,
    /// The most a disk image may grow to.
    pub limit: Option<u64>,
    pub path: Option<PathBuf>,
    /// Exists but couldn't be read (e.g. needs Full Disk Access).
    pub unreadable: bool,
    /// Short names to list (simulator runtimes).
    pub names: Vec<String>,
}

impl Item {
    fn new(kind: ItemKind) -> Item {
        Item {
            kind,
            bytes: None,
            count: 0,
            limit: None,
            path: None,
            unreadable: false,
            names: Vec::new(),
        }
    }
}

/// What to look at; [`Env::system`] fills in this computer's paths, tests point it at temp dirs.
#[derive(Debug, Clone)]
pub struct Env {
    pub os: Os,
    pub home: PathBuf,
    /// Staged OS update folders (macOS: `/System/Volumes/Update`, `/Library/Updates`).
    pub update_dirs: Vec<PathBuf>,
    /// System log folders (macOS unified logs, systemd journal).
    pub log_dirs: Vec<PathBuf>,
    /// (available for important usage, available) of the boot volume; macOS only.
    pub capacity: Option<(u64, u64)>,
    /// Where to look for `docker` besides `PATH` (apps started from the Dock don't get a shell's PATH).
    pub docker_dirs: Vec<PathBuf>,
    pub path_var: Option<std::ffi::OsString>,
}

impl Env {
    pub fn system(home: PathBuf, capacity: Option<(u64, u64)>) -> Env {
        let os = Os::current();
        let p = |s: &str| PathBuf::from(s);
        let (update_dirs, log_dirs, docker_dirs) = match os {
            Os::Mac => (
                vec![p("/System/Volumes/Update"), p("/Library/Updates")],
                vec![
                    p("/private/var/db/diagnostics"),
                    p("/private/var/db/uuidtext"),
                ],
                vec![
                    p("/usr/local/bin"),
                    p("/opt/homebrew/bin"),
                    home.join(".docker/bin"),
                    home.join(".orbstack/bin"),
                    p("/Applications/Docker.app/Contents/Resources/bin"),
                    p("/Applications/OrbStack.app/Contents/MacOS/xbin"),
                ],
            ),
            Os::Linux => (
                Vec::new(),
                vec![p("/var/log/journal")],
                vec![p("/usr/bin"), p("/usr/local/bin"), p("/snap/bin")],
            ),
            Os::Windows => (
                Vec::new(),
                Vec::new(),
                vec![p(r"C:\Program Files\Docker\Docker\resources\bin")],
            ),
        };
        Env {
            os,
            home,
            update_dirs,
            log_dirs,
            capacity,
            docker_dirs,
            path_var: std::env::var_os("PATH"),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub items: Vec<Item>,
    /// None when `docker` isn't installed or its daemon doesn't answer.
    pub docker: Option<Docker>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Docker {
    pub program: PathBuf,
    pub rows: Vec<DockerRow>,
}

impl Docker {
    pub fn row(&self, kind: DockerKind) -> Option<&DockerRow> {
        self.rows.iter().find(|r| r.kind == kind)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DockerKind {
    Images,
    Containers,
    Volumes,
    BuildCache,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DockerRow {
    pub kind: DockerKind,
    pub total: u64,
    pub active: u64,
    pub size: u64,
    pub reclaimable: u64,
}

/// One of Docker's prune commands. None is safe to undo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Prune {
    BuildCache,
    Containers,
    Images,
    Volumes,
}

impl Prune {
    pub const ALL: [Prune; 4] = [
        Prune::BuildCache,
        Prune::Containers,
        Prune::Images,
        Prune::Volumes,
    ];

    pub fn args(self) -> &'static [&'static str] {
        match self {
            Prune::BuildCache => &["builder", "prune", "-a", "-f"],
            Prune::Containers => &["container", "prune", "-f"],
            Prune::Images => &["image", "prune", "-a", "-f"],
            Prune::Volumes => &["volume", "prune", "-a", "-f"],
        }
    }

    /// Images must be pulled or rebuilt again; volumes hold data that is lost for good.
    pub fn careful(self) -> bool {
        matches!(self, Prune::Images | Prune::Volumes)
    }

    pub fn row(self) -> DockerKind {
        match self {
            Prune::BuildCache => DockerKind::BuildCache,
            Prune::Containers => DockerKind::Containers,
            Prune::Images => DockerKind::Images,
            Prune::Volumes => DockerKind::Volumes,
        }
    }

    /// The command as the user would type it.
    pub fn command_line(self) -> String {
        format!("docker {}", self.args().join(" "))
    }
}

/// Everything that applies on `env.os`; things that aren't there are left out.
pub fn gather(env: &Env, run: &dyn Runner) -> Report {
    let mut items = Vec::new();
    match env.os {
        Os::Mac => {
            let tm = run
                .run(
                    Path::new("/usr/bin/tmutil"),
                    &["listlocalsnapshots", "/"],
                    PROBE,
                )
                .map(|o| parse_snapshots(&o))
                .unwrap_or_default();
            if tm.time_machine > 0 {
                items.push(Item {
                    count: tm.time_machine,
                    ..Item::new(ItemKind::TimeMachineSnapshots)
                });
            }
            if let Some(b) = run
                .run(Path::new("/usr/sbin/sysctl"), &["vm.swapusage"], PROBE)
                .ok()
                .and_then(|o| parse_swapusage(&o))
                .filter(|b| *b > 0)
            {
                items.push(Item {
                    bytes: Some(b),
                    path: Some(PathBuf::from("/private/var/vm")),
                    ..Item::new(ItemKind::Swap)
                });
            }
            let update = dirs_size(&env.update_dirs);
            if update.bytes > 0 || tm.os_update > 0 {
                items.push(Item {
                    bytes: Some(update.bytes),
                    count: tm.os_update,
                    unreadable: update.unreadable,
                    path: env.update_dirs.first().cloned(),
                    ..Item::new(ItemKind::StagedUpdate)
                });
            }
            if let Some(b) = env
                .capacity
                .map(|(important, available)| purgeable(important, available))
                .filter(|b| *b > 0)
            {
                items.push(Item {
                    bytes: Some(b),
                    ..Item::new(ItemKind::Purgeable)
                });
            }
            let lib = env.home.join("Library");
            for (kind, path) in [
                (
                    ItemKind::DockerImage,
                    lib.join("Containers/com.docker.docker/Data/vms/0/data/Docker.raw"),
                ),
                (
                    ItemKind::OrbStackImage,
                    lib.join("Group Containers/HUAQ24HBR6.dev.orbstack/data/data.img"),
                ),
            ] {
                if let Some((allocated, apparent)) = image_size(&path) {
                    items.push(Item {
                        bytes: Some(allocated),
                        limit: Some(apparent),
                        path: Some(path),
                        ..Item::new(kind)
                    });
                }
            }
            let backups = lib.join("Application Support/MobileSync/Backup");
            let b = dir_size(&backups);
            if b.exists && (b.bytes > 0 || b.unreadable) {
                let count = std::fs::read_dir(&backups)
                    .map(|d| {
                        d.flatten()
                            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                            .count() as u64
                    })
                    .unwrap_or(0);
                items.push(Item {
                    bytes: (!b.unreadable).then_some(b.bytes),
                    count,
                    unreadable: b.unreadable,
                    path: Some(backups),
                    ..Item::new(ItemKind::IosBackups)
                });
            }
            // a bare `xcrun` offers to install the command line tools; ask only when Xcode is there
            let xcode = run
                .run(Path::new("/usr/bin/xcode-select"), &["-p"], PROBE)
                .is_ok_and(|p| p.contains("Xcode") && Path::new(p.trim()).is_dir());
            if xcode
                && let Some(r) = run
                    .run(
                        Path::new("/usr/bin/xcrun"),
                        &["simctl", "runtime", "list", "-j"],
                        PROBE,
                    )
                    .ok()
                    .and_then(|o| parse_simctl_runtimes(&o))
                    .filter(|r| r.count > 0)
            {
                items.push(r);
            }
            let logs = dirs_size(&env.log_dirs);
            if logs.bytes > 0 {
                items.push(Item {
                    bytes: Some(logs.bytes),
                    unreadable: logs.unreadable,
                    path: env.log_dirs.first().cloned(),
                    ..Item::new(ItemKind::UnifiedLogs)
                });
            }
        }
        Os::Linux => {
            if let Some(b) = std::fs::read_to_string("/proc/swaps")
                .ok()
                .map(|s| parse_proc_swaps(&s))
                .filter(|b| *b > 0)
            {
                items.push(Item {
                    bytes: Some(b),
                    ..Item::new(ItemKind::Swap)
                });
            }
            let logs = dirs_size(&env.log_dirs);
            if logs.bytes > 0 {
                items.push(Item {
                    bytes: Some(logs.bytes),
                    unreadable: logs.unreadable,
                    path: env.log_dirs.first().cloned(),
                    ..Item::new(ItemKind::Journal)
                });
            }
        }
        Os::Windows => {}
    }
    Report {
        items,
        docker: docker(env, run),
    }
}

/// Docker's own accounting, if `docker` is installed and its daemon answers.
pub fn docker(env: &Env, run: &dyn Runner) -> Option<Docker> {
    let exe = if env.os == Os::Windows {
        "docker.exe"
    } else {
        "docker"
    };
    let program = find_program(exe, env.path_var.as_deref(), &env.docker_dirs)?;
    let out = run
        .run(
            &program,
            &["system", "df", "--format", "{{json .}}"],
            DOCKER_DF,
        )
        .ok()?;
    Some(Docker {
        program,
        rows: parse_docker_df(&out),
    })
}

/// Runs one prune the user confirmed. Not recoverable.
pub fn prune(docker: &Docker, what: Prune, run: &dyn Runner) -> Result<(), RunError> {
    run.run(&docker.program, what.args(), DOCKER_PRUNE)
        .map(|_| ())
}

/// The first `name` that is a file in `PATH`, then in `extra`.
pub fn find_program(name: &str, path_var: Option<&OsStr>, extra: &[PathBuf]) -> Option<PathBuf> {
    path_var
        .into_iter()
        .flat_map(std::env::split_paths)
        .chain(extra.iter().cloned())
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

/// Space macOS may free by itself (caches, old snapshots…) that `df` doesn't count as free.
pub fn purgeable(important_available: u64, available: u64) -> u64 {
    important_available.saturating_sub(available)
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Snapshots {
    pub time_machine: u64,
    pub os_update: u64,
}

/// `tmutil listlocalsnapshots /`
pub fn parse_snapshots(out: &str) -> Snapshots {
    let mut s = Snapshots::default();
    for l in out.lines().map(str::trim) {
        if l.starts_with("com.apple.TimeMachine.") {
            s.time_machine += 1;
        } else if l.starts_with("com.apple.os.update-") {
            s.os_update += 1;
        }
    }
    s
}

/// `sysctl vm.swapusage` → total bytes: `vm.swapusage: total = 6144.00M  used = 4546.19M …`
pub fn parse_swapusage(out: &str) -> Option<u64> {
    let rest = out
        .split("total")
        .nth(1)?
        .trim_start()
        .strip_prefix('=')?
        .trim_start();
    let word = rest.split_whitespace().next()?;
    let unit = word.chars().last()?;
    let n: f64 = word
        .trim_end_matches(|c: char| c.is_ascii_alphabetic())
        .parse()
        .ok()?;
    let mult = match unit {
        'K' => 1u64 << 10,
        'M' => 1 << 20,
        'G' => 1 << 30,
        'T' => 1 << 40,
        c if c.is_ascii_digit() => 1,
        _ => return None,
    };
    Some((n * mult as f64) as u64)
}

/// `/proc/swaps` → total bytes (sizes are in KiB).
pub fn parse_proc_swaps(text: &str) -> u64 {
    text.lines()
        .skip(1)
        .filter_map(|l| l.split_whitespace().nth(2)?.parse::<u64>().ok())
        .sum::<u64>()
        * 1024
}

/// `xcrun simctl runtime list -j`: an object of runtimes with `sizeBytes`.
pub fn parse_simctl_runtimes(json: &str) -> Option<Item> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let mut item = Item::new(ItemKind::SimulatorRuntimes);
    let mut bytes = 0;
    let mut names = Vec::new();
    for r in v.as_object()?.values() {
        bytes += r.get("sizeBytes").and_then(|b| b.as_u64()).unwrap_or(0);
        let platform = r
            .get("runtimeIdentifier")
            .and_then(|s| s.as_str())
            .and_then(|s| s.rsplit('.').next())
            .and_then(|s| s.split('-').next())
            .unwrap_or("?");
        let version = r.get("version").and_then(|s| s.as_str()).unwrap_or("");
        names.push(format!("{platform} {version}").trim().to_string());
    }
    names.sort();
    item.count = names.len() as u64;
    item.bytes = Some(bytes);
    item.names = names;
    Some(item)
}

/// `docker system df --format '{{json .}}'`: one JSON object per line.
pub fn parse_docker_df(out: &str) -> Vec<DockerRow> {
    out.lines()
        .filter_map(|l| {
            let v: serde_json::Value = serde_json::from_str(l.trim()).ok()?;
            let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
            let kind = match s("Type").as_str() {
                "Images" => DockerKind::Images,
                "Containers" => DockerKind::Containers,
                "Local Volumes" => DockerKind::Volumes,
                "Build Cache" => DockerKind::BuildCache,
                _ => return None,
            };
            Some(DockerRow {
                kind,
                total: s("TotalCount").parse().unwrap_or(0),
                active: s("Active").parse().unwrap_or(0),
                size: parse_docker_size(&s("Size")).unwrap_or(0),
                reclaimable: parse_docker_size(&s("Reclaimable")).unwrap_or(0),
            })
        })
        .collect()
}

/// Docker's human sizes (decimal units): `2.27GB`, `0B`, `512kB`, `1.069GB (47%)`.
pub fn parse_docker_size(s: &str) -> Option<u64> {
    let s = s.split_whitespace().next()?;
    let split = s.find(|c: char| c.is_ascii_alphabetic())?;
    let (n, unit) = s.split_at(split);
    let n: f64 = n.parse().ok()?;
    let mult: f64 = match unit.to_ascii_lowercase().as_str() {
        "b" => 1.,
        "kb" => 1e3,
        "mb" => 1e6,
        "gb" => 1e9,
        "tb" => 1e12,
        "pb" => 1e15,
        _ => return None,
    };
    Some((n * mult).round() as u64)
}

/// (allocated, apparent) bytes of a sparse disk image; never follows a symlink.
pub fn image_size(path: &Path) -> Option<(u64, u64)> {
    let m = std::fs::symlink_metadata(path)
        .ok()
        .filter(|m| m.is_file())?;
    #[cfg(unix)]
    let allocated = std::os::unix::fs::MetadataExt::blocks(&m) * 512;
    #[cfg(not(unix))]
    let allocated = m.len();
    Some((allocated, m.len()))
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DirSize {
    pub exists: bool,
    pub bytes: u64,
    /// The folder or something inside it couldn't be read.
    pub unreadable: bool,
}

/// Size of a folder with the regular scanner (no symlinks followed, hard links once).
pub fn dir_size(path: &Path) -> DirSize {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return DirSize::default();
    };
    if !meta.is_dir() {
        return DirSize::default();
    }
    let progress = Progress::default();
    match crate::scan(
        path,
        &Options {
            one_filesystem: false,
            skip: Vec::new(),
        },
        &progress,
    ) {
        Ok(tree) => {
            let unreadable = tree.nodes.iter().any(|n| n.unreadable);
            DirSize {
                exists: true,
                bytes: tree.node(crate::Tree::ROOT).size,
                unreadable,
            }
        }
        Err(_) => DirSize {
            exists: true,
            bytes: 0,
            unreadable: true,
        },
    }
}

fn dirs_size(paths: &[PathBuf]) -> DirSize {
    paths
        .iter()
        .map(|p| dir_size(p))
        .fold(DirSize::default(), |a, b| DirSize {
            exists: a.exists || b.exists,
            bytes: a.bytes + b.bytes,
            unreadable: a.unreadable || b.unreadable,
        })
}
