//! Every short sequence of commands over two checkouts of a repo and a home
//! directory, and a sample of longer ones. The mistakes this looks for take
//! several steps, each of which is fine by itself.
//!
//! Unix only, since the home directory is reached through a link: Windows runs
//! none of this.
//!
//! One checkout has been linked, and `nvim` in the home directory has then, in
//! most worlds, become a link into a checkout. `repo` is the configured one,
//! which `update` runs from. No command is forced, and one may refuse: what it
//! leaves on disk is what is checked. `link` with a bare config, as the CLI
//! names it inside a checkout, changes the working directory, and is left to the
//! CLI's own tests.
//!
//! No step runs twice from one state: states that look the same are one, and
//! where a step led from it is kept. Runners for macOS are the scarcest, so
//! there the exhaustive sequences with the repo linked first are a step shorter;
//! Linux runs them in full.
//!
//! After every step:
//!
//! - (a) every edit the user made is still in some file;
//! - (b) no file a checkout tracks was removed or changed;
//! - (d) no deploy wrote new content over a file whose source is lost, or
//!   removed one, unless the recorded repo ran it;
//! - (f) `adopt` takes the next edit of a file where the source holds what an
//!   earlier `adopt` put there;
//! - (g) a deploy that found nothing on record records its own checkout.
//!
//! After every sequence, one more `update`, and:
//!
//! - (e) running it again changes no file.
//!
//! Without user edits, besides:
//!
//! - (c) every file the configured repo declares equals its source.
//!
//! Where one of these does not hold by design, the code that allows it names the
//! state and says why.
//!
//! No step renames a source or gives the manifest an empty path, so the guards
//! for those have tests of their own, and nothing here sees what a prune or an
//! `unlink` leaves behind.

use std::collections::{
    BTreeMap,
    BTreeSet,
    HashMap,
    HashSet,
};
use std::fs;
use std::path::{
    Path,
    PathBuf,
};

use tempfile::{
    TempDir,
    tempdir,
};

