#![cfg(windows)]

use std::path::Path;
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use windows::core::{Interface, BSTR};
use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::TaskScheduler::{
    IExecAction, ITaskFolder, ITaskService, TaskScheduler, TASK_CREATE,
    TASK_DONT_ADD_PRINCIPAL_ACE, TASK_LOGON_INTERACTIVE_TOKEN,
};
use windows::Win32::System::Variant::VARIANT;

fn run(exe: &Path, data: &Path, args: &[&str]) -> Output {
    Command::new(exe)
        .env("OPENSUI_DATA_DIR", data)
        .env_remove("OPENSUI_ALLOWED_HOSTS")
        .env_remove("OPENSUI_RELAY_URL")
        .env("OPENSUI_TAILSCALE", "off")
        .args(args)
        .output()
        .expect("spawn isolated Windows CLI")
}

#[track_caller]
fn success(output: Output) -> String {
    if !output.status.success() {
        // Only report static labels. The command, XML and even unexpected CLI
        // errors can contain account identifiers, paths or private launch data.
        let stderr = String::from_utf8_lossy(&output.stderr);
        let reason = [
            "MultipleInstancesPolicy",
            "DisallowStartIfOnBatteries",
            "StopIfGoingOnBatteries",
            "AllowStartOnDemand",
            "AllowHardTerminate",
            "RunOnlyIfIdle",
            "RunOnlyIfNetworkAvailable",
            "StartWhenAvailable",
            "WakeToRun",
            "Hidden",
            "DisallowStartOnRemoteAppSession",
            "UseUnifiedSchedulingEngine",
            "Priority",
            "DeleteExpiredTaskAfter",
            "IdleSettings",
            "NetworkSettings",
            "RestartOnFailure",
            "MaintenanceSettings",
            "Volatile",
            "NetworkProfileName",
            "Enabled",
            "trigger ExecutionTimeLimit",
            "task ExecutionTimeLimit",
            "unrecognized logon task setting",
            "missing task definition element",
            "duplicate task definition element",
            "invalid registered task XML",
            "unexpected task principal",
            "unexpected task triggers",
            "unexpected logon trigger conditions",
            "unexpected task actions",
            "unexpected logon task command",
            "unexpected Windows task owner",
            "unexpected Windows task trustee",
            "unexpected Windows task access rights",
            "expected a protected Windows ACL",
            "register the per-user Windows logon task",
            "new registration was rolled back",
            "automatic cleanup could not be confirmed",
            "foreign or modified",
            "startup failed",
        ]
        .into_iter()
        .find(|reason| stderr.contains(reason))
        .unwrap_or("unclassified failure");
        panic!("Windows command failed ({}, {reason})", output.status);
    }
    String::from_utf8(output.stdout).unwrap_or_else(|_| panic!("invalid UTF-8 in command output"))
}

#[test]
fn print_and_dry_run_are_identical_and_never_register_or_initialize() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("private & 水");
    let executable = temp.path().join("opensui.exe");
    std::fs::copy(env!("CARGO_BIN_EXE_opensui"), &executable).unwrap();
    let exe = executable.as_path();
    let print = |flag| success(run(exe, &data, &["service", "install", "--start", flag]));
    let xml = print("--print-unit");
    assert!(print("--dry-run") == xml, "print and dry-run XML differ");
    assert!(xml.contains("<LogonTrigger>"));
    assert!(xml.contains("private &amp; 水"));
    assert!(!data.exists());
    for command in [
        "start",
        "stop",
        "restart",
        "status",
        "logs",
        "uninstall",
        "install",
    ] {
        let output = run(exe, &data, &["service", command, "--system"]);
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("--system"));
    }
    let logs = success(run(exe, &data, &["service", "logs", "--lines", "5"]));
    assert!(logs.contains("TaskScheduler") && logs.contains("History"));
    let invalid = run(
        exe,
        &data,
        &[
            "service",
            "install",
            "--print-unit",
            "--relay-url",
            "wss://relay.example/?token=canary",
        ],
    );
    assert!(!invalid.status.success());
    assert!(!String::from_utf8_lossy(&invalid.stderr).contains("canary"));
    assert!(!data.exists());
}

