//! Integration tests for [`krypt_core::copy`].
//!
//! Each test spins up a `tempfile::TempDir` as the synthetic dotfiles
//! repo + another as `$HOME`, drops real files in them, builds a
//! [`Plan`] via the planner, runs the executor, and asserts the
//! filesystem state matches.

use std::collections::BTreeMap;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use krypt_core::config::{
    Config,
    parse_str,
};
use krypt_core::copy::{
    Action,
    EntryKind,
    ExecOpts,
    PlanError,
    execute,
    plan,
};
use krypt_core::paths::{
    Platform,
    Resolver,
};
use tempfile::TempDir;

/// Build a fresh resolver pinned to Linux with `HOME` set to `home_dir`.
fn make_resolver(home_dir: &Path) -> Resolver {
    let mut env = std::collections::HashMap::new();
    env.insert("HOME".into(), home_dir.to_string_lossy().to_string());
    Resolver::for_platform(Platform::Linux).with_env(env)
}

/// Parse `cfg_str` and return the resulting Config. Panics on error —
/// these tests should always have well-formed input.
fn parse(cfg_str: &str) -> Config {
    parse_str(cfg_str, "test.toml").expect("fixture should parse")
}

/// Run `git <args>` inside `dir`, panicking on failure. Used to give a
/// fixture repo a populated index so the planner's tracked-file filter runs
/// against a real `.git`. Global/system config is neutralized so the host's
/// gitconfig can't perturb the result.
fn git(dir: &Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .status()
        .expect("git should be runnable");
    assert!(status.success(), "git {args:?} failed");
}

#[test]
fn simple_link_copies_file_to_resolved_dst() {
    let repo = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    fs::write(repo.path().join("gitconfig"), b"[user]\nname = X\n").unwrap();

    let cfg = parse(
        r#"
[[link]]
src = "gitconfig"
dst = "${HOME}/.gitconfig"
"#,
    );
    let resolver = make_resolver(home.path());
    let p = plan(&cfg, repo.path(), &resolver).unwrap();
    assert_eq!(p.actions.len(), 1);
    assert!(matches!(p.actions[0], Action::Copy { .. }));

    let report = execute(&p, ExecOpts::default()).unwrap();
    assert_eq!(report.written_count(), 1);
    assert_eq!(report.skipped_conflicts, 0);

    let deployed = fs::read(home.path().join(".gitconfig")).unwrap();
    assert_eq!(deployed, b"[user]\nname = X\n");
}

#[test]
fn dry_run_writes_nothing() {
    let repo = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    fs::write(repo.path().join("foo"), b"hi").unwrap();

    let cfg = parse(
        r#"
[[link]]
src = "foo"
dst = "${HOME}/foo"
"#,
    );
    let resolver = make_resolver(home.path());
    let p = plan(&cfg, repo.path(), &resolver).unwrap();
    let report = execute(
        &p,
        ExecOpts {
            dry_run: true,
            ..Default::default()
        },
    )
    .unwrap();
    // Report counts the *planned* writes even in dry-run, so callers can
    // print "would write N files".
    assert_eq!(report.written_count(), 1);
    assert!(!home.path().join("foo").exists());
}

