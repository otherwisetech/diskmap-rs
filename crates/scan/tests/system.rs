//! System space: output parsers against sample text, and gathering with a fake command runner
//! (no real tool, and never docker, runs here).
use scan::system::{self, DockerKind, Env, ItemKind, Os, Prune, RunError, Runner};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

const TMUTIL: &str = "Snapshots for volume group containing disk /:
com.apple.TimeMachine.2026-11-28-101500.local
com.apple.TimeMachine.2026-11-29-101500.local
com.apple.os.update-6089F13356F8D483C8F0189F0FF5A85520E1C92B712A1A2D1223B299E42F1F57
com.apple.os.update-MSUPrepareUpdate
";

const DOCKER_DF: &str = r#"{"Active":"3","Reclaimable":"1.069GB (47%)","Size":"2.27GB","TotalCount":"10","Type":"Images"}
{"Active":"1","Reclaimable":"12.5MB (99%)","Size":"12.6MB","TotalCount":"4","Type":"Containers"}
{"Active":"0","Reclaimable":"350kB (100%)","Size":"350kB","TotalCount":"2","Type":"Local Volumes"}
{"Active":"0","Reclaimable":"0B","Size":"4.1GB","TotalCount":"57","Type":"Build Cache"}
"#;

const SIMCTL: &str = r#"{
  "0A1B": { "identifier": "0A1B", "runtimeIdentifier": "com.apple.CoreSimulator.SimRuntime.iOS-17-0", "version": "17.0", "sizeBytes": 7086415360, "state": "Ready" },
  "2C3D": { "identifier": "2C3D", "runtimeIdentifier": "com.apple.CoreSimulator.SimRuntime.watchOS-10-0", "version": "10.0", "sizeBytes": 3000000000, "state": "Ready" }
}"#;

#[test]
fn parses_snapshots() {
    let s = system::parse_snapshots(TMUTIL);
    assert_eq!((s.time_machine, s.os_update), (2, 2));
    assert_eq!(
        system::parse_snapshots("No local snapshots\n"),
        system::Snapshots::default()
    );
}

#[test]
fn parses_swap() {
    assert_eq!(
        system::parse_swapusage(
            "vm.swapusage: total = 6144.00M  used = 4546.19M  free = 1597.81M  (encrypted)"
        ),
        Some(6144 << 20)
    );
    assert_eq!(
        system::parse_swapusage("total = 2.00G  used = 0.00M  free = 2048.00M"),
        Some(2 << 30)
    );
    assert_eq!(
        system::parse_swapusage("vm.swapusage: total = 0.00M  used = 0.00M"),
        Some(0)
    );
    assert_eq!(system::parse_swapusage("nonsense"), None);
    let proc = "Filename\t\t\t\tType\t\tSize\t\tUsed\t\tPriority\n/swapfile                               file\t\t2097148\t\t0\t\t-2\n/dev/sda2 partition 1024 0 -3\n";
    assert_eq!(system::parse_proc_swaps(proc), (2097148 + 1024) * 1024);
    assert_eq!(
        system::parse_proc_swaps("Filename Type Size Used Priority\n"),
        0
    );
}

#[test]
fn parses_simulator_runtimes() {
    let r = system::parse_simctl_runtimes(SIMCTL).unwrap();
    assert_eq!(r.kind, ItemKind::SimulatorRuntimes);
    assert_eq!((r.count, r.bytes), (2, Some(10_086_415_360)));
    assert_eq!(r.names, ["iOS 17.0", "watchOS 10.0"]);
    assert!(system::parse_simctl_runtimes("not json").is_none());
}

#[test]
fn parses_docker_df() {
    assert_eq!(system::parse_docker_size("2.27GB"), Some(2_270_000_000));
    assert_eq!(
        system::parse_docker_size("1.069GB (47%)"),
        Some(1_069_000_000)
    );
    assert_eq!(system::parse_docker_size("350kB"), Some(350_000));
    assert_eq!(system::parse_docker_size("0B"), Some(0));
    assert_eq!(system::parse_docker_size("lots"), None);
    let rows = system::parse_docker_df(DOCKER_DF);
    assert_eq!(rows.len(), 4);
    let images = rows.iter().find(|r| r.kind == DockerKind::Images).unwrap();
    assert_eq!(
        (images.total, images.active, images.size, images.reclaimable),
        (10, 3, 2_270_000_000, 1_069_000_000)
    );
    assert_eq!(
        rows.iter()
            .find(|r| r.kind == DockerKind::Volumes)
            .unwrap()
            .reclaimable,
        350_000
    );
    assert_eq!(
        rows.iter()
            .find(|r| r.kind == DockerKind::BuildCache)
            .unwrap()
            .size,
        4_100_000_000
    );
    assert!(system::parse_docker_df("WARNING: something\n").is_empty());
}

#[test]
fn purgeable_is_the_gap() {
    assert_eq!(system::purgeable(20_000, 6_000), 14_000);
    assert_eq!(system::purgeable(5_000, 6_000), 0);
}