#[test]
fn installer_plans_a_task_only_with_explicit_service_opt_in() {
    let temp = tempfile::tempdir().unwrap();
    let prefix = temp.path().join("install");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/install.ps1");
    let plan = |switches: &[&str]| {
        Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
            ])
            .arg(&script)
            .args(["-DryRun", "-NoModifyPath", "-Prefix"])
            .arg(&prefix)
            .args(switches)
            .env("OPENSUI_INSTALL_BASE_URL", "http://127.0.0.1:1")
            .env_remove("OPENSUI_VERSION")
            .env_remove("OPENSUI_INSTALL_MODE")
            .env("OPENSUI_DATA_DIR", temp.path().join("data"))
            .output()
            .unwrap()
    };
    for flags in [&[][..], &["-NoService"]] {
        let text = success(plan(flags));
        assert!(text.contains("INSTALL_LOGON_TASK=false"));
        assert!(!text.contains("service install --start"));
    }
    let opt_in = success(plan(&["-Service"]));
    assert!(opt_in.contains("INSTALL_LOGON_TASK=true"));
    assert!(opt_in.contains("service install --start"));
    for conflict in ["-NoService", "-System"] {
        assert!(!plan(&["-Service", conflict]).status.success());
    }
    assert!(temp.path().read_dir().unwrap().next().is_none());
}

struct Com;
impl Drop for Com {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

// Cleanup on assertion failure, including failures after registration but before
// CLI verification. Never stop/delete by a name alone, even in this test.
#[derive(Clone)]
struct TestTask<'a> {
    root: ITaskFolder,
    name: BSTR,
    exe: &'a Path,
    source: String,
}

impl TestTask<'_> {
    // TASK_CREATE will never overwrite something registered since our lookup.
    fn register_fixture(&self, xml: &str, acl: &str) -> Self {
        let empty = VARIANT::default();
        // SAFETY: limited to the test apartment and a unique copied executable.
        let registered = unsafe {
            self.root
                .RegisterTask(
                    &self.name,
                    &BSTR::from(xml),
                    TASK_CREATE.0 | TASK_DONT_ADD_PRINCIPAL_ACE.0,
                    &empty,
                    &empty,
                    TASK_LOGON_INTERACTIVE_TOKEN,
                    &VARIANT::from(acl),
                )
                .unwrap_or_else(|error| panic!("fixture registration failed ({:?})", error.code()))
        };
        let mut guard = self.clone();
        guard.source = field(xml, "Source").to_owned();
        let mut source = BSTR::new();
        unsafe {
            registered
                .Definition()
                .unwrap()
                .RegistrationInfo()
                .unwrap()
                .Source(&mut source)
                .unwrap()
        };
        assert!(
            source == guard.source,
            "fixture source changed on registration"
        );
        guard
    }
}

impl Drop for TestTask<'_> {
    fn drop(&mut self) {
        // SAFETY: this guard is entirely local to the test's COM apartment.
        unsafe {
            let Ok(task) = self.root.GetTask(&self.name) else {
                return;
            };
            let Ok(def) = task.Definition() else { return };
            let mut source = BSTR::new();
            let mut path = BSTR::new();
            let mut count = 0;
            let Ok(actions) = def.Actions() else { return };
            if def
                .RegistrationInfo()
                .and_then(|r| r.Source(&mut source))
                .is_err()
                || source != self.source
                || actions.Count(&mut count).is_err()
                || count != 1
                || actions
                    .get_Item(1)
                    .and_then(|a| a.cast::<IExecAction>())
                    .and_then(|e| e.Path(&mut path))
                    .is_err()
                || Path::new(&path.to_string()) != self.exe
            {
                return;
            }
            let _ = task.Stop(0);
            let _ = self.root.DeleteTask(&self.name, 0);
        }
    }
}

fn field<'a>(xml: &'a str, tag: &str) -> &'a str {
    xml.split_once(&format!("<{tag}>"))
        .unwrap()
        .1
        .split_once(&format!("</{tag}>"))
        .unwrap()
        .0
}

