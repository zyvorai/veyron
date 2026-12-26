//! A kubeconfig named with `--kubeconfig` or in the config file must be used or fail; it must never
//! fall back to `$KUBECONFIG` or `~/.kube/config`. The fallback kubeconfigs here point at a local
//! listener, so a fallback shows up as a connection. No real kubeconfig or cluster is involved.

use std::io::Write;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

struct Sandbox {
    home: tempfile::TempDir,
    fallback: PathBuf,
    hits: Arc<AtomicUsize>,
}

fn sandbox() -> Sandbox {
    let home = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let hits = Arc::new(AtomicUsize::new(0));
    let seen = hits.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            seen.fetch_add(1, Ordering::SeqCst);
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
        }
    });
    std::fs::create_dir(home.path().join(".kube")).unwrap();
    let fallback = home.path().join(".kube/config");
    std::fs::write(
        &fallback,
        format!(
            "apiVersion: v1\nkind: Config\ncurrent-context: fake\n\
             clusters:\n- name: fake\n  cluster:\n    server: http://127.0.0.1:{port}\n\
             users:\n- name: fake\n  user: {{}}\n\
             contexts:\n- name: fake\n  context:\n    cluster: fake\n    user: fake\n"
        ),
    )
    .unwrap();
    Sandbox {
        home,
        fallback,
        hits,
    }
}

impl Sandbox {
    fn path(&self, name: &str) -> PathBuf {
        self.home.path().join(name)
    }

    fn run(&self, env_kubeconfig: Option<&Path>, args: &[&str]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_veyron"));
        cmd.env_clear()
            .env("HOME", self.home.path())
            .env("XDG_CONFIG_HOME", self.path(".config"))
            .env("VEYRON_API_KEY", "test-key-0123456789abcdef")
            .current_dir(self.home.path())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .args(args);
        if let Some(p) = env_kubeconfig {
            cmd.env("KUBECONFIG", p);
        }
        let mut child = cmd.spawn().unwrap();
        // A server that started despite the bad path would never exit.
        let deadline = Instant::now() + Duration::from_secs(60);
        while child.try_wait().unwrap().is_none() {
            if Instant::now() > deadline {
                child.kill().unwrap();
                panic!("veyron {args:?} did not exit");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        child.wait_with_output().unwrap()
    }

    fn assert_refused(&self, out: &Output, bad: &str, what: &[&str]) {
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!out.status.success(), "{what:?} succeeded: {text}");
        assert!(text.contains(bad), "{what:?} does not name {bad}: {text}");
        assert_eq!(
            self.hits.load(Ordering::SeqCst),
            0,
            "{what:?} contacted the fallback cluster"
        );
    }
}

const COMMANDS: &[&[&str]] = &[
    &["ls"],
    &["get", "vm1"],
    &["delete", "vm1", "--yes"],
    &["clusters-discover"],
    &["api-serve"],
    &["create", "vm1", "--dry-run"],
];

#[test]
fn a_missing_flag_path_stops_every_command() {
    let s = sandbox();
    let bad = s.path("no-such-file");
    let bad = bad.to_str().unwrap();
    for env in [None, Some(s.fallback.as_path())] {
        for command in COMMANDS {
            let args = [&["--kubeconfig", bad], *command].concat();
            s.assert_refused(&s.run(env, &args), bad, &args);
        }
    }
}

#[test]
fn an_empty_or_malformed_flag_value_is_refused() {
    let s = sandbox();
    s.assert_refused(
        &s.run(None, &["--kubeconfig", "", "ls"]),
        "cannot use kubeconfig ''",
        &["empty"],
    );
    let junk = s.path("junk");
    std::fs::write(&junk, "{{{ not yaml").unwrap();
    let junk = junk.to_str().unwrap();
    s.assert_refused(&s.run(None, &["--kubeconfig", junk, "ls"]), junk, &["junk"]);
}

#[cfg(unix)]
#[test]
fn an_unreadable_flag_path_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let s = sandbox();
    let locked = s.path("locked");
    std::fs::copy(&s.fallback, &locked).unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&locked).is_ok() {
        return; // running as root
    }
    let locked = locked.to_str().unwrap();
    s.assert_refused(
        &s.run(None, &["--kubeconfig", locked, "ls"]),
        locked,
        &["locked"],
    );
}

#[test]
fn a_missing_config_file_path_stops_commands_too() {
    let s = sandbox();
    let bad = s.path("no-such-file");
    let config = s.path("veyron.toml");
    std::fs::write(
        &config,
        format!("kubeconfig = {:?}\n", bad.to_str().unwrap()),
    )
    .unwrap();
    let config = config.to_str().unwrap();
    for command in COMMANDS {
        let args = [&["--config", config], *command].concat();
        s.assert_refused(&s.run(None, &args), bad.to_str().unwrap(), &args);
    }
}

