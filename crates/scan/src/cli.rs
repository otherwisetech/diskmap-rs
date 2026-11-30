//! Headless `diskmap scan | dev | clean`: argument parsing, what `clean` may select and the JSON
//! output. Pure functions; the app prints the translated text and moves folders to the Trash.
//! `clean` only ever selects [`crate::dev::find`] results, never a path from the command line.
use crate::dev::{Artifact, ArtifactKind, Project, Report};
use crate::{NodeId, Tree, human};
use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::PathBuf;

pub const DEFAULT_TOP: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Help,
    Scan {
        path: PathBuf,
        json: bool,
        top: usize,
    },
    /// `roots` empty: the app's saved roots.
    Dev {
        json: bool,
        roots: Vec<PathBuf>,
    },
    Clean {
        kinds: Vec<ArtifactKind>,
        older_than: Option<u64>,
        trash: bool,
        roots: Vec<PathBuf>,
    },
}

/// Why the command line was refused (exit code 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UsageError {
    Unknown(String),
    MissingValue(&'static str),
    BadValue(&'static str, String),
    MissingPath,
    UnknownKind(String),
    /// `clean` without `--kind`: the caller lists the kinds.
    NoKind,
}

const FLAG_JSON: &str = "--json"; // i18n-ok: flag
const FLAG_TOP: &str = "--top"; // i18n-ok: flag
const FLAG_ROOT: &str = "--root"; // i18n-ok: flag
const FLAG_KIND: &str = "--kind"; // i18n-ok: flag
const FLAG_OLDER: &str = "--older-than"; // i18n-ok: flag
const FLAG_TRASH: &str = "--trash"; // i18n-ok: flag

/// `args` without the program name. `None`: not a subcommand (the GUI starts, maybe on a folder).
pub fn parse(args: &[OsString]) -> Option<Result<Command, UsageError>> {
    let sub = args.first()?.to_str()?;
    if !matches!(sub, "scan" | "dev" | "clean") {
        return None;
    }
    Some(parse_sub(sub, &args[1..]))
}

fn parse_sub(sub: &str, rest: &[OsString]) -> Result<Command, UsageError> {
    let mut json = false;
    let mut trash = false;
    let mut top = DEFAULT_TOP;
    let mut older_than = None;
    let mut roots = Vec::new();
    let mut kinds: Vec<ArtifactKind> = Vec::new();
    let mut path: Option<PathBuf> = None;
    let mut i = 0;
    while i < rest.len() {
        let arg = &rest[i];
        i += 1;
        let Some(s) = arg.to_str() else {
            // only a folder may be non-UTF-8
            if sub == "scan" && path.is_none() {
                path = Some(PathBuf::from(arg));
                continue;
            }
            return Err(UsageError::Unknown(arg.to_string_lossy().into_owned()));
        };
        let (flag, inline) = match s.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f, Some(OsString::from(v))),
            _ => (s, None),
        };
        // the flag's value: `--top=5` or `--top 5`
        let mut value = |name: &'static str| -> Result<OsString, UsageError> {
            if let Some(v) = inline.clone() {
                return Ok(v);
            }
            let v = rest.get(i).cloned().ok_or(UsageError::MissingValue(name))?;
            i += 1;
            Ok(v)
        };
        match (sub, flag) {
            (_, "-h" | "--help") => return Ok(Command::Help),
            ("scan" | "dev", FLAG_JSON) => json = true,
            ("scan", FLAG_TOP) => {
                let v = value(FLAG_TOP)?;
                top = v.to_str().and_then(|v| v.parse().ok()).filter(|n| *n > 0).ok_or_else(|| UsageError::BadValue(FLAG_TOP, v.to_string_lossy().into_owned()))?;
            }
            ("dev" | "clean", FLAG_ROOT) => roots.push(PathBuf::from(value(FLAG_ROOT)?)),
            ("clean", FLAG_KIND) => {
                let v = value(FLAG_KIND)?.to_string_lossy().into_owned();
                for id in v.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    let k = kind_by_id(id).ok_or_else(|| UsageError::UnknownKind(id.to_string()))?;
                    if !kinds.contains(&k) {
                        kinds.push(k);
                    }
                }
            }
            ("clean", FLAG_OLDER) => {
                let v = value(FLAG_OLDER)?;
                older_than = Some(v.to_str().and_then(|v| v.parse().ok()).ok_or_else(|| UsageError::BadValue(FLAG_OLDER, v.to_string_lossy().into_owned()))?);
            }
            ("clean", FLAG_TRASH) => trash = true,
            ("scan", _) if !s.starts_with('-') && path.is_none() => path = Some(PathBuf::from(arg)),
            _ => return Err(UsageError::Unknown(s.to_string())),
        }
    }
    match sub {
        "scan" => Ok(Command::Scan { path: path.ok_or(UsageError::MissingPath)?, json, top }),
        "dev" => Ok(Command::Dev { json, roots }),
        _ if kinds.is_empty() => Err(UsageError::NoKind),
        _ => Ok(Command::Clean { kinds, older_than, trash, roots }),
    }
}

