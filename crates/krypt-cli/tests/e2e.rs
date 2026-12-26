//! End-to-end integration tests for the `krypt` binary.
//!
//! Each test invokes the compiled binary against an isolated tempdir home so
//! that the host's real `~/.config/krypt/...` is never touched.

use std::fs;
use std::path::{
    Path,
    PathBuf,
};

use assert_cmd::Command;
use assert_fs::TempDir;

// ─── Helpers ──────────────────────────────────────────────────────────────────

/// Sandbox environment bound to a temp home directory.
struct Env {
    home: TempDir,
}

impl Env {
    fn new() -> Self {
        Self {
            home: TempDir::new().expect("create temp home"),
        }
    }

    /// Absolute path to `<home>/<rel>`.
    fn path(&self, rel: &str) -> PathBuf {
        self.home.path().join(rel)
    }

    /// Pre-create XDG subdirectories.
    fn create_xdg_dirs(&self) {
        for rel in &[
            ".config",
            ".local/share",
            ".local/state",
            ".cache",
            ".config/krypt",
            ".local/state/krypt",
        ] {
            fs::create_dir_all(self.home.path().join(rel)).expect("create xdg dir");
        }
    }
}

/// Build a `Command` for the `krypt` binary with the sandbox environment
/// applied.  PATH is preserved so the binary can invoke sub-processes.
fn cmd(env: &Env) -> Command {
    let home = env.home.path();
    let mut c = Command::cargo_bin("krypt").expect("find krypt binary");
    c.env_clear();
    c.env("PATH", std::env::var("PATH").unwrap_or_default());
    // HOME: Unix primary; USERPROFILE: Windows primary (resolver reads it there).
    c.env("HOME", home);
    c.env("USERPROFILE", home);
    c.env("XDG_CONFIG_HOME", home.join(".config"));
    c.env("XDG_STATE_HOME", home.join(".local/state"));
    c.env("XDG_DATA_HOME", home.join(".local/share"));
    c.env("XDG_CACHE_HOME", home.join(".cache"));
    // Restore a TEMP env so XDG_RUNTIME has a fallback on Windows.
    if let Ok(tmp) = std::env::var("TEMP") {
        c.env("TEMP", tmp);
    }
    if let Ok(tmp) = std::env::var("TMP") {
        c.env("TMP", tmp);
    }
    // Windows also needs LOCALAPPDATA + APPDATA for WIN_* vars (not used in
    // these tests, but avoids resolver errors for the `paths` command).
    if let Ok(v) = std::env::var("LOCALAPPDATA") {
        c.env("LOCALAPPDATA", v);
    }
    if let Ok(v) = std::env::var("APPDATA") {
        c.env("APPDATA", v);
    }
    // Windows resolves programs on PATH through PATHEXT (`.cmd`, `.bat`, ...),
    // and child processes there expect SystemRoot.
    for key in ["PATHEXT", "SystemRoot"] {
        if let Some(v) = std::env::var_os(key) {
            c.env(key, v);
        }
    }
    c
}

/// Standard repo path inside the sandbox.
fn repo_path(env: &Env) -> PathBuf {
    env.path(".config/krypt/repo")
}

/// Standard manifest path inside the sandbox.
fn manifest_path(env: &Env) -> PathBuf {
    env.path(".local/state/krypt/manifest.json")
}

/// Run `krypt init --bare` in the sandbox and return the env.
fn init_bare(env: &Env) {
    env.create_xdg_dirs();
    let rp = repo_path(env);
    cmd(env)
        .args(["init", "--bare", "--repo-path", &rp.to_string_lossy()])
        .assert()
        .success();
}

/// After `init --bare`, write `krypt.toml` + repo files, run `link`.
fn setup_linked(env: &Env, krypt_toml: &str, repo_files: &[(&str, &[u8])]) {
    init_bare(env);
    let rp = repo_path(env);
    // Write .krypt.toml into the repo.
    fs::write(rp.join(".krypt.toml"), krypt_toml).expect("write .krypt.toml");
    // Write additional repo source files.
    for (rel, bytes) in repo_files {
        let target = rp.join(rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).expect("create repo subdir");
        }
        fs::write(target, bytes).expect("write repo file");
    }
    cmd(env)
        .args([
            "link",
            "--config",
            &rp.join(".krypt.toml").to_string_lossy(),
            "--manifest",
            &manifest_path(env).to_string_lossy(),
        ])
        .assert()
        .success();
}

