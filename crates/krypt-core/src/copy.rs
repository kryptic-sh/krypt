//! Copy engine — deploy files from the repo to `$HOME`.
//!
//! The engine works in two phases:
//!
//! 1. **Plan** — pure, no I/O for writes. Walks a [`Config`]'s
//!    `[[link]]` and `[[template]]` entries, expands globs, applies
//!    `${VAR}` resolution to destinations, and skips entries that
//!    don't match the current platform. Returns a [`Plan`] which is a
//!    `Vec<Action>` of [`Copy`][`Action::Copy`] / [`Conflict`][`Action::Conflict`]
//!    items the caller can inspect or print.
//! 2. **Execute** — performs the planned copies atomically, preserving
//!    the source's mtime + (on Unix) file mode.
//!
//! The planner is deliberately manifest-unaware: it classifies *any*
//! pre-existing destination as a [`Action::Conflict`]. [`crate::deploy`]
//! is the layer that narrows those — it compares each conflicting
//! destination against the manifest's recorded hash and promotes it back
//! to a [`Action::Copy`] when the file on disk is one krypt wrote.
//!
//! Still deferred: interactive prompting on an unresolvable conflict. The
//! CLI's only escape hatch today is `--force`.

use std::collections::HashSet;
use std::fs::{
    self,
    File,
};
use std::path::{
    Component,
    Path,
    PathBuf,
};
use std::time::SystemTime;

use serde::{
    Deserialize,
    Serialize,
};
use thiserror::Error;

use crate::config::{
    Config,
    Link,
    Platforms,
    Template,
};
use crate::paths::{
    ResolveError,
    Resolver,
};

// ─── Errors ─────────────────────────────────────────────────────────────────

/// Errors building a [`Plan`] from a Config.
#[derive(Debug, Error)]
pub enum PlanError {
    /// Failed to resolve `${VAR}` in a destination path.
    #[error("resolve dst {dst:?}: {source}")]
    Resolve {
        /// The unresolved destination string.
        dst: String,
        /// Underlying resolver error.
        #[source]
        source: ResolveError,
    },

    /// A glob pattern was invalid, or matching it failed, such as on a
    /// directory that could not be read.
    #[error("glob pattern {pattern:?}: {reason}; nothing was deleted, fix it and run again")]
    Glob {
        /// The pattern from the config.
        pattern: String,
        /// Error from the `glob` crate.
        reason: String,
    },

    /// A platform string in the config wasn't one of `linux` / `macos`
    /// / `windows`. The parser also catches this, but the planner
    /// double-checks for callers who hand-build Configs.
    #[error("unknown platform string {value:?}")]
    UnknownPlatform {
        /// The bad string.
        value: String,
    },
}

/// Errors executing a [`Plan`].
#[derive(Debug, Error)]
pub enum ExecError {
    /// I/O failure during copy.
    #[error("copy {src:?} -> {dst:?}: {source}")]
    Io {
        /// Source path.
        src: PathBuf,
        /// Destination path.
        dst: PathBuf,
        /// Underlying error.
        #[source]
        source: std::io::Error,
    },

    /// Source path didn't exist when we tried to copy it.
    #[error(
        "source missing: {0:?}; nothing was deleted (restore it, or remove the entry that names it)"
    )]
    SourceMissing(PathBuf),
}

// ─── Plan + Action ──────────────────────────────────────────────────────────

/// Which schema section an action came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryKind {
    /// `[[link]]`.
    Link,
    /// `[[template]]`.
    Template,
}

/// What the engine intends to do for one (src, dst) pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Destination does not exist — safe to write.
    Copy {
        /// Absolute source path.
        src: PathBuf,
        /// Absolute destination path.
        dst: PathBuf,
        /// Whether this came from a `[[link]]` or `[[template]]`.
        kind: EntryKind,
    },

    /// Destination already exists. The caller decides what to do —
    /// [`crate::deploy`] consults [`crate::manifest`] to narrow
    /// content-matches into safe re-deploys.
    Conflict {
        /// Absolute source path.
        src: PathBuf,
        /// Absolute destination path.
        dst: PathBuf,
        /// Section the entry came from.
        kind: EntryKind,
    },
}

impl Action {
    /// Source path for any variant.
    pub fn src(&self) -> &Path {
        match self {
            Action::Copy { src, .. } | Action::Conflict { src, .. } => src,
        }
    }

    /// Destination path for any variant.
    pub fn dst(&self) -> &Path {
        match self {
            Action::Copy { dst, .. } | Action::Conflict { dst, .. } => dst,
        }
    }