#[test]
fn existing_dst_yields_conflict_action() {
    let repo = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    fs::write(repo.path().join("a"), b"new").unwrap();
    fs::write(home.path().join("a"), b"existing").unwrap();

    let cfg = parse(
        r#"
[[link]]
src = "a"
dst = "${HOME}/a"
"#,
    );
    let resolver = make_resolver(home.path());
    let p = plan(&cfg, repo.path(), &resolver).unwrap();
    assert!(matches!(p.actions[0], Action::Conflict { .. }));

    // Default: don't overwrite.
    let report = execute(&p, ExecOpts::default()).unwrap();
    assert_eq!(report.written_count(), 0);
    assert_eq!(report.skipped_conflicts, 1);
    assert_eq!(fs::read(home.path().join("a")).unwrap(), b"existing");

    // overwrite_conflicts = true: write.
    let report = execute(
        &p,
        ExecOpts {
            overwrite_conflicts: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(report.written_count(), 1);
    assert_eq!(fs::read(home.path().join("a")).unwrap(), b"new");
}

#[test]
fn parent_dirs_are_created() {
    let repo = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    fs::write(repo.path().join("x"), b"x").unwrap();

    let cfg = parse(
        r#"
[[link]]
src = "x"
dst = "${HOME}/a/b/c/x"
"#,
    );
    let resolver = make_resolver(home.path());
    let p = plan(&cfg, repo.path(), &resolver).unwrap();
    execute(&p, ExecOpts::default()).unwrap();
    assert!(home.path().join("a/b/c/x").exists());
}

#[test]
fn glob_expands_and_strips_prefix_into_dst_dir() {
    let repo = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    fs::create_dir_all(repo.path().join(".config/nvim/lua")).unwrap();
    fs::write(repo.path().join(".config/nvim/init.lua"), b"-- init\n").unwrap();
    fs::write(repo.path().join(".config/nvim/lua/plug.lua"), b"-- plug\n").unwrap();

    let cfg = parse(
        r#"
[[link]]
src_glob = ".config/nvim/**/*"
dst = "${HOME}/.config/nvim/"
"#,
    );
    let resolver = make_resolver(home.path());
    let p = plan(&cfg, repo.path(), &resolver).unwrap();
    // Two regular files matched. Directories the glob picks up are
    // filtered out by the planner.
    let files: Vec<_> = p
        .actions
        .iter()
        .map(|a| a.dst().strip_prefix(home.path()).unwrap().to_path_buf())
        .collect();
    assert!(
        files
            .iter()
            .any(|p| p == Path::new(".config/nvim/init.lua"))
    );
    assert!(
        files
            .iter()
            .any(|p| p == Path::new(".config/nvim/lua/plug.lua"))
    );

    execute(&p, ExecOpts::default()).unwrap();
    assert_eq!(
        fs::read(home.path().join(".config/nvim/init.lua")).unwrap(),
        b"-- init\n"
    );
    assert_eq!(
        fs::read(home.path().join(".config/nvim/lua/plug.lua")).unwrap(),
        b"-- plug\n"
    );
}

#[test]
fn glob_matches_when_repo_path_contains_glob_metacharacters() {
    let parent = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    // `[po]` would be a character class if the repo path were not escaped.
    // (`*` and `?` are not valid in Windows file names, so brackets it is.)
    let repo = parent.path().join("re[po]");
    fs::create_dir_all(repo.join(".config/app")).unwrap();
    fs::write(repo.join(".config/app/app.conf"), b"x").unwrap();

    let cfg = parse(
        r#"
[[link]]
src_glob = ".config/app/**/*"
dst = "${HOME}/.config/app/"
"#,
    );
    let resolver = make_resolver(home.path());
    let p = plan(&cfg, &repo, &resolver).unwrap();
    assert_eq!(p.actions.len(), 1, "actions: {:?}", p.actions);
    assert_eq!(
        p.actions[0].dst(),
        home.path().join(".config/app/").join("app.conf")
    );
}

#[test]
fn platform_filter_skips_other_os() {
    let repo = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    fs::write(repo.path().join("mac"), b"x").unwrap();
    fs::write(repo.path().join("win"), b"x").unwrap();

    // The filter follows the resolver's platform, not the host's, so the
    // Windows-only var in the skipped entry is never resolved on any host.
    let cfg = parse(
        r#"
[[link]]
src = "mac"
dst = "${HOME}/mac"
platform = "macos"

[[link]]
src = "win"
dst = "${WIN_APPDATA}/win"
platform = "windows"
"#,
    );
    let resolver = make_resolver(home.path());
    let p = plan(&cfg, repo.path(), &resolver).unwrap();
    assert!(p.actions.is_empty(), "both foreign entries are skipped");

    let mut env = std::collections::HashMap::new();
    env.insert("APPDATA".into(), home.path().to_string_lossy().to_string());
    let windows = Resolver::for_platform(Platform::Windows).with_env(env);
    let p = plan(&cfg, repo.path(), &windows).unwrap();
    assert_eq!(p.actions.len(), 1, "the windows entry is kept");
}

#[test]
fn platform_list_keeps_entry_on_every_listed_os() {
    let repo = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    fs::write(repo.path().join("unix"), b"x").unwrap();

    let cfg = parse(
        r#"
[[link]]
src = "unix"
dst = "${HOME}/unix"
platform = ["linux", "macos"]
"#,
    );
    let mut env = std::collections::HashMap::new();
    env.insert("HOME".into(), home.path().to_string_lossy().to_string());
    env.insert(
        "USERPROFILE".into(),
        home.path().to_string_lossy().to_string(),
    );
    for (platform, kept) in [
        (Platform::Linux, 1),
        (Platform::Macos, 1),
        (Platform::Windows, 0),
    ] {
        let resolver = Resolver::for_platform(platform).with_env(env.clone());
        let p = plan(&cfg, repo.path(), &resolver).unwrap();
        assert_eq!(p.actions.len(), kept, "on {platform}");
    }
}

#[test]
fn template_entries_produce_actions() {
    let repo = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    fs::write(
        repo.path().join("gitconfig.template"),
        b"[user]\nname = ?\n",
    )
    .unwrap();

    let cfg = parse(
        r#"
[[template]]
src = "gitconfig.template"
dst = "${HOME}/.gitconfig.local"
prompts = ["git"]
"#,
    );
    let resolver = make_resolver(home.path());
    let p = plan(&cfg, repo.path(), &resolver).unwrap();
    assert_eq!(p.actions.len(), 1);
    assert_eq!(p.actions[0].kind(), EntryKind::Template);
    execute(&p, ExecOpts::default()).unwrap();
    assert!(home.path().join(".gitconfig.local").exists());
}

#[test]
fn mtime_is_preserved_within_filesystem_resolution() {
    use std::time::{
        Duration,
        SystemTime,
    };
    let repo = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let src = repo.path().join("ts");
    fs::write(&src, b"x").unwrap();
    // Backdate the source mtime by 1 hour to make the difference obvious.
    let backdated = SystemTime::now() - Duration::from_secs(3600);
    let f = std::fs::OpenOptions::new().write(true).open(&src).unwrap();
    f.set_modified(backdated).unwrap();

    let cfg = parse(
        r#"
[[link]]
src = "ts"
dst = "${HOME}/ts"
"#,
    );
    let resolver = make_resolver(home.path());
    let p = plan(&cfg, repo.path(), &resolver).unwrap();
    execute(&p, ExecOpts::default()).unwrap();

    let src_mtime = fs::metadata(&src).unwrap().modified().unwrap();
    let dst_mtime = fs::metadata(home.path().join("ts"))
        .unwrap()
        .modified()
        .unwrap();
    // Allow 1s slop for filesystems with coarse mtime resolution.
    let diff = src_mtime
        .duration_since(dst_mtime)
        .unwrap_or_else(|e| e.duration());
    assert!(
        diff < Duration::from_secs(1),
        "mtime drift: {diff:?} (src={src_mtime:?}, dst={dst_mtime:?})"
    );
}

#[test]
#[cfg(unix)]
fn unix_mode_is_preserved() {
    let repo = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let src = repo.path().join("exec");
    fs::write(&src, b"#!/bin/sh\n").unwrap();
    let mut perms = fs::metadata(&src).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&src, perms).unwrap();

    let cfg = parse(
        r#"
[[link]]
src = "exec"
dst = "${HOME}/exec"
"#,
    );
    let resolver = make_resolver(home.path());
    let p = plan(&cfg, repo.path(), &resolver).unwrap();
    execute(&p, ExecOpts::default()).unwrap();

    let dst_mode = fs::metadata(home.path().join("exec"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(dst_mode, 0o755);
}

#[test]
fn unknown_platform_string_errors() {
    let repo = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    // The schema parser already rejects unknown platform strings, so we
    // hand-build a Config to exercise the planner's defence-in-depth check.
    let cfg = parse(
        r#"
[[link]]
src = "x"
dst = "${HOME}/x"
"#,
    );
    let mut cfg = cfg;
    cfg.links[0].platform = Some("plan9".into());
    let resolver = make_resolver(home.path());
    let err = plan(&cfg, repo.path(), &resolver).unwrap_err();
    assert!(matches!(err, PlanError::UnknownPlatform { .. }));
}

#[test]
fn missing_source_during_execute_errors() {
    let home = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    // Plan refers to a file that doesn't exist on disk.
    let p = krypt_core::copy::Plan {
        actions: vec![Action::Copy {
            src: repo.path().join("missing"),
            dst: home.path().join("x"),
            kind: EntryKind::Link,
        }],
    };
    let err = execute(&p, ExecOpts::default()).unwrap_err();
    assert!(matches!(err, krypt_core::copy::ExecError::SourceMissing(_)));
    // BTreeMap import is just to silence the unused warning when this
    // file ever drops the `use` above.
    let _: BTreeMap<String, String> = BTreeMap::new();
}

#[test]
fn src_glob_deploys_only_tracked_files_in_git_repo() {
    let repo = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let cfgdir = repo.path().join(".config/app");
    fs::create_dir_all(&cfgdir).unwrap();
    fs::write(cfgdir.join("config.toml"), b"tracked\n").unwrap();
    // Stands in for a plugin clone / build artifact left in the working tree.
    fs::write(cfgdir.join("plugin.log"), b"untracked\n").unwrap();

    git(repo.path(), &["init", "-q"]);
    git(repo.path(), &["add", ".config/app/config.toml"]);

    let cfg = parse(
        r#"
[[link]]
src_glob = ".config/app/**/*"
dst = "${HOME}/.config/app/"
"#,
    );
    let resolver = make_resolver(home.path());
    let p = plan(&cfg, repo.path(), &resolver).unwrap();
    let dsts: Vec<_> = p.actions.iter().map(|a| a.dst().to_path_buf()).collect();
    assert_eq!(
        p.actions.len(),
        1,
        "only the tracked file should be planned, got {dsts:?}"
    );
    assert!(dsts[0].ends_with("config.toml"), "wrong file: {dsts:?}");
}

#[test]
fn src_glob_without_git_repo_matches_working_tree() {
    // No `.git` → no index → the planner falls back to matching every file,
    // so plain (non-repo) fixtures keep deploying as before.
    let repo = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let cfgdir = repo.path().join(".config/app");
    fs::create_dir_all(&cfgdir).unwrap();
    fs::write(cfgdir.join("a.toml"), b"a\n").unwrap();
    fs::write(cfgdir.join("b.toml"), b"b\n").unwrap();

    let cfg = parse(
        r#"
[[link]]
src_glob = ".config/app/**/*"
dst = "${HOME}/.config/app/"
"#,
    );
    let resolver = make_resolver(home.path());
    let p = plan(&cfg, repo.path(), &resolver).unwrap();
    assert_eq!(
        p.actions.len(),
        2,
        "non-git fallback should match both files"
    );
}

#[cfg(unix)]
#[test]
fn a_directory_a_src_glob_cannot_read_is_an_error() {
    let repo = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let locked = repo.path().join("conf/locked");
    fs::create_dir_all(&locked).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    // Root reads it anyway, and then there is nothing to report.
    if fs::read_dir(&locked).is_ok() {
        return;
    }

    let cfg = parse(
        r#"
[[link]]
src_glob = "conf/**/*"
dst = "${HOME}/conf/"
"#,
    );
    let result = plan(&cfg, repo.path(), &make_resolver(home.path()));
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(matches!(result, Err(PlanError::Glob { .. })), "{result:?}");
}

#[cfg(unix)]
#[test]
fn an_unreadable_directory_is_an_error_only_over_tracked_files() {
    let repo = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let tracked = repo.path().join("conf/tracked");
    let clutter = repo.path().join("conf/clutter");
    fs::create_dir_all(&tracked).unwrap();
    fs::create_dir_all(&clutter).unwrap();
    fs::write(tracked.join("a"), b"a\n").unwrap();
    git(repo.path(), &["init", "-q"]);
    git(repo.path(), &["add", "conf/tracked/a"]);

    let cfg = parse(
        r#"
[[link]]
src_glob = "conf/**/*"
dst = "${HOME}/conf/"
"#,
    );
    let resolver = make_resolver(home.path());
    let plan_with_locked = |locked: &Path| {
        fs::set_permissions(locked, fs::Permissions::from_mode(0o000)).unwrap();
        // Root reads it anyway, and then there is nothing to check.
        let readable = fs::read_dir(locked).is_ok();
        let result = plan(&cfg, repo.path(), &resolver);
        fs::set_permissions(locked, fs::Permissions::from_mode(0o755)).unwrap();
        (!readable).then_some(result)
    };

    if let Some(result) = plan_with_locked(&clutter) {
        assert_eq!(result.unwrap().actions.len(), 1);
    }
    if let Some(result) = plan_with_locked(&tracked) {
        assert!(matches!(result, Err(PlanError::Glob { .. })), "{result:?}");
    }
}
