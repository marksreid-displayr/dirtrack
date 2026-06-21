use std::fs;
use std::process::Command;

use assert_cmd::prelude::*;
use predicates::prelude::*;
use tempfile::TempDir;

struct Fixture {
    temp: TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self {
            temp: tempfile::tempdir().unwrap(),
        }
    }

    fn config_home(&self) -> std::path::PathBuf {
        self.temp.path().join("config")
    }

    fn dirtrack_home(&self) -> std::path::PathBuf {
        self.config_home().join("dirtrack")
    }

    fn write_config(&self, body: &str) {
        fs::create_dir_all(self.dirtrack_home()).unwrap();
        fs::write(self.dirtrack_home().join("config.toml"), body).unwrap();
    }

    fn write_snippet(&self, name: &str, body: &str) {
        let path = self.dirtrack_home().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }

    fn cmd(&self) -> Command {
        let mut cmd = Command::cargo_bin("dirtrack").unwrap();
        cmd.env("XDG_CONFIG_HOME", self.config_home());
        cmd.env("HOME", self.temp.path());
        cmd
    }
}

#[test]
fn check_accepts_valid_config() {
    let fx = Fixture::new();
    let root = fx.temp.path().join("project");
    fs::create_dir_all(&root).unwrap();
    fx.write_snippet("snippets/project.sh", "export PROJECT=1\n");
    fx.write_config(&format!(
        r#"
version = 1

[[rules]]
name = "project"
paths = ["{}"]
snippet = "snippets/project.sh"
"#,
        root.display()
    ));

    fx.cmd()
        .arg("check")
        .assert()
        .success()
        .stdout(predicate::str::contains("ok"));
}

#[test]
fn check_rejects_missing_snippet() {
    let fx = Fixture::new();
    fx.write_config(
        r#"
version = 1

[[rules]]
name = "missing"
paths = ["/tmp/**"]
snippet = "missing.sh"
"#,
    );

    fx.cmd()
        .arg("check")
        .assert()
        .failure()
        .stderr(predicate::str::contains("snippet does not exist"));
}

#[test]
fn check_rejects_malformed_toml() {
    let fx = Fixture::new();
    fx.write_config("version =");

    fx.cmd()
        .arg("check")
        .assert()
        .failure()
        .stderr(predicate::str::contains("failed to parse config"));
}

#[test]
fn match_json_reports_null_when_no_rule_matches() {
    let fx = Fixture::new();
    fx.write_snippet("noop.sh", "export NOOP=1\n");
    fx.write_config(
        r#"
version = 1

[[rules]]
name = "elsewhere"
paths = ["/definitely/not/here/**"]
snippet = "noop.sh"
"#,
    );

    fx.cmd()
        .args(["match", "/", "--json"])
        .assert()
        .success()
        .stdout("null\n");
}