    /// Section the entry came from.
    pub fn kind(&self) -> EntryKind {
        match self {
            Action::Copy { kind, .. } | Action::Conflict { kind, .. } => *kind,
        }
    }
}

/// A list of [`Action`]s to perform (or print, in dry-run mode).
#[derive(Debug, Default, Clone)]
pub struct Plan {
    /// Ordered actions, in the order discovered from the config.
    pub actions: Vec<Action>,
}

impl Plan {
    /// Number of [`Action::Copy`] entries.
    pub fn copy_count(&self) -> usize {
        self.actions
            .iter()
            .filter(|a| matches!(a, Action::Copy { .. }))
            .count()
    }

    /// Number of [`Action::Conflict`] entries.
    pub fn conflict_count(&self) -> usize {
        self.actions
            .iter()
            .filter(|a| matches!(a, Action::Conflict { .. }))
            .count()
    }
}

// ─── Planner ────────────────────────────────────────────────────────────────

/// Build a [`Plan`] from a parsed (+ include-expanded) [`Config`].
///
/// `repo_root` is the directory the dotfiles repo lives in — `src` and
/// `src_glob` fields are joined under it. `resolver` expands `${VAR}` in
/// destination paths, and its platform decides which `platform`-gated entries
/// are kept, so an overridden platform filters and resolves consistently.
pub fn plan(cfg: &Config, repo_root: &Path, resolver: &Resolver) -> Result<Plan, PlanError> {
    let mut actions = Vec::new();
    let current_platform = resolver.platform().as_str();
    // When the repo is a git checkout, `src_glob` deploys only tracked files;
    // `None` (not a git repo) falls back to matching the whole working tree.
    let tracked = tracked_paths(repo_root);

    for link in &cfg.links {
        if !platform_matches(&link.platform, current_platform)? {
            continue;
        }
        plan_link(link, repo_root, resolver, tracked.as_ref(), &mut actions)?;
    }
    for tmpl in &cfg.templates {
        if !platform_matches(&tmpl.platform, current_platform)? {
            continue;
        }
        plan_template(tmpl, repo_root, resolver, &mut actions)?;
    }
    Ok(Plan { actions })
}

fn plan_link(
    link: &Link,
    repo_root: &Path,
    resolver: &Resolver,
    tracked: Option<&HashSet<PathBuf>>,
    out: &mut Vec<Action>,
) -> Result<(), PlanError> {
    let dst_str = resolver
        .resolve(&link.dst)
        .map_err(|e| PlanError::Resolve {
            dst: link.dst.clone(),
            source: e,
        })?;
    let dst_base = PathBuf::from(dst_str);

    if let Some(src) = &link.src {
        let src_path = repo_root.join(src);
        let action = build_action(&src_path, &dst_base, EntryKind::Link);
        out.push(action);
        return Ok(());
    }

    if let Some(src_glob) = &link.src_glob {
        let full_pattern = Path::new(&literal_glob_root(repo_root))
            .join(src_glob)
            .to_string_lossy()
            .into_owned();
        let matches = glob::glob(&full_pattern).map_err(|e| PlanError::Glob {
            pattern: full_pattern.clone(),
            reason: e.to_string(),
        })?;
        let glob_prefix = glob_prefix_of(src_glob);
        let strip_root = repo_root.join(&glob_prefix);
        // A directory left out here would look like its files were removed
        // from the repo, and `deploy` prunes those. One with nothing tracked
        // under it deploys nothing either way.
        let holds_nothing_tracked = |dir: &Path| {
            let Some(tracked) = tracked else {
                return false;
            };
            let Ok(dir) = dir.strip_prefix(repo_root) else {
                return false;
            };
            // A `./` pattern keeps its `.` in front when `repo_root` is empty.
            let dir: PathBuf = dir
                .components()
                .filter(|c| *c != Component::CurDir)
                .collect();
            !tracked.iter().any(|file| file.starts_with(&dir))
        };
        let mut paths = Vec::new();
        for found in matches {
            match found {
                Ok(path) => paths.push(path),
                Err(e) if holds_nothing_tracked(e.path()) => {}
                Err(e) => {
                    return Err(PlanError::Glob {
                        pattern: full_pattern,
                        reason: e.to_string(),
                    });
                }
            }
        }
        paths.sort();
        for src_path in paths {
            // Glob can match directories; skip those, copy only files.
            if !src_path.is_file() {
                continue;
            }
            // In a git repo, deploy only tracked files — skip working-tree
            // clutter a glob would otherwise sweep in (plugin-manager clones
            // under a deployed config dir, build artifacts, editor state).
            if let Some(tracked) = tracked
                && let Ok(repo_rel) = src_path.strip_prefix(repo_root)
                && !tracked.contains(repo_rel)
            {
                continue;
            }
            let rel = src_path
                .strip_prefix(&strip_root)
                .unwrap_or(&src_path)
                .to_path_buf();
            let dst_path = dst_base.join(rel);
            out.push(build_action(&src_path, &dst_path, EntryKind::Link));
        }
        return Ok(());
    }

    // The parser refuses to load a [[link]] with neither src nor src_glob.
    // If a caller hand-builds a Config and bypasses validation, that's their
    // problem — we just skip the entry.
    Ok(())
}