/// Forward-slash path string safe for TOML basic strings.
fn toml_path(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

/// Escape a literal string for use as a regex pattern.
fn regex_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for ch in s.chars() {
        if r"\.+*?()|[]{}^$#&-~".contains(ch) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// insta filter settings that redact variable content from snapshots.
fn snapshot_settings(env: &Env) -> insta::Settings {
    let mut settings = insta::Settings::clone_current();
    let home_str = toml_path(env.home.path());
    // Redact the exact temp home path first (most specific).
    settings.add_filter(&regex_escape(&home_str), "[TEMP]");
    // Redact any remaining /tmp/.../... style paths.
    settings.add_filter(r"/tmp/[^\s]+", "[TEMP]");
    settings.add_filter(r"C:\\[^\s]+", "[TEMP]");
    // Redact version strings like "0.0.2" or "1.2.3".
    settings.add_filter(r"\d+\.\d+\.\d+", "[VERSION]");
    // Redact git commit short hashes (7 hex chars preceded by "HEAD ").
    settings.add_filter(r"HEAD [0-9a-f]{7}", "HEAD [HASH]");
    // Redact age suffixes like "3s ago", "5m ago", "2h ago", "1d ago".
    settings.add_filter(r"\d+[smhd] ago", "[AGE]");
    settings
}

// ─── Tests ────────────────────────────────────────────────────────────────────

/// `krypt version` — exits 0, snapshot stdout.
#[test]
fn test_version() {
    let env = Env::new();
    let output = cmd(&env).arg("version").output().expect("run version");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let settings = snapshot_settings(&env);
    settings.bind(|| {
        insta::assert_snapshot!("version", stdout);
    });
}

/// `krypt validate <path>` — parse a valid `.krypt.toml`, exit 0, snapshot stdout.
#[test]
fn test_validate() {
    let env = Env::new();
    env.create_xdg_dirs();
    let cfg_file = env.path(".krypt.toml");
    fs::write(
        &cfg_file,
        "[[link]]\nsrc = \"gitconfig\"\ndst = \"${HOME}/.gitconfig\"\n",
    )
    .expect("write cfg");

    let output = cmd(&env)
        .args(["validate", &cfg_file.to_string_lossy()])
        .output()
        .expect("run validate");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    // Structural check: success sigil and the filename must appear.
    assert!(
        stdout.contains('✓'),
        "validate should print ✓ on success: {stdout}"
    );
    assert!(
        stdout.contains("parsed and validated successfully"),
        "validate success message missing: {stdout}"
    );
}

/// `krypt paths` — exit 0, all XDG vars and HOME resolve under the temp sandbox.
#[test]
fn test_paths() {
    let env = Env::new();
    env.create_xdg_dirs();

    let output = cmd(&env)
        .args(["paths", "--no-config"])
        .output()
        .expect("run paths");
    assert!(output.status.success());
    // Normalise both stdout and home path to forward slashes so the check
    // works on Windows where path display uses backslashes.
    let stdout = String::from_utf8_lossy(&output.stdout)
        .replace('\\', "/")
        .to_lowercase();
    let home_str = env
        .home
        .path()
        .to_string_lossy()
        .replace('\\', "/")
        .to_lowercase();
    // Every XDG var must resolve under our sandbox home.
    for var in &["home", "xdg_config", "xdg_data", "xdg_state", "xdg_cache"] {
        assert!(stdout.contains(var), "paths output missing {var}: {stdout}");
    }
    // HOME line must point at our sandbox.
    assert!(
        stdout.contains(&home_str),
        "paths output must contain sandbox home {home_str}: {stdout}"
    );
}

/// `krypt diff` — after link with no edits, exit 0, "all clean".
#[test]
fn test_diff_clean() {
    let env = Env::new();
    let home_str = toml_path(env.home.path());
    let krypt_toml = format!("[[link]]\nsrc = \"gitconfig\"\ndst = \"{home_str}/.gitconfig\"\n");
    setup_linked(&env, &krypt_toml, &[("gitconfig", b"[user]\n")]);

    let output = cmd(&env)
        .args(["diff", "--manifest", &manifest_path(&env).to_string_lossy()])
        .output()
        .expect("run diff");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        stdout.contains("all clean"),
        "expected 'all clean', got: {stdout}"
    );
}

/// `krypt link` — fresh env + `.krypt.toml` + one file, dest & manifest exist.
#[test]
fn test_link() {
    let env = Env::new();
    env.create_xdg_dirs();
    init_bare(&env);

    let rp = repo_path(&env);
    let home_str = toml_path(env.home.path());
    let krypt_toml = format!("[[link]]\nsrc = \"gitconfig\"\ndst = \"{home_str}/.gitconfig\"\n");
    fs::write(rp.join(".krypt.toml"), &krypt_toml).expect("write toml");
    fs::write(rp.join("gitconfig"), b"[user]\n").expect("write src");

    let mp = manifest_path(&env);
    cmd(&env)
        .args([
            "link",
            "--config",
            &rp.join(".krypt.toml").to_string_lossy(),
            "--manifest",
            &mp.to_string_lossy(),
        ])
        .assert()
        .success();

    assert!(env.path(".gitconfig").exists(), "deployed file missing");
    assert!(mp.exists(), "manifest missing");
}

/// `krypt unlink` — after link, unlink removes the deployed file.
#[test]
fn test_unlink() {
    let env = Env::new();
    let home_str = toml_path(env.home.path());
    let krypt_toml = format!("[[link]]\nsrc = \"gitconfig\"\ndst = \"{home_str}/.gitconfig\"\n");
    setup_linked(&env, &krypt_toml, &[("gitconfig", b"[user]\n")]);

    let dst = env.path(".gitconfig");
    assert!(dst.exists(), "file should exist after link");

    cmd(&env)
        .args([
            "unlink",
            "--manifest",
            &manifest_path(&env).to_string_lossy(),
        ])
        .assert()
        .success();

    assert!(!dst.exists(), "file should be gone after unlink");
}

/// A config that deploys `.bashrc` from a file of the same name, so that the
/// repo is laid out like the home directory.
fn like_home(env: &Env) -> String {
    let home_str = toml_path(env.home.path());
    format!("[[link]]\nsrc = \".bashrc\"\ndst = \"{home_str}/.bashrc\"\n")
}

/// `unlink` reads no config: run from home, the current directory must not pass
/// for a repo whose sources are the deployed files.
#[test]
fn unlink_from_home_removes_a_repo_laid_out_like_home() {
    let env = Env::new();
    setup_linked(&env, &like_home(&env), &[(".bashrc", b"one\n")]);

    cmd(&env)
        .current_dir(env.home.path())
        .args([
            "unlink",
            "--manifest",
            &manifest_path(&env).to_string_lossy(),
        ])
        .assert()
        .success();

    assert!(!env.path(".bashrc").exists());
}

/// krypt 0.8.0 recorded a run from inside the repo as an empty path, which is
/// no repo at all, and not the directory `link` is run from.
#[test]
fn link_with_an_empty_recorded_repo_updates_from_home() {
    let env = Env::new();
    setup_linked(&env, &like_home(&env), &[(".bashrc", b"one\n")]);
    let manifest = fs::read_to_string(manifest_path(&env)).expect("read manifest");
    let mut manifest: serde_json::Value = serde_json::from_str(&manifest).expect("parse manifest");
    manifest["repo_path"] = "".into();
    fs::write(manifest_path(&env), manifest.to_string()).expect("write manifest");
    let rp = repo_path(&env);
    fs::write(rp.join(".bashrc"), "two\n").expect("edit source");

    cmd(&env)
        .current_dir(env.home.path())
        .args([
            "link",
            "--config",
            &rp.join(".krypt.toml").to_string_lossy(),
            "--manifest",
            &manifest_path(&env).to_string_lossy(),
        ])
        .assert()
        .success();

    assert_eq!(fs::read(env.path(".bashrc")).expect("read"), b"two\n");
}

/// `krypt relink` — after link, relink exits 0 and dest still present.
#[test]
fn test_relink() {
    let env = Env::new();
    let home_str = toml_path(env.home.path());
    let krypt_toml = format!("[[link]]\nsrc = \"gitconfig\"\ndst = \"{home_str}/.gitconfig\"\n");
    setup_linked(&env, &krypt_toml, &[("gitconfig", b"[user]\n")]);

    let rp = repo_path(&env);
    cmd(&env)
        .args([
            "relink",
            "--config",
            &rp.join(".krypt.toml").to_string_lossy(),
            "--manifest",
            &manifest_path(&env).to_string_lossy(),
        ])
        .assert()
        .success();

    assert!(
        env.path(".gitconfig").exists(),
        "file should still exist after relink"
    );
}

/// `krypt init --bare` — repo stub + tool config written.
#[test]
fn test_init_bare() {
    let env = Env::new();
    env.create_xdg_dirs();

    let rp = repo_path(&env);
    cmd(&env)
        .args(["init", "--bare", "--repo-path", &rp.to_string_lossy()])
        .assert()
        .success();

    assert!(rp.join(".krypt.toml").exists(), "repo stub missing");
    let tc_path = env.path(".config/krypt/config.toml");
    assert!(tc_path.exists(), "tool config missing");
}

/// `krypt update` without init — exits non-zero, stderr mentions `krypt init`.
#[test]
fn test_update_no_init() {
    let env = Env::new();
    env.create_xdg_dirs();

    let output = cmd(&env).arg("update").output().expect("run update");
    assert!(!output.status.success(), "update should fail without init");
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stderr.contains("init"),
        "stderr should mention 'init', got: {stderr}"
    );
}

/// Run the system `git` in `dir`, as a test identity.
fn git(dir: &Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .args(["-c", "user.name=test", "-c", "user.email=test@example.com"])
        .args(["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"])
        .args(args)
        .current_dir(dir)
        .status()
        .expect("git should be runnable");
    assert!(status.success(), "git {args:?} failed");
}

/// A repo `init` cloned, one commit behind its origin. No system config: it
/// could lend an identity, or convert line ends for the clone and not for the
/// update.
fn behind_origin(env: &Env) -> PathBuf {
    env.create_xdg_dirs();
    let origin = env.path("origin");
    fs::create_dir_all(&origin).expect("create origin");
    git(&origin, &["init", "-q"]);
    fs::write(origin.join(".krypt.toml"), "[meta]\n").expect("write config");
    git(&origin, &["add", ".krypt.toml"]);
    git(&origin, &["commit", "-qm", "initial"]);
    let url = format!("file://{}", origin.display());
    let rp = repo_path(env);
    cmd(env)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["init", &url, "--repo-path", &rp.to_string_lossy()])
        .assert()
        .success();
    fs::write(origin.join("next"), "next").expect("write file");
    git(&origin, &["add", "next"]);
    git(&origin, &["commit", "-qm", "next"]);
    rp
}

fn update_succeeds(env: &Env) {
    cmd(env)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["update", "--skip-hooks"])
        .assert()
        .success();
}

/// The sandbox has no git identity, which the reflog entries `update` writes
/// ask for.
#[test]
fn update_needs_no_git_identity() {
    let env = Env::new();
    let rp = behind_origin(&env);

    update_succeeds(&env);

    assert!(rp.join("next").exists(), "the new commit was checked out");
}

