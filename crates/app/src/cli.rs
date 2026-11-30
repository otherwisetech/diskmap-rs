//! `diskmap scan | dev | clean` without a window: parsing and selection live in `scan::cli`; this
//! prints translated text and, for `clean --trash`, asks y/N on a terminal before moving each
//! folder to the Trash through `dev::delete_with` (which re-checks everything).
use scan::cli::{self, Command, UsageError};
use scan::dev::{self, Artifact, ArtifactKind, Project, Refusal, Report};
use scan::{Progress, human};
use std::ffi::OsString;
use std::io::{BufRead as _, IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};

const OK: i32 = 0;
const ERROR: i32 = 1;
const USAGE: i32 = 2;

/// `Some(exit code)` when `args` (without the program name) is a subcommand; `None` starts the GUI.
pub fn run(args: &[OsString]) -> Option<i32> {
    let code = match cli::parse(args)? {
        Ok(Command::Help) => {
            println!("{}", i18n::t!("app.cli.usage"));
            OK
        }
        Ok(Command::Scan { path, json, top }) => scan_cmd(&path, json, top),
        Ok(Command::Dev { json, roots }) => dev_cmd(json, &roots),
        Ok(Command::Clean { kinds, older_than, trash, roots }) => clean_cmd(&kinds, older_than, trash, &roots),
        Err(UsageError::NoKind) => {
            eprintln!("{}", kinds_text());
            USAGE
        }
        Err(e) => {
            eprintln!("{}\n\n{}", usage_error(&e), i18n::t!("app.cli.usage"));
            USAGE
        }
    };
    Some(code)
}

fn usage_error(e: &UsageError) -> String {
    match e {
        UsageError::Unknown(arg) => i18n::t!("app.cli.err_unknown", arg = arg),
        UsageError::MissingValue(flag) => i18n::t!("app.cli.err_missing_value", flag = flag),
        UsageError::BadValue(flag, value) => {
            i18n::t!("app.cli.err_bad_value", flag = flag, value = value)
        }
        UsageError::MissingPath => i18n::t!("app.cli.err_missing_path"),
        UsageError::UnknownKind(kind) => format!("{}\n\n{}", i18n::t!("app.cli.err_unknown_kind", kind = kind), kinds_text()),
        UsageError::NoKind => kinds_text(),
    }
}

fn kind_label(k: ArtifactKind) -> String {
    i18n::t!(&format!("app.dev.kind.{}", k.id()))
}

/// `--kind` ids with their names.
pub fn kinds_text() -> String {
    let mut s = i18n::t!("app.cli.kinds_title");
    for k in ArtifactKind::ALL {
        s.push_str(&format!("\n  {:<18} {}", k.id(), kind_label(k))); // i18n-ok: layout
    }
    s
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn age_text(t: i64, now: i64) -> String {
    match cli::age_days(t, now) {
        None => String::new(),
        Some(0) => i18n::t!("app.dev.today"),
        Some(n) => i18n::tn!("app.dev.days_ago", n),
    }
}

/// One table row: size right-aligned, then the rest.
fn row(bytes: u64, rest: &str) -> String {
    format!("{:>9}  {rest}", human(bytes)) // i18n-ok: layout
}

fn scan_cmd(path: &Path, json: bool, top: usize) -> i32 {
    let tree = match scan::scan(path, &scan::Options::default(), &Progress::default()) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("{}", i18n::t!("app.cli.error", detail = format!("{}: {e}", path.display())));
            return ERROR;
        }
    };
    let s = cli::summarize(&tree, top);
    if json {
        println!("{}", cli::scan_json(&s));
    } else {
        println!("{}", scan_text(&s));
    }
    OK
}

pub fn scan_text(s: &cli::ScanSummary) -> String {
    let mut out = vec![i18n::tn!("app.cli.scan_total", s.files, path = s.root.display(), size = human(s.bytes)), String::new(), i18n::t!("app.cli.scan_entries")];
    let sep = std::path::MAIN_SEPARATOR;
    out.extend(s.entries.iter().map(|e| {
        let name = e.path.strip_prefix(&s.root).unwrap_or(&e.path).display().to_string();
        row(e.bytes, &if e.dir { format!("{name}{sep}") } else { name })
    }));
    out.push(String::new());
    out.push(i18n::t!("app.cli.scan_files"));
    out.extend(s.largest_files.iter().map(|e| row(e.bytes, &e.path.display().to_string())));
    out.join("\n")
}

fn home() -> PathBuf {
    otherwise_link::paths::home()
}

/// Folders from the command line as given (relative to the current folder); else the Dev view's
/// saved roots plus rama's worktree folders, as the app searches.
fn find(roots: &[PathBuf], home: &Path) -> Report {
    let roots: Vec<PathBuf> = if roots.is_empty() {
        let wts = crate::otherwise::rama_report(&otherwise_link::Root::system()).map(crate::dev::canonical_report);
        crate::dev::with_rama_roots(&crate::dev::load_roots(), wts.as_ref(), home)
    } else {
        let cwd = std::env::current_dir().unwrap_or_default();
        roots.iter().map(|r| cwd.join(r)).collect()
    };
    dev::find(&roots, Some(home), &Progress::default())
}

fn dev_cmd(json: bool, roots: &[PathBuf]) -> i32 {
    let home = home();
    let report = find(roots, &home);
    if json {
        println!("{}", cli::dev_json(&report, now()));
    } else {
        println!("{}", dev_text(&report, now()));
    }
    OK
}

fn artifact_row(a: &Artifact) -> String {
    row(a.bytes, &format!("{:<22} {}", kind_label(a.kind), a.path.display())) // i18n-ok: layout
}