/// The set of git-tracked paths (repo-relative) for the repo at `repo_root`.
///
/// Returns `None` when `repo_root` is not a git repository or its index can't
/// be read — callers then fall back to matching the whole working tree. Used
/// by `src_glob` expansion to skip untracked working-tree files (e.g. plugin
/// clones a deployed config dir accumulates) instead of copying them out.
fn tracked_paths(repo_root: &Path) -> Option<HashSet<PathBuf>> {
    let repo = gix::open(repo_root).ok()?;
    let index = repo.open_index().ok()?;
    let backing = index.path_backing();
    let mut set = HashSet::with_capacity(index.entries().len());
    for entry in index.entries() {
        set.insert(gix::path::from_bstr(entry.path_in(backing)).into_owned());
    }
    Some(set)
}

fn plan_template(
    tmpl: &Template,
    repo_root: &Path,
    resolver: &Resolver,
    out: &mut Vec<Action>,
) -> Result<(), PlanError> {
    let dst_str = resolver
        .resolve(&tmpl.dst)
        .map_err(|e| PlanError::Resolve {
            dst: tmpl.dst.clone(),
            source: e,
        })?;
    let dst_path = PathBuf::from(dst_str);
    let src_path = repo_root.join(&tmpl.src);
    out.push(build_action(&src_path, &dst_path, EntryKind::Template));
    Ok(())
}

fn build_action(src: &Path, dst: &Path, kind: EntryKind) -> Action {
    if dst.exists() {
        Action::Conflict {
            src: src.to_path_buf(),
            dst: dst.to_path_buf(),
            kind,
        }
    } else {
        Action::Copy {
            src: src.to_path_buf(),
            dst: dst.to_path_buf(),
            kind,
        }
    }
}

/// `root` as a glob pattern that matches only itself, so a checkout path
/// containing `[`, `]`, `*` or `?` is not read as glob syntax. A Windows path
/// prefix (`C:`, `\\?\C:`) is kept verbatim: `glob` parses it separately, and
/// a verbatim prefix itself contains `?`.
pub(crate) fn literal_glob_root(root: &Path) -> String {
    let mut components = root.components().peekable();
    let mut pattern = String::new();
    if let Some(Component::Prefix(prefix)) = components.peek() {
        pattern.push_str(&prefix.as_os_str().to_string_lossy());
        components.next();
    }
    let rest: PathBuf = components.collect();
    pattern.push_str(&glob::Pattern::escape(&rest.to_string_lossy()));
    pattern
}

/// Leading directory component of a glob pattern (everything before the
/// first segment that contains a glob meta-character). Used to compute
/// the relative-path for src→dst mapping.
fn glob_prefix_of(pattern: &str) -> PathBuf {
    let mut prefix = PathBuf::new();
    for part in Path::new(pattern).components() {
        let s = part.as_os_str().to_string_lossy();
        if s.contains(['*', '?', '[']) {
            break;
        }
        prefix.push(part.as_os_str());
    }
    prefix
}

fn platform_matches(entry_platform: &Option<Platforms>, current: &str) -> Result<bool, PlanError> {
    let Some(platforms) = entry_platform else {
        return Ok(true);
    };
    if let Some(unknown) = platforms
        .names()
        .iter()
        .find(|p| !matches!(p.as_str(), "linux" | "macos" | "windows"))
    {
        return Err(PlanError::UnknownPlatform {
            value: unknown.clone(),
        });
    }
    Ok(platforms.contains(current))
}

// ─── Executor ───────────────────────────────────────────────────────────────

/// Knobs for [`execute`].
#[derive(Debug, Default, Clone, Copy)]
pub struct ExecOpts {
    /// If true, print what would be done without touching disk.
    pub dry_run: bool,
    /// If true, overwrite [`Action::Conflict`] destinations. Default
    /// false — conflicts are surfaced as `skipped` in the report.
    pub overwrite_conflicts: bool,
}