/// The usual setup: krypt's clone is the recorded repo, and edits are adopted in
/// a checkout of one's own, committed, pushed and brought back by `update`.
#[test]
fn adopt_in_your_own_checkout_then_update() {
    let env = Env::new();
    env.create_xdg_dirs();
    let seed = env.path("seed");
    fs::create_dir_all(&seed).expect("create seed");
    git(&seed, &["init", "-q"]);
    let deployed = env.path("rc");
    let config = format!(
        "[[link]]\nsrc = \"rc\"\ndst = \"{}\"\n",
        toml_path(&deployed)
    );
    fs::write(seed.join(".krypt.toml"), config).expect("write config");
    fs::write(seed.join("rc"), "one\n").expect("write source");
    git(&seed, &["add", ".krypt.toml", "rc"]);
    git(&seed, &["commit", "-qm", "initial"]);
    git(
        env.home.path(),
        &["clone", "-q", "--bare", "seed", "origin.git"],
    );
    git(env.home.path(), &["clone", "-q", "origin.git", "own"]);
    let own = env.path("own");
    let url = format!("file://{}", env.path("origin.git").display());
    let krypt = |args: &[&str]| {
        cmd(&env)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .current_dir(env.home.path())
            .args(args)
            .assert()
            .success();
    };
    krypt(&[
        "init",
        &url,
        "--repo-path",
        &repo_path(&env).to_string_lossy(),
    ]);
    krypt(&["link"]);

    for edit in ["two\n", "three\n"] {
        fs::write(&deployed, edit).expect("edit");
        krypt(&["adopt", "--repo-path", &own.to_string_lossy()]);
        let copied = fs::read_to_string(own.join("rc")).expect("read own source");
        assert_eq!(copied, edit);
    }
    let publish = |message: &str| {
        git(&own, &["commit", "-qam", message]);
        git(&own, &["push", "-q", "origin", "HEAD"]);
    };
    publish("three");
    update_succeeds(&env);
    assert_eq!(fs::read_to_string(&deployed).expect("read"), "three\n");

    // The record is clean again, so the next change comes through.
    fs::write(own.join("rc"), "four\n").expect("write source");
    publish("four");
    update_succeeds(&env);
    assert_eq!(fs::read_to_string(&deployed).expect("read"), "four\n");
}

/// Run inside a checkout, krypt takes its config by a bare name. A held run so
/// named must leave the records with the recorded repo too.
#[test]
fn held_runs_with_a_bare_config_leave_the_records() {
    let env = Env::new();
    let dst = |name: &str| format!("{}/{name}", toml_path(env.home.path()));
    let config = format!(
        "[[link]]\nsrc = \".krypt.toml\"\ndst = \"{}\"\n\
         [[link]]\nsrc = \"rc\"\ndst = \"{}\"\n",
        dst(".krypt.toml"),
        dst("rc")
    );
    setup_linked(&env, &config, &[("rc", b"one\n")]);
    let rp = repo_path(&env);
    let clone = env.path("clone");
    fs::create_dir_all(&clone).expect("create clone");
    fs::write(clone.join(".krypt.toml"), &config).expect("write config");
    let krypt = |dir: &Path, args: &[&str]| {
        cmd(&env).current_dir(dir).args(args).assert().success();
    };
    let read = |path: PathBuf| fs::read_to_string(path).expect("read");

    // From home, behind the repo: the next run from the repo writes.
    fs::write(rp.join("rc"), "two\n").expect("write source");
    krypt(env.home.path(), &["link"]);
    krypt(&rp, &["link"]);
    assert_eq!(read(env.path("rc")), "two\n");

    // From a clone with the same bytes: `adopt` goes to the repo.
    fs::write(clone.join("rc"), "two\n").expect("write source");
    krypt(&clone, &["link"]);
    fs::write(env.path("rc"), "edited\n").expect("edit");
    krypt(&rp, &["adopt"]);
    assert_eq!(read(rp.join("rc")), "edited\n");
    assert_eq!(read(clone.join("rc")), "two\n");
}

/// With `core.autocrlf`, the default of Git for Windows, a checkout's lines end
/// in CRLF and its blobs' in LF, which is no change of the user's.
#[test]
fn update_accepts_a_checkout_with_crlf_line_ends() {
    let env = Env::new();
    fs::write(env.path(".gitconfig"), "[core]\n\tautocrlf = true\n").expect("write gitconfig");
    let rp = behind_origin(&env);
    let config = rp.join(".krypt.toml");
    let content = fs::read(&config).expect("read config");
    assert!(content.ends_with(b"\r\n"), "checked out with CRLF");
    // Written again, so its timestamp no longer vouches for it.
    fs::write(&config, content).expect("write config");

    update_succeeds(&env);

    assert!(rp.join("next").exists(), "the new commit was checked out");
}

/// `krypt adopt <file>` — after init, file appears in repo, manifest updated.
#[test]
fn test_adopt() {
    let env = Env::new();
    init_bare(&env);

    let dst = env.path(".gitconfig");
    fs::write(&dst, b"[user]\n").expect("write file to adopt");

    let rp = repo_path(&env);
    let mp = manifest_path(&env);

    cmd(&env)
        .args([
            "adopt",
            &dst.to_string_lossy(),
            "--repo-path",
            &rp.to_string_lossy(),
            "--manifest",
            &mp.to_string_lossy(),
        ])
        .assert()
        .success();

    assert!(rp.join(".gitconfig").exists(), "repo missing adopted file");
    assert!(mp.exists(), "manifest not created");
}

/// `krypt adopt-edits` — after link + edit deployed file, adopt-edits syncs repo.
#[test]
fn test_adopt_edits() {
    let env = Env::new();
    let home_str = toml_path(env.home.path());
    let krypt_toml = format!("[[link]]\nsrc = \"gitconfig\"\ndst = \"{home_str}/.gitconfig\"\n");
    setup_linked(&env, &krypt_toml, &[("gitconfig", b"original content\n")]);

    let deployed = env.path(".gitconfig");
    fs::write(&deployed, b"edited content\n").expect("edit deployed file");

    let rp = repo_path(&env);
    let mp = manifest_path(&env);

    cmd(&env)
        .args([
            "adopt-edits",
            "--repo-path",
            &rp.to_string_lossy(),
            "--manifest",
            &mp.to_string_lossy(),
        ])
        .assert()
        .success();

    let repo_content = fs::read(rp.join("gitconfig")).expect("read repo file");
    assert_eq!(
        repo_content, b"edited content\n",
        "repo should have edited content"
    );
}

/// A repo `krypt init` recorded somewhere other than the default
/// `~/.config/krypt/repo`, deployed with `krypt link` run from the home
/// directory (no `.krypt.toml` there), holding one `[[link]]` and one
/// `[[template]]`. Returns `(repo, work dir without a .krypt.toml)`.
fn linked_elsewhere(env: &Env) -> (PathBuf, PathBuf) {
    env.create_xdg_dirs();
    let rp = env.path("dotfiles");
    cmd(env)
        .args(["init", "--bare", "--repo-path", &rp.to_string_lossy()])
        .assert()
        .success();
    let home = toml_path(env.home.path());
    fs::write(
        rp.join(".krypt.toml"),
        format!(
            "[[link]]\nsrc = \"starship.toml\"\ndst = \"{home}/.config/starship.toml\"\n\n\
             [[template]]\nsrc = \"local.template\"\ndst = \"{home}/.local.conf\"\nprompts = []\n"
        ),
    )
    .expect("write .krypt.toml");
    fs::write(rp.join("starship.toml"), b"repo\n").expect("write link source");
    fs::write(rp.join("local.template"), b"name = {{name}}\n").expect("write template");

    let work = env.path("work");
    fs::create_dir_all(&work).expect("create work dir");
    cmd(env).current_dir(&work).arg("link").assert().success();
    assert_eq!(
        fs::read(env.path(".config/starship.toml")).expect("deployed link"),
        b"repo\n"
    );
    (rp, work)
}

