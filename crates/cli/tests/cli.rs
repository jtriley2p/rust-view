//! Runs the binary on this workspace.

use rust_view_core::Report;
use std::path::Path;
use std::process::Command;

fn reports(path: &str) -> Vec<Report> {
    let project = Path::new(env!("CARGO_MANIFEST_DIR")).join(path);
    let output = Command::new(env!("CARGO_BIN_EXE_rust-view"))
        .arg(project)
        .args(["-o", "-"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    stdout
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn names(reports: &[Report]) -> Vec<&str> {
    reports
        .iter()
        .flat_map(|r| &r.crates)
        .map(|c| c.name.as_str())
        .collect()
}

#[test]
fn workspace_reports_each_crate() {
    let reports = reports("../..");
    assert_eq!(names(&reports), ["rust-view-cli", "rust-view-core"]);
    assert!(
        reports
            .iter()
            .all(|r| r.crates.len() == 1 && r.totals == r.crates[0].totals)
    );
    let cli = &reports[0].crates[0];
    assert_eq!(cli.path, "crates/cli");
    assert!(cli.files.iter().any(|f| f.path == "crates/cli/src/main.rs"));
    assert!(
        cli.dependencies
            .iter()
            .any(|d| d.name == "rust-view-core" && d.req.is_none())
    );
}

#[test]
fn packages_are_the_resolved_closure() {
    let reports = reports(".");
    let cli = &reports[0].crates[0];
    let has = |name: &str, version: &str| {
        cli.packages
            .iter()
            .any(|p| p.name == name && p.version == version)
    };
    // Itself, a direct dependency, and one reached only through `rust-view-core`.
    assert!(has("rust-view-cli", &cli.version));
    assert!(
        ["rust-view-core", "serde_json", "syn"]
            .iter()
            .all(|name| { cli.packages.iter().any(|p| p.name == *name) })
    );
    // `rust-view-core`'s dev-dependencies are none of the CLI's.
    assert!(!cli.packages.iter().any(|p| p.name == "jsonschema"));
    assert!(
        cli.packages
            .iter()
            .flat_map(|p| &p.dependencies)
            .all(|d| has(&d.name, &d.version))
    );
    assert!(
        cli.packages
            .windows(2)
            .all(|w| (&w[0].name, &w[0].version) < (&w[1].name, &w[1].version))
    );
}

#[test]
fn packages_carry_their_manifest() {
    let reports = reports(".");
    let packages = &reports[0].crates[0].packages;
    let Some(syn) = packages.iter().find(|p| p.name == "syn") else {
        panic!("{packages:#?}")
    };
    assert!(syn.description.is_some() && syn.license.is_some() && syn.repository.is_some());
    assert!(!syn.authors.is_empty() && !syn.keywords.is_empty() && !syn.categories.is_empty());
    // `rust-view-core` asks for `full`, and nothing asks for `test`.
    assert_eq!(
        (syn.features.get("full"), syn.features.get("test")),
        (Some(&true), Some(&false))
    );
}

#[test]
fn crate_reports_itself() {
    assert_eq!(names(&reports(".")), ["rust-view-cli"]);
    assert_eq!(names(&reports("../core/Cargo.toml")), ["rust-view-core"]);
}

#[test]
fn bad_project_fails() {
    let output = Command::new(env!("CARGO_BIN_EXE_rust-view"))
        .arg("/nonexistent")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).starts_with("error: "));
}

#[test]
fn input_flag_targets_paths() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_rust-view"))
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap()
    };
    let output = run(&["-i", "../core", "--input", "Cargo.toml", "-o", "-"]);
    let stdout = String::from_utf8(output.stdout).unwrap();
    let reports: Vec<Report> = stdout
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(names(&reports), ["rust-view-core", "rust-view-cli"]);
    assert_eq!(run(&["-i"]).status.code(), Some(2));
}

#[test]
fn no_arguments_prints_usage() {
    let output = Command::new(env!("CARGO_BIN_EXE_rust-view"))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).starts_with("usage: "));
}