/// One file the executor wrote — surfaced so callers can update the
/// deployment manifest (see [`crate::manifest`]).
#[derive(Debug, Clone)]
pub struct Written {
    /// Absolute source path.
    pub src: PathBuf,
    /// Absolute destination path.
    pub dst: PathBuf,
    /// Section the entry came from.
    pub kind: EntryKind,
    /// `sha256:<hex>` of the source, computed at write time. `None` on
    /// dry-runs.
    pub hash_src: Option<String>,
    /// `sha256:<hex>` of the destination after the copy. `None` on
    /// dry-runs.
    pub hash_dst: Option<String>,
}

/// What [`execute`] actually did.
#[derive(Debug, Default, Clone)]
pub struct Report {
    /// Files actually written, with hashes. Empty in dry-run mode aside
    /// from the path/kind triples.
    pub written: Vec<Written>,
    /// Conflict entries that were skipped (caller didn't opt into overwrite).
    pub skipped_conflicts: usize,
}

impl Report {
    /// Convenience — count of written entries (back-compat with the
    /// pre-#13 `usize` field, used in tests + CLI summaries).
    pub fn written_count(&self) -> usize {
        self.written.len()
    }
}

/// Run a [`Plan`] against the filesystem.
pub fn execute(plan: &Plan, opts: ExecOpts) -> Result<Report, ExecError> {
    let mut report = Report::default();
    for action in &plan.actions {
        match action {
            Action::Copy { src, dst, kind } => {
                let written = do_copy(src, dst, *kind, opts)?;
                report.written.push(written);
            }
            Action::Conflict { src, dst, kind } => {
                if opts.overwrite_conflicts {
                    let written = do_copy(src, dst, *kind, opts)?;
                    report.written.push(written);
                } else {
                    report.skipped_conflicts += 1;
                }
            }
        }
    }
    Ok(report)
}

fn do_copy(src: &Path, dst: &Path, kind: EntryKind, opts: ExecOpts) -> Result<Written, ExecError> {
    if opts.dry_run {
        return Ok(Written {
            src: src.to_path_buf(),
            dst: dst.to_path_buf(),
            kind,
            hash_src: None,
            hash_dst: None,
        });
    }
    copy_atomic(src, dst)?;
    let hash_src = crate::manifest::hash_file(src).ok();
    let hash_dst = crate::manifest::hash_file(dst).ok();
    Ok(Written {
        src: src.to_path_buf(),
        dst: dst.to_path_buf(),
        kind,
        hash_src,
        hash_dst,
    })
}

/// Atomically copy `src` -> `dst`, preserving mtime (and, on Unix,
/// permission bits). Creates parent directories as needed.
fn copy_atomic(src: &Path, dst: &Path) -> Result<(), ExecError> {
    let mk_err = |e: std::io::Error| ExecError::Io {
        src: src.to_path_buf(),
        dst: dst.to_path_buf(),
        source: e,
    };

    if !src.exists() {
        return Err(ExecError::SourceMissing(src.to_path_buf()));
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(mk_err)?;
    }
    let tmp = tmp_sibling(dst);
    // Remove a leftover from a previous failed run so the copy doesn't
    // fail-fast with EEXIST on systems where copy is strict.
    let _ = fs::remove_file(&tmp);

    // What a failure leaves of the temporary file only takes space, which a
    // full disk has none of.
    let discard = |e: std::io::Error| {
        let _ = fs::remove_file(&tmp);
        mk_err(e)
    };

    // fs::copy preserves mode on Unix; on Windows there's no concept to
    // preserve for our purposes.
    fs::copy(src, &tmp).map_err(discard)?;

    // Preserve mtime. Read from source metadata; ignore failures for
    // platforms where it isn't supported.
    if let Ok(meta) = fs::metadata(src) {
        if let Ok(modified) = meta.modified()
            && let Ok(f) = File::options().write(true).open(&tmp)
        {
            let _ = f.set_modified(modified);
        }
    } else {
        // Even if we couldn't read mtime, the copy itself succeeded.
        let _: SystemTime = SystemTime::now(); // keep `SystemTime` import live
    }

    fs::rename(&tmp, dst).map_err(discard)?;
    Ok(())
}

/// Whether `a` and `b` are one file under two names, such as names differing
/// only in case on macOS and Windows, or paths through a linked directory.
#[cfg(unix)]
pub(crate) fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let id = |p: &Path| fs::symlink_metadata(p).map(|m| (m.dev(), m.ino())).ok();
    id(a).is_some_and(|a| id(b) == Some(a))
}