#[test]
fn doctor_and_preflight_report_it_and_do_not_connect() {
    let s = sandbox();
    let bad = s.path("no-such-file");
    let bad = bad.to_str().unwrap();
    let out = s.run(None, &["--kubeconfig", bad, "doctor"]);
    s.assert_refused(&out, bad, &["doctor"]);
    let out = s.run(None, &["--kubeconfig", bad, "doctor", "-o", "json"]);
    s.assert_refused(&out, bad, &["doctor json"]);
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let connection = report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "Cluster connection")
        .unwrap();
    assert_eq!(connection["status"], "fail", "{connection}");
    let out = s.run(None, &["--kubeconfig", bad, "preflight"]);
    s.assert_refused(&out, bad, &["preflight"]);
}

#[test]
fn normal_lookup_still_applies_when_nothing_is_named() {
    // ~/.kube/config, then $KUBECONFIG, which also outranks the config file.
    let s = sandbox();
    s.run(None, &["ls"]);
    assert!(s.hits.load(Ordering::SeqCst) > 0, "~/.kube/config not used");

    let s = sandbox();
    let moved = s.path("env-config");
    std::fs::rename(&s.fallback, &moved).unwrap();
    let config = s.path("veyron.toml");
    std::fs::write(&config, "kubeconfig = \"/no/such/file\"\n").unwrap();
    s.run(Some(&moved), &["--config", config.to_str().unwrap(), "ls"]);
    assert!(s.hits.load(Ordering::SeqCst) > 0, "$KUBECONFIG not used");

    // A $KUBECONFIG list is merged, not treated as one file name.
    let s = sandbox();
    let moved = s.path("env-config");
    std::fs::rename(&s.fallback, &moved).unwrap();
    let list = std::env::join_paths([&moved, &moved]).unwrap();
    s.run(Some(Path::new(&list)), &["ls"]);
    assert!(
        s.hits.load(Ordering::SeqCst) > 0,
        "$KUBECONFIG list not used"
    );
}

/// The user config path the binary reads inside the sandbox (it differs by platform).
fn user_config(s: &Sandbox) -> PathBuf {
    let out = s.run(None, &["config-show", "--path"]);
    assert!(out.status.success());
    let path = PathBuf::from(String::from_utf8(out.stdout).unwrap().trim());
    assert!(
        path.starts_with(s.home.path()),
        "{path:?} is outside the sandbox"
    );
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    path
}

#[test]
fn a_named_config_file_that_cannot_be_loaded_stops_every_command() {
    let s = sandbox();
    let missing = s.path("no-such-config.toml");
    let junk = s.path("junk.toml");
    std::fs::write(&junk, "kubeconfig = \"/x\"\nnot toml [").unwrap();
    for bad in [&missing, &junk] {
        let bad = bad.to_str().unwrap();
        for command in COMMANDS.iter().chain(&[&["config-show"][..]]) {
            let args = [&["--config", bad], *command].concat();
            s.assert_refused(&s.run(None, &args), bad, &args);
        }
    }
    let empty = s.run(None, &["--config", "", "ls"]);
    s.assert_refused(&empty, "config file", &["empty --config"]);
}

#[test]
fn a_broken_default_config_stops_commands() {
    let s = sandbox();
    let config = user_config(&s);
    std::fs::write(&config, "not toml [").unwrap();
    let name = config.to_str().unwrap();
    for command in COMMANDS {
        s.assert_refused(&s.run(None, command), name, command);
    }
    // The repair commands still run.
    for command in [
        &["config-show", "--path"][..],
        &["config-init", "--force"],
        &["config-show"],
    ] {
        assert!(s.run(None, command).status.success(), "{command:?}");
    }
}

#[cfg(unix)]
#[test]
fn a_dangling_default_config_link_is_not_treated_as_absent() {
    let s = sandbox();
    let config = user_config(&s);
    std::os::unix::fs::symlink(s.path("gone"), &config).unwrap();
    s.assert_refused(&s.run(None, &["ls"]), config.to_str().unwrap(), &["ls"]);
}

#[test]
fn doctor_and_preflight_report_a_broken_config_and_do_not_connect() {
    let s = sandbox();
    let bad = s.path("no-such-config.toml");
    let bad = bad.to_str().unwrap();
    for command in [&["doctor"][..], &["doctor", "-o", "json"], &["preflight"]] {
        let args = [&["--config", bad], command].concat();
        s.assert_refused(&s.run(None, &args), bad, &args);
    }
    // $KUBECONFIG outranks the file, so doctor may use it, and still fails.
    let out = s.run(Some(&s.fallback), &["--config", bad, "doctor"]);
    assert!(!out.status.success());
    assert!(s.hits.load(Ordering::SeqCst) > 0);
}

#[test]
fn an_absent_default_config_or_empty_veyron_config_is_fine() {
    let s = sandbox();
    s.run(None, &["ls"]);
    assert!(s.hits.load(Ordering::SeqCst) > 0);

    let out = Command::new(env!("CARGO_BIN_EXE_veyron"))
        .env_clear()
        .env("HOME", s.home.path())
        .env("XDG_CONFIG_HOME", s.path(".config"))
        .env("VEYRON_CONFIG", "")
        .args(["config-show"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}