#[test]
fn prune_commands_are_exact_and_marked() {
    assert_eq!(
        Prune::BuildCache.command_line(),
        "docker builder prune -a -f"
    );
    assert_eq!(
        Prune::Containers.command_line(),
        "docker container prune -f"
    );
    assert_eq!(Prune::Images.command_line(), "docker image prune -a -f");
    assert_eq!(Prune::Volumes.command_line(), "docker volume prune -a -f");
    assert_eq!(
        Prune::ALL
            .iter()
            .filter(|p| p.careful())
            .copied()
            .collect::<Vec<_>>(),
        [Prune::Images, Prune::Volumes]
    );
}

/// Answers by program file name + args; records every call.
struct Fake {
    answers: HashMap<String, Result<String, RunError>>,
    calls: Mutex<Vec<String>>,
}

impl Fake {
    fn new(answers: &[(&str, Result<&str, RunError>)]) -> Fake {
        Fake {
            answers: answers
                .iter()
                .map(|(k, v)| (k.to_string(), v.clone().map(str::to_string)))
                .collect(),
            calls: Mutex::new(Vec::new()),
        }
    }
    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl Runner for Fake {
    fn run(&self, program: &Path, args: &[&str], _: Duration) -> Result<String, RunError> {
        let key = format!(
            "{} {}",
            program.file_name().unwrap().to_string_lossy(),
            args.join(" ")
        );
        self.calls.lock().unwrap().push(key.clone());
        self.answers
            .get(&key)
            .cloned()
            .unwrap_or(Err(RunError::NotFound))
    }
}

fn env(os: Os, home: &Path, bin: Option<&Path>) -> Env {
    Env {
        os,
        home: home.to_path_buf(),
        update_dirs: Vec::new(),
        log_dirs: Vec::new(),
        capacity: None,
        docker_dirs: bin.map(|b| vec![b.to_path_buf()]).unwrap_or_default(),
        path_var: None,
    }
}

fn fake_docker(dir: &Path) -> PathBuf {
    let p = dir.join("docker");
    fs::write(&p, "not really docker").unwrap();
    p
}

// a 64 GiB sparse file: NTFS allocates it, so Unix only (the items are macOS's anyway)
#[cfg(unix)]
#[test]
fn mac_items_from_commands_and_files() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let raw = home.join("Library/Containers/com.docker.docker/Data/vms/0/data/Docker.raw");
    fs::create_dir_all(raw.parent().unwrap()).unwrap();
    fs::File::create(&raw).unwrap().set_len(64 << 30).unwrap(); // sparse
    fs::write(
        home.join("Library/Containers/com.docker.docker/Data/vms/0/data/real"),
        vec![1u8; 100_000],
    )
    .unwrap();
    let backup = home.join("Library/Application Support/MobileSync/Backup/00008-ABC");
    fs::create_dir_all(&backup).unwrap();
    fs::write(backup.join("Manifest.db"), vec![1u8; 50_000]).unwrap();
    let update = d.path().join("Update");
    fs::create_dir_all(&update).unwrap();
    fs::write(update.join("payload"), vec![1u8; 30_000]).unwrap();
    let xcode = d.path().join("Xcode.app/Contents/Developer");
    fs::create_dir_all(&xcode).unwrap();
    let fake = Fake::new(&[
        ("tmutil listlocalsnapshots /", Ok(TMUTIL)),
        (
            "sysctl vm.swapusage",
            Ok("vm.swapusage: total = 2048.00M  used = 10.00M  free = 2038.00M"),
        ),
        ("xcode-select -p", Ok(&format!("{}\n", xcode.display()))),
        ("xcrun simctl runtime list -j", Ok(SIMCTL)),
    ]);
    let mut e = env(Os::Mac, &home, None);
    e.update_dirs = vec![update.clone()];
    e.capacity = Some((10_000_000_000, 4_000_000_000));
    let r = system::gather(&e, &fake);
    let get = |k| {
        r.items
            .iter()
            .find(|i| i.kind == k)
            .unwrap_or_else(|| panic!("{k:?} missing: {:?}", r.items))
    };
    assert_eq!(get(ItemKind::TimeMachineSnapshots).count, 2);
    assert_eq!(get(ItemKind::Swap).bytes, Some(2048 << 20));
    let up = get(ItemKind::StagedUpdate);
    assert!(up.bytes.unwrap() >= 30_000 && up.count == 2);
    assert_eq!(get(ItemKind::Purgeable).bytes, Some(6_000_000_000));
    let docker = get(ItemKind::DockerImage);
    assert_eq!(docker.limit, Some(64 << 30));
    assert!(
        docker.bytes.unwrap() < 1 << 30,
        "a sparse image counts its allocated blocks"
    );
    let ios = get(ItemKind::IosBackups);
    assert_eq!(ios.count, 1);
    assert!(ios.bytes.unwrap() >= 50_000);
    assert_eq!(get(ItemKind::SimulatorRuntimes).count, 2);
    assert!(
        !r.items
            .iter()
            .any(|i| i.kind == ItemKind::OrbStackImage || i.kind == ItemKind::UnifiedLogs)
    );
    assert!(r.docker.is_none());
}