/// `link` run inside the repo finds `.krypt.toml` by a relative path, and the
/// manifest must still say which repo that was.
#[test]
fn a_link_inside_the_repo_records_its_absolute_path() {
    let env = Env::new();
    let (rp, _work) = linked_elsewhere(&env);

    cmd(&env).current_dir(&rp).arg("link").assert().success();

    let manifest = fs::read_to_string(manifest_path(&env)).expect("read manifest");
    assert!(!manifest.contains("\"repo_path\": \"\""), "{manifest}");
}

/// Without `--config`, `link`, `deps`, `validate` and `adopt` find the repo
/// `krypt init` recorded, wherever it is.
#[test]
fn test_commands_find_the_recorded_repo() {
    let env = Env::new();
    let (_rp, work) = linked_elsewhere(&env);
    for args in [
        &["validate"][..],
        &["link", "--dry-run"],
        &["deps", "--dry-run", "--manager", "pacman"],
        &["adopt", "--dry-run"],
    ] {
        cmd(&env).current_dir(&work).args(args).assert().success();
    }
    assert!(
        !env.path(".config/krypt/repo").exists(),
        "nothing may fall back to the default repo path"
    );
}

/// A `.krypt.toml` in the current directory wins over the recorded repo.
#[test]
fn test_config_in_current_dir_wins() {
    let env = Env::new();
    let (_rp, _work) = linked_elsewhere(&env);
    let other = env.path("other");
    fs::create_dir_all(&other).expect("create other repo");
    fs::write(other.join(".krypt.toml"), "this is not toml").expect("write broken config");

    let out = cmd(&env)
        .current_dir(&other)
        .arg("validate")
        .output()
        .expect("run validate");
    assert!(
        !out.status.success(),
        "the broken config in the current directory must be the one read"
    );
}

/// `krypt adopt` with no paths adopts changed `[[link]]` destinations into the
/// recorded repo and leaves changed `[[template]]` destinations alone.
#[test]
fn test_adopt_without_paths_skips_templates() {
    let env = Env::new();
    let (rp, work) = linked_elsewhere(&env);
    fs::write(env.path(".config/starship.toml"), b"edited\n").expect("edit link");
    fs::write(env.path(".local.conf"), b"name = me\n").expect("fill template");

    let out = cmd(&env)
        .current_dir(&work)
        .arg("adopt")
        .output()
        .expect("run adopt");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{stdout}");
    assert_eq!(fs::read(rp.join("starship.toml")).unwrap(), b"edited\n");
    assert_eq!(
        fs::read(rp.join("local.template")).unwrap(),
        b"name = {{name}}\n",
        "the template keeps its placeholder"
    );
    assert!(stdout.contains("left alone: 1"), "{stdout}");
    assert!(!env.path(".config/krypt/repo").exists());

    // Named, the template destination is adopted.
    cmd(&env)
        .current_dir(&work)
        .args(["adopt", &env.path(".local.conf").to_string_lossy()])
        .assert()
        .success();
    assert_eq!(fs::read(rp.join("local.template")).unwrap(), b"name = me\n");
}

/// A `[[template]]` destination edited on the machine is neither a `link`
/// conflict nor `diff` drift, so both exit 0; a drifted `[[link]]` still is.
#[test]
fn test_edited_template_is_not_a_conflict() {
    let env = Env::new();
    let (_rp, work) = linked_elsewhere(&env);
    fs::write(env.path(".local.conf"), b"name = me\n").expect("fill template");

    let out = cmd(&env)
        .current_dir(&work)
        .arg("link")
        .output()
        .expect("run link");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{stdout}");
    assert!(stdout.contains("templates kept: 1"), "{stdout}");
    assert!(!stdout.contains("conflicts"), "{stdout}");
    assert_eq!(fs::read(env.path(".local.conf")).unwrap(), b"name = me\n");

    let diff = |env: &Env| cmd(env).current_dir(&work).arg("diff").output();
    let out = diff(&env).expect("run diff");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{stdout}");
    assert!(stdout.contains("edited "), "{stdout}");
    assert!(stdout.contains("all clean"), "{stdout}");

    fs::write(env.path(".config/starship.toml"), b"edited\n").expect("edit link");
    let out = diff(&env).expect("run diff");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(!out.status.success(), "{stdout}");
    assert!(stdout.contains("1/2 entries dirty"), "{stdout}");
}

/// `krypt relink`, forced or not, keeps a `[[template]]` destination krypt
/// seeded and the user then edited, and does not exit 1 over it.
#[test]
fn test_relink_keeps_edited_template() {
    let env = Env::new();
    let (_rp, work) = linked_elsewhere(&env);
    fs::write(env.path(".local.conf"), b"name = me\n").expect("fill template");

    for args in [&["relink"][..], &["relink", "--force"]] {
        let out = cmd(&env)
            .current_dir(&work)
            .args(args)
            .output()
            .expect("run relink");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "{args:?}: {stdout}");
        assert!(stdout.contains("templates kept: 1"), "{args:?}: {stdout}");
        assert_eq!(
            fs::read(env.path(".local.conf")).unwrap(),
            b"name = me\n",
            "{args:?}"
        );
    }
}

/// `krypt adopt <path>` imports a file krypt does not deploy yet into the
/// recorded repo, and adopts the edits of one it does, in one call.
#[test]
fn test_adopt_paths_imports_new_and_adopts_deployed() {
    let env = Env::new();
    let (rp, work) = linked_elsewhere(&env);
    fs::write(env.path(".config/starship.toml"), b"edited\n").expect("edit link");
    let new_file = env.path(".config/nvim/init.lua");
    fs::create_dir_all(new_file.parent().unwrap()).unwrap();
    fs::write(&new_file, b"-- new\n").expect("write new file");

    let out = cmd(&env)
        .current_dir(&work)
        .args([
            "adopt",
            &env.path(".config/starship.toml").to_string_lossy(),
            &new_file.to_string_lossy(),
        ])
        .output()
        .expect("run adopt");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{stdout}");
    assert_eq!(fs::read(rp.join("starship.toml")).unwrap(), b"edited\n");
    assert_eq!(
        fs::read(rp.join(".config/nvim/init.lua")).unwrap(),
        b"-- new\n"
    );
    assert!(stdout.contains("[[link]]"), "{stdout}");

    // Both are clean now: a second run adopts nothing.
    let again = cmd(&env)
        .current_dir(&work)
        .args(["adopt", &new_file.to_string_lossy()])
        .output()
        .expect("run adopt again");
    let stdout = String::from_utf8_lossy(&again.stdout);
    assert!(again.status.success(), "{stdout}");
    assert!(stdout.contains("unchanged: 1"), "{stdout}");
}

/// `--src` names one new file's source, so it refuses several paths and a
/// path krypt already deploys, before copying anything.
#[test]
fn test_adopt_src_takes_one_new_file() {
    let env = Env::new();
    let (rp, work) = linked_elsewhere(&env);
    fs::write(env.path(".config/starship.toml"), b"edited\n").expect("edit link");

    cmd(&env)
        .current_dir(&work)
        .args([
            "adopt",
            "--src",
            "x",
            &env.path(".config/starship.toml").to_string_lossy(),
        ])
        .assert()
        .code(2);
    assert_eq!(
        fs::read(rp.join("starship.toml")).unwrap(),
        b"repo\n",
        "a refused --src adopts nothing"
    );
}

/// With no repo anywhere, `adopt` refuses instead of creating one.
#[test]
fn test_adopt_without_a_repo_errors() {
    let env = Env::new();
    env.create_xdg_dirs();
    let file = env.path(".somerc");
    fs::write(&file, b"x").unwrap();

    let out = cmd(&env)
        .current_dir(env.home.path())
        .args(["adopt", &file.to_string_lossy()])
        .output()
        .expect("run adopt");
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("no dotfiles repo found"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!env.path(".config/krypt/repo").exists());
}