pub fn kind_by_id(id: &str) -> Option<ArtifactKind> {
    ArtifactKind::ALL.into_iter().find(|k| k.id() == id)
}

/// Whole days since `t` (seconds since the epoch); `None` when unknown (`t <= 0`).
pub fn age_days(t: i64, now: i64) -> Option<u64> {
    (t > 0).then(|| ((now - t).max(0) / 86_400) as u64)
}

/// What `clean` would move: `dev::find` results of one of `kinds`, in report order (projects, then
/// home caches). `older_than`: the project's last change (a cache's own) is at least that many
/// days ago; an unknown age never matches.
pub fn select<'a>(r: &'a Report, kinds: &[ArtifactKind], older_than: Option<u64>, now: i64) -> Vec<(&'a Artifact, Option<&'a Project>)> {
    let old_enough = |t: i64| older_than.is_none_or(|d| age_days(t, now).is_some_and(|a| a >= d));
    let mut out: Vec<(&Artifact, Option<&Project>)> = Vec::new();
    for p in r.projects.iter().filter(|p| old_enough(p.modified)) {
        out.extend(p.artifacts.iter().filter(|a| kinds.contains(&a.kind)).map(|a| (a, Some(p))));
    }
    out.extend(r.caches.iter().filter(|c| kinds.contains(&c.kind) && old_enough(c.modified)).map(|c| (c, None)));
    out
}