#[tokio::test(flavor = "current_thread")]
async fn real_logon_task_lifecycle_and_foreign_task_refusal() {
    // A developer's ordinary cargo test must never register a logon task.
    let hosted = std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
        && std::env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted");
    if !hosted && std::env::var("OPENSUI_TEST_WINDOWS_LOGON_TASK").as_deref() != Ok("1") {
        eprintln!("Windows logon task mutation test requires hosted Windows CI or explicit opt-in");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let bin = temp.path().join("OpenSUI & 水 !value! ^");
    std::fs::create_dir(&bin).unwrap();
    let exe = bin.join("opensui.exe");
    std::fs::copy(env!("CARGO_BIN_EXE_opensui"), &exe).unwrap();
    let data = temp.path().join("task data & 水");
    let cli = |stage: &'static str, args: &[&str]| {
        let output = run(&exe, &data, args);
        if !output.status.success() {
            eprintln!("Windows logon task failed during {stage}");
        }
        success(output)
    };
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let bind = addr.to_string();
    let install = ["service", "install", "--tailscale", "off", "--bind", &bind];
    let xml = cli("render task", &[&install[..], &["--print-unit"]].concat());
    let name = field(&xml, "URI").strip_prefix('\\').unwrap();
    assert!(name.starts_with("OpenSUI Logon "));
    // SAFETY: no COM interface leaves the current-thread runtime. Drop order
    // releases task and scheduler resources before the apartment and TempDir.
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap() };
    let _com = Com;
    let empty = VARIANT::default();
    let root = unsafe {
        let svc: ITaskService =
            CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER).unwrap();
        svc.Connect(&empty, &empty, &empty, &empty).unwrap();
        svc.GetFolder(&BSTR::from("\\")).unwrap()
    };
    let name = BSTR::from(name);
    assert_eq!(
        unsafe { root.GetTask(&name) }.unwrap_err().code(),
        ERROR_FILE_NOT_FOUND.to_hresult()
    );
    let task = TestTask {
        root,
        name,
        exe: &exe,
        source: field(&xml, "Source").to_owned(),
    };
    assert!(!data.exists());
    assert!(cli("initial status", &["service", "status"]).contains("not installed"));
    assert!(cli("register and verify", &install).contains("per-user logon task"));
    assert!(cli("registered status", &["service", "status"]).contains("stopped"));
    let original = exe.metadata().unwrap().permissions();
    let mut read_only = original.clone();
    read_only.set_readonly(true);
    std::fs::set_permissions(&exe, read_only).unwrap();
    let refused = run(&exe, &data, &["uninstall", "--yes"]);
    std::fs::set_permissions(&exe, original).unwrap();
    assert!(!refused.status.success());
    assert!(cli("status after refused removal", &["service", "status"]).contains("stopped"));
    let conflict = run(
        &exe,
        &data,
        &["service", "install", "--bind", "127.0.0.1:1"],
    );
    assert!(!conflict.status.success());
    assert!(String::from_utf8_lossy(&conflict.stderr).contains("different options"));
    drop(listener);
    let health = format!("http://{addr}/health");
    let client = reqwest::Client::builder()
        .no_proxy()
        .pool_max_idle_per_host(0)
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    cli("start", &["service", "start"]);
    assert!(cli("running status", &["service", "status"]).contains(": running,"));
    assert!(client
        .get(&health)
        .send()
        .await
        .unwrap()
        .status()
        .is_success());
    let token = data.join("daemon.token");
    let initial = std::fs::read(&token).unwrap();
    let sentinel = data.join("keep.txt");
    std::fs::write(&sentinel, "keep").unwrap();
    // Preflight must reject an unsafe purge before touching a live registration.
    let unowned = temp.path().join("unowned");
    std::fs::create_dir(&unowned).unwrap();
    let refused = run(&exe, &unowned, &["uninstall", "--yes", "--purge-data"]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("ownership marker"));
    assert!(cli("status after refused purge", &["service", "status"]).contains(": running,"));

    cli("restart", &["service", "restart"]);
    assert!(client
        .get(&health)
        .send()
        .await
        .unwrap()
        .status()
        .is_success());
    cli("stop", &["service", "stop"]);
    assert!(cli("stopped status", &["service", "status"]).contains("stopped"));
    assert!(client.get(&health).send().await.is_err());
    cli("reuse and start", &[&install[..], &["--start"]].concat());
    assert!(client
        .get(&health)
        .send()
        .await
        .unwrap()
        .status()
        .is_success());
    cli("service uninstall", &["service", "uninstall"]);
    assert!(cli("repeat service uninstall", &["service", "uninstall"]).contains("not installed"));
    assert!(client.get(&health).send().await.is_err());
    assert!(std::fs::read(&token).unwrap() == initial);
    assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), "keep");
    assert!(data.join("state.sqlite").is_file());

    let sid = field(&xml, "UserId");
    let acl = format!("O:{sid}D:P(A;;FA;;;SY)(A;;FA;;;{sid})");
    let assert_refused = |fixture: &TestTask<'_>| {
        for args in [
            &install[..],
            &["service", "status"],
            &["service", "start"],
            &["service", "stop"],
            &["service", "restart"],
            &["service", "uninstall"],
            &["uninstall", "--yes", "--purge-data"],
        ] {
            let output = run(&exe, &data, args);
            let command = match args {
                ["service", command, ..] => *command,
                _ => "full uninstall",
            };
            assert!(!output.status.success(), "{command} accepted the fixture");
            assert!(
                String::from_utf8_lossy(&output.stderr).contains("foreign or modified"),
                "{command} failed for the wrong reason"
            );
            assert!(unsafe { fixture.root.GetTask(&fixture.name) }.is_ok());
            assert!(exe.is_file() && sentinel.is_file());
        }
    };
    // Keep every other field, including the ACL, correct for the Source test.
    let foreign = format!("test.fixture.{}", uuid::Uuid::new_v4());
    eprintln!("Checking refusal of a modified Source");
    assert_refused(&task.register_fixture(&xml.replace(&task.source, &foreign), &acl));

    // Keep the original Source and action while changing just one condition.
    for (label, before, after) in [
        (
            "trigger Enabled",
            "<LogonTrigger>",
            "<LogonTrigger><Enabled>false</Enabled>",
        ),
        (
            "Delay",
            "</LogonTrigger>",
            "<Delay>PT1M</Delay></LogonTrigger>",
        ),
        (
            "StartBoundary",
            "<LogonTrigger>",
            "<LogonTrigger><StartBoundary>2050-01-01T00:00:00</StartBoundary>",
        ),
        (
            "EndBoundary",
            "<LogonTrigger>",
            "<LogonTrigger><EndBoundary>2050-01-01T00:00:00</EndBoundary>",
        ),
        (
            "Repetition",
            "<LogonTrigger>",
            "<LogonTrigger><Repetition><Interval>PT5M</Interval></Repetition>",
        ),
        ("MultipleInstancesPolicy", "IgnoreNew", "Parallel"),
        (
            "StopIfGoingOnBatteries",
            "<StopIfGoingOnBatteries>false",
            "<StopIfGoingOnBatteries>true",
        ),
        (
            "AllowStartOnDemand",
            "<Settings>",
            "<Settings><AllowStartOnDemand>false</AllowStartOnDemand>",
        ),
        (
            "task ExecutionTimeLimit",
            "PT0S</ExecutionTimeLimit>\n  </Settings>",
            "PT1H</ExecutionTimeLimit>\n  </Settings>",
        ),
    ] {
        eprintln!("Checking refusal of a modified {label}");
        let edited = xml.replacen(before, after, 1);
        assert!(edited != xml, "fixture must change the intended field");
        let changed = task.register_fixture(&edited, &acl);
        assert!(changed.source == task.source, "unexpected fixture source");
        assert_refused(&changed);
    }
    // Change the registered ACL independently. The task XML/Source is intact.
    {
        eprintln!("Checking refusal of a modified ACL");
        let fixture = task.register_fixture(&xml, &acl);
        assert!(cli("status before ACL mutation", &["service", "status"]).contains("stopped"));
        unsafe {
            fixture
                .root
                .GetTask(&fixture.name)
                .unwrap()
                .SetSecurityDescriptor(
                    &BSTR::from(format!("D:P(A;;FA;;;SY)(A;;FA;;;{sid})(A;;FR;;;BA)")),
                    TASK_DONT_ADD_PRINCIPAL_ACE.0,
                )
                .unwrap();
        }
        assert_refused(&fixture);
    }
    assert!(cli("status after mutations", &["service", "status"]).contains("not installed"));

    // Full uninstall from this copied executable must stop the daemon, remove
    // the registration and binary, and leave all data (including token) intact.
    cli(
        "reinstall and start",
        &[&install[..], &["--start"]].concat(),
    );
    assert!(cli("full uninstall", &["uninstall", "--yes"]).contains("Preserved OpenSUI data"));
    assert_eq!(
        unsafe { task.root.GetTask(&task.name) }.unwrap_err().code(),
        ERROR_FILE_NOT_FOUND.to_hresult()
    );
    assert!(client.get(&health).send().await.is_err());
    assert!(!exe.exists());
    let deadline = Instant::now() + Duration::from_secs(25);
    while bin.read_dir().unwrap().next().is_some() {
        assert!(
            Instant::now() < deadline,
            "delayed cleanup left a file behind"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(std::fs::read(&token).unwrap() == initial);
    assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), "keep");
    assert!(data.join("state.sqlite").is_file());
}