/// `krypt deps --dry-run` — reads a synthetic config with one `[[deps]]` group,
/// exits 0, and prints the expected packages without touching the system.
#[test]
fn test_deps_dry_run() {
    let env = Env::new();
    env.create_xdg_dirs();
    init_bare(&env);

    let rp = repo_path(&env);

    // Write a .krypt.toml with a [[deps]] group that has packages for every manager.
    let krypt_toml = concat!(
        "[[deps]]\n",
        "group = \"core\"\n",
        "required_platforms = [\"all\"]\n",
        "pacman = [\"base-devel\"]\n",
        "apt = [\"build-essential\"]\n",
        "dnf = [\"@development-tools\"]\n",
        "brew = [\"coreutils\"]\n",
        "scoop = [\"git\"]\n",
        "winget = [\"Git.Git\"]\n",
    );
    fs::write(rp.join(".krypt.toml"), krypt_toml).expect("write .krypt.toml");

    let config_path = rp.join(".krypt.toml");

    // Use an explicit manager so the test is deterministic on all CI platforms
    // (auto-detection would fail on Windows runners where no manager is installed).
    // pacman is always registered by pick_by_name regardless of availability.
    let output = cmd(&env)
        .args([
            "deps",
            "--config",
            &config_path.to_string_lossy(),
            "--manager",
            "pacman",
            "--dry-run",
        ])
        .output()
        .expect("run deps --dry-run");

    // --dry-run should always exit 0 (no real install to fail).
    assert!(
        output.status.success(),
        "deps --dry-run should exit 0; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    // The output should mention the manager used and "(dry-run)".
    assert!(
        stdout.contains("dry-run"),
        "output should mention dry-run: {stdout}"
    );
    assert!(
        stdout.contains("manager:"),
        "output should name the manager: {stdout}"
    );
    // The pacman package from the test config should appear in the "would install" line.
    assert!(
        stdout.contains("base-devel"),
        "output should mention the queued package: {stdout}"
    );
}

/// `krypt deps` reads `[[deps]]` groups from files pulled in by `include`.
#[test]
fn test_deps_reads_included_groups() {
    let env = Env::new();
    env.create_xdg_dirs();
    init_bare(&env);

    let rp = repo_path(&env);
    fs::write(rp.join(".krypt.toml"), "include = [\"deps.toml\"]\n").expect("write .krypt.toml");
    fs::write(
        rp.join("deps.toml"),
        "[[deps]]\ngroup = \"core\"\nwinget = [\"Git.Git\"]\n",
    )
    .expect("write deps.toml");

    let output = cmd(&env)
        .args([
            "deps",
            "--config",
            &rp.join(".krypt.toml").to_string_lossy(),
            "--manager",
            "winget",
            "--dry-run",
        ])
        .output()
        .expect("run deps --dry-run");

    assert!(
        output.status.success(),
        "deps --dry-run should exit 0; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("would install: Git.Git"),
        "included group should be queued: {stdout}"
    );
}

/// `krypt doctor` — after link, text output contains key check labels; `--json`
/// produces parseable JSON with expected keys.
#[test]
fn test_doctor() {
    let env = Env::new();
    let home_str = toml_path(env.home.path());
    let krypt_toml = format!("[[link]]\nsrc = \"gitconfig\"\ndst = \"{home_str}/.gitconfig\"\n");
    setup_linked(&env, &krypt_toml, &[("gitconfig", b"[user]\n")]);

    let rp = repo_path(&env);
    let mp = manifest_path(&env);
    let tc_path = env.path(".config/krypt/config.toml");

    let config_arg = rp.join(".krypt.toml");
    let config_str = config_arg.to_string_lossy();
    let mp_str = mp.to_string_lossy();
    let tc_str = tc_path.to_string_lossy();
    let rp_str = rp.to_string_lossy();

    let text_output = cmd(&env)
        .args([
            "doctor",
            "--config",
            &config_str,
            "--manifest",
            &mp_str,
            "--tool-config",
            &tc_str,
            "--repo-path",
            &rp_str,
        ])
        .output()
        .expect("run doctor");
    let text_stdout = String::from_utf8_lossy(&text_output.stdout).into_owned();
    // Key check labels must appear in the text report regardless of platform.
    for label in &[
        "tool config",
        "repo path",
        "repo is git",
        "manifest",
        "platform",
    ] {
        assert!(
            text_stdout.contains(label),
            "doctor text missing label '{label}': {text_stdout}"
        );
    }

    let json_output = cmd(&env)
        .args([
            "doctor",
            "--json",
            "--config",
            &config_str,
            "--manifest",
            &mp_str,
            "--tool-config",
            &tc_str,
            "--repo-path",
            &rp_str,
        ])
        .output()
        .expect("run doctor --json");

    // doctor exits 1 when any check needs attention; that's expected since
    // bare init doesn't create a git repo.  We only care about valid JSON.
    let json_stdout = String::from_utf8_lossy(&json_output.stdout).into_owned();
    let parsed: serde_json::Value =
        serde_json::from_str(&json_stdout).expect("doctor --json output is not valid JSON");
    assert!(parsed.is_object());
    assert!(parsed["tool_version"].is_string());
    assert!(parsed["tool_config"].is_object());
    assert!(parsed["platform"].is_object());
    assert!(parsed["manifest"].is_object());
}

/// `krypt setup --dry-run` — with a config that has a `[prompts.*]` section,
/// exits 0, prints "dry-run", and does NOT write any destination files.
#[test]
fn test_setup_dry_run() {
    let env = Env::new();
    init_bare(&env);

    let rp = repo_path(&env);
    let home_str = toml_path(env.home.path());

    // A minimal config with one prompts section and a corresponding [[template]].
    // The field has a literal default so --yes / dry-run works without interaction.
    let krypt_toml = format!(
        concat!(
            "[[template]]\n",
            "src = \"env.template\"\n",
            "dst = \"{home}/.env_out\"\n",
            "prompts = [\"myenv\"]\n",
            "\n",
            "[prompts.myenv]\n",
            "heading = \"Test env\"\n",
            "writer = \"env\"\n",
            "fields = [\n",
            "  {{ key = \"GREETING\", prompt = \"Greeting\", default = \"hello\" }},\n",
            "]\n",
        ),
        home = home_str,
    );
    fs::write(rp.join(".krypt.toml"), &krypt_toml).expect("write .krypt.toml");
    fs::write(rp.join("env.template"), b"GREETING=hello\n").expect("write template");

    let dst = env.path(".env_out");
    let config_path = rp.join(".krypt.toml");

    let output = cmd(&env)
        .args([
            "setup",
            "--config",
            &config_path.to_string_lossy(),
            "--dry-run",
            "--yes",
        ])
        .output()
        .expect("run setup --dry-run");

    assert!(
        output.status.success(),
        "setup --dry-run should exit 0; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        stdout.contains("dry-run"),
        "output should mention dry-run: {stdout}"
    );
    assert!(!dst.exists(), "dry-run must not write destination file");
}

/// `krypt notify hello world --backend stderr` — exits 0, stderr contains both words.
#[test]
fn test_notify_stderr() {
    let env = Env::new();

    let output = cmd(&env)
        .args(["notify", "hello", "world", "--backend", "stderr"])
        .output()
        .expect("run notify");

    assert!(
        output.status.success(),
        "notify --backend stderr should exit 0; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stderr.contains("hello"),
        "stderr should contain title 'hello': {stderr}"
    );
    assert!(
        stderr.contains("world"),
        "stderr should contain body 'world': {stderr}"
    );
}

/// `krypt setup --yes` — with all fields having resolvable defaults, exits 0
/// and writes destination files.
#[test]
fn test_setup_yes() {
    let env = Env::new();
    init_bare(&env);

    let rp = repo_path(&env);
    let home_str = toml_path(env.home.path());

    // Config with two prompt sections: one env writer, one hypr_vars writer.
    // All fields have literal defaults so --yes can proceed without TTY.
    let krypt_toml = format!(
        concat!(
            "[[template]]\n",
            "src = \"env.template\"\n",
            "dst = \"{home}/.env_setup_out\"\n",
            "prompts = [\"myenv\"]\n",
            "\n",
            "[[template]]\n",
            "src = \"hypr.template.conf\"\n",
            "dst = \"{home}/.hypr_setup_out\"\n",
            "prompts = [\"myhypr\"]\n",
            "\n",
            "[prompts.myenv]\n",
            "heading = \"Env section\"\n",
            "writer = \"env\"\n",
            "fields = [\n",
            "  {{ key = \"EDITOR\", prompt = \"Editor\", default = \"nvim\" }},\n",
            "]\n",
            "\n",
            "[prompts.myhypr]\n",
            "heading = \"Hypr section\"\n",
            "writer = \"hypr_vars\"\n",
            "fields = [\n",
            "  {{ key = \"terminal\", prompt = \"Terminal\", default = \"alacritty\" }},\n",
            "]\n",
        ),
        home = home_str,
    );
    fs::write(rp.join(".krypt.toml"), &krypt_toml).expect("write .krypt.toml");
    fs::write(rp.join("env.template"), b"").expect("write env template");
    fs::write(rp.join("hypr.template.conf"), b"").expect("write hypr template");

    let config_path = rp.join(".krypt.toml");
    let env_dst = env.path(".env_setup_out");
    let hypr_dst = env.path(".hypr_setup_out");

    let output = cmd(&env)
        .args(["setup", "--config", &config_path.to_string_lossy(), "--yes"])
        .output()
        .expect("run setup --yes");

    assert!(
        output.status.success(),
        "setup --yes should exit 0; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        stdout.contains("setup complete"),
        "output should confirm setup complete: {stdout}"
    );

    // Destination files must exist and contain expected content.
    assert!(env_dst.exists(), "env destination file should be written");
    let env_content = fs::read_to_string(&env_dst).expect("read env output");
    assert!(
        env_content.contains("export EDITOR=nvim"),
        "env file should contain EDITOR: {env_content}"
    );

    assert!(hypr_dst.exists(), "hypr destination file should be written");
    let hypr_content = fs::read_to_string(&hypr_dst).expect("read hypr output");
    assert!(
        hypr_content.contains("$terminal = alacritty"),
        "hypr file should contain terminal: {hypr_content}"
    );
}

/// A `.krypt.toml` whose `post-setup` hook creates `<home>/hooked` and whose
/// `post-update` hook would create `<home>/not-hooked`, with `prompts` added
/// as written. `git init` gives the hooks an effect to check on every OS.
fn hooks_config(env: &Env, prompts: &str) -> PathBuf {
    init_bare(env);
    let rp = repo_path(env);
    let home = toml_path(env.home.path());
    let toml = format!(
        concat!(
            "{prompts}\n",
            "[[hook]]\n",
            "name = \"hooked\"\n",
            "when = \"post-setup\"\n",
            "run  = [\"git\", \"init\", \"-q\", \"{home}/hooked\"]\n",
            "\n",
            "[[hook]]\n",
            "name = \"not-hooked\"\n",
            "when = \"post-update\"\n",
            "run  = [\"git\", \"init\", \"-q\", \"{home}/not-hooked\"]\n",
        ),
        prompts = prompts,
        home = home,
    );
    fs::write(rp.join(".krypt.toml"), toml).expect("write .krypt.toml");
    rp.join(".krypt.toml")
}

/// `krypt setup` runs the `post-setup` hooks after its prompts, and only
/// those; `--dry-run` and `--skip-hooks` run none.
#[test]
fn test_setup_runs_post_setup_hooks() {
    let env = Env::new();
    let prompts = format!(
        concat!(
            "[[template]]\n",
            "src = \"env.template\"\n",
            "dst = \"{home}/.env_setup_out\"\n",
            "prompts = [\"myenv\"]\n",
            "\n",
            "[prompts.myenv]\n",
            "writer = \"env\"\n",
            "fields = [{{ key = \"EDITOR\", prompt = \"Editor\", default = \"nvim\" }}]\n",
        ),
        home = toml_path(env.home.path()),
    );
    let config = hooks_config(&env, &prompts);
    fs::write(repo_path(&env).join("env.template"), b"").expect("write env template");
    let config = config.to_string_lossy().into_owned();
    let hooked = env.path("hooked");

    for (flag, expected) in [
        ("--dry-run", "hooks (dry-run):"),
        ("--skip-hooks", "skipped (--skip-hooks): 1"),
    ] {
        let out = cmd(&env)
            .args(["setup", "--config", &config, "--yes", flag])
            .output()
            .expect("run setup");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "setup {flag} failed: {stdout}");
        assert!(stdout.contains(expected), "setup {flag} printed: {stdout}");
        assert!(!hooked.exists(), "setup {flag} ran the hook");
    }

    let out = cmd(&env)
        .args(["setup", "--config", &config, "--yes"])
        .output()
        .expect("run setup");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "setup failed: {stdout} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("ran: 1"), "setup printed: {stdout}");
    assert!(
        hooked.join(".git").exists(),
        "the post-setup hook did not run"
    );
    assert!(
        !env.path("not-hooked").exists(),
        "setup ran a post-update hook"
    );
}