/// y / yes (any case), or one of the language's own `extra` answers.
pub fn is_yes(answer: &str, extra: &[&str]) -> bool {
    let a = answer.trim().to_lowercase();
    !a.is_empty() && (a == "y" || a == "yes" || extra.iter().any(|e| e.trim().to_lowercase() == a))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: PathBuf,
    pub bytes: u64,
    pub dir: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanSummary {
    pub root: PathBuf,
    pub bytes: u64,
    pub files: u64,
    /// The root's largest entries (folders and files), largest first.
    pub entries: Vec<Entry>,
    /// The largest files anywhere under the root.
    pub largest_files: Vec<Entry>,
}

pub fn summarize(tree: &Tree, top: usize) -> ScanSummary {
    let entry = |id: NodeId| {
        let n = tree.node(id);
        Entry { path: plain(tree.path(id)), bytes: n.size, dir: n.is_dir() }
    };
    let root = tree.node(Tree::ROOT);
    ScanSummary {
        root: plain(tree.root_path().to_path_buf()),
        bytes: root.size,
        files: root.files,
        entries: root.children.iter().take(top).map(|&id| entry(id)).collect(),
        largest_files: tree.largest_files(Tree::ROOT, top).into_iter().map(entry).collect(),
    }
}

/// Without Windows' `\\?\` verbatim prefix (from `fs::canonicalize`), as people type paths.
fn plain(p: PathBuf) -> PathBuf {
    #[cfg(windows)]
    if let Some(rest) = p.to_str().and_then(|s| s.strip_prefix(r"\\?\")).filter(|r| !r.starts_with("UNC")) {
        return PathBuf::from(rest);
    }
    p
}

/// A JSON string literal.
pub fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn json_path(p: &std::path::Path) -> String {
    json_str(&p.to_string_lossy())
}

fn json_age(t: i64, now: i64) -> String {
    age_days(t, now).map_or_else(|| "null".to_string(), |d| d.to_string()) // i18n-ok: JSON
}

fn json_entry(e: &Entry) -> String {
    format!("{{\"path\":{},\"bytes\":{},\"size\":{},\"dir\":{}}}", json_path(&e.path), e.bytes, json_str(&human(e.bytes)), e.dir) // i18n-ok: JSON fields
}

/// `{"root","bytes","size","files","entries":[…],"largest_files":[…]}`; entries are
/// `{"path","bytes","size","dir"}`.
pub fn scan_json(s: &ScanSummary) -> String {
    let list = |v: &[Entry]| v.iter().map(json_entry).collect::<Vec<_>>().join(",");
    format!(
        "{{\"root\":{},\"bytes\":{},\"size\":{},\"files\":{},\"entries\":[{}],\"largest_files\":[{}]}}", // i18n-ok: JSON fields
        json_path(&s.root),
        s.bytes,
        json_str(&human(s.bytes)),
        s.files,
        list(&s.entries),
        list(&s.largest_files)
    )
}

fn json_artifact(a: &Artifact, now: i64) -> String {
    format!(
        "{{\"path\":{},\"kind\":{},\"bytes\":{},\"size\":{},\"files\":{},\"modified\":{},\"age_days\":{}}}", // i18n-ok: JSON fields
        json_path(&a.path),
        json_str(a.kind.id()),
        a.bytes,
        json_str(&human(a.bytes)),
        a.files,
        a.modified,
        json_age(a.modified, now)
    )
}

/// `{"bytes","size","build_bytes","projects":[{"root","git","worktree","modified","age_days",
/// "bytes","size","artifacts":[…]}],"caches":[…]}`; artifacts are `{"path","kind","bytes","size",
/// "files","modified","age_days"}` (`kind` = `ArtifactKind::id`, `age_days` null when unknown).
pub fn dev_json(r: &Report, now: i64) -> String {
    let arts = |v: &[Artifact]| v.iter().map(|a| json_artifact(a, now)).collect::<Vec<_>>().join(",");
    let projects = r
        .projects
        .iter()
        .map(|p| {
            format!(
                "{{\"root\":{},\"git\":{},\"worktree\":{},\"modified\":{},\"age_days\":{},\"bytes\":{},\"size\":{},\"artifacts\":[{}]}}", // i18n-ok: JSON fields
                json_path(&p.root),
                p.git,
                p.worktree,
                p.modified,
                json_age(p.modified, now),
                p.bytes,
                json_str(&human(p.bytes)),
                arts(&p.artifacts)
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"bytes\":{},\"size\":{},\"build_bytes\":{},\"projects\":[{}],\"caches\":[{}]}}", // i18n-ok: JSON fields
        r.total(),
        json_str(&human(r.total())),
        r.build_bytes(),
        projects,
        arts(&r.caches)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn args(v: &[&str]) -> Vec<OsString> {
        v.iter().map(OsString::from).collect()
    }

    fn p(v: &[&str]) -> Option<Result<Command, UsageError>> {
        parse(&args(v))
    }

    #[test]
    fn not_a_subcommand_starts_the_gui() {
        assert_eq!(p(&[]), None);
        assert_eq!(p(&["/Users/me/Downloads"]), None);
        assert_eq!(p(&["--help"]), None);
        assert_eq!(p(&["otherwise://diskmap/dev"]), None);
    }

    #[test]
    fn parses_scan() {
        assert_eq!(p(&["scan", "/tmp/x"]), Some(Ok(Command::Scan { path: "/tmp/x".into(), json: false, top: DEFAULT_TOP })));
        assert_eq!(p(&["scan", "--json", "--top", "3", "/tmp/x"]), Some(Ok(Command::Scan { path: "/tmp/x".into(), json: true, top: 3 })));
        assert_eq!(p(&["scan", "/tmp/x", "--top=7"]), Some(Ok(Command::Scan { path: "/tmp/x".into(), json: false, top: 7 })));
        assert_eq!(p(&["scan"]), Some(Err(UsageError::MissingPath)));
        assert_eq!(p(&["scan", "/a", "/b"]), Some(Err(UsageError::Unknown("/b".into()))));
        assert_eq!(p(&["scan", "/a", "--top"]), Some(Err(UsageError::MissingValue("--top"))));
        assert_eq!(p(&["scan", "/a", "--top", "0"]), Some(Err(UsageError::BadValue("--top", "0".into()))));
        assert_eq!(p(&["scan", "/a", "--top", "x"]), Some(Err(UsageError::BadValue("--top", "x".into()))));
        assert_eq!(p(&["scan", "/a", "--trash"]), Some(Err(UsageError::Unknown("--trash".into()))));
        assert_eq!(p(&["scan", "-h"]), Some(Ok(Command::Help)));
    }

    #[test]
    fn parses_dev() {
        assert_eq!(p(&["dev"]), Some(Ok(Command::Dev { json: false, roots: vec![] })));
        assert_eq!(p(&["dev", "--json", "--root", "/a", "--root=/b"]), Some(Ok(Command::Dev { json: true, roots: vec!["/a".into(), "/b".into()] })));
        assert_eq!(p(&["dev", "/a"]), Some(Err(UsageError::Unknown("/a".into()))));
        assert_eq!(p(&["dev", "--root"]), Some(Err(UsageError::MissingValue("--root"))));
    }

    #[test]
    fn parses_clean() {
        assert_eq!(p(&["clean"]), Some(Err(UsageError::NoKind)));
        assert_eq!(p(&["clean", "--trash"]), Some(Err(UsageError::NoKind)));
        assert_eq!(
            p(&["clean", "--kind", "node_modules", "--kind=target,node_modules", "--older-than", "30"]),
            Some(Ok(Command::Clean { kinds: vec![ArtifactKind::NodeModules, ArtifactKind::Target], older_than: Some(30), trash: false, roots: vec![] }))
        );
        assert_eq!(p(&["clean", "--kind", "next", "--trash"]), Some(Ok(Command::Clean { kinds: vec![ArtifactKind::Next], older_than: None, trash: true, roots: vec![] })));
        assert_eq!(p(&["clean", "--kind", "Documents"]), Some(Err(UsageError::UnknownKind("Documents".into()))));
        assert_eq!(p(&["clean", "--kind", "target", "--older-than", "-1"]), Some(Err(UsageError::BadValue("--older-than", "-1".into()))));
        // no way to name a path, skip the prompt or delete permanently
        for bad in ["/Users/me", "--yes", "-y", "--force", "--permanent", "--json"] {
            assert_eq!(p(&["clean", "--kind", "target", bad]), Some(Err(UsageError::Unknown(bad.into()))), "{bad}");
        }
    }

    #[test]
    fn every_kind_id_round_trips() {
        for k in ArtifactKind::ALL {
            assert_eq!(kind_by_id(k.id()), Some(k));
        }
        assert_eq!(kind_by_id("nope"), None);
    }

    const DAY: i64 = 86_400;
    const NOW: i64 = 1_000 * DAY;

    fn art(path: &str, kind: ArtifactKind, bytes: u64, modified: i64) -> Artifact {
        Artifact { path: path.into(), kind, bytes, files: 1, modified }
    }

    fn report() -> Report {
        let proj = |root: &str, modified: i64, artifacts: Vec<Artifact>| Project { root: root.into(), git: true, worktree: false, modified, bytes: artifacts.iter().map(|a| a.bytes).sum(), artifacts };
        Report {
            projects: vec![
                proj("/w/old", NOW - 90 * DAY, vec![art("/w/old/target", ArtifactKind::Target, 50, NOW), art("/w/old/node_modules", ArtifactKind::NodeModules, 40, NOW)]),
                proj("/w/new", NOW - DAY, vec![art("/w/new/node_modules", ArtifactKind::NodeModules, 30, NOW)]),
                proj("/w/unknown", 0, vec![art("/w/unknown/node_modules", ArtifactKind::NodeModules, 20, NOW)]),
            ],
            caches: vec![art("/h/.npm/_cacache", ArtifactKind::NpmCache, 10, NOW - 60 * DAY)],
        }
    }

    fn paths(v: &[(&Artifact, Option<&Project>)]) -> Vec<String> {
        v.iter().map(|(a, _)| a.path.display().to_string()).collect()
    }

    #[test]
    fn selects_by_kind_and_age() {
        let r = report();
        assert_eq!(paths(&select(&r, &[ArtifactKind::NodeModules], None, NOW)), ["/w/old/node_modules", "/w/new/node_modules", "/w/unknown/node_modules"]);
        assert_eq!(paths(&select(&r, &[ArtifactKind::NodeModules], Some(30), NOW)), ["/w/old/node_modules"]);
        assert_eq!(paths(&select(&r, &[ArtifactKind::Target, ArtifactKind::NpmCache], Some(30), NOW)), ["/w/old/target", "/h/.npm/_cacache"]);
        assert_eq!(paths(&select(&r, &[ArtifactKind::NpmCache], Some(61), NOW)), Vec::<String>::new());
        assert!(select(&r, &[ArtifactKind::DerivedData], None, NOW).is_empty());
        // each selection keeps its project (None: a home cache) for delete_with's checks
        let sel = select(&r, &[ArtifactKind::Target, ArtifactKind::NpmCache], None, NOW);
        assert_eq!(sel[0].1.map(|p| p.root.clone()), Some(PathBuf::from("/w/old")));
        assert!(sel[1].1.is_none());
    }

    #[test]
    fn ages() {
        assert_eq!(age_days(0, NOW), None);
        assert_eq!(age_days(NOW - 3 * DAY - 5, NOW), Some(3));
        assert_eq!(age_days(NOW + DAY, NOW), Some(0));
    }

    #[test]
    fn yes_answers() {
        assert!(is_yes("y\n", &[]));
        assert!(is_yes(" YES ", &[]));
        assert!(is_yes("sí", &["s", "sí"]));
        assert!(!is_yes("", &[""]));
        assert!(!is_yes("n", &[]));
        assert!(!is_yes("yep", &[]));
    }

    #[test]
    fn json_escapes() {
        assert_eq!(json_str("a\"b\\c\nd\u{1}é"), "\"a\\\"b\\\\c\\nd\\u0001é\"");
    }

    #[test]
    fn dev_json_has_stable_fields() {
        let j = dev_json(&report(), NOW);
        assert!(j.starts_with("{\"bytes\":150,\"size\":\"150 B\",\"build_bytes\":140,\"projects\":[{\"root\":\"/w/old\",\"git\":true,\"worktree\":false,"), "{j}");
        assert!(j.contains("\"age_days\":90,"), "{j}");
        assert!(j.contains("{\"root\":\"/w/unknown\",\"git\":true,\"worktree\":false,\"modified\":0,\"age_days\":null,"), "{j}");
        assert!(j.contains("\"caches\":[{\"path\":\"/h/.npm/_cacache\",\"kind\":\"npm_cache\",\"bytes\":10,\"size\":\"10 B\",\"files\":1,"), "{j}");
        assert_eq!(dev_json(&Report::default(), NOW), "{\"bytes\":0,\"size\":\"0 B\",\"build_bytes\":0,\"projects\":[],\"caches\":[]}");
    }

    #[test]
    fn summarizes_a_scan() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join("big")).unwrap();
        std::fs::write(root.join("big/a.bin"), vec![1u8; 300_000]).unwrap();
        std::fs::write(root.join("big/b.bin"), vec![1u8; 100_000]).unwrap();
        std::fs::write(root.join("mid.bin"), vec![1u8; 200_000]).unwrap();
        std::fs::write(root.join("small.txt"), b"hi").unwrap();
        let tree = crate::scan(root, &crate::Options::default(), &crate::Progress::default()).unwrap();
        let s = summarize(&tree, 2);
        let real = crate::dev::canonical(root).unwrap();
        assert_eq!(s.root, real);
        assert_eq!(s.files, 4);
        assert_eq!(s.entries.iter().map(|e| (e.path.strip_prefix(&real).unwrap().to_path_buf(), e.dir)).collect::<Vec<_>>(), [(PathBuf::from("big"), true), (PathBuf::from("mid.bin"), false)]);
        assert_eq!(s.largest_files.iter().map(|e| e.path.strip_prefix(&real).unwrap().to_path_buf()).collect::<Vec<_>>(), [Path::new("big/a.bin"), Path::new("mid.bin")]);
        assert!(s.bytes >= s.entries.iter().map(|e| e.bytes).sum::<u64>());
        let j = scan_json(&s);
        assert!(j.starts_with(&format!("{{\"root\":{},\"bytes\":{},", json_path(&real), s.bytes)), "{j}");
        assert!(j.contains("\"dir\":true}") && j.contains("\"largest_files\":[{"), "{j}");
    }
}