/// A parse error is the only word on its file, and a file two targets share warns once.
#[test]
fn warnings_are_not_repeated() {
    let project = Path::new(env!("CARGO_TARGET_TMPDIR")).join("warnings");
    let _ = std::fs::remove_dir_all(&project);
    let write = |path: &str, text: &str| {
        let path = project.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write(
        "Cargo.toml",
        "[package]\nname = \"warnings\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n\
         [[bin]]\nname = \"one\"\npath = \"src/main.rs\"\n\n\
         [[bin]]\nname = \"two\"\npath = \"src/main.rs\"\n\n[workspace]\n",
    );
    write("src/main.rs", "mod bad;\nmod gone;\nfn main() {}\n");
    write("src/bad.rs", "fn (\n");
    write("src/bad/child.rs", "");
    write("tests/x.rs", "mod common;\n");
    write("tests/y.rs", "mod common;\n");
    write("tests/common/mod.rs", "mod lost;\n");
    let output = Command::new(env!("CARGO_BIN_EXE_rust-view"))
        .arg(&project)
        .args(["-o", "-"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    let warnings: Vec<_> = stderr.lines().collect();
    assert!(
        matches!(
            warnings[..],
            [
                parse,
                "warning: warnings: src/main.rs: no file for module `crate::gone`",
                "warning: warnings: tests/common/mod.rs: no file for module `crate::common::lost`",
            ] if parse.starts_with("warning: warnings: src/bad.rs:1: ")
        ),
        "{stderr}"
    );
}

/// The value a store script hands the page: `rustView.<call>(<value>)`.
fn handed(path: &Path, call: &str) -> serde_json::Value {
    let text = std::fs::read_to_string(path).unwrap();
    let json = text
        .trim()
        .strip_prefix(&format!("rustView.{call}("))
        .and_then(|rest| rest.strip_suffix(")"))
        .unwrap();
    serde_json::from_str(json).unwrap()
}

#[test]
fn store_keeps_one_entry_per_project() {
    let home = Path::new(env!("CARGO_TARGET_TMPDIR")).join("store");
    let _ = std::fs::remove_dir_all(&home);
    let run = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_rust-view"))
            .args(args)
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .env("RUST_VIEW_HOME", &home)
            .env("BROWSER", "true")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stdout.is_empty());
    };
    // Opening alone installs the page and reports on nothing.
    run(&["--open"]);
    assert!(home.join("index.html").exists());
    assert!(!home.join("index.js").exists());

    // A project run again replaces its entry and moves to the end.
    run(&["../..", "."]);
    run(&["../..", "--open"]);
    let index = handed(&home.join("index.js"), "index");
    let entries = index.as_array().unwrap();
    let listed: Vec<_> = entries
        .iter()
        .map(|e| e["name"].as_str().unwrap())
        .collect();
    // A project is named for its directory, whatever this checkout is called.
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let name = workspace.file_name().unwrap().to_str().unwrap();
    assert_eq!(listed, ["cli", name]);
    assert_eq!(
        entries[1]["crates"],
        serde_json::json!(["rust-view-cli", "rust-view-core"])
    );

    let id = entries[1]["id"].as_str().unwrap();
    let script = home.join("reports").join(format!("{id}.js"));
    let text = std::fs::read_to_string(&script).unwrap();
    let (key, reports) = text
        .trim()
        .strip_prefix("rustView.report(")
        .and_then(|rest| rest.strip_suffix(")"))
        .and_then(|rest| rest.split_once(','))
        .unwrap();
    assert_eq!(key, format!("\"{id}\""));
    let reports: Vec<Report> = serde_json::from_str(reports).unwrap();
    assert_eq!(names(&reports), ["rust-view-cli", "rust-view-core"]);

    // An entry whose script is gone leaves the index on the next run.
    std::fs::remove_file(script).unwrap();
    run(&["."]);
    assert_eq!(
        handed(&home.join("index.js"), "index")
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

/// The page reads the store as it loads, so the report has to be there first.
#[cfg(unix)]
#[test]
fn open_follows_the_report() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let home = tmp.join("open-store");
    let _ = std::fs::remove_dir_all(&home);
    // A browser that fails unless the index is beside the page it is given.
    let browser = tmp.join("browser.sh");
    std::fs::write(
        &browser,
        "#!/bin/sh\ntest -f \"$(dirname \"$1\")/index.js\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&browser, std::fs::Permissions::from_mode(0o755)).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_rust-view"))
        .args([".", "--open"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .env("RUST_VIEW_HOME", &home)
        .env("BROWSER", &browser)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    // No terminal, no spinner.
    assert!(output.stderr.is_empty());
}

#[cfg(unix)]
mod ssh {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// Writes a mock `ssh` binary that logs its arguments and executes `sh -s` locally.
    fn fake_ssh(dir: &Path, name: &str, log: &Path) -> std::path::PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let script = dir.join(name);
        let content = format!(
            "#!/bin/sh\n\
             printf '%s\\n' \"$*\" >> '{}'\n\
             while [ $# -gt 0 ]; do\n\
               case \"$1\" in\n\
                 -T|-C) shift ;;\n\
                 -p) shift 2 ;;\n\
                 --) shift; break ;;\n\
                 *) break ;;\n\
               esac\n\
             done\n\
             # Skip destination host and execute the remote command locally.\n\
             shift\n\
             exec \"$@\"\n",
            log.display()
        );
        std::fs::write(&script, content).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        script
    }

    #[test]
    fn remote_workspace_matches_local_report() {
        let tmp = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ssh-workspace");
        let _ = std::fs::remove_dir_all(&tmp);
        let log = tmp.join("ssh.log");
        let ssh = fake_ssh(&tmp, "ssh.sh", &log);

        let local = reports("../..");
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap();
        let url = format!("ssh://deploy@fake-vps:2222{}", root.display());

        let output = Command::new(env!("CARGO_BIN_EXE_rust-view"))
            .args([&url, "-o", "-"])
            .env("SSH", &ssh)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let remote: Vec<Report> = String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(serde_json::to_value(&remote).unwrap(), serde_json::to_value(&local).unwrap());

        // Expect 2 SSH round trips total (cargo metadata + bulk source fetch), with port & host.
        let calls: Vec<_> = std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(String::from)
            .collect();
        assert_eq!(calls.len(), 2, "{calls:#?}");
        assert!(calls.iter().all(|c| c == "-T -C -p 2222 -- deploy@fake-vps sh -s"));
    }

    #[test]
    fn remote_scp_crate_and_tilde_path() {
        let tmp = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ssh-scp");
        let _ = std::fs::remove_dir_all(&tmp);
        let log = tmp.join("ssh.log");
        let ssh = fake_ssh(&tmp, "ssh.sh", &log);

        let core_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../core")
            .canonicalize()
            .unwrap();
        let scp_target = format!("fake-vps:{}/Cargo.toml", core_dir.display());

        let output = Command::new(env!("CARGO_BIN_EXE_rust-view"))
            .args([&scp_target, "-o", "-"])
            .env("SSH", &ssh)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let got: Vec<Report> = String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(names(&got), ["rust-view-core"]);

        // Test `~/` expansion via `ssh://host/~/...` using fake HOME pointing to crates/.
        let crates_dir = core_dir.parent().unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_rust-view"))
            .args(["ssh://fake-vps/~/core", "-o", "-"])
            .env("SSH", &ssh)
            .env("HOME", crates_dir)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let tilde_got: Vec<Report> = String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(names(&tilde_got), ["rust-view-core"]);
    }

    #[test]
    fn remote_store_deduplicates_across_syntaxes_and_separates_from_local() {
        let tmp = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ssh-store");
        let _ = std::fs::remove_dir_all(&tmp);
        let home = tmp.join("store");
        let log = tmp.join("ssh.log");
        let ssh = fake_ssh(&tmp, "ssh.sh", &log);

        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap();
        let scp = format!("fake-vps:{}", root.display());
        let url = format!("ssh://fake-vps{}", root.display());

        let run = |target: &str| {
            let output = Command::new(env!("CARGO_BIN_EXE_rust-view"))
                .arg(target)
                .env("RUST_VIEW_HOME", &home)
                .env("SSH", &ssh)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };

        run(&scp);
        run(&url);
        let index = handed(&home.join("index.js"), "index");
        let entries = index.as_array().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["path"], url);
        assert_eq!(entries[0]["name"], root.file_name().unwrap().to_str().unwrap());

        // Local checkout of the same project gets a distinct entry.
        run(root.to_str().unwrap());
        let entries = handed(&home.join("index.js"), "index");
        assert_eq!(entries.as_array().unwrap().len(), 2);
    }

    #[test]
    fn ssh_transport_error_fails_fast_without_retrying() {
        let tmp = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ssh-fail");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let log = tmp.join("calls.log");
        let ssh = tmp.join("fail-ssh.sh");
        std::fs::write(
            &ssh,
            format!(
                "#!/bin/sh\necho call >> '{}'\necho 'ssh: connect to host bad: Connection refused' >&2\nexit 255\n",
                log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();

        let output = Command::new(env!("CARGO_BIN_EXE_rust-view"))
            .args(["bad:/srv/app", "-o", "-"])
            .env("SSH", &ssh)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("ssh: connect to host bad"), "{stderr}");
        // Should not retry with `--no-deps` when SSH itself exited 255.
        assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 1);
    }

    #[test]
    fn malformed_ssh_url_is_usage_error() {
        let output = Command::new(env!("CARGO_BIN_EXE_rust-view"))
            .arg("ssh://vps")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&output.stderr).starts_with("error: "));
    }
}