use super::{
    DeployOpts,
    build_resolver,
    link,
    link_for_update,
    load_config,
    relink,
    unlink,
};
use crate::adopt::{
    AdoptEditsOpts,
    adopt_edits,
};
use crate::config::CONFIG_FILE;
use crate::copy::plan;
use crate::manifest::{
    Manifest,
    hash_file,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Root {
    Repo,
    Clone,
    /// The home directory, a repo once a config is deployed to it.
    Home,
}

impl Root {
    fn dir(self) -> &'static str {
        match self {
            Root::Repo => "repo",
            Root::Clone => "clone",
            Root::Home => "home",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Step {
    Link(Root),
    /// A `link` from the clone that stops halfway, for want of the source of
    /// its own file.
    FailingLink,
    Relink(Root),
    Unlink,
    Adopt(Root),
    /// What `update` does once it has fetched.
    Update,
    /// The user adds a line to a deployed file.
    Edit(&'static str),
    /// The configured checkout gets new commits, unless it has changes of its
    /// own, where the pull refuses.
    Upstream,
    /// New commits that remove `.bashrc`.
    UpstreamDrop,
    Delete(Root),
}

const STEPS: [Step; 19] = [
    Step::Link(Root::Clone),
    Step::Link(Root::Home),
    Step::Relink(Root::Repo),
    Step::Relink(Root::Clone),
    Step::Relink(Root::Home),
    Step::Unlink,
    Step::Adopt(Root::Repo),
    Step::Adopt(Root::Clone),
    Step::Adopt(Root::Home),
    Step::Update,
    Step::Link(Root::Repo),
    Step::Edit(".bashrc"),
    Step::Edit("nvim/init"),
    Step::Edit(CONFIG_FILE),
    Step::Upstream,
    Step::UpstreamDrop,
    Step::Delete(Root::Clone),
    Step::Delete(Root::Repo),
    Step::FailingLink,
];

/// The sequences the reviews found trouble in, and others like them, with the
/// repo linked first. Each says the guard it needs.
const REPO_FIRST: &[(&str, &[Step])] = &[
    // A linked repo file is never removed (`Owner::Repo`).
    ("unlink through a link", &[Step::Unlink]),
    ("relink through a link", &[Step::Relink(Root::Repo)]),
    (
        "prune through a link",
        &[
            Step::Upstream,
            Step::Update,
            Step::UpstreamDrop,
            Step::Update,
        ],
    ),
    // Another repo's run is held, and leaves it able to deploy.
    (
        "a second checkout",
        &[Step::Link(Root::Clone), Step::Upstream, Step::Update],
    ),
    // A repo that is gone vouches for nothing.
    (
        "the recorded repo gone",
        &[
            Step::Upstream,
            Step::Update,
            Step::Delete(Root::Repo),
            Step::Link(Root::Clone),
        ],
    ),
    // A held run records no source of its own for a repo's own file.
    (
        "held run in the linked clone",
        &[Step::Upstream, Step::Link(Root::Clone), Step::Update],
    ),
    (
        "held run from home",
        &[Step::Link(Root::Home), Step::Upstream, Step::Update],
    ),
    (
        "held run from home, behind",
        &[Step::Upstream, Step::Link(Root::Home), Step::Update],
    ),
    (
        "held run over an edit",
        &[
            Step::Edit("nvim/init"),
            Step::Link(Root::Clone),
            Step::Update,
        ],
    ),
    (
        "deployed config in home",
        &[Step::UpstreamDrop, Step::Update],
    ),
    // This repo's own bytes in a lagging linked clone take its updates.
    ("a lagging linked clone", &[Step::Upstream, Step::Update]),
    // `adopt` from another repo than the recorded one records nothing.
    (
        "adopt onto itself",
        &[Step::Edit(".bashrc"), Step::Adopt(Root::Home)],
    ),
    (
        "adopt linked onto itself",
        &[Step::Edit("nvim/init"), Step::Adopt(Root::Clone)],
    ),
    // A held run keeps the record relative where the bytes are the repo's, and
    // `adopt` leaves another checkout's file alone.
    (
        "adopt after a held run",
        &[
            Step::Link(Root::Clone),
            Step::Edit(".bashrc"),
            Step::Adopt(Root::Repo),
        ],
    ),
    (
        "adopt after a held run, config",
        &[
            Step::Link(Root::Clone),
            Step::Edit(CONFIG_FILE),
            Step::Adopt(Root::Repo),
        ],
    ),
    // The same, or the next `update` would write over the last copy.
    (
        "adopted elsewhere, the clone deleted",
        &[
            Step::Edit(".bashrc"),
            Step::Adopt(Root::Clone),
            Step::Delete(Root::Clone),
            Step::Update,
        ],
    ),
    (
        "adopted from home",
        &[
            Step::Edit("nvim/init"),
            Step::Adopt(Root::Home),
            Step::Update,
        ],
    ),
    // `adopt` notes what it put in a source outside the recorded repo.
    (
        "adopted twice from another checkout",
        &[
            Step::Edit(".bashrc"),
            Step::Adopt(Root::Clone),
            Step::Edit(".bashrc"),
            Step::Adopt(Root::Clone),
        ],
    ),
    // With nothing on record, a deploy that fails records its own checkout.
    (
        "unlinked, then a first link that fails",
        &[Step::Unlink, Step::FailingLink],
    ),
    // Allowed by name in `edits_survive`.
    (
        "unlink once the copy is gone",
        &[
            Step::Edit(".bashrc"),
            Step::Adopt(Root::Repo),
            Step::Delete(Root::Repo),
            Step::Unlink,
        ],
    ),
    (
        "a held run's clone deleted",
        &[
            Step::Link(Root::Clone),
            Step::Delete(Root::Clone),
            Step::Upstream,
            Step::Update,
        ],
    ),
    // A live checkout that lost a source keeps the file (`Owner::Orphan`).
    (
        "the recorded repo lost a source",
        &[
            Step::Upstream,
            Step::Update,
            Step::UpstreamDrop,
            Step::Link(Root::Clone),
        ],
    ),
];

/// With the clone linked first, `update` takes its manifest over.
const CLONE_FIRST: &[(&str, &[Step])] = &[
    ("takeover", &[Step::Update]),
    (
        "prune after a takeover",
        &[Step::UpstreamDrop, Step::Update, Step::Update],
    ),
    (
        "takeover over an edit",
        &[Step::Edit("nvim/init"), Step::Update, Step::Update],
    ),
    (
        "held run after a takeover",
        &[
            Step::Update,
            Step::Edit("nvim/init"),
            Step::Link(Root::Clone),
            Step::Update,
        ],
    ),
];

/// How many sequences longer than the exhaustive ones are run.
const SAMPLE: usize = 400;

#[derive(Debug, Clone, Copy)]
struct World {
    /// Whether the repo is laid out like the home directory.
    like_home: bool,
    /// The checkout the `nvim` link leads into; `None` where there is no link,
    /// and `unlink` can leave nothing on record.
    into: Option<Root>,
    /// The checkout linked first, and so recorded.
    first: Root,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum Node {
    Dir,
    Link(PathBuf),
    File(String),
}

/// A tree on disk, by path below the sandbox.
type Files = BTreeMap<PathBuf, Node>;

/// What makes two states the same for every step to come.
type Key = (
    Files,
    String,
    BTreeSet<String>,
    bool,
    BTreeSet<PathBuf>,
    BTreeSet<String>,
    BTreeSet<String>,
    BTreeMap<PathBuf, String>,
    BTreeMap<PathBuf, (String, String)>,
);

#[derive(Clone)]
struct State {
    files: Files,
    /// What each checkout's git holds, by path below the sandbox.
    committed: BTreeMap<PathBuf, String>,
    /// The marks of the user's edits that must still be in a file.
    marks: BTreeSet<String>,
    edits: u32,
    upstreams: u32,
    /// Destinations a deleted checkout leaves `update` unable to write.
    orphans: BTreeSet<PathBuf>,
    /// Marks of which a deleted checkout held a copy.
    halved: BTreeSet<String>,
    /// Every content a checkout has committed.
    history: BTreeSet<String>,
    /// The sources `adopt` wrote: what it put there, and the source hash the
    /// record then had.
    noted: BTreeMap<PathBuf, (String, String)>,
    /// The repo the manifest records.
    recorded: Option<PathBuf>,
    /// Why the `update` that led here refused: the step's, not the state's, so
    /// [`Reached`] keeps it with the step.
    refused: Option<String>,
}

/// The files of `state`, without the manifest and the times it holds.
fn on_disk(state: &State) -> Files {
    let mut files = state.files.clone();
    files.remove(Path::new("manifest.json"));
    files
}

fn walk(top: &Path, dir: &Path, files: &mut Files) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let meta = fs::symlink_metadata(&path).unwrap();
        let node = if meta.is_symlink() {
            Node::Link(fs::read_link(&path).unwrap())
        } else if meta.is_dir() {
            walk(top, &path, files);
            Node::Dir
        } else {
            Node::File(fs::read_to_string(&path).unwrap())
        };
        files.insert(path.strip_prefix(top).unwrap().to_path_buf(), node);
    }
}

/// The contents of the files in `files` below `dir`.
fn contents<'a>(files: &'a Files, dir: &'a str) -> impl Iterator<Item = &'a str> {
    files
        .iter()
        .filter(move |(path, _)| path.starts_with(dir))
        .filter_map(|(_, node)| match node {
            Node::File(content) => Some(content.as_str()),
            _ => None,
        })
}

struct Sandbox {
    world: World,
    top: PathBuf,
    _tmp: TempDir,
}

impl Sandbox {
    fn new(world: World) -> Self {
        let tmp = tempdir().unwrap();
        let top = fs::canonicalize(tmp.path()).unwrap();
        Sandbox {
            world,
            top,
            _tmp: tmp,
        }
    }

    fn path(&self, root: Root) -> PathBuf {
        self.top.join(root.dir())
    }

    /// Where a checkout keeps the source of the file deployed at `rel`.
    fn src(&self, rel: &str) -> String {
        if rel == CONFIG_FILE || self.world.like_home {
            rel.to_owned()
        } else {
            format!("src/{rel}")
        }
    }

    fn source(&self, root: Root, rel: &str) -> PathBuf {
        self.path(root).join(self.src(rel))
    }

    fn config(&self, names: &[&str], note: &str) -> String {
        let home = self.path(Root::Home);
        let mut config = format!("[paths]\nHOME = \"{}\"\n", home.display());
        for rel in names {
            let src = self.src(rel);
            config.push_str(&format!(
                "[[link]]\nsrc = \"{src}\"\ndst = \"${{HOME}}/{rel}\"\n"
            ));
        }
        config + note
    }

    fn opts(&self, root: Root) -> DeployOpts {
        DeployOpts {
            config_path: self.path(root).join(CONFIG_FILE),
            manifest_path: self.top.join("manifest.json"),
            platform: None,
            dry_run: false,
            force: false,
        }
    }

    fn manifest(&self) -> Option<Manifest> {
        Manifest::load(&self.top.join("manifest.json")).unwrap()
    }

    /// The source and destination of every file the config in `root` declares.
    fn declared(&self, root: Root) -> Vec<(PathBuf, PathBuf)> {
        let Ok((cfg, repo_root, _)) = load_config(&self.path(root).join(CONFIG_FILE)) else {
            return Vec::new();
        };
        plan(&cfg, &repo_root, &build_resolver(None, &cfg))
            .unwrap()
            .actions
            .iter()
            .map(|a| (a.src().to_path_buf(), a.dst().to_path_buf()))
            .collect()
    }

    fn snapshot(&self) -> Files {
        let mut files = Files::new();
        walk(&self.top, &self.top, &mut files);
        files
    }

    fn restore(&self, files: &Files) {
        for entry in fs::read_dir(&self.top).unwrap() {
            let path = entry.unwrap().path();
            if fs::symlink_metadata(&path).unwrap().is_dir() {
                fs::remove_dir_all(&path).unwrap();
            } else {
                fs::remove_file(&path).unwrap();
            }
        }
        // A directory sorts before what it holds.
        for (rel, node) in files {
            let path = self.top.join(rel);
            match node {
                Node::Dir => fs::create_dir(path).unwrap(),
                Node::Link(target) => std::os::unix::fs::symlink(target, path).unwrap(),
                Node::File(content) => fs::write(path, content).unwrap(),
            }
        }
    }

    /// The files of both checkouts.
    fn checkouts(&self) -> BTreeMap<PathBuf, String> {
        self.snapshot()
            .into_iter()
            .filter(|(path, _)| path.starts_with("repo") || path.starts_with("clone"))
            .filter_map(|(path, node)| match node {
                Node::File(content) => Some((path, content)),
                _ => None,
            })
            .collect()
    }

    fn initial(&self) -> State {
        let write = |path: PathBuf, content: &str| {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        };
        fs::create_dir(self.path(Root::Home)).unwrap();
        for (root, only) in [(Root::Repo, "only"), (Root::Clone, "extra")] {
            let names = [".bashrc", "nvim/init", only, CONFIG_FILE];
            for rel in &names[..3] {
                write(self.source(root, rel), &format!("v1 {rel}\n"));
            }
            write(self.path(root).join(CONFIG_FILE), &self.config(&names, ""));
        }
        link(&self.opts(self.world.first)).unwrap();

        if let Some(into) = self.world.into {
            let nvim = self.path(Root::Home).join("nvim");
            fs::remove_file(nvim.join("init")).unwrap();
            fs::remove_dir(&nvim).unwrap();
            let target = self.source(into, "nvim/init");
            std::os::unix::fs::symlink(target.parent().unwrap(), &nvim).unwrap();
        }

        let committed = self.checkouts();
        State {
            files: self.snapshot(),
            history: committed.values().cloned().collect(),
            committed,
            marks: BTreeSet::new(),
            edits: 0,
            upstreams: 0,
            orphans: BTreeSet::new(),
            halved: BTreeSet::new(),
            noted: BTreeMap::new(),
            recorded: Some(self.path(self.world.first)),
            refused: None,
        }
    }

    /// The state after `step`, or what it did wrong.
    fn step(&self, state: &State, step: Step) -> Result<State, String> {
        self.restore(&state.files);
        let mut next = state.clone();
        next.refused = None;
        match step {
            Step::Edit(rel) => self.edit(&mut next, rel),
            Step::Upstream => self.upstream(&mut next, false),
            Step::UpstreamDrop => self.upstream(&mut next, true),
            Step::Delete(root) => self.delete(&mut next, root),
            _ => self.command(&mut next, step)?,
        }
        next.files = self.snapshot();
        next.recorded = self.manifest().map(|m| m.repo_path);
        self.edits_survive(&mut next, step)?;
        self.found_again(&mut next);
        Ok(next)
    }

    /// A destination is stranded no longer once the configured repo is the
    /// recorded one, and its record and content are its source's.
    fn found_again(&self, next: &mut State) {
        if next.orphans.is_empty() {
            return;
        }
        let repo = self.path(Root::Repo);
        let Some(manifest) = self.manifest().filter(|m| m.repo_path == repo) else {
            return;
        };
        for (src, dst) in self.declared(Root::Repo) {
            let Ok(want) = hash_file(&src) else {
                continue;
            };
            let vouched = manifest.entries.get(&dst).is_some_and(|e| {
                repo.join(&e.src).is_file()
                    && e.hash_dst == want
                    && hash_file(&dst).is_ok_and(|now| now == want)
            });
            if vouched {
                next.orphans.remove(&dst);
            }
        }
    }

    fn edit(&self, next: &mut State, rel: &str) {
        let path = self.path(Root::Home).join(rel);
        if !path.is_file() {
            return;
        }
        next.edits += 1;
        let mark = format!("<edit {}>", next.edits);
        let content = fs::read_to_string(&path).unwrap();
        fs::write(&path, format!("{content}# {mark}\n")).unwrap();
        next.marks.insert(mark);
    }

    fn commit(&self, next: &mut State, path: &Path, content: String) {
        fs::write(self.top.join(path), &content).unwrap();
        next.history.insert(content.clone());
        next.committed.insert(path.to_path_buf(), content);
    }

    fn upstream(&self, next: &mut State, drop_bashrc: bool) {
        let repo = Path::new(Root::Repo.dir());
        let config = repo.join(CONFIG_FILE);
        let clean = self.top.join(&config).is_file()
            && next
                .committed
                .iter()
                .filter(|(path, _)| path.starts_with(repo))
                .all(|(path, content)| {
                    fs::read_to_string(self.top.join(path)).is_ok_and(|now| now == *content)
                });
        if !clean {
            return;
        }
        next.upstreams += 1;
        let n = next.upstreams;
        if drop_bashrc {
            let bashrc = repo.join(self.src(".bashrc"));
            if next.committed.remove(&bashrc).is_some() {
                fs::remove_file(self.top.join(&bashrc)).unwrap();
                let names = ["nvim/init", "only", CONFIG_FILE];
                let content = self.config(&names, &format!("# upstream {n}\n"));
                self.commit(next, &config, content);
            }
            return;
        }
        for rel in [".bashrc", "nvim/init"] {
            let path = repo.join(self.src(rel));
            if next.committed.contains_key(&path) {
                self.commit(next, &path, format!("v{} {rel}\n", n + 1));
            }
        }
        let content = fs::read_to_string(self.top.join(&config)).unwrap();
        self.commit(next, &config, format!("{content}# upstream {n}\n"));
    }

    fn delete(&self, next: &mut State, root: Root) {
        let dir = self.path(root);
        if !dir.is_dir() {
            return;
        }
        if let Some(manifest) = self.manifest() {
            // By design, a recorded repo that is gone vouches for nothing: what
            // is on record is not written over, not even what a held run from
            // another checkout deployed. The rules fight here, where that run's
            // record says by itself whose the file is.
            if manifest.repo_path == dir {
                next.orphans.extend(manifest.entries.keys().cloned());
            }
            // A file this checkout deployed, holding what the configured repo
            // does not: maybe the only copy, and kept.
            let declared = self.declared(Root::Repo);
            for entry in manifest.entries.values() {
                if !entry.src.starts_with(&dir) {
                    continue;
                }
                let ours = declared.iter().find(|(_, dst)| *dst == entry.dst);
                if ours.is_none_or(|(src, _)| hash_file(src).ok().as_ref() != Some(&entry.hash_dst))
                {
                    next.orphans.insert(entry.dst.clone());
                }
            }
        }
        let held = self.snapshot();
        next.halved.extend(
            next.marks
                .iter()
                .filter(|mark| contents(&held, root.dir()).any(|c| c.contains(mark.as_str())))
                .cloned(),
        );
        fs::remove_dir_all(&dir).unwrap();
        next.committed
            .retain(|path, _| !path.starts_with(root.dir()));
        // What only the deleted checkout held is the user's to lose. An edit
        // that is elsewhere too has to stay there.
        let left = self.snapshot();
        next.marks
            .retain(|mark| contents(&left, "").any(|c| c.contains(mark.as_str())));
    }

    /// A krypt command, and (b), (d), (f) and (g).
    fn command(&self, next: &mut State, step: Step) -> Result<(), String> {
        let root = match step {
            Step::Link(root) | Step::Relink(root) | Step::Adopt(root) => root,
            Step::FailingLink => Root::Clone,
            _ => Root::Repo,
        };
        let deploys = matches!(
            step,
            Step::Link(_) | Step::FailingLink | Step::Relink(_) | Step::Update
        );
        let manifest = self.manifest();
        let by_recorded = manifest
            .as_ref()
            .is_some_and(|m| m.repo_path == self.path(root));
        let before = self.checkouts();
        // (g)
        let unrecorded = manifest.as_ref().is_none_or(|m| m.entries.is_empty());
        // (f): the edits this `adopt` has to take. What an earlier one put in
        // a source is no change of that checkout's own, while nothing has
        // recorded the destination anew.
        let mut again = Vec::new();
        if let (Step::Adopt(root), Some(manifest)) = (step, &manifest) {
            for entry in manifest.entries.values() {
                if entry.src.is_absolute() {
                    continue;
                }
                let src = Path::new(root.dir()).join(&entry.src);
                let noted = next.noted.get(&src).is_some_and(|(content, hash)| {
                    before.get(&src) == Some(content) && *hash == entry.hash_src
                });
                if noted && hash_file(&entry.dst).is_ok_and(|hash| hash != entry.hash_dst) {
                    again.push((entry.dst.clone(), self.top.join(src)));
                }
            }
        }
        // (d): destinations whose record names a source that is not there.
        let lost: Vec<(PathBuf, String)> = manifest
            .iter()
            .filter(|_| deploys)
            .flat_map(|m| {
                m.entries
                    .values()
                    .filter(move |e| !m.repo_path.join(&e.src).is_file())
            })
            .filter_map(|e| Some((e.dst.clone(), fs::read_to_string(&e.dst).ok()?)))
            .collect();

        // A command may refuse.
        let mut relink_failed = false;
        let mut adopt_failed = false;
        match step {
            Step::Link(root) => {
                let _ = link(&self.opts(root));
            }
            Step::FailingLink => {
                let own = self.source(root, "extra");
                let aside = self.top.join("aside");
                let moved = fs::rename(&own, &aside).is_ok();
                let _ = link(&self.opts(root));
                if moved {
                    fs::rename(&aside, &own).unwrap();
                }
            }
            Step::Relink(root) => relink_failed = relink(&self.opts(root)).is_err(),
            Step::Update => {
                let done = link_for_update(&self.opts(Root::Repo), &self.path(Root::Repo));
                next.refused = done.err().map(|e| e.to_string());
            }
            Step::Unlink => {
                // As the CLI calls it, with no config.
                let _ = unlink(&DeployOpts {
                    config_path: PathBuf::new(),
                    ..self.opts(Root::Repo)
                });
            }
            Step::Adopt(root) => {
                adopt_failed = adopt_edits(&AdoptEditsOpts {
                    manifest_path: self.top.join("manifest.json"),
                    repo_path: self.path(root),
                    only: Vec::new(),
                    dry_run: false,
                })
                .is_err();
            }
            Step::Edit(_) | Step::Upstream | Step::UpstreamDrop | Step::Delete(_) => {
                unreachable!("not a command")
            }
        }

        for (dst, content) in lost {
            match fs::read_to_string(&dst) {
                Ok(now) if now != content => {
                    return Err(format!("(d) wrote over {dst:?}, whose source is lost"));
                }
                Err(_) => {
                    // The recorded repo's own deploy prunes what it dropped.
                    // And, by design, `relink` removes what it is about to
                    // write again, and a write that fails leaves it missing
                    // until its cause is fixed: what was removed is then still
                    // in a source.
                    let excused = by_recorded
                        || relink_failed && contents(&self.snapshot(), "").any(|c| c == content);
                    if !excused {
                        return Err(format!("(d) removed {dst:?}, whose source is lost"));
                    }
                }
                Ok(_) => {}
            }
        }

        let after = self.manifest();
        if deploys
            && unrecorded
            && after
                .as_ref()
                .is_some_and(|m| !m.entries.is_empty() && m.repo_path != self.path(root))
        {
            return Err("(g) recorded under another checkout's name".to_owned());
        }

        if let Step::Adopt(root) = step {
            for (dst, src) in again {
                if !adopt_failed && fs::read_to_string(&src).ok() != fs::read_to_string(&dst).ok() {
                    return Err(format!("(f) adopt left an edit of {dst:?} behind"));
                }
            }
            let now = self.checkouts();
            for entry in after.iter().flat_map(|m| m.entries.values()) {
                if entry.src.is_absolute() {
                    continue;
                }
                let src = Path::new(root.dir()).join(&entry.src);
                if let Some(content) = now.get(&src)
                    && before.get(&src) != Some(content)
                {
                    let note = (content.clone(), entry.hash_src.clone());
                    next.noted.insert(src, note);
                }
            }
        }

        for (path, content) in &before {
            let Ok(now) = fs::read_to_string(self.top.join(path)) else {
                return Err(format!("(b) removed {path:?}"));
            };
            let adopted_here = matches!(step, Step::Adopt(root) if path.starts_with(root.dir()));
            if now == *content || adopted_here {
                continue;
            }
            // By design, the recorded repo writes through the `nvim` link what
            // it deployed there itself: here, what some commit held.
            let through_link = deploys
                && by_recorded
                && self
                    .world
                    .into
                    .is_some_and(|into| self.top.join(path) == self.source(into, "nvim/init"))
                && next.history.contains(content)
                && fs::read_to_string(self.source(root, "nvim/init"))
                    .is_ok_and(|source| source == now);
            if !through_link {
                return Err(format!("(b) changed {path:?}: {content:?} -> {now:?}"));
            }
        }
        Ok(())
    }

    /// (a)
    fn edits_survive(&self, next: &mut State, step: Step) -> Result<(), String> {
        let found = |mark: &str| contents(&next.files, "").any(|c| c.contains(mark));
        let gone: Vec<String> = next.marks.iter().filter(|m| !found(m)).cloned().collect();
        if gone.is_empty() {
            return Ok(());
        }
        // By design, `unlink` removes what counts as deployed, whether or not
        // a checkout still has it: here the one that held the other copy of an
        // adopted edit is gone.
        if matches!(step, Step::Unlink) && gone.iter().all(|mark| next.halved.contains(mark)) {
            next.marks.retain(|mark| !gone.contains(mark));
            return Ok(());
        }
        Err(format!("(a) lost {gone:?}"))
    }

    /// Whether `update` may leave `dst` unlike its source.
    fn excused(&self, state: &State, dst: &Path) -> bool {
        // Kept as maybe the only copy of what a deleted checkout deployed.
        state.orphans.contains(dst)
            // A file of the checkout linked first, through the `nvim` link,
            // that the configured repo never deployed there.
            || (self.world.first == Root::Clone
                && fs::canonicalize(dst)
                    .is_ok_and(|real| real.starts_with(self.path(Root::Clone))))
    }

    /// (c), where `after` is what an `update` from `state` left, and `refused`
    /// why it did not finish.
    fn up_to_date(
        &self,
        state: &State,
        after: &State,
        refused: Option<&str>,
    ) -> Result<(), String> {
        if state.edits > 0 {
            return Ok(());
        }
        self.restore(&after.files);
        if !self.path(Root::Repo).join(CONFIG_FILE).is_file() {
            return Ok(());
        }
        if let Some(why) = refused {
            // The `nvim` link leads into a deleted checkout, and nothing can be
            // written through it.
            let nvim = self.path(Root::Home).join("nvim");
            if nvim.is_symlink() && !nvim.exists() {
                return Ok(());
            }
            return Err(format!("(c) update failed: {why}"));
        }
        for (src, dst) in self.declared(Root::Repo) {
            if !self.excused(state, &dst) && hash_file(&src).ok() != hash_file(&dst).ok() {
                return Err(format!("(c) {dst:?} is not its source"));
            }
        }
        Ok(())
    }

    fn key(&self, state: &State) -> Key {
        // Without the times, which differ from run to run.
        let manifest = self.manifest().map_or_else(String::new, |m| {
            let entries: Vec<_> = m
                .entries
                .values()
                .map(|e| {
                    let deployed = e.deployed_at != 0;
                    (&e.dst, &e.src, &e.hash_src, &e.hash_dst, deployed)
                })
                .collect();
            format!("{:?} {entries:?}", m.repo_path)
        });
        (
            on_disk(state),
            manifest,
            state.marks.clone(),
            state.edits > 0,
            state.orphans.clone(),
            state.halved.clone(),
            state.history.clone(),
            state.committed.clone(),
            state.noted.clone(),
        )
    }
}

/// The states reached in one world, and where each step led from them.
struct Reached<'a> {
    sandbox: &'a Sandbox,
    ids: HashMap<Key, usize>,
    /// The first is the one every sequence starts from.
    states: Vec<State>,
    /// The state each step run from a state led to, and why it refused.
    taken: HashMap<(usize, Step), (usize, Option<String>)>,
    /// The states the last `update` has been checked from.
    checked: HashSet<usize>,
}

impl<'a> Reached<'a> {
    fn new(sandbox: &'a Sandbox) -> Self {
        let mut reached = Reached {
            sandbox,
            ids: HashMap::new(),
            states: Vec::new(),
            taken: HashMap::new(),
            checked: HashSet::new(),
        };
        let start = sandbox.initial();
        reached.id(start);
        reached
    }

    /// The number of `state`, which is what is on disk.
    fn id(&mut self, state: State) -> usize {
        let next = self.states.len();
        let id = *self.ids.entry(self.sandbox.key(&state)).or_insert(next);
        if id == next {
            self.states.push(state);
        }
        id
    }

    /// Runs `step` from the state `from`, unless it has been: the state it
    /// leads to, and why an `update` refused.
    fn take(&mut self, from: usize, step: Step) -> Result<(usize, Option<String>), String> {
        if let Some(done) = self.taken.get(&(from, step)) {
            return Ok(done.clone());
        }
        let after = self.sandbox.step(&self.states[from], step)?;
        let refused = after.refused.clone();
        let to = self.id(after);
        self.taken.insert((from, step), (to, refused.clone()));
        Ok((to, refused))
    }

    /// One more `update`, which (a), (b) and (d) hold for, then (c) on what it
    /// left, and (e).
    fn check_update(&mut self, from: usize) -> Result<(), String> {
        if !self.checked.insert(from) {
            return Ok(());
        }
        let (mut once, refused) = self.take(from, Step::Update)?;
        self.sandbox
            .up_to_date(&self.states[from], &self.states[once], refused.as_deref())?;
        // A run that takes the manifest over leaves the pruning to the next.
        let repo = self.sandbox.path(Root::Repo);
        if self.states[from]
            .recorded
            .as_ref()
            .is_some_and(|recorded| *recorded != repo)
        {
            once = self.take(once, Step::Update)?.0;
        }
        let twice = self.take(once, Step::Update)?.0;
        if on_disk(&self.states[once]) != on_disk(&self.states[twice]) {
            return Err("(e) a second update changed files".to_owned());
        }
        Ok(())
    }

    fn run(&mut self, steps: &[Step]) -> Result<(), String> {
        let mut at = 0;
        for (n, &step) in steps.iter().enumerate() {
            at = self
                .take(at, step)
                .map_err(|why| format!("{:?}: {why}", &steps[..=n]))?
                .0;
        }
        self.check_update(at)
            .map_err(|why| format!("{steps:?}: {why}"))
    }

    /// Every sequence of up to `depth` steps, going on from each state only
    /// once.
    fn every_sequence(&mut self, depth: usize) -> Result<(), String> {
        let mut seen = HashSet::new();
        let mut level = vec![(0, Vec::new())];
        for _ in 0..depth {
            let mut next = Vec::new();
            for (state, path) in &level {
                for step in STEPS {
                    let mut path: Vec<Step> = path.clone();
                    path.push(step);
                    let (after, _) = self
                        .take(*state, step)
                        .map_err(|why| format!("{path:?}: {why}"))?;
                    if seen.insert(after) {
                        self.check_update(after)
                            .map_err(|why| format!("{path:?}: {why}"))?;
                        next.push((after, path));
                    }
                }
            }
            level = next;
        }
        Ok(())
    }
}

/// [`SAMPLE`] sequences of four to eight steps, from a fixed seed (xorshift).
fn sample() -> Vec<Vec<Step>> {
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut random = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    (0..SAMPLE)
        .map(|_| {
            let length = 4 + random() % 5;
            (0..length)
                .map(|_| STEPS[(random() % STEPS.len() as u64) as usize])
                .collect()
        })
        .collect()
}

#[derive(Default)]
struct Ran {
    named: usize,
    /// Steps run, each from a state it had not been run from.
    steps: usize,
    sampled: usize,
}

/// Everything run in the `n`th world.
fn explore(world: World, n: usize, worlds: usize, sample: &[Vec<Step>]) -> Result<Ran, String> {
    let sandbox = Sandbox::new(world);
    let mut reached = Reached::new(&sandbox);
    let mut ran = Ran::default();
    let in_world = |why: String| format!("{world:?}: {why}");

    let full = if cfg!(target_os = "macos") { 2 } else { 3 };
    let (named, depth) = match world.first {
        Root::Repo => (REPO_FIRST, full),
        _ => (CLONE_FIRST, 2),
    };
    for (name, steps) in named {
        reached
            .run(steps)
            .map_err(|why| in_world(format!("{name}: {why}")))?;
        ran.named += 1;
    }
    reached.every_sequence(depth).map_err(in_world)?;
    for steps in sample.iter().skip(n).step_by(worlds) {
        reached.run(steps).map_err(in_world)?;
        ran.sampled += 1;
    }
    ran.steps = reached.taken.len();
    Ok(ran)
}

#[test]
fn no_sequence_of_commands_loses_or_strands_a_file() {
    let mut worlds = Vec::new();
    for first in [Root::Repo, Root::Clone] {
        for like_home in [true, false] {
            for into in [Some(Root::Clone), Some(Root::Repo), None] {
                worlds.push(World {
                    like_home,
                    into,
                    first,
                });
            }
        }
    }
    let sample = sample();

    let ran: Vec<Result<Ran, String>> = std::thread::scope(|scope| {
        let threads: Vec<_> = worlds
            .iter()
            .enumerate()
            .map(|(n, &world)| {
                let (sample, count) = (&sample, worlds.len());
                scope.spawn(move || explore(world, n, count, sample))
            })
            .collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });

    let mut total = Ran::default();
    for one in ran {
        let one = one.unwrap_or_else(|why| panic!("{why}"));
        total.named += one.named;
        total.steps += one.steps;
        total.sampled += one.sampled;
    }
    // Half the worlds start from each checkout.
    let half = worlds.len() / 2;
    assert_eq!(total.named, half * (REPO_FIRST.len() + CLONE_FIRST.len()));
    assert_eq!(total.sampled, SAMPLE);
    // Far below the number of sequences, since shared states run once, and
    // still far above an empty run.
    assert!(total.steps > 4_000, "{}", total.steps);
}