#[test]
fn match_json_uses_longest_pattern_and_first_tie() {
    let fx = Fixture::new();
    let root = fx.temp.path().join("src");
    let service = root.join("service");
    fs::create_dir_all(service.join("nested")).unwrap();
    fx.write_snippet("generic.sh", "export KIND=generic\n");
    fx.write_snippet("specific.sh", "export KIND=specific\n");
    fx.write_config(&format!(
        r#"
version = 1

[[rules]]
name = "tie-first"
paths = ["{}/*"]
snippet = "generic.sh"

[[rules]]
name = "tie-second"
paths = ["{}/*"]
snippet = "generic.sh"

[[rules]]
name = "specific"
paths = ["{}/**"]
snippet = "specific.sh"
"#,
        root.display(),
        root.display(),
        service.display()
    ));

    fx.cmd()
        .args(["match", service.join("nested").to_str().unwrap(), "--json"])
        .assert()
        .success()
        .stdout(predicate::str::contains(r#""name":"specific""#));

    fx.cmd()
        .args(["match", root.join("other").to_str().unwrap(), "--json"])
        .assert()
        .success()
        .stdout(predicate::str::contains(r#""name":"tie-first""#));
}

#[test]
fn bash_hook_activates_and_reverts_env_and_aliases() {
    let fx = Fixture::new();
    let matched = fx.temp.path().join("matched");
    let unmatched = fx.temp.path().join("unmatched");
    fs::create_dir_all(&matched).unwrap();
    fs::create_dir_all(&unmatched).unwrap();
    fx.write_snippet(
        "snippet.sh",
        "export DIRTRACK_TEST=active\nalias dtalias='echo active'\n",
    );
    fx.write_config(&format!(
        r#"
version = 1

[[rules]]
name = "matched"
paths = ["{}"]
snippet = "snippet.sh"
"#,
        matched.display()
    ));

    let exe = assert_cmd::cargo::cargo_bin("dirtrack");
    let script = format!(
        r#"
set -e
export PATH="{bin}:$PATH"
export XDG_CONFIG_HOME="{config}"
export HOME="{home}"
eval "$({exe} hook bash)"
cd "{matched}"
__dirtrack_update
test "$DIRTRACK_TEST" = active
alias dtalias >/dev/null
cd "{unmatched}"
__dirtrack_update
test "${{DIRTRACK_TEST-unset}}" = unset
if alias dtalias >/dev/null 2>&1; then exit 44; fi
"#,
        bin = exe.parent().unwrap().display(),
        config = fx.config_home().display(),
        home = fx.temp.path().display(),
        exe = exe.display(),
        matched = matched.display(),
        unmatched = unmatched.display()
    );

    Command::new("bash")
        .args(["--noprofile", "--norc", "-c", &script])
        .assert()
        .success();
}

#[test]
fn bash_hook_notifies_by_default() {
    let fx = Fixture::new();
    let matched = fx.temp.path().join("matched");
    fs::create_dir_all(&matched).unwrap();
    fx.write_snippet("snippet.sh", "export DIRTRACK_NOTIFY_TEST=active\n");
    fx.write_config(&format!(
        r#"
version = 1

[[rules]]
name = "matched"
paths = ["{}"]
snippet = "snippet.sh"
"#,
        matched.display()
    ));

    let exe = assert_cmd::cargo::cargo_bin("dirtrack");
    let script = format!(
        r#"
set -e
export PATH="{bin}:$PATH"
export XDG_CONFIG_HOME="{config}"
export HOME="{home}"
eval "$({exe} hook bash)"
cd "{matched}"
__dirtrack_update
"#,
        bin = exe.parent().unwrap().display(),
        config = fx.config_home().display(),
        home = fx.temp.path().display(),
        exe = exe.display(),
        matched = matched.display()
    );

    Command::new("bash")
        .args(["--noprofile", "--norc", "-c", &script])
        .assert()
        .success()
        .stderr(predicate::str::contains("dirtrack: activated matched"));
}

#[test]
fn bash_hook_respects_notify_false() {
    let fx = Fixture::new();
    let matched = fx.temp.path().join("matched");
    fs::create_dir_all(&matched).unwrap();
    fx.write_snippet("snippet.sh", "export DIRTRACK_NOTIFY_TEST=active\n");
    fx.write_config(&format!(
        r#"
version = 1
notify = false

[[rules]]
name = "matched"
paths = ["{}"]
snippet = "snippet.sh"
"#,
        matched.display()
    ));

    let exe = assert_cmd::cargo::cargo_bin("dirtrack");
    let script = format!(
        r#"
set -e
export PATH="{bin}:$PATH"
export XDG_CONFIG_HOME="{config}"
export HOME="{home}"
eval "$({exe} hook bash)"
cd "{matched}"
__dirtrack_update
"#,
        bin = exe.parent().unwrap().display(),
        config = fx.config_home().display(),
        home = fx.temp.path().display(),
        exe = exe.display(),
        matched = matched.display()
    );

    Command::new("bash")
        .args(["--noprofile", "--norc", "-c", &script])
        .assert()
        .success()
        .stderr("");
}