/// Whether `a` and `b` are one file under two names, such as names differing
/// only in case.
#[cfg(not(unix))]
pub(crate) fn same_file(a: &Path, b: &Path) -> bool {
    fs::canonicalize(a).is_ok_and(|a| fs::canonicalize(b).is_ok_and(|b| a == b))
}

fn tmp_sibling(dst: &Path) -> PathBuf {
    let mut name = dst.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".krypt-tmp-{}", std::process::id()));
    dst.with_file_name(name)
}

// ─── Unit tests ─────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_copy_leaves_no_temporary_file() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        fs::write(&src, "content").unwrap();
        // A file cannot be renamed over a directory.
        let dst = tmp.path().join("dst");
        fs::create_dir_all(dst.join("kept")).unwrap();
        let plan = Plan {
            actions: vec![Action::Copy {
                src,
                dst,
                kind: EntryKind::Link,
            }],
        };

        assert!(execute(&plan, ExecOpts::default()).is_err());

        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 2);
    }

    #[test]
    fn glob_prefix_strips_at_first_wildcard() {
        assert_eq!(
            glob_prefix_of(".config/nvim/**/*"),
            PathBuf::from(".config/nvim")
        );
        assert_eq!(glob_prefix_of("**/*"), PathBuf::new());
        assert_eq!(glob_prefix_of("a/b/c"), PathBuf::from("a/b/c"));
        assert_eq!(glob_prefix_of("foo/*.toml"), PathBuf::from("foo"));
    }

    #[test]
    fn literal_glob_root_escapes_metacharacters() {
        assert_eq!(
            PathBuf::from(literal_glob_root(Path::new("dots/re[po]"))),
            Path::new("dots").join("re[[]po[]]")
        );
    }

    // Only Windows parses `C:` / `\\?\C:` into a path prefix.
    #[cfg(windows)]
    #[test]
    fn literal_glob_root_keeps_windows_prefixes_verbatim() {
        assert_eq!(literal_glob_root(Path::new(r"C:\re[po]")), r"C:\re[[]po[]]");
        assert_eq!(
            literal_glob_root(Path::new(r"\\?\C:\re[po]")),
            r"\\?\C:\re[[]po[]]"
        );
    }

    #[test]
    fn platform_match_accepts_omitted() {
        assert!(platform_matches(&None, "linux").unwrap());
    }

    #[test]
    fn platform_match_filters_other_os() {
        assert!(platform_matches(&Some("linux".into()), "linux").unwrap());
        assert!(!platform_matches(&Some("macos".into()), "linux").unwrap());
        assert!(!platform_matches(&Some("windows".into()), "linux").unwrap());
    }

    #[test]
    fn platform_match_accepts_any_listed_os() {
        let unix = Some(Platforms::from(["linux", "macos"]));
        assert!(platform_matches(&unix, "linux").unwrap());
        assert!(platform_matches(&unix, "macos").unwrap());
        assert!(!platform_matches(&unix, "windows").unwrap());
    }

    #[test]
    fn platform_match_rejects_unknown() {
        assert!(matches!(
            platform_matches(&Some("freebsd".into()), "linux"),
            Err(PlanError::UnknownPlatform { .. })
        ));
        assert!(matches!(
            platform_matches(&Some(["linux", "freebsd"].into()), "linux"),
            Err(PlanError::UnknownPlatform { value }) if value == "freebsd"
        ));
    }

    #[test]
    fn tmp_sibling_lives_next_to_dst() {
        let dst = PathBuf::from("/some/where/file.conf");
        let tmp = tmp_sibling(&dst);
        assert_eq!(tmp.parent(), dst.parent());
        let name = tmp.file_name().unwrap().to_string_lossy().to_string();
        assert!(name.starts_with("file.conf.krypt-tmp-"));
    }

    #[test]
    fn plan_counts_match_actions() {
        let actions = vec![
            Action::Copy {
                src: "/a".into(),
                dst: "/b".into(),
                kind: EntryKind::Link,
            },
            Action::Conflict {
                src: "/c".into(),
                dst: "/d".into(),
                kind: EntryKind::Template,
            },
            Action::Copy {
                src: "/e".into(),
                dst: "/f".into(),
                kind: EntryKind::Link,
            },
        ];
        let p = Plan { actions };
        assert_eq!(p.copy_count(), 2);
        assert_eq!(p.conflict_count(), 1);
    }
}
