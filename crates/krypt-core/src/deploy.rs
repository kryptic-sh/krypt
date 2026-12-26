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
//!    since the plan then describes another machine. Held (nothing is deleted
//!    or forgotten, with a warning) while that may not be safe: the manifest
//!    records another repo that is still there, or none at all, an `include`
//!    matches no file, or a `src_glob` that deployed files came from matches
//!    none. When the recorded repo is gone, its records prove nothing: what
//!    the plan lacks is forgotten and left on disk, and the rest is
//!    overwritten only if it already holds the source's content.
//! 9. Update the manifest with what was written, save atomically. A run that
//!    is held for another repo, or under another `platform`, keeps the
//!    recorded one, and records what it wrote from elsewhere with an absolute
//!    source. `krypt update` takes the manifest over for the configured repo,
//!    holding that one run.
//!
//! `unlink` is the inverse: iterate the manifest, hash each `dst`,
//! delete only entries that still match the recorded hash (i.e.
//! haven't drifted). With `force`, delete regardless of drift, except
//! an edited `[[template]]` destination, which `unlink` keeps (and keeps
//! recorded) just as `link` does.
//!
//! `relink` = unlink + link, except that everything `link` needs (config,
//! plan, sources) is loaded and checked before `unlink` removes anything.
//! It removes only what `link` will write again and, when the prune runs, what
//! that would prune.
//!
//! A file `adopt` imported that no deploy has written since
//! ([`ManifestEntry::is_never_deployed`]) is never removed by any of the three,
//! and is overwritten only with `force` or with the content it already has.
//!
//! What any of them may do with a recorded file depends on whose it is, which
//! `Owner` decides: in particular a repo's own source, reached through a linked
//! directory, is never removed.

use std::collections::{
    BTreeMap,
    HashSet,
};
use std::fs::{
    self,
    File,
};
use std::io;
use std::path::{
    Component,
    Path,
    PathBuf,
};

use thiserror::Error;

use crate::config::{
    CONFIG_FILE,
    Config,
    ConfigError,
};
use crate::copy::{
    Action,
    EntryKind,
    ExecError,
    ExecOpts,
    Plan,
    PlanError,
    Report,
    execute as execute_plan,
    plan,
    same_file,
};
use crate::include::load_noting_unmatched;
use crate::manifest::{
    DriftStatus,
    Manifest,
    ManifestEntry,
    ManifestError,
    detect_drift,
    entry_drift,
    hash_file,
};
use crate::paths::{
    Platform,
    Resolver,
};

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
    /// resolution. [`unlink`] does not read it.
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
    /// Destinations the config no longer produces, left on disk: edited
    /// since krypt wrote them, or deployed from a repo that is gone, which
    /// krypt then stops tracking, or held (see the module docs), which it
    /// goes on tracking.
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
///
/// A write that fails stops the deploy: what was written before it is
/// recorded, nothing is pruned, and a manifest that records files goes on
/// naming the repo it named. A file that cannot be pruned stops it too, after
/// the records are saved.
pub fn link(opts: &DeployOpts) -> Result<LinkReport, DeployError> {
    deploy(opts, prepare(opts, None)?)
}

/// [`link`] for `krypt update`, whose `repo` is the configured one: deploying
/// from it takes the manifest over from another repo that is still there.
pub(crate) fn link_for_update(opts: &DeployOpts, repo: &Path) -> Result<LinkReport, DeployError> {
    deploy(opts, prepare(opts, Some(repo))?)
}

/// What a deploy does with the destinations its plan no longer produces.
#[derive(Clone, Copy, PartialEq)]
enum Pruning {
    /// Delete them.
    Delete,
    /// Forget them and leave them on disk: the repo they came from is gone, so
    /// they may be the only copies.
    Forget,
    /// Delete and forget nothing.
    Hold,
}

/// What a deploy works from, gathered before it touches any file.
struct Prepared {
    repo_root: PathBuf,
    /// `repo_root` made absolute, for the manifest to record.
    recorded_root: PathBuf,
    raw_plan: Plan,
    manifest: Manifest,
    pruning: Pruning,
    /// The manifest goes on naming the repo it names.
    keep_path: bool,
    /// Destinations whose record does not make them krypt's to overwrite.
    not_ours: HashSet<PathBuf>,
}

fn prepare(opts: &DeployOpts, updating: Option<&Path>) -> Result<Prepared, DeployError> {
    let (cfg, repo_root, unmatched) = load_config(&opts.config_path)?;
    let resolver = build_resolver(opts.platform, &cfg);

    let raw_plan = plan(&cfg, &repo_root, &resolver)?;
    let recorded_root = absolute_root(&repo_root)?;
    let mut manifest = Manifest::load(&opts.manifest_path)?
        .unwrap_or_else(|| Manifest::new(recorded_root.clone()));
    follow_renames(&raw_plan, &mut manifest);

    let host = opts.platform.is_none_or(|p| p == Platform::current());
    let decided = recorded_elsewhere(&raw_plan, &manifest, &recorded_root, updating, host);
    let (pruning, foreign) = match decided {
        Some(decided) => decided,
        None => match missing_from_plan(
            &cfg,
            &resolver,
            &repo_root,
            &recorded_root,
            &unmatched,
            &raw_plan,
            &manifest,
        ) {
            Some(why) => {
                tracing::warn!("deleting nothing: {why}");
                (Pruning::Hold, false)
            }
            None => (Pruning::Delete, false),
        },
    };

    // Another repo's manifest stays its own, and a `--platform` run, which
    // prunes nothing, leaves the path for a later run to decide on.
    let keep_path = foreign || !host;
    // A file whose record a deploy from here cannot go by is a conflict unless
    // it already has the content.
    let not_ours: HashSet<PathBuf> = manifest
        .entries
        .values()
        .filter(|e| !may_write(&manifest, e, &recorded_root))
        .map(|e| e.dst.clone())
        .collect();

    Ok(Prepared {
        repo_root,
        recorded_root,
        raw_plan,
        manifest,
        pruning,
        keep_path,
        not_ours,
    })
}

