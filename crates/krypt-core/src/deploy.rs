//! High-level deploy orchestration — the engine behind
//! `krypt link` / `krypt unlink` / `krypt relink`.
//!
//! Stages of a `link`:
//!
//! 1. Load `.krypt.toml` (with `include = [...]` expansion).
//! 2. Build a [`Resolver`] (optionally pinned to a non-host
//!    [`Platform`] for testing).
//! 3. Apply `[paths]` overrides from the config.
//! 4. Build a [`Plan`].
//! 5. Load the existing [`Manifest`] (if any).
//! 6. **Narrow conflicts**: for each [`Action::Conflict`] in the plan,
//!    check the manifest — if the recorded `hash_dst` matches the
//!    current file on disk, the destination is "ours" and a re-deploy
//!    is safe; promote to a [`Action::Copy`]. Same if the file on disk
//!    already equals the source, whatever the manifest says. A
//!    `[[template]]` destination edited since it was seeded is kept and
//!    dropped from the plan, even with `force`: its edits are the
//!    per-machine values it exists to hold. If `force` is set, promote
//!    every other conflict.
//! 7. Execute the plan.
//! 8. **Prune**: forget every manifest entry the plan no longer
//!    produces (its entry was removed, or a `src_glob` stopped matching it). A
//!    destination still holding what krypt wrote is deleted, one edited
//!    since is left on disk. Skipped when `platform` overrides the host,
//!    since the plan then describes another machine.
//! 9. Update the manifest with what was written, save atomically.
//!
//! `unlink` is the inverse: iterate the manifest, hash each `dst`,
//! delete only entries that still match the recorded hash (i.e.
//! haven't drifted). With `force`, delete regardless of drift, except
//! an edited `[[template]]` destination, which `unlink` keeps (and keeps
//! recorded) just as `link` does.
//!
//! `relink` = unlink + link, except that everything `link` needs (config,
//! plan, sources) is loaded and checked before `unlink` removes anything.

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::config::{Config, ConfigError};
use crate::copy::{
    Action, EntryKind, ExecError, ExecOpts, Plan, PlanError, Report, execute as execute_plan, plan,
};
use crate::manifest::{
    DriftStatus, Manifest, ManifestEntry, ManifestError, detect_drift, entry_drift, hash_file,
};
use crate::paths::{Platform, Resolver};

// ─── Errors ─────────────────────────────────────────────────────────────────