pub fn dev_text(r: &Report, now: i64) -> String {
    if r.projects.is_empty() && r.caches.is_empty() {
        return i18n::t!("app.dev.none");
    }
    let caches: u64 = r.caches.iter().map(|c| c.bytes).sum();
    let mut out = vec![i18n::tn!("app.dev.summary", r.projects.len(), builds = human(r.total() - caches), caches = human(caches))];
    for p in &r.projects {
        let mut tags = Vec::new();
        if p.worktree {
            tags.push(i18n::t!("app.dev.worktree"));
        } else if p.git {
            tags.push(i18n::t!("app.dev.git"));
        }
        let age = age_text(p.modified, now);
        if !age.is_empty() {
            tags.push(age);
        }
        out.push(String::new());
        out.push(row(p.bytes, &format!("{}  ({})", p.root.display(), tags.join(" · ")))); // i18n-ok: layout
        out.extend(p.artifacts.iter().map(|a| format!("  {}", artifact_row(a)))); // i18n-ok: layout
    }
    if !r.caches.is_empty() {
        out.push(String::new());
        out.push(i18n::t!("app.dev.caches"));
        out.extend(r.caches.iter().map(|c| format!("  {}", artifact_row(c)))); // i18n-ok: layout
    }
    out.join("\n")
}

/// The list `clean` shows before anything happens: every path and size, then the total.
pub fn plan_text(plan: &[(&Artifact, Option<&Project>)]) -> String {
    let total: u64 = plan.iter().map(|(a, _)| a.bytes).sum();
    let mut out: Vec<String> = plan.iter().map(|(a, _)| artifact_row(a)).collect();
    out.push(i18n::tn!("app.cli.clean_total", plan.len(), size = human(total)));
    out.join("\n")
}

fn refusal_text(r: &Refusal) -> String {
    match r {
        Refusal::NotArtifact => i18n::t!("app.dev.skip_not_artifact"),
        Refusal::Protected => i18n::t!("app.dev.skip_protected"),
        Refusal::Changed => i18n::t!("app.dev.skip_changed"),
        Refusal::Failed(e) => e.clone(),
    }
}

fn clean_cmd(kinds: &[ArtifactKind], older_than: Option<u64>, trash: bool, roots: &[PathBuf]) -> i32 {
    let home = home();
    let report = find(roots, &home);
    let plan = cli::select(&report, kinds, older_than, now());
    if plan.is_empty() {
        println!("{}", i18n::t!("app.cli.clean_none"));
        return OK;
    }
    println!("{}", plan_text(&plan));
    if !trash {
        println!("\n{}", i18n::t!("app.cli.clean_dry_run"));
        return OK;
    }
    let stdin = std::io::stdin();
    if !stdin.is_terminal() {
        eprintln!("{}", i18n::t!("app.cli.clean_no_tty"));
        return ERROR;
    }
    let total: u64 = plan.iter().map(|(a, _)| a.bytes).sum();
    print!("\n{} ", i18n::tn!("app.cli.clean_confirm", plan.len(), size = human(total)));
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    if stdin.lock().read_line(&mut answer).is_err() {
        return ERROR;
    }
    let yes = i18n::t!("app.cli.clean_yes");
    if !cli::is_yes(&answer, &yes.split(',').collect::<Vec<_>>()) {
        println!("{}", i18n::t!("app.cli.clean_cancelled"));
        return OK;
    }
    let (mut freed, mut failed) = (0u64, false);
    for (a, project) in plan {
        match dev::delete_with(a, project, Some(&home), |p| trash::delete(p).map_err(|e| e.to_string())) {
            Ok(()) => {
                freed += a.bytes;
                println!("{}", i18n::t!("app.cli.clean_moved", size = human(a.bytes), path = a.path.display()));
            }
            Err(r) => {
                failed = true;
                println!("{}", i18n::t!("app.dev.skipped", path = a.path.display(), why = refusal_text(&r)));
            }
        }
    }
    println!("{}", i18n::t!("app.dev.freed", size = human(freed)));
    if failed { ERROR } else { OK }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subcommands_only() {
        assert_eq!(run(&[OsString::from("/tmp")]), None);
        assert_eq!(run(&[]), None);
        assert_eq!(run(&[OsString::from("clean")]), Some(USAGE));
        assert_eq!(run(&[OsString::from("scan"), OsString::from("--bogus")]), Some(USAGE));
    }

    #[test]
    fn scan_on_a_temp_dir() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("f.bin"), vec![0u8; 5000]).unwrap();
        assert_eq!(run(&[OsString::from("scan"), dir.path().into(), OsString::from("--json")]), Some(OK));
        let tree = scan::scan(dir.path(), &scan::Options::default(), &Progress::default()).unwrap();
        let text = scan_text(&cli::summarize(&tree, 5));
        assert!(text.contains("f.bin"), "{text}");
        assert_eq!(run(&[OsString::from("scan"), dir.path().join("missing").into()]), Some(ERROR));
    }

    #[test]
    fn lists_every_path_with_its_size() {
        let a = Artifact { path: "/w/p/node_modules".into(), kind: ArtifactKind::NodeModules, bytes: 2_000_000, files: 3, modified: 0 };
        let b = Artifact { path: "/w/q/target".into(), kind: ArtifactKind::Target, bytes: 1_000, files: 1, modified: 0 };
        let text = plan_text(&[(&a, None), (&b, None)]);
        assert!(text.contains("2.0 MB") && text.contains("/w/p/node_modules") && text.contains("1.0 kB") && text.contains("/w/q/target"), "{text}");
        assert!(kinds_text().contains("node_modules") && kinds_text().contains("gradle_cache"));
    }
}