/// The part of [`link`] that writes: execute, prune, record.
fn deploy(opts: &DeployOpts, prepared: Prepared) -> Result<LinkReport, DeployError> {
    let Prepared {
        repo_root,
        recorded_root,
        raw_plan,
        mut manifest,
        pruning,
        keep_path,
        not_ours,
    } = prepared;
    let (narrowed, idempotent, templates_kept) =
        narrow_conflicts(&raw_plan, &manifest, &not_ours, opts.force);

    let exec = ExecOpts {
        dry_run: opts.dry_run,
        // narrow_conflicts already promoted everything we want to
        // overwrite into Copy; anything still Conflict here is a
        // real, unresolved conflict — leave it skipped.
        overwrite_conflicts: false,
    };
    // One action at a time, so that what was written before a failure is
    // known, and recorded.
    let mut written = Vec::new();
    let mut failed = None;
    for action in &narrowed.actions {
        let one = Plan {
            actions: vec![action.clone()],
        };
        match execute_plan(&one, exec) {
            Ok(report) => written.extend(report.written),
            Err(e) => {
                failed = Some(DeployError::from(e));
                break;
            }
        }
    }

    // Stopped halfway, the manifest goes on naming the repo it names: the
    // files not reached are still from there. With none on record there are
    // none, and what was written is this repo's.
    let keep_path = keep_path || (failed.is_some() && !manifest.entries.is_empty());
    // Taking the manifest over, what it cannot go by is dropped: the new path
    // would vouch for it.
    let taking_over = !keep_path && !deployed_from(&manifest, &recorded_root);
    if !keep_path {
        manifest.repo_path.clone_from(&recorded_root);
    }
    // A relative source is read against the recorded repo.
    let absolute_src = !deployed_from(&manifest, &recorded_root);

    let mut conflicts_skipped = 0usize;
    for a in &narrowed.actions {
        if let Action::Conflict { dst, .. } = a {
            conflicts_skipped += 1;
            let entry = manifest.entries.get(dst);
            match entry.map(|e| owner(&manifest, e, Some(&recorded_root))) {
                Some(Owner::User) => tracing::warn!(
                    "keeping {}: adopted, never deployed, and not the same as its source. Run \
                     `krypt link --force` to overwrite it with the repo's version",
                    dst.display()
                ),
                Some(Owner::Repo) => tracing::warn!(
                    "keeping {}: it is a repo's own file, reached through a link, and \
                     `--force` would change that repo",
                    dst.display()
                ),
                _ => {}
            }
        }
    }

    let mut pruned = Pruned::default();
    // Nothing is pruned on a run that stopped halfway.
    if failed.is_none() && opts.platform.is_none_or(|p| p == Platform::current()) {
        if pruning == Pruning::Hold {
            pruned.kept = prunable(&raw_plan, &manifest, &recorded_root).count();
        } else {
            let delete = pruning == Pruning::Delete;
            match prune(
                &raw_plan,
                &mut manifest,
                &recorded_root,
                delete,
                opts.dry_run,
            ) {
                Ok(done) => pruned = done,
                // What was written is still to be recorded.
                Err(e) => failed = Some(e),
            }
        }
    }

    if !opts.dry_run {
        // What is written again is recorded again below.
        if taking_over {
            for dst in &not_ours {
                manifest.forget(dst);
            }
        }
        for w in &written {
            if let (Some(hash_src), Some(hash_dst)) = (&w.hash_src, &w.hash_dst) {
                let src_rel = w
                    .src
                    .strip_prefix(&repo_root)
                    .map(|p| p.to_path_buf())
                    .unwrap_or_else(|_| w.src.clone());
                // Where the recorded repo has these very bytes, the record
                // stays its own, and goes on following it.
                let relative = !absolute_src
                    || recorded_repo(&manifest)
                        .is_some_and(|repo| same_content(&repo.join(&src_rel), &w.src));
                let src = if relative {
                    src_rel
                } else {
                    recorded_root.join(src_rel)
                };
                let entry = ManifestEntry {
                    src,
                    dst: w.dst.clone(),
                    kind: w.kind,
                    hash_src: hash_src.clone(),
                    hash_dst: hash_dst.clone(),
                    deployed_at: now_unix(),
                };
                // The manifest stays another repo's. An absolute source for a
                // repo's own file, this run's source often, would only ever
                // stop the recorded repo's deploys from writing it.
                if !relative && owner(&manifest, &entry, Some(&recorded_root)) == Owner::Repo {
                    continue;
                }
                manifest.record(entry);
            }
        }
        match manifest.save(&opts.manifest_path) {
            Ok(()) => {}
            // The first error is the one to return; say this one too.
            Err(e) if failed.is_some() => {
                tracing::warn!("what was written could not be recorded: {e}");
            }
            Err(e) => return Err(e.into()),
        }
    }
    if let Some(e) = failed {
        return Err(e);
    }

    Ok(LinkReport {
        written: written.len(),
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

    // No root: `unlink` reads no config, so only the manifest says which repo
    // the files came from.
    let report = unlink_entries(&mut manifest, opts, None, |_| true)?;
    if !opts.dry_run {
        manifest.save(&opts.manifest_path)?;
    }
    Ok(report)
}

/// Remove the destinations `manifest` records that `only` accepts, and forget
/// them. `root` is the repo the command works from, if it has one. The caller
/// saves the manifest.
fn unlink_entries(
    manifest: &mut Manifest,
    opts: &DeployOpts,
    root: Option<&Path>,
    only: impl Fn(&Path) -> bool,
) -> Result<UnlinkReport, DeployError> {
    let mut report = UnlinkReport::default();
    let drift = detect_drift(manifest);
    let mut to_forget: Vec<PathBuf> = Vec::new();

    for d in drift {
        // An edited template is kept whatever `only` says, and counted.
        if !only(&d.dst) && !d.is_local_edit() {
            continue;
        }
        let entry = manifest.entries.get(&d.dst);
        match entry.map(|e| owner(manifest, e, root)) {
            Some(Owner::User) => {
                tracing::warn!(
                    "keeping {}: adopted, and never deployed from the repo",
                    d.dst.display()
                );
                continue;
            }
            Some(Owner::Repo) => {
                tracing::warn!(
                    "keeping {}: it is a repo's own file, reached through a link",
                    d.dst.display()
                );
                continue;
            }
            _ => {}
        }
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
/// before anything is removed. Only what will be written again is removed, and,
/// when the prune runs (see the module docs; never under another `platform` than
/// the host's), what it would prune.
///
/// # Errors
///
/// As [`link`]. An error from the config, the plan or a source leaves every
/// destination as it was.
pub fn relink(opts: &DeployOpts) -> Result<(UnlinkReport, LinkReport), DeployError> {
    let mut prepared = prepare(opts, None)?;
    let (next, ..) = narrow_conflicts(
        &prepared.raw_plan,
        &prepared.manifest,
        &prepared.not_ours,
        opts.force,
    );
    check_sources(&next)?;

    let rewritten: HashSet<&Path> = next
        .actions
        .iter()
        .filter(|a| matches!(a, Action::Copy { .. }))
        .map(Action::dst)
        .collect();
    let remove_all = prepared.pruning == Pruning::Delete
        && opts.platform.is_none_or(|p| p == Platform::current());
    // Removing what `link` will neither write again nor prune loses it: a file
    // another repo deployed, or one whose record proves nothing.
    let pruned: HashSet<PathBuf> = prunable(
        &prepared.raw_plan,
        &prepared.manifest,
        &prepared.recorded_root,
    )
    .map(|e| e.dst.clone())
    .collect();
    let left: HashSet<PathBuf> = stale(&prepared.raw_plan, &prepared.manifest)
        .map(|e| &e.dst)
        .filter(|dst| !pruned.contains(*dst))
        .chain(
            prepared
                .not_ours
                .iter()
                .filter(|dst| !rewritten.contains(dst.as_path())),
        )
        .cloned()
        .collect();
    // Planned to be written over itself: a linked directory makes it the source.
    let sources: HashSet<PathBuf> = prepared
        .raw_plan
        .actions
        .iter()
        .filter(|a| same_file(a.src(), a.dst()))
        .map(|a| a.dst().to_path_buf())
        .collect();
    let root = Some(prepared.recorded_root.as_path());
    let u = unlink_entries(&mut prepared.manifest, opts, root, |dst| {
        !sources.contains(dst) && (rewritten.contains(dst) || (remove_all && !left.contains(dst)))
    })?;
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
/// `(narrowed_plan, idempotent_count, templates_kept)`. A destination in
/// `not_ours` is overwritten only as one the manifest does not record.
fn narrow_conflicts(
    plan: &crate::copy::Plan,
    manifest: &Manifest,
    not_ours: &HashSet<PathBuf>,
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
                let ours = !not_ours.contains(dst)
                    && manifest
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

/// Whose a recorded file is, as far as its record and the disk can tell.
///
/// | Owner       | A deploy writes over it | Pruned | `unlink` removes it |
/// | ----------- | ----------------------- | ------ | ------------------- |
/// | `Krypt`     | yes                     | yes    | yes                 |
/// | `User`      | no                      | no     | no                  |
/// | `Repo`      | if this repo deployed it| no     | no                  |
/// | `Elsewhere` | yes                     | no     | yes                 |
/// | `Orphan`    | no                      | no     | yes                 |
///
/// "Yes" still needs the content the record says krypt wrote, and with the
/// recorded repo gone the first column is "no" throughout ([`may_write`]). A
/// deploy also writes over any file that already has the content. `force`
/// overrides the first column only: it prunes and unlinks nothing the table
/// keeps.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Owner {
    /// krypt's, and no repo holds this very file.
    Krypt,
    /// The user's: `adopt` recorded it and krypt never wrote it.
    User,
    /// A repo's: the file is its own source, reached through a link.
    Repo,
    /// Deployed from another checkout, which still has the source.
    Elsewhere,
    /// Deployed from another checkout that has lost the source: maybe the only
    /// copy.
    Orphan,
}

/// The [`Owner`] of `entry`'s file, for a command working from the repo at
/// `root`, or from none, as `unlink` does.
fn owner(manifest: &Manifest, entry: &ManifestEntry, root: Option<&Path>) -> Owner {
    let recorded = recorded_repo(manifest);
    let repos: Vec<&Path> = recorded.into_iter().chain(root).collect();
    if is_users_own(entry) {
        Owner::User
    } else if is_repo_file(manifest, entry, &repos) {
        Owner::Repo
    } else if entry.src.is_relative() {
        // Deployed from the recorded repo, which may be another, and have
        // lost it.
        if recorded.is_some_and(|repo| !repo.join(&entry.src).is_file())
            && root.is_none_or(|root| !deployed_from(manifest, root))
        {
            Owner::Orphan
        } else {
            Owner::Krypt
        }
    } else if root.is_some_and(|root| entry.src.starts_with(root)) {
        Owner::Krypt
    } else if entry.src.is_file() {
        Owner::Elsewhere
    } else {
        Owner::Orphan
    }
}

/// Whether a deploy from `root` may write over `entry`'s file while it holds
/// what the record says krypt wrote.
fn may_write(manifest: &Manifest, entry: &ManifestEntry, root: &Path) -> bool {
    // A repo that is gone vouches for nothing.
    if recorded_repo(manifest).is_some_and(|repo| !repo.is_dir()) {
        return false;
    }
    match owner(manifest, entry, Some(root)) {
        Owner::Krypt | Owner::Elsewhere => true,
        // This repo deployed what is there: an edit changes the hash, and a
        // deploy from the checkout the link leads into records an absolute
        // source.
        Owner::Repo => {
            deployed_from(manifest, root)
                && (entry.src.is_relative() || entry.src.starts_with(root))
        }
        Owner::User | Owner::Orphan => false,
    }
}

/// Whether `entry`'s file is a repo's own copy of its source, reached through a
/// link: removing or writing over it changes that repo. The repos are `repos`,
/// and whatever else a link leads into that holds a config krypt did not deploy
/// there.
fn is_repo_file(manifest: &Manifest, entry: &ManifestEntry, repos: &[&Path]) -> bool {
    let ManifestEntry { dst, src, .. } = entry;
    if repos.iter().any(|repo| same_file(dst, &repo.join(src))) {
        return true;
    }
    let Ok(real) = fs::canonicalize(dst) else {
        return false;
    };
    let is_at = |path: &Path, at: &Path| fs::canonicalize(path).is_ok_and(|p| p == at);
    let resolved = src
        .is_absolute()
        .then(|| fs::canonicalize(src).ok())
        .flatten();
    real.ancestors().skip(1).any(|repo| {
        let config = repo.join(CONFIG_FILE);
        // An absolute source ends in the file's path within its repo, which
        // another checkout shares. Once the source's checkout is gone, that is
        // all there is to go by; a match by chance only keeps more.
        let is_source = || {
            is_at(&repo.join(src), &real)
                || real.strip_prefix(repo).is_ok_and(|rest| {
                    src.ends_with(rest) || resolved.as_ref().is_some_and(|s| s.ends_with(rest))
                })
        };
        config.is_file()
            && is_source()
            // A directory `dst` names itself is not one a link leads into, as
            // the home directory is not when a repo deploys its config there.
            && !dst
                .ancestors()
                .skip(1)
                .any(|dir| !dir.is_symlink() && is_at(dir, repo))
            && !is_deployed(manifest, &config)
    })
}

/// Whether a deploy wrote `file`, as it does the config of a repo that deploys
/// it to the home directory: that one marks no checkout.
pub(crate) fn is_deployed(manifest: &Manifest, file: &Path) -> bool {
    manifest
        .entries
        .keys()
        .any(|deployed| deployed.file_name() == file.file_name() && same_file(deployed, file))
}

/// The manifest entries `plan` no longer produces.
fn stale<'a>(plan: &Plan, manifest: &'a Manifest) -> impl Iterator<Item = &'a ManifestEntry> {
    let planned: HashSet<PathBuf> = plan.actions.iter().map(|a| a.dst().to_path_buf()).collect();
    manifest
        .entries
        .values()
        .filter(move |e| !planned.contains(&e.dst))
}

/// Whether the file is one `adopt` recorded and krypt never wrote.
fn is_users_own(entry: &ManifestEntry) -> bool {
    entry.is_never_deployed() && entry.dst.exists()
}

/// The [`stale`] entries that may be deleted or forgotten: krypt's own.
fn prunable<'a>(
    plan: &Plan,
    manifest: &'a Manifest,
    root: &'a Path,
) -> impl Iterator<Item = &'a ManifestEntry> {
    stale(plan, manifest).filter(move |e| owner(manifest, e, Some(root)) == Owner::Krypt)
}

/// Move each record whose file `plan` now names another way to the planned
/// name. Pruning it as stale would delete the file just written.
fn follow_renames(plan: &Plan, manifest: &mut Manifest) {
    let renamed: Vec<(PathBuf, PathBuf)> = stale(plan, manifest)
        .filter_map(|entry| {
            plan.actions
                .iter()
                .map(Action::dst)
                .find(|dst| same_file(&entry.dst, dst))
                .map(|dst| (entry.dst.clone(), dst.to_path_buf()))
        })
        .collect();
    for (old, new) in renamed {
        if let Some(mut entry) = manifest.forget(&old) {
            entry.dst.clone_from(&new);
            manifest.entries.entry(new).or_insert(entry);
        }
    }
}

/// `root` as the manifest records it: absolute, since a command run inside the
/// repo finds its config by a relative path, where `root` is empty.
pub(crate) fn absolute_root(root: &Path) -> io::Result<PathBuf> {
    let root = std::path::absolute(if root.as_os_str().is_empty() {
        Path::new(".")
    } else {
        root
    })?;
    // A `..` that is kept names another directory once a link before it
    // changes, or the directory it leaves is gone.
    if root.components().any(|c| c == Component::ParentDir) {
        fs::canonicalize(root)
    } else {
        Ok(root)
    }
}

/// The repo the manifest says deployed its files, `None` when it does not say:
/// krypt 0.8.0 recorded a run from inside the repo as an empty path, and one
/// with a relative `--config` as a relative path. Read against the current
/// directory, either would name wherever the command is run from.
pub(crate) fn recorded_repo(manifest: &Manifest) -> Option<&Path> {
    Some(manifest.repo_path.as_path()).filter(|repo| repo.is_absolute())
}

/// Whether the manifest records the repo at `root`.
pub(crate) fn deployed_from(manifest: &Manifest, root: &Path) -> bool {
    recorded_repo(manifest).is_some_and(|repo| same_dir(repo, root))
}

/// Whether `a` and `b` are one directory, or spelled the same where neither can
/// be resolved.
fn same_dir(a: &Path, b: &Path) -> bool {
    let canonical = |p: &Path| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    canonical(a) == canonical(b)
}

/// What may be pruned, and whether the manifest stays another repo's, when it
/// was not written from `root`. `None` when it was, or records nothing yet.
fn recorded_elsewhere(
    plan: &Plan,
    manifest: &Manifest,
    root: &Path,
    updating: Option<&Path>,
    host: bool,
) -> Option<(Pruning, bool)> {
    if manifest.entries.is_empty() || deployed_from(manifest, root) {
        return None;
    }
    // Under another platform than the host's nothing is pruned, so there is
    // nothing to say about it.
    let anything_stale = host && prunable(plan, manifest, root).next().is_some();
    let here = root.display();
    let Some(recorded) = recorded_repo(manifest) else {
        if !anything_stale {
            return None;
        }
        tracing::warn!(
            "deleting nothing: the manifest does not say which repo deployed its files. It now \
             records {here}, and the next `krypt link` deletes what that no longer produces: if \
             another repo deployed them, run krypt from there instead"
        );
        return Some((Pruning::Hold, false));
    };
    let there = recorded.display();
    if !recorded.is_dir() {
        if host && stale(plan, manifest).next().is_some() {
            tracing::warn!(
                "the repo the files were deployed from, {there}, is gone: what {here} does not \
                 produce stays on disk, and krypt stops tracking it"
            );
        }
        return Some((Pruning::Forget, false));
    }
    if updating.is_some_and(|repo| same_dir(repo, root)) {
        tracing::warn!(
            "deleting nothing: the deployed files came from {there}, and `krypt update` deploys \
             from {here}, which the manifest records from now on. The next deploy deletes what \
             {here} no longer produces: copy, or declare in a [[link]], whatever you want to keep"
        );
        return Some((Pruning::Hold, false));
    }
    tracing::warn!(
        "deleting nothing: the deployed files came from {there}, which is still there, and this \
         is {here}. Run krypt from {there}. If this repo replaces it, run `krypt update` if it \
         is the configured one, or move {there} away and run `krypt link` again"
    );
    Some((Pruning::Hold, true))
}

/// Why nothing may be deleted, when the plan looks to be missing entries: an
/// `include` that matches no file, or a `src_glob` that matches none although
/// deployed files came from it. A renamed directory looks like this.
fn missing_from_plan(
    cfg: &Config,
    resolver: &Resolver,
    repo_root: &Path,
    recorded_root: &Path,
    unmatched: &[PathBuf],
    plan: &Plan,
    manifest: &Manifest,
) -> Option<String> {
    let stale: Vec<_> = prunable(plan, manifest, recorded_root).collect();
    if stale.is_empty() {
        return None;
    }
    if let Some(include) = unmatched.first() {
        return Some(format!(
            "`include` matches no file at {}, so whatever it declared looks removed. Restore \
             the file or drop the include; an optional one needs an empty file that matches it",
            include.display()
        ));
    }
    let options = glob::MatchOptions {
        require_literal_separator: true,
        ..glob::MatchOptions::new()
    };
    let current = resolver.platform().as_str();
    cfg.links
        .iter()
        .filter(|link| link.platform.as_ref().is_none_or(|p| p.contains(current)))
        .filter_map(|link| link.src_glob.as_deref())
        .find(|src_glob| {
            // Recorded sources carry no `./`, so the pattern must not either.
            let relative: PathBuf = Path::new(src_glob)
                .components()
                .filter(|c| !matches!(c, Component::CurDir))
                .collect();
            let Ok(pattern) = glob::Pattern::new(&relative.to_string_lossy()) else {
                return false;
            };
            let fits = |src: &Path| pattern.matches_path_with(src, options);
            let still_matches = plan
                .actions
                .iter()
                .any(|a| a.src().strip_prefix(repo_root).is_ok_and(fits));
            !still_matches
                && stale.iter().any(|e| {
                    e.kind == EntryKind::Link
                        && fits(e.src.strip_prefix(recorded_root).unwrap_or(&e.src))
                })
        })
        .map(|src_glob| {
            format!(
                "src_glob = {src_glob:?} matches no file, but deployed files came from it. If \
                 they moved, update the pattern; if they are gone for good, remove that \
                 [[link]] entry; then run `krypt link` again"
            )
        })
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

/// Forget every manifest entry [`prunable`] lists. With `delete`, a
/// destination still holding what krypt last wrote is deleted, as `unlink`
/// would; one edited since is left on disk. With `dry_run`, only counts.
fn prune(
    plan: &crate::copy::Plan,
    manifest: &mut Manifest,
    root: &Path,
    delete: bool,
    dry_run: bool,
) -> Result<Pruned, DeployError> {
    let stale: Vec<_> = prunable(plan, manifest, root).map(entry_drift).collect();

    let mut pruned = Pruned::default();
    for d in stale {
        match d.status {
            DriftStatus::Clean if delete => {
                if !dry_run {
                    fs::remove_file(&d.dst)?;
                }
                pruned.removed += 1;
            }
            DriftStatus::Clean | DriftStatus::Drifted => pruned.kept += 1,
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

/// The config, the repo root it lies in, and every `include` that matched no
/// file.
fn load_config(config_path: &Path) -> Result<(Config, PathBuf, Vec<PathBuf>), DeployError> {
    let (cfg, unmatched) = load_noting_unmatched(config_path).map_err(|e| match e {
        crate::include::IncludeError::Config(c) => DeployError::Config(c),
        other => DeployError::Include(other.to_string()),
    })?;
    let repo_root = config_path
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    Ok((cfg, repo_root, unmatched))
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
    use std::time::{
        SystemTime,
        UNIX_EPOCH,
    };
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// (Suppress dead-code lint on `Report` — used through `execute_plan`.)
#[allow(dead_code)]
fn _ensure_report_in_scope(_: Report) {}

#[cfg(all(test, unix))]
mod sequences;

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

        // One of the two platforms is not the host's, where nothing is pruned.
        for (platform, force) in [
            (Platform::Linux, false),
            (Platform::Linux, true),
            (Platform::Macos, false),
            (Platform::Macos, true),
        ] {
            let dopts = DeployOpts {
                platform: Some(platform),
                ..opts(cfg_path.clone(), manifest_path.clone(), force)
            };
            let (u, l) = relink(&dopts).unwrap();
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

    /// A repo declaring `[[link]]`s for `names`, deploying into `home`.
    fn repo_linking(repo: &Path, home: &Path, names: &[&str]) -> PathBuf {
        fs::create_dir_all(repo).unwrap();
        let mut cfg = format!("[paths]\nHOME = \"{}\"\n\n", toml_path(home));
        for name in names {
            fs::write(repo.join(name), name).unwrap();
            cfg.push_str(&format!(
                "[[link]]\nsrc = \"{name}\"\ndst = \"${{HOME}}/{name}\"\n"
            ));
        }
        let cfg_path = repo.join(".krypt.toml");
        fs::write(&cfg_path, cfg).unwrap();
        cfg_path
    }

    /// Host platform: pruning is skipped under a `--platform` override.
    fn host_opts(cfg: PathBuf, manifest: PathBuf) -> DeployOpts {
        DeployOpts {
            platform: None,
            ..opts(cfg, manifest, false)
        }
    }

    #[test]
    fn a_deploy_from_another_repo_deletes_nothing() {
        let tmp = tempdir().unwrap();
        let home = tmp.path().join("home");
        let first = tmp.path().join("first");
        let manifest_path = tmp.path().join("manifest.json");
        // A repo used through `--config`, with no `.krypt.toml` of its own.
        let first_cfg = first.join("other.toml");
        fs::rename(repo_linking(&first, &home, &["a", "b"]), &first_cfg).unwrap();
        let other_cfg = repo_linking(&tmp.path().join("other"), &home, &["a", "c"]);
        let first = host_opts(first_cfg, manifest_path.clone());
        link(&first).unwrap();

        let other = host_opts(other_cfg, manifest_path.clone());
        let r = link(&other).unwrap();
        assert_eq!((r.pruned_removed, r.pruned_kept), (0, 1));
        let (u, _) = relink(&other).unwrap();
        assert_eq!(u.removed, 2, "only what is written again");
        assert!(home.join("b").exists());
        let m = Manifest::load(&manifest_path).unwrap().unwrap();
        assert!(m.entries.contains_key(&home.join("b")), "still tracked");
        assert_eq!(m.repo_path, tmp.path().join("first"));

        // What the other repo deployed is not the first one's to remove.
        let (_, r) = relink(&first).unwrap();
        assert_eq!((r.pruned_removed, r.pruned_kept), (0, 0));
        assert!(home.join("c").exists());
    }

    #[test]
    fn a_repo_that_is_gone_deletes_nothing() {
        let tmp = tempdir().unwrap();
        let home = tmp.path().join("home");
        let first = tmp.path().join("first");
        let moved = tmp.path().join("moved");
        let manifest_path = tmp.path().join("manifest.json");
        let cfg = repo_linking(&first, &home, &["a", "b"]);
        link(&host_opts(cfg, manifest_path.clone())).unwrap();

        fs::rename(&first, &moved).unwrap();
        let cfg = repo_linking(&moved, &home, &["a"]);
        // As deployed, but maybe the only copy left: not to be written over.
        fs::write(moved.join("a"), "new").unwrap();
        let dopts = host_opts(cfg, manifest_path.clone());
        let (u, r) = relink(&dopts).unwrap();
        assert_eq!((u.removed, r.conflicts_skipped), (0, 1));
        assert_eq!((r.pruned_removed, r.pruned_kept), (0, 1));
        assert!(home.join("b").exists());
        assert_eq!(link(&dopts).unwrap().conflicts_skipped, 1);
        assert_eq!(fs::read(home.join("a")).unwrap(), b"a");
        let m = Manifest::load(&manifest_path).unwrap().unwrap();
        assert!(!m.entries.contains_key(&home.join("b")));
        assert_eq!(m.repo_path, moved);
    }

    #[test]
    fn a_platform_override_leaves_the_recorded_repo() {
        let tmp = tempdir().unwrap();
        let home = tmp.path().join("home");
        let first = tmp.path().join("first");
        let moved = tmp.path().join("moved");
        let manifest_path = tmp.path().join("manifest.json");
        let cfg = repo_linking(&first, &home, &["a", "b"]);
        link(&host_opts(cfg, manifest_path.clone())).unwrap();
        fs::rename(&first, &moved).unwrap();
        let dopts = host_opts(repo_linking(&moved, &home, &["a"]), manifest_path.clone());

        let other = if Platform::current() == Platform::Linux {
            Platform::Macos
        } else {
            Platform::Linux
        };
        link(&DeployOpts {
            platform: Some(other),
            ..dopts.clone()
        })
        .unwrap();
        let m = Manifest::load(&manifest_path).unwrap().unwrap();
        assert_eq!(m.repo_path, first);

        assert_eq!(link(&dopts).unwrap().pruned_removed, 0);
        assert!(home.join("b").exists());
    }

    #[test]
    fn an_unknown_recorded_repo_holds_one_run() {
        let tmp = tempdir().unwrap();
        let home = tmp.path().join("home");
        let repo = tmp.path().join("repo");
        let manifest_path = tmp.path().join("manifest.json");
        let cfg = repo_linking(&repo, &home, &["a", "b"]);
        link(&host_opts(cfg, manifest_path.clone())).unwrap();
        let mut m = Manifest::load(&manifest_path).unwrap().unwrap();
        m.repo_path = PathBuf::new();
        m.save(&manifest_path).unwrap();

        let dopts = host_opts(repo_linking(&repo, &home, &["a"]), manifest_path.clone());
        let r = link(&dopts).unwrap();
        assert_eq!((r.pruned_removed, r.pruned_kept), (0, 1));
        let m = Manifest::load(&manifest_path).unwrap().unwrap();
        assert_eq!(m.repo_path, repo);
        assert_eq!(link(&dopts).unwrap().pruned_removed, 1);
    }

    #[test]
    fn update_takes_the_manifest_over_from_another_repo() {
        let tmp = tempdir().unwrap();
        let home = tmp.path().join("home");
        let manifest_path = tmp.path().join("manifest.json");
        let checkout = repo_linking(&tmp.path().join("checkout"), &home, &["a", "b"]);
        link(&host_opts(checkout, manifest_path.clone())).unwrap();

        let repo = tmp.path().join("configured");
        let dopts = host_opts(repo_linking(&repo, &home, &["a"]), manifest_path.clone());
        let r = link_for_update(&dopts, &repo).unwrap();
        assert_eq!((r.pruned_removed, r.pruned_kept), (0, 1));
        let m = Manifest::load(&manifest_path).unwrap().unwrap();
        assert_eq!(m.repo_path, repo);
        let r = link_for_update(&dopts, &repo).unwrap();
        assert_eq!(r.pruned_removed, 1, "the hold is for one run");
    }

    #[test]
    fn an_include_that_matches_nothing_deletes_nothing() {
        for include in ["more.toml", "more*.toml"] {
            let tmp = tempdir().unwrap();
            let home = tmp.path().join("home");
            let repo = tmp.path().join("repo");
            let manifest_path = tmp.path().join("manifest.json");
            let cfg_path = repo_linking(&repo, &home, &["a"]);
            let root = fs::read_to_string(&cfg_path).unwrap();
            fs::write(&cfg_path, format!("include = [\"{include}\"]\n{root}")).unwrap();
            fs::write(repo.join("b"), "b").unwrap();
            fs::write(
                repo.join("more.toml"),
                "[[link]]\nsrc = \"b\"\ndst = \"${HOME}/b\"\n",
            )
            .unwrap();
            let dopts = host_opts(cfg_path, manifest_path);
            link(&dopts).unwrap();

            fs::rename(repo.join("more.toml"), repo.join("renamed.toml")).unwrap();
            let r = link(&dopts).unwrap();
            assert_eq!((r.pruned_removed, r.pruned_kept), (0, 1), "{include}");
            assert!(home.join("b").exists(), "{include}");
        }
    }

    #[test]
    fn a_src_glob_left_matching_nothing_deletes_nothing() {
        let tmp = tempdir().unwrap();
        let home = tmp.path().join("home");
        let repo = tmp.path().join("repo");
        let manifest_path = tmp.path().join("manifest.json");
        fs::create_dir_all(repo.join("conf/sub")).unwrap();
        fs::write(repo.join("conf/sub/x"), "x").unwrap();
        let cfg_path = repo.join(".krypt.toml");
        fs::write(
            &cfg_path,
            format!(
                "[paths]\nHOME = \"{}\"\n\n\
                 [[link]]\nsrc_glob = \"./conf/**/*\"\ndst = \"${{HOME}}/conf\"\n",
                toml_path(&home)
            ),
        )
        .unwrap();
        let dopts = host_opts(cfg_path, manifest_path);
        link(&dopts).unwrap();

        fs::rename(repo.join("conf"), repo.join("renamed")).unwrap();
        let r = link(&dopts).unwrap();
        assert_eq!((r.pruned_removed, r.pruned_kept), (0, 1));
        assert!(home.join("conf/sub/x").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_destination_respelled_to_the_same_file_is_not_pruned() {
        let tmp = tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(home.join("real")).unwrap();
        std::os::unix::fs::symlink(home.join("real"), home.join("alias")).unwrap();
        let repo = tmp.path().join("repo");
        let cfg_path = repo_linking(&repo, &home, &["a"]);
        let cfg = fs::read_to_string(&cfg_path).unwrap();
        fs::write(&cfg_path, cfg.replace("${HOME}/a", "${HOME}/real/a")).unwrap();
        let dopts = host_opts(cfg_path.clone(), tmp.path().join("manifest.json"));
        link(&dopts).unwrap();

        fs::write(&cfg_path, cfg.replace("${HOME}/a", "${HOME}/alias/a")).unwrap();
        let r = link(&dopts).unwrap();
        assert_eq!(r.pruned_removed, 0);
        assert!(home.join("real/a").exists());
        let m = Manifest::load(&dopts.manifest_path).unwrap().unwrap();
        let tracked: Vec<_> = m.entries.keys().cloned().collect();
        assert_eq!(tracked, vec![home.join("alias/a")]);
    }

    /// Only a file system that ignores case can rename a file this way.
    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn a_case_only_rename_keeps_the_deployed_file() {
        let tmp = tempdir().unwrap();
        let home = tmp.path().join("home");
        let repo = tmp.path().join("repo");
        let cfg_path = repo_linking(&repo, &home, &["conf"]);
        let dopts = host_opts(cfg_path, tmp.path().join("manifest.json"));
        link(&dopts).unwrap();

        fs::rename(repo.join("conf"), repo.join("Conf")).unwrap();
        repo_linking(&repo, &home, &["Conf"]);
        let r = link(&dopts).unwrap();
        assert_eq!((r.pruned_removed, r.conflicts_skipped), (0, 0));
        assert_eq!(fs::read(home.join("Conf")).unwrap(), b"Conf");
    }

    #[test]
    fn an_adopted_file_stays_the_users_until_it_is_deployed() {
        use crate::adopt::{
            AdoptEditsOpts,
            AdoptOpts,
            adopt,
            adopt_edits,
        };

        let tmp = tempdir().unwrap();
        let home = tmp.path().join("home");
        let repo = tmp.path().join("repo");
        let manifest_path = tmp.path().join("manifest.json");
        let cfg_path = repo_linking(&repo, &home, &["a"]);
        let dopts = host_opts(cfg_path.clone(), manifest_path.clone());
        link(&dopts).unwrap();

        let mine = home.join("b");
        fs::write(&mine, "mine").unwrap();
        let env = [("HOME".to_owned(), home.to_string_lossy().into_owned())];
        adopt(&AdoptOpts {
            dst: mine.clone(),
            src_override: None,
            repo_path: repo.clone(),
            manifest_path: manifest_path.clone(),
            force: false,
            dry_run: false,
            resolver: Resolver::for_platform(Platform::Linux).with_env(env.into()),
        })
        .unwrap();
        fs::write(&mine, "edited").unwrap();
        adopt_edits(&AdoptEditsOpts {
            manifest_path: manifest_path.clone(),
            repo_path: repo.clone(),
            only: Vec::new(),
            dry_run: false,
        })
        .unwrap();

        assert_eq!(link(&dopts).unwrap().pruned_removed, 0);
        relink(&dopts).unwrap();
        unlink(&dopts).unwrap();
        assert_eq!(fs::read(&mine).unwrap(), b"edited");

        // Declared, with a source that differs: not krypt's to overwrite.
        let cfg = fs::read_to_string(&cfg_path).unwrap();
        fs::write(
            &cfg_path,
            format!("{cfg}[[link]]\nsrc = \"b\"\ndst = \"${{HOME}}/b\"\n"),
        )
        .unwrap();
        fs::write(repo.join("b"), "theirs").unwrap();
        let forced = DeployOpts {
            force: true,
            ..dopts.clone()
        };
        assert_eq!(link(&dopts).unwrap().conflicts_skipped, 1);
        unlink(&forced).unwrap();
        assert_eq!(fs::read(&mine).unwrap(), b"edited");

        // Forced, it is deployed and then krypt's.
        link(&forced).unwrap();
        assert_eq!(fs::read(&mine).unwrap(), b"theirs");
        let m = Manifest::load(&manifest_path).unwrap().unwrap();
        assert_ne!(m.entries[&mine].deployed_at, 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_directory_into_the_repo_loses_nothing() {
        let tmp = tempdir().unwrap();
        let home = tmp.path().join("home");
        let repo = tmp.path().join("repo");
        let manifest_path = tmp.path().join("manifest.json");
        fs::create_dir_all(repo.join("nvim")).unwrap();
        fs::create_dir_all(&home).unwrap();
        std::os::unix::fs::symlink(repo.join("nvim"), home.join("nvim")).unwrap();
        let source = repo.join("nvim/init");
        fs::write(&source, "init").unwrap();
        let paths = format!("[paths]\nHOME = \"{}\"\n", toml_path(&home));
        let declared =
            format!("{paths}[[link]]\nsrc = \"nvim/init\"\ndst = \"${{HOME}}/nvim/init\"\n");
        let cfg_path = repo.join(".krypt.toml");
        fs::write(&cfg_path, &declared).unwrap();
        let dopts = DeployOpts {
            force: true,
            ..host_opts(cfg_path.clone(), manifest_path.clone())
        };
        link(&dopts).unwrap();

        relink(&dopts).unwrap();
        assert!(source.exists(), "relink");
        unlink(&dopts).unwrap();
        assert!(source.exists(), "unlink");

        // Recorded under a source the config has since renamed.
        let mut m = Manifest::load(&manifest_path).unwrap().unwrap();
        let dst = home.join("nvim/init");
        m.entries.get_mut(&dst).unwrap().src = PathBuf::from("vim/init");
        m.save(&manifest_path).unwrap();
        relink(&dopts).unwrap();
        assert!(source.exists(), "relink over a renamed source");

        fs::write(&cfg_path, &paths).unwrap();
        assert_eq!(link(&dopts).unwrap().pruned_removed, 0);
        assert!(source.exists(), "prune");
    }

    /// A checkout deployed into `home`, where `nvim` links back into it:
    /// `(home, its config, its source)`.
    #[cfg(unix)]
    fn linked_checkout(tmp: &Path) -> (PathBuf, PathBuf, PathBuf) {
        let home = tmp.join("home");
        let checkout = tmp.join("checkout");
        fs::create_dir_all(checkout.join("nvim")).unwrap();
        fs::create_dir_all(&home).unwrap();
        std::os::unix::fs::symlink(checkout.join("nvim"), home.join("nvim")).unwrap();
        let cfg = repo_linking(&checkout, &home, &["nvim/init"]);
        link(&host_opts(cfg.clone(), tmp.join("manifest.json"))).unwrap();
        (home, cfg, checkout.join("nvim/init"))
    }

    /// A repo declaring the checkout's `nvim/init` with other content.
    #[cfg(unix)]
    fn configured_over_checkout(tmp: &Path, home: &Path) -> (PathBuf, DeployOpts) {
        let repo = tmp.join("configured");
        fs::create_dir_all(repo.join("nvim")).unwrap();
        let cfg = repo_linking(&repo, home, &["nvim/init"]);
        fs::write(repo.join("nvim/init"), "theirs").unwrap();
        let dopts = host_opts(cfg, tmp.join("manifest.json"));
        (repo, dopts)
    }

    #[cfg(unix)]
    #[test]
    fn another_repo_never_overwrites_a_checkouts_linked_file() {
        let tmp = tempdir().unwrap();
        let (home, _, source) = linked_checkout(tmp.path());
        let (repo, dopts) = configured_over_checkout(tmp.path(), &home);
        let kept = |run: &str| assert_eq!(fs::read(&source).unwrap(), b"nvim/init", "{run}");

        link(&dopts).unwrap();
        kept("held link");
        relink(&dopts).unwrap();
        kept("held relink");
        for run in ["takeover", "the run after"] {
            let r = link_for_update(&dopts, &repo).unwrap();
            assert_eq!(r.conflicts_skipped, 1, "{run}");
            kept(run);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_link_run_in_the_checkout_does_not_hand_its_file_over() {
        let tmp = tempdir().unwrap();
        let (home, checkout_cfg, source) = linked_checkout(tmp.path());
        let (repo, dopts) = configured_over_checkout(tmp.path(), &home);
        link_for_update(&dopts, &repo).unwrap();

        fs::write(&source, "edited").unwrap();
        link(&host_opts(checkout_cfg, dopts.manifest_path.clone())).unwrap();
        let r = link_for_update(&dopts, &repo).unwrap();

        assert_eq!(r.conflicts_skipped, 1);
        assert_eq!(fs::read(&source).unwrap(), b"edited");
    }

    #[cfg(unix)]
    #[test]
    fn a_takeover_never_prunes_a_checkouts_linked_file() {
        let tmp = tempdir().unwrap();
        let (home, cfg, source) = linked_checkout(tmp.path());
        // Only the manifest's record of the checkout still says whose it is.
        fs::rename(&cfg, cfg.with_file_name("other.toml")).unwrap();
        let repo = tmp.path().join("configured");
        let dopts = host_opts(
            repo_linking(&repo, &home, &["a"]),
            tmp.path().join("manifest.json"),
        );

        for _ in 0..2 {
            assert_eq!(link_for_update(&dopts, &repo).unwrap().pruned_removed, 0);
        }
        assert!(source.exists());
    }

    #[cfg(unix)]
    #[test]
    fn unlink_and_prune_keep_a_checkouts_linked_file() {
        let tmp = tempdir().unwrap();
        let (home, _, source) = linked_checkout(tmp.path());
        let manifest_path = tmp.path().join("manifest.json");
        // As 0.8.0 recorded a run from inside the repo.
        let mut m = Manifest::load(&manifest_path).unwrap().unwrap();
        m.repo_path = PathBuf::new();
        m.save(&manifest_path).unwrap();
        let elsewhere = repo_linking(&tmp.path().join("elsewhere"), &home, &["a"]);
        unlink(&host_opts(elsewhere, manifest_path)).unwrap();
        assert!(source.exists(), "unlink");

        // Deployed by this repo, and linked into the checkout afterwards.
        let repo = tmp.path().join("repo");
        fs::create_dir_all(repo.join("vim")).unwrap();
        let cfg = repo_linking(&repo, &home, &["vim/rc"]);
        let dopts = host_opts(cfg.clone(), tmp.path().join("other-manifest.json"));
        link(&dopts).unwrap();
        let checked_out = tmp.path().join("checkout/vim/rc");
        fs::create_dir_all(checked_out.parent().unwrap()).unwrap();
        fs::rename(home.join("vim/rc"), &checked_out).unwrap();
        fs::remove_dir(home.join("vim")).unwrap();
        std::os::unix::fs::symlink(checked_out.parent().unwrap(), home.join("vim")).unwrap();

        // Unedited, it holds what this repo deployed, and takes its updates.
        fs::write(repo.join("vim/rc"), "newer").unwrap();
        assert_eq!(link(&dopts).unwrap().conflicts_skipped, 0);
        assert_eq!(fs::read(&checked_out).unwrap(), b"newer", "link");

        repo_linking(&repo, &home, &["a"]);
        assert_eq!(link(&dopts).unwrap().pruned_removed, 0);
        assert!(checked_out.exists(), "prune");
    }

    #[test]
    fn a_config_deployed_to_home_does_not_make_home_a_repo() {
        let tmp = tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir(&home).unwrap();
        #[cfg(unix)]
        let homes = {
            let real = tmp.path().join("real-home");
            fs::create_dir(&real).unwrap();
            let linked = tmp.path().join("linked-home");
            std::os::unix::fs::symlink(real, &linked).unwrap();
            [home, linked]
        };
        #[cfg(not(unix))]
        let homes = [home];

        for (n, home) in homes.iter().enumerate() {
            let repo = tmp.path().join(format!("repo{n}"));
            fs::create_dir(&repo).unwrap();
            fs::write(repo.join(".zshrc"), "z").unwrap();
            fs::write(repo.join("keep"), "k").unwrap();
            let cfg_path = repo.join(".krypt.toml");
            let cfg = format!(
                "[paths]\nHOME = \"{}\"\n\n[[link]]\nsrc_glob = \"**/*\"\ndst = \"${{HOME}}/\"\n",
                toml_path(home)
            );
            fs::write(&cfg_path, cfg).unwrap();
            let dopts = host_opts(cfg_path, tmp.path().join(format!("manifest{n}.json")));
            link(&dopts).unwrap();

            fs::remove_file(repo.join(".zshrc")).unwrap();
            assert_eq!(link(&dopts).unwrap().pruned_removed, 1, "{home:?}");
            assert!(!home.join(".zshrc").exists(), "{home:?}");
            assert_eq!(relink(&dopts).unwrap().0.removed, 2, "{home:?}");
            assert_eq!(unlink(&dopts).unwrap().removed, 2, "{home:?}");
            assert!(!home.join("keep").exists(), "{home:?}");
        }
    }

    #[test]
    fn a_file_whose_checkout_lost_the_source_is_not_written_over() {
        let tmp = tempdir().unwrap();
        let home = tmp.path().join("home");
        let manifest_path = tmp.path().join("manifest.json");
        let first = tmp.path().join("first");
        let second = tmp.path().join("second");
        let dopts = host_opts(repo_linking(&first, &home, &["a"]), manifest_path.clone());
        link(&dopts).unwrap();
        // Held, and records the file as the second checkout's.
        let cfg = repo_linking(&second, &home, &["a"]);
        fs::write(second.join("a"), "theirs").unwrap();
        link(&host_opts(cfg, manifest_path)).unwrap();

        fs::remove_file(second.join("a")).unwrap();
        fs::write(first.join("a"), "new").unwrap();

        let (u, r) = relink(&dopts).unwrap();
        assert_eq!((u.removed, r.conflicts_skipped), (0, 1), "relink");
        assert_eq!(link(&dopts).unwrap().conflicts_skipped, 1);
        assert_eq!(fs::read(home.join("a")).unwrap(), b"theirs");
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_clone_that_lags_behind_still_takes_updates() {
        let tmp = tempdir().unwrap();
        let home = tmp.path().join("home");
        let repo = tmp.path().join("repo");
        let clone = tmp.path().join("clone");
        fs::create_dir_all(&repo).unwrap();
        let cfg_path = repo.join(".krypt.toml");
        fs::write(
            &cfg_path,
            format!(
                "[paths]\nHOME = \"{}\"\n\n\
                 [[link]]\nsrc = \"rc\"\ndst = \"${{HOME}}/nvim/rc\"\n",
                toml_path(&home)
            ),
        )
        .unwrap();
        fs::write(repo.join("rc"), "old").unwrap();
        let dopts = host_opts(cfg_path, tmp.path().join("manifest.json"));
        link(&dopts).unwrap();

        // The deployed directory becomes a link to another clone of the repo.
        fs::create_dir(&clone).unwrap();
        fs::write(clone.join(".krypt.toml"), "").unwrap();
        fs::rename(home.join("nvim/rc"), clone.join("rc")).unwrap();
        fs::remove_dir(home.join("nvim")).unwrap();
        std::os::unix::fs::symlink(&clone, home.join("nvim")).unwrap();

        fs::write(repo.join("rc"), "new").unwrap();
        assert_eq!(link(&dopts).unwrap().conflicts_skipped, 0);
        assert_eq!(fs::read(clone.join("rc")).unwrap(), b"new");

        // Edited there, it is the clone's.
        fs::write(clone.join("rc"), "edited").unwrap();
        fs::write(repo.join("rc"), "newer").unwrap();
        assert_eq!(link(&dopts).unwrap().conflicts_skipped, 1);
        assert_eq!(fs::read(clone.join("rc")).unwrap(), b"edited");
    }

    #[test]
    fn a_live_checkout_that_lost_the_source_keeps_its_files() {
        let tmp = tempdir().unwrap();
        let home = tmp.path().join("home");
        let manifest_path = tmp.path().join("manifest.json");
        let first = tmp.path().join("first");
        let cfg = repo_linking(&first, &home, &["a", "b"]);
        link(&host_opts(cfg, manifest_path.clone())).unwrap();
        fs::remove_file(first.join("a")).unwrap();
        fs::remove_file(first.join("b")).unwrap();

        let repo = tmp.path().join("second");
        let cfg = repo_linking(&repo, &home, &["a"]);
        fs::write(repo.join("a"), "theirs").unwrap();
        let dopts = host_opts(cfg, manifest_path);
        assert_eq!(link(&dopts).unwrap().conflicts_skipped, 1);
        for _ in 0..2 {
            assert_eq!(link_for_update(&dopts, &repo).unwrap().pruned_removed, 0);
        }

        assert_eq!(fs::read(home.join("a")).unwrap(), b"a");
        assert!(home.join("b").exists());
    }

    /// Every combination of what a record and the disk can say.
    #[cfg(unix)]
    #[test]
    fn owner_of_a_recorded_file() {
        #[derive(Debug, Clone, Copy)]
        enum Recorded {
            This,
            Live,
            Gone,
            Unknown,
        }
        #[derive(Debug, Clone, Copy)]
        enum Src {
            Relative,
            UnderRoot,
            Elsewhere,
        }
        #[derive(Debug, Clone, Copy)]
        enum Source {
            There,
            Lost,
            CheckoutGone,
        }
        #[derive(Debug, Clone, Copy)]
        enum Dst {
            Plain,
            IntoThis,
            IntoOther,
        }
        use {
            Dst as D,
            Recorded as R,
            Source as S,
            Src as P,
        };

        // `(owner, may be written over)`, or `None` where the disk cannot be so.
        let expected = |cell: (R, P, S, D)| match cell {
            // A gone repo holds nothing.
            (R::Gone, P::Relative, S::There, _) => None,
            // Losing the checkout is a case of its own only for another
            // repo's: the recorded one is `Recorded::Gone`, and root is here.
            (_, P::Relative | P::UnderRoot, S::CheckoutGone, _) => None,
            // The file the link leads to is the source itself, so it is there.
            (R::This | R::Unknown, P::Relative, S::Lost, D::IntoThis) => None,
            (_, P::UnderRoot, S::Lost, D::IntoThis) => None,
            // A repo's file: written over only when this repo deployed it.
            (R::This, P::Relative | P::UnderRoot, _, D::IntoThis | D::IntoOther) => {
                Some((Owner::Repo, true))
            }
            (_, _, _, D::IntoThis | D::IntoOther) => Some((Owner::Repo, false)),
            (R::Live | R::Gone, P::Relative, S::Lost, D::Plain) => Some((Owner::Orphan, false)),
            (_, P::Relative, _, D::Plain) => Some((Owner::Krypt, true)),
            (R::Gone, P::UnderRoot, _, D::Plain) => Some((Owner::Krypt, false)),
            (_, P::UnderRoot, _, D::Plain) => Some((Owner::Krypt, true)),
            (R::Gone, P::Elsewhere, S::There, D::Plain) => Some((Owner::Elsewhere, false)),
            (_, P::Elsewhere, S::There, D::Plain) => Some((Owner::Elsewhere, true)),
            (_, P::Elsewhere, S::Lost | S::CheckoutGone, D::Plain) => Some((Owner::Orphan, false)),
        };
        // With the root unknown, as for `unlink`, only the recorded repo is read
        // against, and a source is under no root.
        let unrooted = |cell: (R, P, S, D), rooted: Owner| match cell {
            (R::This, P::Relative, S::Lost, D::Plain) => Owner::Orphan,
            (_, P::UnderRoot, S::There, D::Plain) => Owner::Elsewhere,
            (_, P::UnderRoot, S::Lost, D::Plain) => Owner::Orphan,
            _ => rooted,
        };
        let mut cells = Vec::new();
        for recorded in [R::This, R::Live, R::Gone, R::Unknown] {
            for src in [P::Relative, P::UnderRoot, P::Elsewhere] {
                for source in [S::There, S::Lost, S::CheckoutGone] {
                    for dst in [D::Plain, D::IntoThis, D::IntoOther] {
                        cells.push((recorded, src, source, dst));
                    }
                }
            }
        }

        for cell in cells {
            let Some(expected) = expected(cell) else {
                continue;
            };
            let (recorded, src, source, dst) = cell;
            let tmp = tempdir().unwrap();
            let at = |rel: &str| tmp.path().join(rel);
            for repo in ["root", "live", "checkout", "away"] {
                fs::create_dir_all(at(repo)).unwrap();
                fs::write(at(repo).join(".krypt.toml"), "").unwrap();
                fs::write(at(repo).join("f"), repo).unwrap();
            }
            let home = at("home");
            fs::create_dir(&home).unwrap();
            let dst = match dst {
                D::Plain => {
                    fs::write(home.join("f"), "f").unwrap();
                    home.join("f")
                }
                D::IntoThis | D::IntoOther => {
                    let repo = if matches!(dst, D::IntoThis) {
                        "root"
                    } else {
                        "checkout"
                    };
                    std::os::unix::fs::symlink(at(repo), home.join("link")).unwrap();
                    home.join("link/f")
                }
            };
            match source {
                S::There => {}
                S::Lost => {
                    let repo = match (src, recorded) {
                        (P::Relative, R::Live) => Some("live"),
                        (P::Relative, R::Gone) => None,
                        (P::Relative, R::This | R::Unknown) | (P::UnderRoot, _) => Some("root"),
                        (P::Elsewhere, _) => Some("away"),
                    };
                    if let Some(repo) = repo {
                        fs::remove_file(at(repo).join("f")).unwrap();
                    }
                }
                S::CheckoutGone => fs::remove_dir_all(at("away")).unwrap(),
            }
            let root = at("root");
            let manifest = Manifest::new(match recorded {
                R::This => root.clone(),
                R::Live => at("live"),
                R::Gone => at("gone"),
                R::Unknown => PathBuf::new(),
            });
            let mut entry = ManifestEntry {
                src: match src {
                    P::Relative => PathBuf::from("f"),
                    P::UnderRoot => root.join("f"),
                    P::Elsewhere => at("away/f"),
                },
                dst,
                kind: EntryKind::Link,
                hash_src: String::new(),
                hash_dst: String::new(),
                deployed_at: 1,
            };

            let found = (
                owner(&manifest, &entry, Some(&root)),
                may_write(&manifest, &entry, &root),
            );
            assert_eq!(found, expected, "{cell:?}");
            let found = owner(&manifest, &entry, None);
            assert_eq!(found, unrooted(cell, expected.0), "root unknown: {cell:?}");
            // Adopted and never deployed, it is the user's whatever else holds.
            entry.deployed_at = 0;
            let found = owner(&manifest, &entry, Some(&root));
            assert_eq!(found, Owner::User, "{cell:?}");
        }
    }

    /// The tests run in the crate's directory: an unknown repo read against the
    /// current directory would make `Cargo.toml` here its own source.
    #[test]
    fn an_unknown_repo_is_not_the_current_directory() {
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        let tmp = tempdir().unwrap();
        let entry = ManifestEntry {
            src: PathBuf::from("Cargo.toml"),
            dst: here.join("Cargo.toml"),
            kind: EntryKind::Link,
            hash_src: String::new(),
            hash_dst: String::new(),
            deployed_at: 1,
        };
        for recorded in ["", "."] {
            let manifest = Manifest::new(recorded.into());
            for root in [None, Some(tmp.path())] {
                assert_eq!(owner(&manifest, &entry, root), Owner::Krypt, "{recorded:?}");
            }
            assert!(!deployed_from(&manifest, here), "{recorded:?}");
        }
    }

    /// The repo deploys its own config to the home directory, and krypt is run
    /// from there: home is then a repo whose sources are the deployed files.
    #[test]
    fn runs_from_a_deployed_config_hand_nothing_over() {
        let tmp = tempdir().unwrap();
        let home = tmp.path().join("home");
        let repo = tmp.path().join("repo");
        let manifest_path = tmp.path().join("manifest.json");
        let cfg = repo_linking(&repo, &home, &[".krypt.toml", ".bashrc"]);
        let dopts = host_opts(cfg, manifest_path.clone());
        link(&dopts).unwrap();

        let from_home = host_opts(home.join(".krypt.toml"), manifest_path.clone());
        link(&from_home).unwrap();
        relink(&from_home).unwrap();
        fs::write(repo.join(".bashrc"), "newer").unwrap();
        assert_eq!(link_for_update(&dopts, &repo).unwrap().conflicts_skipped, 0);
        assert_eq!(fs::read(home.join(".bashrc")).unwrap(), b"newer");

        let adopted = |repo_path: &Path| {
            let report = crate::adopt::adopt_edits(&crate::adopt::AdoptEditsOpts {
                manifest_path: manifest_path.clone(),
                repo_path: repo_path.to_path_buf(),
                only: Vec::new(),
                dry_run: false,
            });
            report.unwrap().adopted.len()
        };
        fs::write(home.join(".bashrc"), "edited").unwrap();
        // Run from home, `adopt` would copy the edit onto itself.
        assert_eq!(adopted(&home), 0);
        link(&from_home).unwrap();
        assert_eq!(link_for_update(&dopts, &repo).unwrap().conflicts_skipped, 1);
        assert_eq!(fs::read(home.join(".bashrc")).unwrap(), b"edited");
        assert_eq!(adopted(&repo), 1);
        assert_eq!(fs::read(repo.join(".bashrc")).unwrap(), b"edited");

        repo_linking(&repo, &home, &[".krypt.toml"]);
        assert_eq!(link(&dopts).unwrap().pruned_removed, 1);
    }

    /// A held run in the clone a linked directory leads into, or in any other,
    /// leaves the record with the repo that deployed the file.
    #[cfg(unix)]
    #[test]
    fn held_runs_leave_a_linked_file_with_its_repo() {
        let tmp = tempdir().unwrap();
        let home = tmp.path().join("home");
        let manifest_path = tmp.path().join("manifest.json");
        let [repo, clone, other] = ["repo", "clone", "other"].map(|name| {
            let dir = tmp.path().join(name);
            fs::create_dir_all(dir.join("nvim")).unwrap();
            let cfg = repo_linking(&dir, &home, &["nvim/init"]);
            (dir, host_opts(cfg, manifest_path.clone()))
        });
        link(&repo.1).unwrap();
        fs::remove_file(home.join("nvim/init")).unwrap();
        fs::remove_dir(home.join("nvim")).unwrap();
        std::os::unix::fs::symlink(clone.0.join("nvim"), home.join("nvim")).unwrap();

        link(&clone.1).unwrap();
        link(&other.1).unwrap();
        fs::write(repo.0.join("nvim/init"), "newer").unwrap();
        let r = link_for_update(&repo.1, &repo.0).unwrap();

        assert_eq!(r.conflicts_skipped, 0);
        assert_eq!(fs::read(clone.0.join("nvim/init")).unwrap(), b"newer");
    }

    #[test]
    fn a_config_path_with_dot_dot_records_the_repo_itself() {
        let tmp = tempdir().unwrap();
        let repo = tmp.path().join("repo");
        repo_linking(&repo, &tmp.path().join("home"), &["a"]);
        fs::create_dir(tmp.path().join("beside")).unwrap();
        let cfg = tmp.path().join("beside/../repo/.krypt.toml");
        let manifest_path = tmp.path().join("manifest.json");

        link(&host_opts(cfg, manifest_path.clone())).unwrap();

        let recorded = Manifest::load(&manifest_path).unwrap().unwrap().repo_path;
        assert!(!recorded.components().any(|c| c == Component::ParentDir));
        assert!(same_dir(&recorded, &repo));
    }

    /// A held run in a clone writes what is already there, and the record stays
    /// with the repo that deployed the file.
    #[test]
    fn adopt_after_a_held_run_goes_to_the_recorded_repo() {
        use crate::adopt::{
            AdoptEditsOpts,
            adopt_edits,
        };

        let tmp = tempdir().unwrap();
        let home = tmp.path().join("home");
        let manifest_path = tmp.path().join("manifest.json");
        let repo = tmp.path().join("repo");
        let clone = tmp.path().join("clone");
        let dopts = host_opts(repo_linking(&repo, &home, &["a"]), manifest_path.clone());
        link(&dopts).unwrap();
        let cfg = repo_linking(&clone, &home, &["a"]);
        link(&host_opts(cfg, manifest_path.clone())).unwrap();

        fs::write(home.join("a"), "edited").unwrap();
        let report = adopt_edits(&AdoptEditsOpts {
            manifest_path,
            repo_path: repo.clone(),
            only: Vec::new(),
            dry_run: false,
        })
        .unwrap();
        assert_eq!(report.adopted.len(), 1);
        assert_eq!(fs::read(repo.join("a")).unwrap(), b"edited");
        assert_eq!(fs::read(clone.join("a")).unwrap(), b"a");

        fs::remove_dir_all(&clone).unwrap();
        fs::write(repo.join("a"), "newer").unwrap();
        assert_eq!(link(&dopts).unwrap().conflicts_skipped, 0);
        assert_eq!(fs::read(home.join("a")).unwrap(), b"newer");
    }

    #[test]
    fn adopt_leaves_a_file_from_another_checkout_alone() {
        use crate::adopt::{
            AdoptEditsOpts,
            adopt_edits,
        };

        let tmp = tempdir().unwrap();
        let home = tmp.path().join("home");
        let manifest_path = tmp.path().join("manifest.json");
        let repo = tmp.path().join("repo");
        let other = tmp.path().join("other");
        let dopts = host_opts(repo_linking(&repo, &home, &["a"]), manifest_path.clone());
        link(&dopts).unwrap();
        let cfg = repo_linking(&other, &home, &["a"]);
        fs::write(other.join("a"), "theirs").unwrap();
        link(&host_opts(cfg, manifest_path.clone())).unwrap();

        fs::write(home.join("a"), "edited").unwrap();
        let adopted = || {
            let report = adopt_edits(&AdoptEditsOpts {
                manifest_path: manifest_path.clone(),
                repo_path: repo.clone(),
                only: Vec::new(),
                dry_run: false,
            });
            report.unwrap().adopted.len()
        };
        assert_eq!(adopted(), 0);
        assert_eq!(fs::read(other.join("a")).unwrap(), b"theirs");

        fs::remove_dir_all(&other).unwrap();
        assert_eq!(adopted(), 0);
        assert!(!other.exists(), "not brought back");
        assert_eq!(fs::read(repo.join("a")).unwrap(), b"a");
    }

    /// Recording the edit would count it as deployed from the recorded repo,
    /// whose next deploy would write over what may be its last copy.
    #[test]
    fn adopt_from_another_checkout_does_not_count_the_edit_as_deployed() {
        use crate::adopt::{
            AdoptEditsOpts,
            adopt_edits,
        };

        let tmp = tempdir().unwrap();
        let home = tmp.path().join("home");
        let manifest_path = tmp.path().join("manifest.json");
        let repo = tmp.path().join("repo");
        let clone = tmp.path().join("clone");
        let dopts = host_opts(repo_linking(&repo, &home, &["a"]), manifest_path.clone());
        link(&dopts).unwrap();
        repo_linking(&clone, &home, &["a"]);

        fs::write(home.join("a"), "edited").unwrap();
        let report = adopt_edits(&AdoptEditsOpts {
            manifest_path,
            repo_path: clone.clone(),
            only: Vec::new(),
            dry_run: false,
        })
        .unwrap();
        assert_eq!(report.adopted.len(), 1);
        assert_eq!(fs::read(clone.join("a")).unwrap(), b"edited");

        fs::remove_dir_all(&clone).unwrap();
        assert_eq!(link_for_update(&dopts, &repo).unwrap().conflicts_skipped, 1);
        assert_eq!(fs::read(home.join("a")).unwrap(), b"edited");
    }

    #[test]
    fn a_second_adopt_from_another_checkout_takes_the_next_edit() {
        use crate::adopt::{
            AdoptEditsOpts,
            adopt_edits,
        };

        let tmp = tempdir().unwrap();
        let home = tmp.path().join("home");
        let manifest_path = tmp.path().join("manifest.json");
        let repo = tmp.path().join("repo");
        let clone = tmp.path().join("clone");
        let dopts = host_opts(repo_linking(&repo, &home, &["a"]), manifest_path.clone());
        link(&dopts).unwrap();
        repo_linking(&clone, &home, &["a"]);

        let adopted = |repo_path: &Path| {
            let report = adopt_edits(&AdoptEditsOpts {
                manifest_path: manifest_path.clone(),
                repo_path: repo_path.to_path_buf(),
                only: Vec::new(),
                dry_run: false,
            });
            report.unwrap().adopted.len()
        };
        for edit in ["edited", "edited again"] {
            fs::write(home.join("a"), edit).unwrap();
            assert_eq!(adopted(&clone), 1, "{edit}");
            assert_eq!(fs::read_to_string(clone.join("a")).unwrap(), edit);
        }

        assert_eq!(link_for_update(&dopts, &repo).unwrap().conflicts_skipped, 1);
        assert_eq!(fs::read(home.join("a")).unwrap(), b"edited again");
        // The recorded repo's own source, as deployed, is no edit either.
        assert_eq!(adopted(&repo), 1);
        assert_eq!(fs::read(repo.join("a")).unwrap(), b"edited again");
    }

    /// The config a repo deploys to the home directory does not make the home
    /// directory another checkout.
    #[test]
    fn adopt_writes_to_an_absolute_source_beside_a_deployed_config() {
        use crate::adopt::{
            AdoptEditsOpts,
            adopt_edits,
        };

        let tmp = tempdir().unwrap();
        let home = tmp.path().join("home");
        let manifest_path = tmp.path().join("manifest.json");
        let repo = tmp.path().join("repo");
        let cfg = repo_linking(&repo, &home, &[".krypt.toml"]);
        let private = home.join("private/x");
        fs::create_dir_all(home.join("private")).unwrap();
        fs::write(&private, "x").unwrap();
        let config = fs::read_to_string(&cfg).unwrap();
        fs::write(
            &cfg,
            format!(
                "{config}[[link]]\nsrc = \"{}\"\ndst = \"${{HOME}}/x\"\n",
                toml_path(&private)
            ),
        )
        .unwrap();
        link(&host_opts(cfg, manifest_path.clone())).unwrap();

        fs::write(home.join("x"), "edited").unwrap();
        let report = adopt_edits(&AdoptEditsOpts {
            manifest_path,
            repo_path: repo,
            only: Vec::new(),
            dry_run: false,
        })
        .unwrap();
        assert_eq!(report.adopted.len(), 1);
        assert_eq!(fs::read(&private).unwrap(), b"edited");
    }

    /// The old record would vouch for what the run had already written over,
    /// and `adopt` would copy that over the source.
    #[test]
    fn a_deploy_that_fails_halfway_records_what_it_wrote() {
        use crate::adopt::{
            AdoptEditsOpts,
            adopt_edits,
        };

        let tmp = tempdir().unwrap();
        let home = tmp.path().join("home");
        let manifest_path = tmp.path().join("manifest.json");
        let repo = tmp.path().join("repo");
        let clone = tmp.path().join("clone");
        let dopts = host_opts(
            repo_linking(&repo, &home, &["a", "b"]),
            manifest_path.clone(),
        );
        link(&dopts).unwrap();
        let cfg = repo_linking(&clone, &home, &["a", "b"]);
        fs::write(clone.join("a"), "theirs").unwrap();
        fs::remove_file(clone.join("b")).unwrap();

        let adopted = || {
            let report = adopt_edits(&AdoptEditsOpts {
                manifest_path: manifest_path.clone(),
                repo_path: repo.clone(),
                only: Vec::new(),
                dry_run: false,
            });
            report.unwrap().adopted.len()
        };
        fs::write(home.join("a"), "edited").unwrap();
        assert_eq!(adopted(), 1);

        assert!(link(&host_opts(cfg, manifest_path.clone())).is_err());
        assert_eq!(fs::read(home.join("a")).unwrap(), b"theirs");
        assert_eq!(adopted(), 0);
        assert_eq!(fs::read(repo.join("a")).unwrap(), b"edited");
        let recorded = Manifest::load(&manifest_path).unwrap().unwrap().repo_path;
        assert!(same_dir(&recorded, &repo));
    }

    /// `unlink` leaves the manifest naming its repo, with nothing on record: a
    /// first deploy from another that stops halfway must not leave that name
    /// over its own files, and so be held from then on.
    #[test]
    fn a_first_deploy_that_fails_halfway_records_its_own_repo() {
        let tmp = tempdir().unwrap();
        let home = tmp.path().join("home");
        let manifest_path = tmp.path().join("manifest.json");
        let repo = tmp.path().join("repo");
        let other = tmp.path().join("other");
        let dopts = host_opts(repo_linking(&repo, &home, &["a"]), manifest_path.clone());
        link(&dopts).unwrap();
        unlink(&dopts).unwrap();

        let cfg = repo_linking(&other, &home, &["a", "b"]);
        let dopts = host_opts(cfg, manifest_path.clone());
        fs::remove_file(other.join("b")).unwrap();
        assert!(link(&dopts).is_err());

        let recorded = Manifest::load(&manifest_path).unwrap().unwrap().repo_path;
        assert!(same_dir(&recorded, &other));
    }

    #[cfg(unix)]
    #[test]
    fn a_prune_that_fails_keeps_the_records_of_what_was_written() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempdir().unwrap();
        let home = tmp.path().join("home");
        let manifest_path = tmp.path().join("manifest.json");
        let repo = tmp.path().join("repo");
        fs::create_dir_all(repo.join("d")).unwrap();
        let cfg = repo_linking(&repo, &home, &["a", "d/b"]);
        link(&host_opts(cfg, manifest_path.clone())).unwrap();

        let dopts = host_opts(repo_linking(&repo, &home, &["a"]), manifest_path.clone());
        fs::write(repo.join("a"), "newer").unwrap();
        let locked = home.join("d");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
        // Root removes files whatever the mode says, and nothing fails then.
        if fs::write(locked.join("probe"), "").is_ok() {
            // Written to the stream itself, which the test harness does not
            // capture as it does `eprintln!`.
            std::io::Write::write_all(
                &mut std::io::stderr(),
                b"skipped a_prune_that_fails_keeps_the_records_of_what_was_written: this user \
                  writes to a read-only directory, as root does, so no prune can fail\n",
            )
            .unwrap();
            return;
        }
        let result = link(&dopts);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(result.is_err());

        let manifest = Manifest::load(&manifest_path).unwrap().unwrap();
        let written = &manifest.entries[&home.join("a")];
        assert_eq!(written.hash_dst, hash_file(&home.join("a")).unwrap());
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