/// A config with hooks but no prompts still gets its `post-setup` hooks run.
#[test]
fn test_setup_runs_hooks_without_prompts() {
    let env = Env::new();
    let config = hooks_config(&env, "");
    let out = cmd(&env)
        .args(["setup", "--config", &config.to_string_lossy(), "--yes"])
        .output()
        .expect("run setup");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "setup failed: {stdout}");
    assert!(
        env.path("hooked").join(".git").exists(),
        "the post-setup hook did not run: {stdout}"
    );
}

/// `krypt setup` resolves `[[template]]` entries the way `krypt link` does:
/// `src` under the repo (not the working directory), `[paths]` overrides in
/// `dst`, and no questions for a section whose templates are all for other
/// platforms.
#[test]
fn test_setup_resolves_templates_like_link() {
    let env = Env::new();
    init_bare(&env);

    let rp = repo_path(&env);
    let current = match std::env::consts::OS {
        "macos" => "macos",
        "windows" => "windows",
        _ => "linux",
    };
    let foreign: Vec<String> = ["linux", "macos", "windows"]
        .into_iter()
        .filter(|p| *p != current)
        .map(|p| format!("\"{p}\""))
        .collect();

    let krypt_toml = r#"
[paths]
OUT = "${HOME}/out"

[[template]]
src = "templates/app.template"
dst = "${OUT}/app.conf"
prompts = ["app"]

[[template]]
src = "templates/foreign.template"
dst = "${OUT}/foreign.conf"
prompts = ["foreign"]
platform = [FOREIGN]

[prompts.app]
writer = "generic_template"
fields = [{ key = "terminal", prompt = "Terminal", default = "alacritty" }]

[prompts.foreign]
writer = "generic_template"
fields = [{ key = "required", prompt = "No default, so --yes fails if asked" }]
"#
    .replace("FOREIGN", &foreign.join(", "));
    fs::write(rp.join(".krypt.toml"), krypt_toml).expect("write .krypt.toml");
    fs::create_dir_all(rp.join("templates")).expect("create templates dir");
    fs::write(rp.join("templates/app.template"), b"term = {{terminal}}\n")
        .expect("write app template");
    fs::write(rp.join("templates/foreign.template"), b"x = {{required}}\n")
        .expect("write foreign template");

    // Run from the sandbox home, not the repo, so a CWD-relative `src` fails.
    let output = cmd(&env)
        .current_dir(env.home.path())
        .args([
            "setup",
            "--config",
            &rp.join(".krypt.toml").to_string_lossy(),
            "--yes",
        ])
        .output()
        .expect("run setup --yes");

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        output.status.success(),
        "setup should exit 0; stdout: {stdout}; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let app = fs::read_to_string(env.path("out/app.conf")).expect("read app.conf");
    assert_eq!(app, "term = alacritty\n");
    assert!(
        stdout.contains(r#"skipping prompt section "foreign""#),
        "the foreign section is reported as skipped: {stdout}"
    );
    assert!(!env.path("out/foreign.conf").exists());
}

/// `krypt menu` with no `[[command]] group = "menu"` entries → exit 0, output
/// mentions "no menus".
#[test]
fn test_menu_list_empty() {
    let env = Env::new();
    init_bare(&env);

    let rp = repo_path(&env);
    // Write a config with no [[command]] entries at all.
    fs::write(rp.join(".krypt.toml"), "[meta]\nname = \"test\"\n").expect("write .krypt.toml");

    let config_path = rp.join(".krypt.toml");

    let output = cmd(&env)
        .args(["menu", "--config", &config_path.to_string_lossy()])
        .output()
        .expect("run menu");

    assert!(
        output.status.success(),
        "krypt menu on empty config should exit 0; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        stdout.contains("no menus"),
        "output should mention 'no menus': {stdout}"
    );
}

/// `krypt menu my-menu --dry-run` → exit 0, stdout contains the step listing.
#[test]
fn test_menu_dry_run() {
    let env = Env::new();
    init_bare(&env);

    let rp = repo_path(&env);
    let krypt_toml = concat!(
        "[[command]]\n",
        "group = \"menu\"\n",
        "name = \"my-menu\"\n",
        "description = \"Test menu\"\n",
        "steps = [\n",
        "  { run = [\"echo\", \"hello\"] },\n",
        "  { notify = [\"Done\", \"All steps complete\"] },\n",
        "]\n",
    );
    fs::write(rp.join(".krypt.toml"), krypt_toml).expect("write .krypt.toml");

    let config_path = rp.join(".krypt.toml");

    let output = cmd(&env)
        .args([
            "menu",
            "my-menu",
            "--dry-run",
            "--config",
            &config_path.to_string_lossy(),
        ])
        .output()
        .expect("run menu --dry-run");

    assert!(
        output.status.success(),
        "krypt menu my-menu --dry-run should exit 0; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        stdout.contains("dry-run"),
        "output should mention 'dry-run': {stdout}"
    );
    assert!(
        stdout.contains("echo"),
        "output should list the echo step: {stdout}"
    );
}

/// `krypt unknown-group` — exit 1, stderr mentions "unknown group" and lists available groups.
#[test]
fn test_external_unknown_group() {
    let env = Env::new();
    init_bare(&env);

    let rp = repo_path(&env);
    let krypt_toml = concat!(
        "[[command]]\n",
        "group = \"menu\"\n",
        "name = \"wifi\"\n",
        "description = \"WiFi\"\n",
        "steps = [{ run = [\"echo\", \"wifi\"] }]\n",
    );
    fs::write(rp.join(".krypt.toml"), krypt_toml).expect("write .krypt.toml");

    let config_path = rp.join(".krypt.toml");

    let output = cmd(&env)
        .args(["unknown-group", "--config", &config_path.to_string_lossy()])
        .output()
        .expect("run unknown-group");

    assert!(
        !output.status.success(),
        "unknown-group should exit non-zero"
    );
    assert_eq!(output.status.code(), Some(1));

    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stderr.contains("unknown group"),
        "stderr should mention 'unknown group': {stderr}"
    );
    assert!(
        stderr.contains("menu"),
        "stderr should list available group 'menu': {stderr}"
    );
}