/// Anything that can go wrong during a deploy.
#[derive(Debug, Error)]
pub enum DeployError {
    /// `.krypt.toml` failed to load or include-expand.
    #[error(transparent)]
    Config(#[from] ConfigError),
    /// `include = [...]` expansion failed.
    #[error("include expansion: {0}")]
    Include(String),
    /// Building the plan failed.
    #[error(transparent)]
    Plan(#[from] PlanError),
    /// Executing the plan failed.
    #[error(transparent)]
    Exec(#[from] ExecError),
    /// Reading or writing the manifest failed.
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    /// I/O failure outside the planner/executor path (e.g. unlink remove).
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

// ─── Options ────────────────────────────────────────────────────────────────

/// Knobs for [`link`] / [`unlink`] / [`relink`].
#[derive(Debug, Clone)]
pub struct DeployOpts {
    /// Absolute path to the `.krypt.toml` file driving the deploy. The
    /// directory it lives in is treated as `repo_root` for source-path
    /// resolution.
    pub config_path: PathBuf,
    /// Where to read + persist the deployment manifest. Defaults to
    /// `${XDG_STATE}/krypt/manifest.json`; tests pass an explicit path.
    pub manifest_path: PathBuf,
    /// Override the auto-detected platform. `None` = use `cfg!(target_os)`.
    pub platform: Option<Platform>,
    /// If true, no filesystem mutation occurs. The returned report still
    /// describes what *would* have happened.
    pub dry_run: bool,
    /// On `link`, overwrite real conflicts (destinations with content
    /// that doesn't match any prior manifest entry), except edited
    /// `[[template]]` destinations, which are always kept. On `unlink`,
    /// delete destinations even if they've drifted from the recorded
    /// hash, again except edited `[[template]]` destinations.
    pub force: bool,
}

// ─── Reports ────────────────────────────────────────────────────────────────

/// Summary returned by [`link`].
#[derive(Debug, Default, Clone)]
pub struct LinkReport {
    /// Files actually copied (count). Includes safe re-deploys + forced.
    pub written: usize,
    /// Conflicts surfaced + skipped because `force` was off.
    pub conflicts_skipped: usize,
    /// Re-deploys over a destination that was safe to overwrite: its hash
    /// matched the manifest's recorded one, or it already held the
    /// source's bytes.
    pub idempotent_rewrites: usize,
    /// `[[template]]` destinations left alone because they were edited on
    /// this machine since krypt seeded them. Not conflicts: `force` keeps
    /// them too.
    pub templates_kept: usize,
    /// Conflicts skipped because the user-supplied `--platform` filter
    /// excluded them. Always 0 today (the planner already filters); kept
    /// for forward compat with cross-platform planning.
    pub platform_skipped: usize,
    /// Destinations the config no longer produces, deleted because they
    /// still held what krypt last wrote.
    pub pruned_removed: usize,
    /// Destinations the config no longer produces, left on disk because
    /// they were edited since krypt wrote them. krypt stops tracking them.
    pub pruned_kept: usize,
    /// Destinations the config no longer produces that were already gone.
    pub pruned_missing: usize,
}

/// Summary returned by [`unlink`].
#[derive(Debug, Default, Clone)]
pub struct UnlinkReport {
    /// Files removed from disk.
    pub removed: usize,
    /// Entries skipped because the destination drifted (use `force` to
    /// delete anyway).
    pub drift_skipped: usize,
    /// `[[template]]` destinations left on disk and in the manifest because
    /// they were edited on this machine since krypt seeded them. Not drift:
    /// `force` keeps them too.
    pub templates_kept: usize,
    /// Entries skipped because the destination is already gone.
    pub already_missing: usize,
}

// ─── link / unlink / relink ────────────────────────────────────────────────

/// Deploy every entry in the config. Idempotent — re-runs over a clean
/// state make no changes.
pub fn link(opts: &DeployOpts) -> Result<LinkReport, DeployError> {
    deploy(opts, prepare(opts)?)
}

/// What a deploy works from, gathered before it touches any file.
struct Prepared {
    repo_root: PathBuf,
    raw_plan: Plan,
    manifest: Manifest,
}

fn prepare(opts: &DeployOpts) -> Result<Prepared, DeployError> {
    let (cfg, repo_root) = load_config(&opts.config_path)?;
    let resolver = build_resolver(opts.platform, &cfg);

    let raw_plan = plan(&cfg, &repo_root, &resolver)?;
    let manifest =
        Manifest::load(&opts.manifest_path)?.unwrap_or_else(|| Manifest::new(repo_root.clone()));

    Ok(Prepared {
        repo_root,
        raw_plan,
        manifest,
    })
}

/// The part of [`link`] that writes: execute, prune, record.
fn deploy(opts: &DeployOpts, prepared: Prepared) -> Result<LinkReport, DeployError> {
    let Prepared {
        repo_root,
        raw_plan,
        mut manifest,
    } = prepared;
    manifest.repo_path = repo_root.clone();

    let (narrowed, idempotent, templates_kept) = narrow_conflicts(&raw_plan, &manifest, opts.force);

    let report = execute_plan(
        &narrowed,
        ExecOpts {
            dry_run: opts.dry_run,
            // narrow_conflicts already promoted everything we want to
            // overwrite into Copy; anything still Conflict here is a
            // real, unresolved conflict — leave it skipped.
            overwrite_conflicts: false,
        },
    )?;

    let mut conflicts_skipped = 0usize;
    for a in &narrowed.actions {
        if matches!(a, Action::Conflict { .. }) {
            conflicts_skipped += 1;
        }
    }

    let mut pruned = Pruned::default();
    if opts.platform.is_none_or(|p| p == Platform::current()) {
        pruned = prune(&raw_plan, &mut manifest, opts.dry_run)?;
    }

    if !opts.dry_run {
        for w in &report.written {
            if let (Some(hash_src), Some(hash_dst)) = (&w.hash_src, &w.hash_dst) {
                let src_rel = w
                    .src
                    .strip_prefix(&repo_root)
                    .map(|p| p.to_path_buf())
                    .unwrap_or_else(|_| w.src.clone());
                manifest.record(ManifestEntry {
                    src: src_rel,
                    dst: w.dst.clone(),
                    kind: w.kind,
                    hash_src: hash_src.clone(),
                    hash_dst: hash_dst.clone(),
                    deployed_at: now_unix(),
                });
            }
        }
        manifest.save(&opts.manifest_path)?;
    }

    Ok(LinkReport {
        written: report.written.len(),
        conflicts_skipped,
        idempotent_rewrites: idempotent,
        templates_kept,
        platform_skipped: 0,
        pruned_removed: pruned.removed,
        pruned_kept: pruned.kept,
        pruned_missing: pruned.missing,
    })
}

/// Remove every entry recorded in the manifest. Drifted destinations are
/// skipped unless `force` is set.
pub fn unlink(opts: &DeployOpts) -> Result<UnlinkReport, DeployError> {
    let Some(mut manifest) = Manifest::load(&opts.manifest_path)? else {
        // Nothing to do; manifest doesn't exist yet.
        return Ok(UnlinkReport::default());
    };

    let report = unlink_entries(&mut manifest, opts)?;
    if !opts.dry_run {
        manifest.save(&opts.manifest_path)?;
    }
    Ok(report)
}

/// Remove the destinations `manifest` records and forget them. The caller
/// saves the manifest.
fn unlink_entries(manifest: &mut Manifest, opts: &DeployOpts) -> Result<UnlinkReport, DeployError> {
    let mut report = UnlinkReport::default();
    let drift = detect_drift(manifest);
    let mut to_forget: Vec<PathBuf> = Vec::new();

    for d in drift {
        match d.status {
            DriftStatus::Clean => {
                if !opts.dry_run {
                    fs::remove_file(&d.dst)?;
                }
                report.removed += 1;
                to_forget.push(d.dst);
            }
            DriftStatus::DstMissing => {
                report.already_missing += 1;
                to_forget.push(d.dst);
            }
            // Deleting it would hand `relink` a missing destination to
            // reseed, wiping the per-machine values `link` keeps.
            DriftStatus::Drifted if d.is_local_edit() => report.templates_kept += 1,
            DriftStatus::Drifted => {
                if opts.force {
                    if !opts.dry_run {
                        fs::remove_file(&d.dst)?;
                    }
                    report.removed += 1;
                    to_forget.push(d.dst);
                } else {
                    report.drift_skipped += 1;
                }
            }
        }
    }

    if !opts.dry_run {
        for dst in &to_forget {
            manifest.forget(dst);
        }
    }

    Ok(report)
}

/// Convenience: [`unlink`] followed by [`link`]. Useful after large
/// config edits where you want a clean redeploy.
///
/// The config is loaded and planned, and every source to be copied is opened,
/// before anything is removed.
///
/// # Errors
///
/// As [`link`]. An error from the config, the plan or a source leaves every
/// destination as it was.
pub fn relink(opts: &DeployOpts) -> Result<(UnlinkReport, LinkReport), DeployError> {
    let mut prepared = prepare(opts)?;
    let (next, ..) = narrow_conflicts(&prepared.raw_plan, &prepared.manifest, opts.force);
    check_sources(&next)?;

    let u = unlink_entries(&mut prepared.manifest, opts)?;
    if !opts.dry_run {
        prepared.manifest.save(&opts.manifest_path)?;
    }
    let l = deploy(opts, prepared)?;
    Ok((u, l))
}

// ─── Internals ──────────────────────────────────────────────────────────────

/// Walk `plan.actions` and, for each [`Action::Conflict`], either promote
/// to [`Action::Copy`] (safe to overwrite), drop it (an edited
/// `[[template]]` destination) or leave it alone (real conflict). Returns
/// `(narrowed_plan, idempotent_count, templates_kept)`.
fn narrow_conflicts(
    plan: &crate::copy::Plan,
    manifest: &Manifest,
    force: bool,
) -> (crate::copy::Plan, usize, usize) {
    let mut out = Vec::with_capacity(plan.actions.len());
    let mut idempotent = 0usize;
    let mut templates_kept = 0usize;
    for action in &plan.actions {
        match action {
            Action::Copy { .. } => out.push(action.clone()),
            Action::Conflict { src, dst, kind } => {
                // Gone since it was planned: `relink` removed it.
                if !dst.exists() {
                    out.push(Action::Copy {
                        src: src.clone(),
                        dst: dst.clone(),
                        kind: *kind,
                    });
                    continue;
                }
                let ours = manifest
                    .entries
                    .get(dst)
                    .is_some_and(|entry| hash_matches_recorded(dst, &entry.hash_dst));
                // A destination that already holds the source's bytes loses
                // nothing by being written, and writing it records it, so a
                // later source change deploys instead of conflicting forever.
                let safe = ours || same_content(src, dst);
                // A template seeds a per-machine file once; edits made to it
                // since are what it is for, so they survive even `force`.
                if *kind == EntryKind::Template && !safe {
                    templates_kept += 1;
                    continue;
                }
                if force {
                    out.push(Action::Copy {
                        src: src.clone(),
                        dst: dst.clone(),
                        kind: *kind,
                    });
                    continue;
                }
                if safe {
                    out.push(Action::Copy {
                        src: src.clone(),
                        dst: dst.clone(),
                        kind: *kind,
                    });
                    idempotent += 1;
                    continue;
                }
                out.push(action.clone());
            }
        }
    }
    (
        crate::copy::Plan { actions: out },
        idempotent,
        templates_kept,
    )
}

/// Open every source `narrowed` is going to copy.
fn check_sources(narrowed: &Plan) -> Result<(), ExecError> {
    for action in &narrowed.actions {
        let Action::Copy { src, dst, .. } = action else {
            continue;
        };
        let opened = File::open(src).and_then(|f| f.metadata()).and_then(|meta| {
            if meta.is_file() {
                Ok(())
            } else {
                Err(io::Error::new(io::ErrorKind::InvalidInput, "not a file"))
            }
        });
        match opened {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Err(ExecError::SourceMissing(src.clone()));
            }
            Err(source) => {
                return Err(ExecError::Io {
                    src: src.clone(),
                    dst: dst.clone(),
                    source,
                });
            }
        }
    }
    Ok(())
}

/// What [`prune`] did with each entry it forgot.
#[derive(Debug, Default)]
struct Pruned {
    removed: usize,
    kept: usize,
    missing: usize,
}

/// Forget every manifest entry whose destination `plan` no longer
/// produces. A destination still holding what krypt last wrote is deleted,
/// as `unlink` would; one edited since is left on disk. With `dry_run`,
/// only counts.
fn prune(
    plan: &crate::copy::Plan,
    manifest: &mut Manifest,
    dry_run: bool,
) -> Result<Pruned, DeployError> {
    let planned: HashSet<&Path> = plan.actions.iter().map(Action::dst).collect();
    let stale: Vec<_> = manifest
        .entries
        .values()
        .filter(|e| !planned.contains(e.dst.as_path()))
        .map(entry_drift)
        .collect();

    let mut pruned = Pruned::default();
    for d in stale {
        match d.status {
            DriftStatus::Clean => {
                if !dry_run {
                    fs::remove_file(&d.dst)?;
                }
                pruned.removed += 1;
            }
            DriftStatus::Drifted => pruned.kept += 1,
            DriftStatus::DstMissing => pruned.missing += 1,
        }
        if !dry_run {
            manifest.forget(&d.dst);
        }
    }
    Ok(pruned)
}

fn hash_matches_recorded(dst: &Path, recorded: &str) -> bool {
    match hash_file(dst) {
        Ok(actual) => actual == recorded,
        Err(_) => false,
    }
}

/// Whether `dst` already holds exactly the bytes of `src`.
fn same_content(src: &Path, dst: &Path) -> bool {
    match (hash_file(src), hash_file(dst)) {
        (Ok(s), Ok(d)) => s == d,
        _ => false,
    }
}

fn load_config(config_path: &Path) -> Result<(Config, PathBuf), DeployError> {
    let cfg = crate::include::load_with_includes(config_path).map_err(|e| match e {
        crate::include::IncludeError::Config(c) => DeployError::Config(c),
        other => DeployError::Include(other.to_string()),
    })?;
    let repo_root = config_path
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    Ok((cfg, repo_root))
}

/// The resolver `link` uses: the host platform unless `platform` overrides
/// it, with the config's `[paths]` overrides applied.
pub fn build_resolver(platform: Option<Platform>, cfg: &Config) -> Resolver {
    let r = match platform {
        Some(p) => Resolver::for_platform(p),
        None => Resolver::new(),
    };
    let overrides: BTreeMap<String, String> = cfg.paths.clone().into_iter().collect();
    r.with_overrides(overrides)
}

fn now_unix() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// (Suppress dead-code lint on `Report` — used through `execute_plan`.)
#[allow(dead_code)]
fn _ensure_report_in_scope(_: Report) {}

// ─── Tests ──────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    /// Build a tiny synthetic repo + return its `.krypt.toml` path.
    fn synth_repo(root: &Path, files: &[(&str, &[u8])]) -> PathBuf {
        for (rel, bytes) in files {
            let p = root.join(rel);
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(p, bytes).unwrap();
        }
        root.join(".krypt.toml")
    }

    /// Return the path as a forward-slash string safe to embed in a TOML
    /// basic string. On Windows, `Path::display` emits backslashes which
    /// TOML treats as escape sequences and rejects.
    fn toml_path(p: &Path) -> String {
        p.to_string_lossy().replace('\\', "/")
    }

    fn opts(cfg: PathBuf, manifest: PathBuf, force: bool) -> DeployOpts {
        DeployOpts {
            config_path: cfg,
            manifest_path: manifest,
            platform: Some(Platform::Linux),
            dry_run: false,
            force,
        }
    }

    #[test]
    fn link_writes_files_and_manifest() {
        let repo = tempdir().unwrap();
        let home = tempdir().unwrap();
        let state = tempdir().unwrap();

        let cfg_text = format!(
            r#"
[paths]
HOME = "{home}"

[[link]]
src = "gitconfig"
dst = "${{HOME}}/.gitconfig"
"#,
            home = toml_path(home.path())
        );
        let cfg_path = synth_repo(repo.path(), &[("gitconfig", b"[user]\n")]);
        fs::write(&cfg_path, cfg_text).unwrap();

        let manifest_path = state.path().join("manifest.json");
        let r = link(&opts(cfg_path, manifest_path.clone(), false)).unwrap();
        assert_eq!(r.written, 1);
        assert!(home.path().join(".gitconfig").exists());

        let m = Manifest::load(&manifest_path).unwrap().unwrap();
        assert_eq!(m.entries.len(), 1);
        let entry = &m.entries[&home.path().join(".gitconfig")];
        assert_eq!(entry.src, PathBuf::from("gitconfig"));
        assert!(entry.hash_dst.starts_with("sha256:"));
    }

    #[test]
    fn link_idempotent_when_manifest_agrees() {
        let repo = tempdir().unwrap();
        let home = tempdir().unwrap();
        let state = tempdir().unwrap();

        let cfg_text = format!(
            r#"
[paths]
HOME = "{home}"

[[link]]
src = "a"
dst = "${{HOME}}/a"
"#,
            home = toml_path(home.path())
        );
        let cfg_path = synth_repo(repo.path(), &[("a", b"v1")]);
        fs::write(&cfg_path, cfg_text).unwrap();
        let manifest_path = state.path().join("manifest.json");

        link(&opts(cfg_path.clone(), manifest_path.clone(), false)).unwrap();
        let r = link(&opts(cfg_path, manifest_path, false)).unwrap();
        // Plan sees dst exists → Conflict. Manifest matches → narrowed to
        // Copy and silently rewritten.
        assert_eq!(r.idempotent_rewrites, 1);
        assert_eq!(r.conflicts_skipped, 0);
        assert_eq!(r.written, 1);
    }

    #[test]
    fn link_untracked_conflict_skipped_without_force() {
        let repo = tempdir().unwrap();
        let home = tempdir().unwrap();
        let state = tempdir().unwrap();

        // Pre-existing file at dst, NOT in our manifest.
        fs::write(home.path().join("a"), b"user wrote this").unwrap();

        let cfg_text = format!(
            r#"
[paths]
HOME = "{home}"

[[link]]
src = "a"
dst = "${{HOME}}/a"
"#,
            home = toml_path(home.path())
        );
        let cfg_path = synth_repo(repo.path(), &[("a", b"repo wrote this")]);
        fs::write(&cfg_path, cfg_text).unwrap();

        let manifest_path = state.path().join("manifest.json");
        let r = link(&opts(cfg_path.clone(), manifest_path.clone(), false)).unwrap();
        assert_eq!(r.conflicts_skipped, 1);
        assert_eq!(r.written, 0);
        assert_eq!(fs::read(home.path().join("a")).unwrap(), b"user wrote this");

        // With force, it overwrites.
        let r = link(&opts(cfg_path, manifest_path, true)).unwrap();
        assert_eq!(r.written, 1);
        assert_eq!(fs::read(home.path().join("a")).unwrap(), b"repo wrote this");
    }

    #[test]
    fn link_untracked_dst_equal_to_src_is_written_and_recorded() {
        let repo = tempdir().unwrap();
        let home = tempdir().unwrap();
        let state = tempdir().unwrap();

        // Pre-existing file at dst, NOT in our manifest, but already
        // holding exactly what the repo would write.
        fs::write(home.path().join("a"), b"same bytes").unwrap();

        let cfg_text = format!(
            r#"
[paths]
HOME = "{home}"

[[link]]
src = "a"
dst = "${{HOME}}/a"
"#,
            home = toml_path(home.path())
        );
        let cfg_path = synth_repo(repo.path(), &[("a", b"same bytes")]);
        fs::write(&cfg_path, cfg_text).unwrap();

        let manifest_path = state.path().join("manifest.json");
        let r = link(&opts(cfg_path.clone(), manifest_path.clone(), false)).unwrap();
        assert_eq!(r.conflicts_skipped, 0);
        assert_eq!(r.idempotent_rewrites, 1);
        assert_eq!(r.written, 1);
        let m = Manifest::load(&manifest_path).unwrap().unwrap();
        assert!(m.entries.contains_key(&home.path().join("a")));

        // Now recorded, so the next source change deploys.
        fs::write(repo.path().join("a"), b"v2").unwrap();
        let r = link(&opts(cfg_path, manifest_path, false)).unwrap();
        assert_eq!(r.conflicts_skipped, 0);
        assert_eq!(fs::read(home.path().join("a")).unwrap(), b"v2");
    }

    #[test]
    fn link_drifted_dst_equal_to_src_is_rerecorded() {
        let repo = tempdir().unwrap();
        let home = tempdir().unwrap();
        let state = tempdir().unwrap();

        let cfg_text = format!(
            r#"
[paths]
HOME = "{home}"

[[link]]
src = "a"
dst = "${{HOME}}/a"
"#,
            home = toml_path(home.path())
        );
        let cfg_path = synth_repo(repo.path(), &[("a", b"v1")]);
        fs::write(&cfg_path, cfg_text).unwrap();
        let manifest_path = state.path().join("manifest.json");
        link(&opts(cfg_path.clone(), manifest_path.clone(), false)).unwrap();

        // The source moves on and something other than krypt writes the
        // new bytes into dst first, so dst no longer matches the
        // recorded hash but does match the source.
        fs::write(repo.path().join("a"), b"v2").unwrap();
        fs::write(home.path().join("a"), b"v2").unwrap();

        let r = link(&opts(cfg_path, manifest_path.clone(), false)).unwrap();
        assert_eq!(r.conflicts_skipped, 0);
        assert_eq!(r.written, 1);
        let m = Manifest::load(&manifest_path).unwrap().unwrap();
        let entry = &m.entries[&home.path().join("a")];
        assert_eq!(entry.hash_dst, hash_file(&home.path().join("a")).unwrap());
    }

    #[test]
    fn relink_keeps_edited_template_even_with_force() {
        let repo = tempdir().unwrap();
        let home = tempdir().unwrap();
        let state = tempdir().unwrap();

        let cfg_text = format!(
            r#"
[paths]
HOME = "{home}"

[[template]]
src = "local.template"
dst = "${{HOME}}/local.conf"
prompts = []
"#,
            home = toml_path(home.path())
        );
        let cfg_path = synth_repo(repo.path(), &[("local.template", b"name = {{name}}\n")]);
        fs::write(&cfg_path, cfg_text).unwrap();
        let manifest_path = state.path().join("manifest.json");
        let dst = home.path().join("local.conf");

        // Seeded by krypt, so recorded in the manifest, then filled in.
        link(&opts(cfg_path.clone(), manifest_path.clone(), false)).unwrap();
        fs::write(&dst, b"name = me\n").unwrap();

        for force in [false, true] {
            let (u, l) = relink(&opts(cfg_path.clone(), manifest_path.clone(), force)).unwrap();
            assert_eq!(u.templates_kept, 1, "force = {force}");
            assert_eq!(u.drift_skipped, 0, "force = {force}");
            assert_eq!(u.removed, 0, "force = {force}");
            assert_eq!(l.templates_kept, 1, "force = {force}");
            assert_eq!(fs::read(&dst).unwrap(), b"name = me\n", "force = {force}");
            let m = Manifest::load(&manifest_path).unwrap().unwrap();
            assert!(
                m.entries.contains_key(&dst),
                "force = {force}: still recorded"
            );
        }
    }

    #[test]
    fn link_keeps_edited_template_even_with_force() {
        let repo = tempdir().unwrap();
        let home = tempdir().unwrap();
        let state = tempdir().unwrap();

        let cfg_text = format!(
            r#"
[paths]
HOME = "{home}"

[[template]]
src = "local.template"
dst = "${{HOME}}/local.conf"
prompts = []
"#,
            home = toml_path(home.path())
        );
        let cfg_path = synth_repo(repo.path(), &[("local.template", b"name = {{name}}\n")]);
        fs::write(&cfg_path, cfg_text).unwrap();
        let manifest_path = state.path().join("manifest.json");
        let dst = home.path().join("local.conf");

        // Seeded once, and while unedited it follows the template.
        link(&opts(cfg_path.clone(), manifest_path.clone(), false)).unwrap();
        fs::write(
            repo.path().join("local.template"),
            b"name = {{name}}\nv = 2\n",
        )
        .unwrap();
        let r = link(&opts(cfg_path.clone(), manifest_path.clone(), false)).unwrap();
        assert_eq!(r.templates_kept, 0);
        assert_eq!(fs::read(&dst).unwrap(), b"name = {{name}}\nv = 2\n");

        // Edited on the machine, it is kept: not a conflict, not overwritten.
        fs::write(&dst, b"name = me\n").unwrap();
        for force in [false, true] {
            let r = link(&opts(cfg_path.clone(), manifest_path.clone(), force)).unwrap();
            assert_eq!(r.templates_kept, 1, "force = {force}");
            assert_eq!(r.conflicts_skipped, 0, "force = {force}");
            assert_eq!(r.written, 0, "force = {force}");
            assert_eq!(fs::read(&dst).unwrap(), b"name = me\n", "force = {force}");
        }
        let m = Manifest::load(&manifest_path).unwrap().unwrap();
        assert!(
            m.entries.contains_key(&dst),
            "a kept template is not pruned"
        );
    }

    #[test]
    fn link_prunes_entries_the_config_dropped() {
        let repo = tempdir().unwrap();
        let home = tempdir().unwrap();
        let state = tempdir().unwrap();

        let entry =
            |name: &str| format!("[[link]]\nsrc = \"{name}\"\ndst = \"${{HOME}}/{name}\"\n");
        let header = format!("[paths]\nHOME = \"{}\"\n\n", toml_path(home.path()));
        let cfg_path = synth_repo(
            repo.path(),
            &[
                ("keep", b"k"),
                ("clean", b"c"),
                ("edited", b"e"),
                ("gone", b"g"),
            ],
        );
        let all = ["keep", "clean", "edited", "gone"].map(entry).concat();
        fs::write(&cfg_path, format!("{header}{all}")).unwrap();
        let manifest_path = state.path().join("manifest.json");
        // Host platform: pruning is skipped under a `--platform` override.
        let dopts = DeployOpts {
            platform: None,
            ..opts(cfg_path.clone(), manifest_path.clone(), false)
        };
        link(&dopts).unwrap();

        fs::write(home.path().join("edited"), b"USER EDITED").unwrap();
        fs::remove_file(home.path().join("gone")).unwrap();
        fs::write(&cfg_path, format!("{header}{}", entry("keep"))).unwrap();

        let r = link(&DeployOpts {
            dry_run: true,
            ..dopts.clone()
        })
        .unwrap();
        assert_eq!(
            (r.pruned_removed, r.pruned_kept, r.pruned_missing),
            (1, 1, 1)
        );
        assert!(
            home.path().join("clean").exists(),
            "dry run deletes nothing"
        );

        let r = link(&dopts).unwrap();
        assert_eq!(
            (r.pruned_removed, r.pruned_kept, r.pruned_missing),
            (1, 1, 1)
        );
        assert!(
            !home.path().join("clean").exists(),
            "unchanged copy deleted"
        );
        assert_eq!(
            fs::read(home.path().join("edited")).unwrap(),
            b"USER EDITED"
        );
        assert!(home.path().join("keep").exists());

        let m = Manifest::load(&manifest_path).unwrap().unwrap();
        let tracked: Vec<_> = m.entries.keys().cloned().collect();
        assert_eq!(tracked, vec![home.path().join("keep")]);

        // Nothing left to prune on the next run.
        let r = link(&dopts).unwrap();
        assert_eq!(
            (r.pruned_removed, r.pruned_kept, r.pruned_missing),
            (0, 0, 0)
        );
    }

    #[test]
    fn link_does_not_prune_for_another_platform() {
        let repo = tempdir().unwrap();
        let home = tempdir().unwrap();
        let state = tempdir().unwrap();

        let (host, other) = match Platform::current() {
            Platform::Linux => ("linux", Platform::Macos),
            Platform::Macos => ("macos", Platform::Linux),
            Platform::Windows => ("windows", Platform::Linux),
        };
        let cfg_text = format!(
            r#"
[paths]
HOME = "{home}"

[[link]]
src = "a"
dst = "${{HOME}}/a"
platform = "{host}"
"#,
            home = toml_path(home.path())
        );
        let cfg_path = synth_repo(repo.path(), &[("a", b"a1")]);
        fs::write(&cfg_path, cfg_text).unwrap();
        let manifest_path = state.path().join("manifest.json");
        let host_opts = DeployOpts {
            platform: None,
            ..opts(cfg_path, manifest_path.clone(), false)
        };
        link(&host_opts).unwrap();

        // The other platform's plan leaves the host-only entry out, which
        // must not read as "the config dropped it".
        let r = link(&DeployOpts {
            platform: Some(other),
            ..host_opts
        })
        .unwrap();
        assert_eq!(r.written, 0);
        assert_eq!(
            (r.pruned_removed, r.pruned_kept, r.pruned_missing),
            (0, 0, 0)
        );
        assert!(home.path().join("a").exists());
        let m = Manifest::load(&manifest_path).unwrap().unwrap();
        assert_eq!(m.entries.len(), 1);
    }

    #[test]
    fn unlink_removes_clean_entries_only() {
        let repo = tempdir().unwrap();
        let home = tempdir().unwrap();
        let state = tempdir().unwrap();

        let cfg_text = format!(
            r#"
[paths]
HOME = "{home}"

[[link]]
src = "a"
dst = "${{HOME}}/a"

[[link]]
src = "b"
dst = "${{HOME}}/b"
"#,
            home = toml_path(home.path())
        );
        let cfg_path = synth_repo(repo.path(), &[("a", b"a1"), ("b", b"b1")]);
        fs::write(&cfg_path, cfg_text).unwrap();
        let manifest_path = state.path().join("manifest.json");

        link(&opts(cfg_path, manifest_path.clone(), false)).unwrap();

        // User modifies one deployed file.
        fs::write(home.path().join("b"), b"USER EDITED").unwrap();

        let r = unlink(&DeployOpts {
            config_path: PathBuf::new(),
            manifest_path: manifest_path.clone(),
            platform: Some(Platform::Linux),
            dry_run: false,
            force: false,
        })
        .unwrap();
        assert_eq!(r.removed, 1);
        assert_eq!(r.drift_skipped, 1);
        assert!(!home.path().join("a").exists());
        assert!(home.path().join("b").exists(), "drifted file kept");

        let m = Manifest::load(&manifest_path).unwrap().unwrap();
        assert_eq!(m.entries.len(), 1, "drifted entry still tracked");
    }

    #[test]
    fn unlink_force_removes_drifted() {
        let repo = tempdir().unwrap();
        let home = tempdir().unwrap();
        let state = tempdir().unwrap();

        let cfg_text = format!(
            r#"
[paths]
HOME = "{home}"

[[link]]
src = "a"
dst = "${{HOME}}/a"
"#,
            home = toml_path(home.path())
        );
        let cfg_path = synth_repo(repo.path(), &[("a", b"a1")]);
        fs::write(&cfg_path, cfg_text).unwrap();
        let manifest_path = state.path().join("manifest.json");

        link(&opts(cfg_path, manifest_path.clone(), false)).unwrap();
        fs::write(home.path().join("a"), b"DRIFT").unwrap();

        let r = unlink(&DeployOpts {
            config_path: PathBuf::new(),
            manifest_path: manifest_path.clone(),
            platform: Some(Platform::Linux),
            dry_run: false,
            force: true,
        })
        .unwrap();
        assert_eq!(r.removed, 1);
        assert!(!home.path().join("a").exists());
    }

    #[test]
    fn link_unlink_link_round_trips() {
        let repo = tempdir().unwrap();
        let home = tempdir().unwrap();
        let state = tempdir().unwrap();

        let cfg_text = format!(
            r#"
[paths]
HOME = "{home}"

[[link]]
src = "x"
dst = "${{HOME}}/x"

[[link]]
src = "y/y"
dst = "${{HOME}}/.config/y/y"
"#,
            home = toml_path(home.path())
        );
        let cfg_path = synth_repo(repo.path(), &[("x", b"X"), ("y/y", b"Y")]);
        fs::write(&cfg_path, cfg_text).unwrap();
        let manifest_path = state.path().join("manifest.json");

        let dopts = opts(cfg_path, manifest_path.clone(), false);

        // First link.
        link(&dopts).unwrap();
        let snapshot_x = fs::read(home.path().join("x")).unwrap();
        let snapshot_y = fs::read(home.path().join(".config/y/y")).unwrap();
        let snapshot_manifest =
            serde_json::to_string(&Manifest::load(&manifest_path).unwrap()).unwrap();

        // Unlink.
        unlink(&dopts).unwrap();
        assert!(!home.path().join("x").exists());
        assert!(!home.path().join(".config/y/y").exists());
        let m = Manifest::load(&manifest_path).unwrap().unwrap();
        assert_eq!(m.entries.len(), 0);

        // Re-link. State must match.
        link(&dopts).unwrap();
        assert_eq!(fs::read(home.path().join("x")).unwrap(), snapshot_x);
        assert_eq!(
            fs::read(home.path().join(".config/y/y")).unwrap(),
            snapshot_y
        );

        let after = serde_json::to_string(&Manifest::load(&manifest_path).unwrap()).unwrap();
        // Timestamps will differ but entries set must match.
        let snap_m: Manifest = serde_json::from_str(&snapshot_manifest).unwrap();
        let after_m: Manifest = serde_json::from_str(&after).unwrap();
        assert_eq!(snap_m.entries.len(), after_m.entries.len());
        for (k, snap_entry) in &snap_m.entries {
            let after_entry = &after_m.entries[k];
            assert_eq!(snap_entry.src, after_entry.src);
            assert_eq!(snap_entry.hash_src, after_entry.hash_src);
            assert_eq!(snap_entry.hash_dst, after_entry.hash_dst);
            assert_eq!(snap_entry.kind, after_entry.kind);
        }
    }

    #[test]
    fn relink_runs_unlink_then_link() {
        let repo = tempdir().unwrap();
        let home = tempdir().unwrap();
        let state = tempdir().unwrap();

        let cfg_text = format!(
            r#"
[paths]
HOME = "{home}"

[[link]]
src = "a"
dst = "${{HOME}}/a"
"#,
            home = toml_path(home.path())
        );
        let cfg_path = synth_repo(repo.path(), &[("a", b"v1")]);
        fs::write(&cfg_path, cfg_text).unwrap();
        let manifest_path = state.path().join("manifest.json");

        let dopts = opts(cfg_path, manifest_path, false);
        link(&dopts).unwrap();
        let (u, l) = relink(&dopts).unwrap();
        assert_eq!(u.removed, 1);
        assert_eq!(l.written, 1);
        assert!(home.path().join("a").exists());
    }

    #[test]
    fn relink_removes_nothing_when_the_config_or_a_source_is_broken() {
        let repo = tempdir().unwrap();
        let home = tempdir().unwrap();
        let state = tempdir().unwrap();

        let header = format!("[paths]\nHOME = \"{}\"\n\n", toml_path(home.path()));
        let entry =
            |name: &str| format!("[[link]]\nsrc = \"{name}\"\ndst = \"${{HOME}}/{name}\"\n");
        let cfg_path = synth_repo(repo.path(), &[("a", b"a1"), ("b", b"b1")]);
        let good = format!("{header}{}{}", entry("a"), entry("b"));
        fs::write(&cfg_path, &good).unwrap();
        let manifest_path = state.path().join("manifest.json");
        let dopts = opts(cfg_path.clone(), manifest_path.clone(), true);
        link(&dopts).unwrap();
        fs::write(home.path().join("b"), b"edited").unwrap();

        let intact = |what: &str| {
            assert_eq!(fs::read(home.path().join("a")).unwrap(), b"a1", "{what}");
            assert_eq!(
                fs::read(home.path().join("b")).unwrap(),
                b"edited",
                "{what}"
            );
            let m = Manifest::load(&manifest_path).unwrap().unwrap();
            assert_eq!(m.entries.len(), 2, "{what}");
        };

        fs::write(&cfg_path, "this is not toml [").unwrap();
        assert!(matches!(relink(&dopts), Err(DeployError::Config(_))));
        intact("syntax error");

        fs::write(&cfg_path, &good).unwrap();
        fs::remove_file(repo.path().join("b")).unwrap();
        assert!(matches!(
            relink(&dopts),
            Err(DeployError::Exec(ExecError::SourceMissing(_)))
        ));
        intact("missing source");

        fs::remove_file(&cfg_path).unwrap();
        assert!(relink(&dopts).is_err());
        intact("no config");
    }

    #[test]
    fn dry_run_writes_nothing() {
        let repo = tempdir().unwrap();
        let home = tempdir().unwrap();
        let state = tempdir().unwrap();

        let cfg_text = format!(
            r#"
[paths]
HOME = "{home}"

[[link]]
src = "a"
dst = "${{HOME}}/a"
"#,
            home = toml_path(home.path())
        );
        let cfg_path = synth_repo(repo.path(), &[("a", b"v1")]);
        fs::write(&cfg_path, cfg_text).unwrap();
        let manifest_path = state.path().join("manifest.json");

        let r = link(&DeployOpts {
            config_path: cfg_path,
            manifest_path: manifest_path.clone(),
            platform: Some(Platform::Linux),
            dry_run: true,
            force: false,
        })
        .unwrap();
        assert_eq!(r.written, 1);
        assert!(!home.path().join("a").exists());
        assert!(!manifest_path.exists());
    }
}