#[test]
fn missing_tools_and_no_xcode_show_nothing() {
    let d = tempfile::tempdir().unwrap();
    let fake = Fake::new(&[(
        "xcode-select -p",
        Ok("/Library/Developer/CommandLineTools\n"),
    )]);
    let r = system::gather(&env(Os::Mac, d.path(), None), &fake);
    assert!(r.items.is_empty(), "{:?}", r.items);
    assert!(
        !fake.calls().iter().any(|c| c.starts_with("xcrun")),
        "no xcrun without Xcode"
    );
}

#[cfg(unix)]
#[test]
fn unreadable_backups_are_flagged_not_fatal() {
    use std::os::unix::fs::PermissionsExt;
    let d = tempfile::tempdir().unwrap();
    let backups = d
        .path()
        .join("Library/Application Support/MobileSync/Backup");
    fs::create_dir_all(backups.join("x")).unwrap();
    fs::set_permissions(&backups, fs::Permissions::from_mode(0o000)).unwrap();
    let r = system::gather(&env(Os::Mac, d.path(), None), &Fake::new(&[]));
    fs::set_permissions(&backups, fs::Permissions::from_mode(0o755)).unwrap();
    // root can read anything; then there's simply nothing to flag
    if let Some(i) = r.items.iter().find(|i| i.kind == ItemKind::IosBackups) {
        assert!(i.unreadable && i.bytes.is_none());
    }
}

#[test]
fn docker_hidden_when_absent_or_daemon_down() {
    let d = tempfile::tempdir().unwrap();
    let fake = Fake::new(&[("docker system df --format {{json .}}", Ok(DOCKER_DF))]);
    assert!(
        system::docker(&env(Os::Linux, d.path(), None), &fake).is_none(),
        "no binary, no docker"
    );
    assert!(fake.calls().is_empty());
    let bin = d.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    fake_docker(&bin);
    let down = Fake::new(&[(
        "docker system df --format {{json .}}",
        Err(RunError::Failed(
            "Cannot connect to the Docker daemon".into(),
        )),
    )]);
    assert!(system::docker(&env(Os::Linux, d.path(), Some(&bin)), &down).is_none());
    let up = system::docker(&env(Os::Linux, d.path(), Some(&bin)), &fake).unwrap();
    assert_eq!(up.rows.len(), 4);
    assert_eq!(up.program, bin.join("docker"));
}

#[test]
fn docker_found_on_path_first() {
    let d = tempfile::tempdir().unwrap();
    let (a, b) = (d.path().join("a"), d.path().join("b"));
    fs::create_dir_all(&a).unwrap();
    fs::create_dir_all(&b).unwrap();
    fake_docker(&b);
    let path = std::env::join_paths([&a, &b]).unwrap();
    assert_eq!(
        system::find_program("docker", Some(&path), &[]),
        Some(b.join("docker"))
    );
    fake_docker(&a);
    assert_eq!(
        system::find_program("docker", Some(&path), std::slice::from_ref(&b)),
        Some(a.join("docker"))
    );
    assert_eq!(system::find_program("docker", None, &[]), None);
}

#[test]
fn prune_runs_only_the_chosen_command() {
    let d = tempfile::tempdir().unwrap();
    let fake = Fake::new(&[("docker volume prune -a -f", Ok("Total reclaimed space: 0B"))]);
    let docker = system::Docker {
        program: fake_docker(d.path()),
        rows: Vec::new(),
    };
    assert_eq!(system::prune(&docker, Prune::Volumes, &fake), Ok(()));
    assert_eq!(
        system::prune(&docker, Prune::Images, &fake),
        Err(RunError::NotFound)
    );
    assert_eq!(
        fake.calls(),
        ["docker volume prune -a -f", "docker image prune -a -f"]
    );
}

#[cfg(unix)]
#[test]
fn real_runner_times_out_and_reports_failures() {
    let r = system::Commands;
    assert_eq!(
        r.run(Path::new("/bin/echo"), &["hi"], Duration::from_secs(5)),
        Ok("hi\n".into())
    );
    assert_eq!(
        r.run(Path::new("/bin/sleep"), &["5"], Duration::from_millis(200)),
        Err(RunError::TimedOut)
    );
    assert!(
        matches!(r.run(Path::new("/bin/sh"), &["-c", "echo nope >&2; exit 3"], Duration::from_secs(5)), Err(RunError::Failed(e)) if e == "nope")
    );
    assert_eq!(
        r.run(
            Path::new("/definitely/not/here"),
            &[],
            Duration::from_secs(1)
        ),
        Err(RunError::NotFound)
    );
}