/// `krypt my-group` with a fixture config lists commands in that group.
#[test]
fn test_external_group_list() {
    let env = Env::new();
    init_bare(&env);

    let rp = repo_path(&env);
    let krypt_toml = concat!(
        "[[command]]\n",
        "group = \"my-group\"\n",
        "name = \"do-thing\"\n",
        "description = \"Does a thing\"\n",
        "steps = [{ run = [\"echo\", \"hi\"] }]\n",
    );
    fs::write(rp.join(".krypt.toml"), krypt_toml).expect("write .krypt.toml");

    let config_path = rp.join(".krypt.toml");

    let output = cmd(&env)
        .args(["my-group", "--config", &config_path.to_string_lossy()])
        .output()
        .expect("run my-group");

    assert!(
        output.status.success(),
        "krypt my-group should exit 0; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        stdout.contains("do-thing"),
        "output should list the command 'do-thing': {stdout}"
    );
}

/// `krypt my-group my-cmd --dry-run` → exit 0, prints dry-run plan.
#[test]
fn test_external_group_dry_run() {
    let env = Env::new();
    init_bare(&env);

    let rp = repo_path(&env);
    let krypt_toml = concat!(
        "[[command]]\n",
        "group = \"my-group\"\n",
        "name = \"my-cmd\"\n",
        "description = \"My command\"\n",
        "steps = [\n",
        "  { run = [\"echo\", \"hello\"] },\n",
        "]\n",
    );
    fs::write(rp.join(".krypt.toml"), krypt_toml).expect("write .krypt.toml");

    let config_path = rp.join(".krypt.toml");

    let output = cmd(&env)
        .args([
            "my-group",
            "my-cmd",
            "--dry-run",
            "--config",
            &config_path.to_string_lossy(),
        ])
        .output()
        .expect("run my-group my-cmd --dry-run");

    assert!(
        output.status.success(),
        "krypt my-group my-cmd --dry-run should exit 0; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        stdout.contains("dry-run"),
        "output should mention 'dry-run': {stdout}"
    );
    assert!(
        stdout.contains("echo"),
        "output should show the echo step: {stdout}"
    );
}

/// Write a script named `name` into `dir` that writes `ok` to the file given
/// as its first argument: a `.cmd` shim on Windows (how npm global tools and
/// scoop install themselves), an executable `sh` script elsewhere.
fn write_marker_shim(dir: &Path, name: &str) {
    #[cfg(windows)]
    fs::write(
        dir.join(format!("{name}.cmd")),
        "@echo off\r\necho ok> \"%~1\"\r\n",
    )
    .expect("write cmd shim");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let script = dir.join(name);
        fs::write(&script, "#!/bin/sh\necho ok > \"$1\"\n").expect("write sh shim");
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod shim");
    }
}

/// `krypt my-group my-cmd` runs a step whose program is a script shim found
/// on `PATH`. `command_exists:` finds such shims, so the step must be able to
/// spawn them too.
#[test]
fn test_external_group_runs_script_shim_from_path() {
    let env = Env::new();
    init_bare(&env);

    let shim_dir = env.path("shims");
    fs::create_dir_all(&shim_dir).expect("create shim dir");
    write_marker_shim(&shim_dir, "krypt-e2e-shim");
    let marker = env.path("marker.txt");

    let rp = repo_path(&env);
    let krypt_toml = format!(
        concat!(
            "[[command]]\n",
            "group = \"my-group\"\n",
            "name = \"my-cmd\"\n",
            "steps = [\n",
            "  {{ if = \"command_exists:krypt-e2e-shim\", run = [\"krypt-e2e-shim\", \"{}\"] }},\n",
            "]\n",
        ),
        toml_path(&marker)
    );
    let config_path = rp.join(".krypt.toml");
    fs::write(&config_path, krypt_toml).expect("write .krypt.toml");

    let mut paths = vec![shim_dir];
    paths.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    let output = cmd(&env)
        .env("PATH", std::env::join_paths(paths).expect("join PATH"))
        .args([
            "my-group",
            "my-cmd",
            "--config",
            &config_path.to_string_lossy(),
        ])
        .output()
        .expect("run my-group my-cmd");

    assert!(
        output.status.success(),
        "krypt my-group my-cmd should exit 0; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        stdout.contains("1 steps (0 skipped"),
        "the shim step should run, not be skipped: {stdout}"
    );
    assert_eq!(
        fs::read_to_string(&marker)
            .expect("shim should write the marker")
            .trim(),
        "ok"
    );
}

// ─── Battery tests ────────────────────────────────────────────────────────────

/// `krypt battery clear --log-file <path>` — log file exists → deleted,
/// stdout mentions path and "Clearing".
#[test]
fn test_battery_clear_existing_file() {
    let env = Env::new();
    env.create_xdg_dirs();

    // Create a temporary log file with some dummy content.
    let log_dir = env.path(".local/log");
    fs::create_dir_all(&log_dir).expect("create log dir");
    let log_file = log_dir.join("bathist.log");
    fs::write(
        &log_file,
        b"2026-01-01 00:00:00, 1700000000, 80%, Discharging\n",
    )
    .expect("write log file");
    assert!(log_file.exists(), "log file must exist before clear");

    let output = cmd(&env)
        .args([
            "battery",
            "clear",
            "--log-file",
            &log_file.to_string_lossy(),
        ])
        .output()
        .expect("run battery clear");

    assert!(
        output.status.success(),
        "battery clear should exit 0; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        stdout.contains("Clearing"),
        "stdout should mention 'Clearing': {stdout}"
    );
    assert!(
        stdout.contains(&log_file.to_string_lossy().to_string()),
        "stdout should print the log path: {stdout}"
    );
    assert!(!log_file.exists(), "log file should be deleted after clear");
}

/// `krypt battery clear --log-file <path>` — log file absent → exit 0, no error.
#[test]
fn test_battery_clear_missing_file() {
    let env = Env::new();
    env.create_xdg_dirs();

    let log_file = env.path(".local/log/bathist.log");
    // Deliberately do NOT create the file.
    assert!(!log_file.exists(), "log file should not exist");

    let output = cmd(&env)
        .args([
            "battery",
            "clear",
            "--log-file",
            &log_file.to_string_lossy(),
        ])
        .output()
        .expect("run battery clear");

    assert!(
        output.status.success(),
        "battery clear on missing file should exit 0; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        stdout.contains("Clearing"),
        "stdout should mention 'Clearing' even for missing file: {stdout}"
    );
}

/// `krypt battery clear` without `--log-file` finds the default log under the
/// platform's home variable alone — `USERPROFILE` on Windows, `HOME` elsewhere.
#[test]
fn test_battery_clear_default_path_uses_platform_home() {
    let env = Env::new();
    env.create_xdg_dirs();

    let log_file = env.path(".local/log/bathist.log");
    fs::create_dir_all(log_file.parent().unwrap()).expect("create log dir");
    fs::write(
        &log_file,
        b"2026-01-01 00:00:00, 1700000000, 80%, Charging\n",
    )
    .expect("write log file");

    let other_home_var = if cfg!(windows) { "HOME" } else { "USERPROFILE" };
    let output = cmd(&env)
        .env_remove(other_home_var)
        .args(["battery", "clear"])
        .output()
        .expect("run battery clear");

    assert!(
        output.status.success(),
        "battery clear should exit 0; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !log_file.exists(),
        "the default log under the platform home should be deleted"
    );
}

/// `krypt battery log --log-file <path>` — appends a CSV row; file is created
/// when absent.
#[test]
fn test_battery_log_creates_file() {
    let env = Env::new();
    env.create_xdg_dirs();

    let log_dir = env.path(".local/log");
    let log_file = log_dir.join("bathist.log");
    assert!(!log_file.exists(), "log file should not pre-exist");

    let output = cmd(&env)
        .args(["battery", "log", "--log-file", &log_file.to_string_lossy()])
        .output()
        .expect("run battery log");

    // Always exits 0 (bash script behaviour — errors are logged, not raised).
    assert!(
        output.status.success(),
        "battery log should exit 0; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    // The file must now exist (either a real reading or an error row).
    assert!(
        log_file.exists(),
        "log file should be created by battery log"
    );

    let content = fs::read_to_string(&log_file).expect("read log file");
    // At minimum the row must have a date-like prefix.
    assert!(
        content.contains('-'),
        "log row should contain a date: {content}"
    );
    assert!(
        content.contains(','),
        "log row should be CSV (comma-separated): {content}"
    );
}

// ─── Completions and man pages ────────────────────────────────────────────────

/// A `krypt` command with no home directory in its environment, run in `cwd`.
fn homeless_cmd(cwd: &Path) -> Command {
    let mut c = Command::cargo_bin("krypt").expect("find krypt binary");
    c.env_clear().current_dir(cwd);
    if let Some(v) = std::env::var_os("SystemRoot") {
        c.env("SystemRoot", v);
    }
    c
}

/// Run a documentation flag that must succeed, and return what it printed.
fn printed(cwd: &Path, args: &[&str]) -> String {
    let output = homeless_cmd(cwd).args(args).output().expect("run krypt");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{args:?}: {stderr}");
    assert_eq!(stderr, "", "{args:?}");
    String::from_utf8(output.stdout).expect("output is UTF-8")
}

/// `--completions`, `--man` and `--man-dir` need no home directory, and do not
/// read the config in the current directory, which is broken here.
#[test]
fn test_docs_flags_need_no_home_or_config() {
    let tmp = TempDir::new().expect("create temp dir");
    let cwd = tmp.path();
    fs::write(cwd.join(".krypt.toml"), "not toml [").expect("write config");

    for shell in ["bash", "zsh", "fish", "powershell"] {
        let script = printed(cwd, &["--completions", shell]);
        assert!(script.contains("battery"), "{shell}: {script:?}");
    }
    let script = printed(cwd, &["--completions", "powershell"]);
    assert!(script.contains("Register-ArgumentCompleter"), "{script:?}");

    let man = printed(cwd, &["--man"]);
    assert!(man.contains(".TH krypt 1 "), "{man:?}");

    let pages = cwd.join("pages");
    fs::create_dir(&pages).expect("create page dir");
    assert_eq!(printed(cwd, &["--man-dir", "pages"]), "");
    let root = fs::read_to_string(pages.join("krypt.1")).expect("read krypt.1");
    assert_eq!(man, root);
}

#[test]
fn test_man_dir_fails_when_the_directory_is_missing() {
    let tmp = TempDir::new().expect("create temp dir");
    let output = homeless_cmd(tmp.path())
        .args(["--man-dir", "missing"])
        .output()
        .expect("run krypt");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("writing man pages into missing"),
        "{stderr}"
    );
    assert!(!tmp.path().join("missing").exists());
}

#[test]
fn test_docs_flags_refuse_other_arguments() {
    let tmp = TempDir::new().expect("create temp dir");
    for args in [
        &["--man", "--completions", "bash"][..],
        &["--man-dir", ".", "--man"],
        &["--man-dir", ".", "--completions", "bash"],
        &["--man", "version"],
        &["--completions", "bash", "link"],
        &["--man-dir", ".", "doctor"],
        // An external subcommand (`krypt <group>`), alone and with two flags.
        &["--man", "some-group"],
        &["--man", "--completions", "bash", "some-group"],
    ] {
        let output = homeless_cmd(tmp.path())
            .args(args)
            .output()
            .expect("run krypt");
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("cannot be used with"), "{args:?}: {stderr}");
        assert!(output.stdout.is_empty(), "{args:?}");
    }
    let written = fs::read_dir(tmp.path()).expect("read temp dir").count();
    assert_eq!(written, 0, "a refused command line wrote a file");
}
