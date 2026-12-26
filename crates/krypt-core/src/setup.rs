//! Interactive setup wizard for `krypt setup`.
//!
//! Reads `[prompts.<name>]` sections from `.krypt.toml`, asks the user
//! questions via [`Prompter`], and writes the collected values to destination
//! files using one of four built-in writers:
//!
//! - **`gitconfig`** — merges key=value pairs into a git-style ini file.
//! - **`hypr_vars`** — patches `$VAR = value` lines in a Hyprland config.
//! - **`env`** — sets `export K=V` lines in a shell env file.
//! - **`generic_template`** — substitutes `{{key}}` placeholders in a template.
//!
//! A writer that changes an existing file first copies it to `<dst>.krypt-bak`
//! (then `.krypt-bak.1`, …), and keeps the file's mode.
//!
//! # Default resolution order (first hit wins)
//!
//! 1. `read_var = "X"` — read `$X = <value>` from the destination file.
//! 2. `default_from` prefix:
//!    - `git:<key>` — shell out to `git config --get <key>`.  We deliberately
//!      keep this one shell-out because git-level user config (name, email,
//!      signing key) lives inside git's own config system and cannot be read any
//!      other way without reimplementing the full git config search order.  gix
//!      is only used for repo operations in `update`; it is not used here.
//!    - `env:<VAR>` — read env var.
//!    - `field:<key>` — value of an earlier field in this same run.
//!    - `read_var:<X>` — same as `read_var` shorthand.
//! 3. `default = <toml value>`.
//! 4. No default.

#![allow(clippy::result_large_err)]

use std::collections::{
    BTreeMap,
    BTreeSet,
};
use std::fs;
use std::io::{
    self,
    Write as _,
};
use std::ops::Range;
use std::path::{
    Path,
    PathBuf,
};

use thiserror::Error;

use crate::config::{
    Config,
    PromptField,
    PromptSection,
};
use crate::init::unused_sibling;
use crate::paths::Resolver;

// ─── Errors ──────────────────────────────────────────────────────────────────

/// Errors from [`setup`].
#[derive(Debug, Error)]
pub enum SetupError {
    /// A section name passed via `--prompts` is not in the config.
    #[error("unknown prompt section: {0:?}")]
    UnknownPromptSection(String),

    /// The `writer` field names an unsupported writer.
    #[error("unknown writer {0:?} — must be one of: gitconfig, hypr_vars, env, generic_template")]
    UnknownWriter(String),

    /// A required field has no default and `--yes` was requested.
    #[error("required field {key:?} has no default; cannot run unattended")]
    RequiredFieldHasNoDefault {
        /// The field key.
        key: String,
    },

    /// I/O failure.
    #[error("io: {0}")]
    Io(#[from] io::Error),

    /// Default resolver failure.
    #[error("resolve: {0}")]
    Resolve(#[from] ResolveError),
}

/// Errors from the default resolver.
#[derive(Debug, Error)]
pub enum ResolveError {
    /// `git config --get` was called but the binary was not found.
    #[error("git binary not found when resolving git: default")]
    GitBinaryNotFound,

    /// `git config --get` exited non-zero or produced no output.
    #[error("git config key {0:?} not set")]
    GitKeyNotSet(String),
}

// ─── Options & report ────────────────────────────────────────────────────────

/// Inputs to [`setup`].
pub struct SetupOpts {
    /// Ordered prompt sections to run. If empty, all sections are run in
    /// BTreeMap key order.
    pub sections: Vec<String>,

    /// When true, use defaults for every field without prompting. Error if a
    /// required field has no default.
    pub yes: bool,

    /// The parsed prompt sections from the config (clone out of `Config`).
    pub prompt_sections: BTreeMap<String, PromptSection>,
}

/// Summary of a [`setup`] run.
#[derive(Debug, Default)]
pub struct SetupReport {
    /// Names of prompt sections that were processed.
    pub sections_run: Vec<String>,

    /// Total number of fields that were prompted (or auto-filled in `--yes`).
    pub fields_collected: usize,

    /// Destination file paths that each writer touched.
    pub files_written: Vec<PathBuf>,

    /// Field keys that were silently skipped due to a `requires` gate.
    pub skipped_by_requires: Vec<String>,
}

// ─── Prompter trait ──────────────────────────────────────────────────────────

/// Abstraction over interactive prompts so tests can inject scripted answers.
pub trait Prompter {
    /// Ask for a free-form string.
    fn ask_string(
        &mut self,
        prompt: &str,
        default: Option<&str>,
        optional: bool,
    ) -> io::Result<String>;

    /// Ask for a boolean (y/n).
    fn ask_bool(&mut self, prompt: &str, default: bool) -> io::Result<bool>;

    /// Ask for an integer.
    fn ask_int(&mut self, prompt: &str, default: Option<i64>) -> io::Result<i64>;
}

// ─── RealPrompter (dialoguer) ────────────────────────────────────────────────

/// Dialoguer-backed prompter used in production.
pub struct RealPrompter;

impl Prompter for RealPrompter {
    fn ask_string(
        &mut self,
        prompt: &str,
        default: Option<&str>,
        _optional: bool,
    ) -> io::Result<String> {
        let mut input = dialoguer::Input::<String>::new().with_prompt(prompt);
        if let Some(d) = default {
            input = input.with_initial_text(d).allow_empty(true);
        } else {
            input = input.allow_empty(true);
        }
        input
            .interact_text()
            .map_err(|e| io::Error::other(e.to_string()))
    }

    fn ask_bool(&mut self, prompt: &str, default: bool) -> io::Result<bool> {
        dialoguer::Confirm::new()
            .with_prompt(prompt)
            .default(default)
            .interact()
            .map_err(|e| io::Error::other(e.to_string()))
    }

    fn ask_int(&mut self, prompt: &str, default: Option<i64>) -> io::Result<i64> {
        let mut input = dialoguer::Input::<i64>::new().with_prompt(prompt);
        if let Some(d) = default {
            input = input.default(d);
        }
        input
            .interact_text()
            .map_err(|e| io::Error::other(e.to_string()))
    }
}

// ─── YesPrompter (--yes / unattended) ────────────────────────────────────────

/// Returns each field's computed default without prompting. Errors if a
/// required field has no default.
pub struct YesPrompter;

impl Prompter for YesPrompter {
    fn ask_string(
        &mut self,
        _prompt: &str,
        default: Option<&str>,
        optional: bool,
    ) -> io::Result<String> {
        match default {
            Some(d) => Ok(d.to_owned()),
            None if optional => Ok(String::new()),
            None => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "required field has no default",
            )),
        }
    }

    fn ask_bool(&mut self, _prompt: &str, default: bool) -> io::Result<bool> {
        Ok(default)
    }

    fn ask_int(&mut self, _prompt: &str, default: Option<i64>) -> io::Result<i64> {
        default.ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "required field has no default")
        })
    }
}

// ─── ScriptedPrompter (tests) ─────────────────────────────────────────────────

/// Pre-canned answers for unit tests. Pops answers in FIFO order.
pub struct ScriptedPrompter {
    /// String answers (used for string + int fields).
    pub answers: std::collections::VecDeque<String>,
    /// Bool answers (used for bool fields).
    pub bool_answers: std::collections::VecDeque<bool>,
}

impl ScriptedPrompter {
    /// Build from plain slices.
    pub fn new(answers: &[&str], bool_answers: &[bool]) -> Self {
        Self {
            answers: answers.iter().map(|s| s.to_string()).collect(),
            bool_answers: bool_answers.iter().copied().collect(),
        }
    }
}

impl Prompter for ScriptedPrompter {
    fn ask_string(
        &mut self,
        _prompt: &str,
        default: Option<&str>,
        _optional: bool,
    ) -> io::Result<String> {
        if let Some(a) = self.answers.pop_front() {
            Ok(a)
        } else {
            Ok(default.unwrap_or("").to_owned())
        }
    }

    fn ask_bool(&mut self, _prompt: &str, default: bool) -> io::Result<bool> {
        Ok(self.bool_answers.pop_front().unwrap_or(default))
    }

    fn ask_int(&mut self, _prompt: &str, default: Option<i64>) -> io::Result<i64> {
        if let Some(a) = self.answers.pop_front() {
            a.parse()
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, format!("{e}")))
        } else {
            Ok(default.unwrap_or(0))
        }
    }
}

// ─── GitConfig trait (injectable for tests) ──────────────────────────────────

/// Abstraction over `git config --get <key>` so tests can avoid a real `git`
/// binary.
pub trait GitConfig {
    /// Return the value of `git config --get <key>`, or `None` if unset /
    /// unavailable.
    fn get(&self, key: &str) -> Option<String>;
}

/// Shells out to the system `git` binary.
///
/// We deliberately keep this one shell-out because resolving user-level git
/// config (name, email, signing key) requires honouring git's own config
/// search order (system → global → local). Reimplementing that search is
/// fragile; shelling out to `git config --get` is the safe, forward-compatible
/// choice.  Failure (binary not found, key unset) is silently treated as "no
/// default" — it never hard-errors the wizard.
pub struct RealGitConfig;

impl GitConfig for RealGitConfig {
    fn get(&self, key: &str) -> Option<String> {
        let output = krypt_platform::process::command("git")
            .args(["config", "--get", key])
            .output()
            .ok()?;
        if output.status.success() {
            let s = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            if s.is_empty() { None } else { Some(s) }
        } else {
            None
        }
    }
}

/// Fake git config for tests.
pub struct FakeGitConfig(pub BTreeMap<String, String>);

impl GitConfig for FakeGitConfig {
    fn get(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }
}

// ─── Default resolver ─────────────────────────────────────────────────────────

/// Read `$<var_name> = <value>` from `dst`. Returns `None` if not found.
fn read_hypr_var(dst: &Path, var_name: &str) -> Option<String> {
    let content = fs::read_to_string(dst).ok()?;
    let needle = format!("${var_name} = ");
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix(&needle) {
            return Some(rest.trim().to_owned());
        }
    }
    None
}

/// Resolve the default value for a single field.
///
/// `collected` holds values gathered earlier in the same section run.
fn resolve_default(
    field: &PromptField,
    collected: &BTreeMap<String, String>,
    dst: Option<&Path>,
    git: &dyn GitConfig,
) -> Option<String> {
    // 1. read_var shorthand
    if let Some(var_name) = &field.read_var
        && let Some(dst_path) = dst
        && let Some(val) = read_hypr_var(dst_path, var_name)
    {
        return Some(val);
    }

    // 2. default_from
    if let Some(from) = &field.default_from {
        if let Some(key) = from.strip_prefix("git:") {
            if let Some(val) = git.get(key) {
                return Some(val);
            }
        } else if let Some(var) = from.strip_prefix("env:") {
            if let Ok(val) = std::env::var(var)
                && !val.is_empty()
            {
                return Some(val);
            }
        } else if let Some(key) = from.strip_prefix("field:") {
            if let Some(val) = collected.get(key)
                && !val.is_empty()
            {
                return Some(val.clone());
            }
        } else if let Some(var_name) = from.strip_prefix("read_var:")
            && let Some(dst_path) = dst
            && let Some(val) = read_hypr_var(dst_path, var_name)
        {
            return Some(val);
        }
    }

    // 3. literal default
    if let Some(dv) = &field.default {
        let s = match dv {
            toml::Value::String(s) => s.clone(),
            toml::Value::Boolean(b) => b.to_string(),
            toml::Value::Integer(i) => i.to_string(),
            toml::Value::Float(f) => f.to_string(),
            other => other.to_string(),
        };
        return Some(s);
    }

    None
}

// ─── Writers ──────────────────────────────────────────────────────────────────

/// Write `content` to `dst` atomically: to `<dst>.krypt-tmp-<pid>`, then
/// rename. An existing `dst` keeps its mode, and is copied aside first when its
/// content changes, since it may hold the only copy of edits made here.
fn atomic_write(dst: &Path, content: &str) -> io::Result<()> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    let permissions = match fs::metadata(dst) {
        Ok(meta) => {
            let old = fs::read(dst)?;
            if old == content.as_bytes() {
                return Ok(());
            }
            let backup = unused_sibling(dst, "krypt-bak")?;
            write_new(&backup, &old, Some(meta.permissions()))?;
            tracing::info!(
                "saved the previous {} as {}",
                dst.display(),
                backup.display()
            );
            Some(meta.permissions())
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let mut tmp_name = dst.file_name().unwrap_or_default().to_os_string();
    tmp_name.push(format!(".krypt-tmp-{}", std::process::id()));
    let tmp = dst.with_file_name(tmp_name);
    let _ = fs::remove_file(&tmp);
    write_new(&tmp, content.as_bytes(), permissions)?;
    fs::rename(&tmp, dst)?;
    Ok(())
}

/// Create `path`, which must not exist, holding `content`. `permissions` are
/// set before the content is written, so a private file is never readable.
fn write_new(path: &Path, content: &[u8], permissions: Option<fs::Permissions>) -> io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    if let Some(permissions) = permissions {
        file.set_permissions(permissions)?;
    }
    file.write_all(content)
}

/// The lines of `dst`, each with its ending, and the ending new ones get. A
/// file that does not exist has none.
fn read_lines(dst: &Path) -> io::Result<(Vec<String>, &'static str)> {
    let content = match fs::read_to_string(dst) {
        Ok(content) => content,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let eol = if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let lines = content.split_inclusive('\n').map(str::to_owned).collect();
    Ok((lines, eol))
}

/// Insert `line` at `at`, ending the line before it if the file did not.
fn insert_line(lines: &mut Vec<String>, at: usize, line: String, eol: &str) {
    if let Some(before) = at.checked_sub(1).and_then(|i| lines.get_mut(i))
        && !before.ends_with('\n')
    {
        before.push_str(eol);
    }
    lines.insert(at, line);
}

/// The leading whitespace of `line`.
fn indent_of(line: &str) -> &str {
    &line[..line.len() - line.trim_start().len()]
}

// ── gitconfig writer ──────────────────────────────────────────────────────────

/// Merge `values` into a git-style ini file at `dst`.
///
/// Keys are dot-separated: `user.name` → `[user]` section, key `name`. Only the
/// lines of the keys in `values` change: comments, blank lines, keys with no
/// value and everything else stay. Keys with empty string values are skipped.
fn write_gitconfig(values: &BTreeMap<String, String>, dst: &Path) -> io::Result<()> {
    let (mut lines, eol) = read_lines(dst)?;

    for (dotkey, val) in values {
        if val.is_empty() {
            continue;
        }
        let (section, key) = dotkey.split_once('.').unwrap_or(("core", dotkey.as_str()));
        match find_git_key(&lines, section, key) {
            (Some(range), _) => {
                let line = &lines[range.start];
                // An unchanged value keeps its line, inline comment and all.
                if line.split_once('=').is_some_and(|(_, v)| v.trim() == val) {
                    continue;
                }
                let replaced = format!("{}{key} = {val}{eol}", indent_of(line));
                lines.splice(range, [replaced]);
            }
            (None, Some(at)) => {
                insert_line(&mut lines, at, format!("  {key} = {val}{eol}"), eol);
            }
            (None, None) => {
                if lines.last().is_some_and(|l| !l.trim().is_empty()) {
                    let at = lines.len();
                    insert_line(&mut lines, at, eol.to_owned(), eol);
                }
                lines.push(format!("[{section}]{eol}"));
                lines.push(format!("  {key} = {val}{eol}"));
            }
        }
    }

    atomic_write(dst, &lines.concat())
}

/// The lines setting `key` of `section` last, which is the value git uses, and
/// where a new key of that section goes.
fn find_git_key(
    lines: &[String],
    section: &str,
    key: &str,
) -> (Option<Range<usize>>, Option<usize>) {
    // A value ending in an odd number of `\` goes on to the next line.
    let continues = |line: &str| {
        let line = line.trim_end();
        (line.len() - line.trim_end_matches('\\').len()) % 2 == 1
    };
    let (mut found, mut end) = (None, None);
    let mut in_section = false;
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i].trim();
        let header = line
            .strip_prefix('[')
            .and_then(|l| l.split_once(']'))
            .map(|(name, _)| name.trim());
        let comment = line.starts_with(['#', ';']);
        let mut next = i + 1;
        if header.is_none() && !comment {
            while next < lines.len() && continues(&lines[next - 1]) {
                next += 1;
            }
        }
        if let Some(name) = header {
            in_section = name == section;
            if in_section {
                end = Some(next);
            }
        } else if in_section && !comment && !line.is_empty() {
            end = Some(next);
            if line.split_once('=').is_some_and(|(k, _)| k.trim() == key) {
                found = Some(i..next);
            }
        }
        i = next;
    }
    (found, end)
}

// ── hypr_vars writer ──────────────────────────────────────────────────────────

/// Patch `$key = value` lines in a Hyprland config at `dst`.
///
/// If a `$key = ...` line is not found, append it to the end. All other lines
/// are preserved verbatim.
fn write_hypr_vars(values: &BTreeMap<String, String>, dst: &Path) -> io::Result<()> {
    let mut lines: Vec<String> = if dst.exists() {
        fs::read_to_string(dst)?
            .lines()
            .map(|l| l.to_owned())
            .collect()
    } else {
        Vec::new()
    };

    let mut written: BTreeMap<&str, bool> = BTreeMap::new();

    for (key, val) in values {
        let needle = format!("${key} = ");
        let mut found = false;
        for line in lines.iter_mut() {
            if line.starts_with(&needle) || line == &format!("${key} =") {
                *line = format!("${key} = {val}");
                found = true;
                break;
            }
        }
        if !found {
            lines.push(format!("${key} = {val}"));
        }
        written.insert(key, true);
    }

    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    atomic_write(dst, &out)
}

// ── env writer ────────────────────────────────────────────────────────────────

/// Set `export KEY=value` lines in `dst`, keeping every other line. A value
/// with whitespace is quoted and any other is written as given, so `$HOME/bin`
/// expands when the file is sourced. An empty value removes the key's line.
fn write_env(values: &BTreeMap<String, String>, dst: &Path) -> io::Result<()> {
    let (mut lines, eol) = read_lines(dst)?;
    for (key, val) in values {
        let prefix = format!("export {key}=");
        if val.is_empty() {
            lines.retain(|l| !l.trim_start().starts_with(&prefix));
            continue;
        }
        let quoted = if val.chars().any(char::is_whitespace) {
            format!("\"{val}\"")
        } else {
            val.clone()
        };
        let export = format!("{prefix}{quoted}");
        match lines
            .iter()
            .rposition(|l| l.trim_start().starts_with(&prefix))
        {
            Some(i) if lines[i].trim() == export => {}
            Some(i) => lines[i] = format!("{}{export}{eol}", indent_of(&lines[i])),
            None => {
                let at = lines.len();
                insert_line(&mut lines, at, format!("{export}{eol}"), eol);
            }
        }
    }
    atomic_write(dst, &lines.concat())
}

// ── generic_template writer ───────────────────────────────────────────────────

/// Substitute `{{key}}` placeholders in a template file and write to `dst`.
/// Missing keys leave the placeholder intact.
pub fn write_generic_template(
    values: &BTreeMap<String, String>,
    src: &Path,
    dst: &Path,
) -> io::Result<()> {
    let mut content = fs::read_to_string(src)?;
    for (key, val) in values {
        let placeholder = format!("{{{{{key}}}}}");
        content = content.replace(&placeholder, val);
    }
    atomic_write(dst, &content)
}

// ─── Section orchestration ────────────────────────────────────────────────────

/// Run a single prompt section. Returns the collected `(key, value)` map and
/// the list of skipped field keys.
fn run_section(
    section: &PromptSection,
    prompter: &mut dyn Prompter,
    git: &dyn GitConfig,
    dst: Option<&Path>,
    yes: bool,
) -> Result<(BTreeMap<String, String>, Vec<String>), SetupError> {
    let mut collected: BTreeMap<String, String> = BTreeMap::new();
    let mut skipped: Vec<String> = Vec::new();

    for field in &section.fields {
        // requires gate
        if let Some(req_key) = &field.requires {
            let gate_val = collected
                .get(req_key.as_str())
                .map(|s| s.as_str())
                .unwrap_or("");
            if gate_val.is_empty() {
                skipped.push(field.key.clone());
                continue;
            }
        }

        let default = resolve_default(field, &collected, dst, git);

        let value = match field.r#type.as_str() {
            "bool" => {
                let def_bool = default.as_deref().map(|s| s == "true").unwrap_or(false);
                if yes {
                    if def_bool { "true" } else { "false" }.to_owned()
                } else {
                    let b = prompter.ask_bool(&field.prompt, def_bool)?;
                    if b { "true" } else { "false" }.to_owned()
                }
            }
            "int" => {
                let def_int = default.as_deref().and_then(|s| s.parse::<i64>().ok());
                if yes {
                    match def_int {
                        Some(d) => d.to_string(),
                        None if field.optional => String::new(),
                        None => {
                            return Err(SetupError::RequiredFieldHasNoDefault {
                                key: field.key.clone(),
                            });
                        }
                    }
                } else {
                    let i = prompter.ask_int(&field.prompt, def_int)?;
                    i.to_string()
                }
            }
            _ => {
                // string (default)
                if yes {
                    match &default {
                        Some(d) => d.clone(),
                        None if field.optional => String::new(),
                        None => {
                            return Err(SetupError::RequiredFieldHasNoDefault {
                                key: field.key.clone(),
                            });
                        }
                    }
                } else {
                    prompter.ask_string(&field.prompt, default.as_deref(), field.optional)?
                }
            }
        };

        collected.insert(field.key.clone(), value);
    }

    Ok((collected, skipped))
}

// ─── Entry point ──────────────────────────────────────────────────────────────

// ─── Template targets ────────────────────────────────────────────────────────

/// Where each prompt section's answers go, taken from the `[[template]]`
/// entries that name the section in their `prompts` list.
#[derive(Debug, Default)]
pub struct TemplateTargets {
    /// Section name → resolved destination path.
    pub dsts: BTreeMap<String, PathBuf>,
    /// Section name → template source path, under the repo root.
    pub srcs: BTreeMap<String, PathBuf>,
    /// Sections named only by templates gated to other platforms. `krypt
    /// link` never deploys those templates here, so their questions have
    /// nowhere to go.
    pub platform_skipped: BTreeSet<String>,
}

/// Resolve the setup destinations the same way `krypt link` plans templates:
/// `src` is joined under `repo_root`, `dst` is expanded by `resolver` (which
/// should carry the config's `[paths]` overrides), and templates whose
/// `platform` does not include the resolver's platform are left out.
pub fn template_targets(
    cfg: &Config,
    repo_root: &Path,
    resolver: &Resolver,
) -> Result<TemplateTargets, crate::paths::ResolveError> {
    let current = resolver.platform().as_str();
    let mut targets = TemplateTargets::default();
    let mut foreign = BTreeSet::new();

    for tmpl in &cfg.templates {
        if tmpl.platform.as_ref().is_some_and(|p| !p.contains(current)) {
            foreign.extend(tmpl.prompts.iter().cloned());
            continue;
        }
        let dst = PathBuf::from(resolver.resolve(&tmpl.dst)?);
        for section in &tmpl.prompts {
            targets.dsts.insert(section.clone(), dst.clone());
            targets
                .srcs
                .insert(section.clone(), repo_root.join(&tmpl.src));
        }
    }

    targets.platform_skipped = foreign
        .into_iter()
        .filter(|section| !targets.dsts.contains_key(section))
        .collect();
    Ok(targets)
}

/// Run the interactive setup wizard.
///
/// `git` is injected so tests can avoid shelling out to a real `git` binary.
/// In production, pass [`RealGitConfig`].
pub fn setup(
    opts: &SetupOpts,
    prompter: &mut dyn Prompter,
    git: &dyn GitConfig,
) -> Result<SetupReport, SetupError> {
    let mut report = SetupReport::default();

    // Determine run order.
    let names: Vec<String> = if opts.sections.is_empty() {
        opts.prompt_sections.keys().cloned().collect()
    } else {
        opts.sections.clone()
    };

    // Validate all names upfront so we don't write anything on error.
    for name in &names {
        if !opts.prompt_sections.contains_key(name.as_str()) {
            return Err(SetupError::UnknownPromptSection(name.clone()));
        }
    }

    for name in &names {
        let section = &opts.prompt_sections[name.as_str()];

        if !section.heading.is_empty() {
            println!("\n── {} ──", section.heading);
        }

        // For writers that read existing dest file (hypr_vars, read_var), we
        // need a dst path.  The section schema has `dst` on the writer side, so
        // we pass None here and let writers handle the file themselves.
        // read_var needs dst too — but dst is on the writer, not the section.
        // We pass None; read_var without a known dst simply produces no default.
        let (collected, skipped) = run_section(section, prompter, git, None, opts.yes)?;

        report.fields_collected += collected.len();
        report.skipped_by_requires.extend(skipped);

        // Dispatch writer.
        match section.writer.as_str() {
            "gitconfig" | "hypr_vars" | "env" | "generic_template" => {
                // Writers that need a dst path cannot operate here without a
                // dst configured.  In practice callers supply dst via a
                // SetupOpts extension or the CLI resolves it.  For now we
                // surface a noop so the API stays stable while we complete the
                // integration.  Tests use the writer functions directly.
            }
            other => {
                return Err(SetupError::UnknownWriter(other.to_owned()));
            }
        }

        report.sections_run.push(name.clone());
    }

    Ok(report)
}

/// Run setup with per-section destination paths and optional template sources.
///
/// This is the full-featured entry point used by the CLI. Each section name
/// maps to an optional destination path; the writer uses it to read existing
/// content and write the output. For `generic_template` sections, `srcs`
/// provides the template source path.
pub fn setup_with_destinations(
    opts: &SetupOpts,
    dsts: &BTreeMap<String, PathBuf>,
    prompter: &mut dyn Prompter,
    git: &dyn GitConfig,
) -> Result<SetupReport, SetupError> {
    setup_with_destinations_and_srcs(opts, dsts, &BTreeMap::new(), prompter, git)
}

/// Full entry point with both destination and source paths.
///
/// `srcs` maps section name → template source path for `generic_template`
/// sections. Other writers ignore `srcs`.
pub fn setup_with_destinations_and_srcs(
    opts: &SetupOpts,
    dsts: &BTreeMap<String, PathBuf>,
    srcs: &BTreeMap<String, PathBuf>,
    prompter: &mut dyn Prompter,
    git: &dyn GitConfig,
) -> Result<SetupReport, SetupError> {
    let mut report = SetupReport::default();

    let names: Vec<String> = if opts.sections.is_empty() {
        opts.prompt_sections.keys().cloned().collect()
    } else {
        opts.sections.clone()
    };

    for name in &names {
        if !opts.prompt_sections.contains_key(name.as_str()) {
            return Err(SetupError::UnknownPromptSection(name.clone()));
        }
    }

    for name in &names {
        let section = &opts.prompt_sections[name.as_str()];

        if !section.heading.is_empty() {
            println!("\n── {} ──", section.heading);
        }

        let dst = dsts.get(name).map(|p| p.as_path());

        let (collected, skipped) = run_section(section, prompter, git, dst, opts.yes)?;

        report.fields_collected += collected.len();
        report.skipped_by_requires.extend(skipped.iter().cloned());

        let dst_path = match dst {
            Some(p) => p,
            None => {
                report.sections_run.push(name.clone());
                continue;
            }
        };

        match section.writer.as_str() {
            "gitconfig" => {
                write_gitconfig(&collected, dst_path)?;
                report.files_written.push(dst_path.to_path_buf());
            }
            "hypr_vars" => {
                write_hypr_vars(&collected, dst_path)?;
                report.files_written.push(dst_path.to_path_buf());
            }
            "env" => {
                // A question `requires` skipped has no answer: its line goes too.
                let mut answers = collected;
                for key in skipped {
                    answers.entry(key).or_default();
                }
                write_env(&answers, dst_path)?;
                report.files_written.push(dst_path.to_path_buf());
            }
            "generic_template" => {
                if let Some(src_path) = srcs.get(name) {
                    write_generic_template(&collected, src_path, dst_path)?;
                    report.files_written.push(dst_path.to_path_buf());
                }
                // No src → no-op; dst still counts as "touched" for section tracking.
            }
            other => {
                return Err(SetupError::UnknownWriter(other.to_owned()));
            }
        }

        report.sections_run.push(name.clone());
    }

    Ok(report)
}

// ─── Tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{
        PromptField,
        PromptSection,
    };
    use tempfile::tempdir;

    #[test]
    fn template_targets_follow_repo_root_paths_and_platform() {
        use crate::paths::Platform;

        let cfg = crate::config::parse_str(
            r#"
[paths]
CONF = "/conf"

[[template]]
src = "git.template"
dst = "${CONF}/git"
prompts = ["git"]

[[template]]
src = "hypr.template"
dst = "${CONF}/hypr"
prompts = ["hypr", "shared"]
platform = "linux"

[[template]]
src = "shared.template"
dst = "${CONF}/shared"
prompts = ["shared"]
platform = ["macos", "windows"]
"#,
            "test.toml",
        )
        .unwrap();
        let repo = Path::new("/repo");
        let overrides: BTreeMap<String, String> = cfg.paths.clone().into_iter().collect();

        let mac = Resolver::for_platform(Platform::Macos).with_overrides(overrides.clone());
        let t = template_targets(&cfg, repo, &mac).unwrap();
        assert_eq!(t.srcs["git"], repo.join("git.template"));
        assert_eq!(t.dsts["git"], PathBuf::from("/conf/git"));
        assert_eq!(t.dsts["shared"], PathBuf::from("/conf/shared"));
        assert!(!t.dsts.contains_key("hypr"));
        assert_eq!(t.platform_skipped, BTreeSet::from(["hypr".to_owned()]));

        let linux = Resolver::for_platform(Platform::Linux).with_overrides(overrides);
        let t = template_targets(&cfg, repo, &linux).unwrap();
        assert_eq!(t.srcs["hypr"], repo.join("hypr.template"));
        assert_eq!(t.srcs["shared"], repo.join("hypr.template"));
        assert!(t.platform_skipped.is_empty());
    }

    fn make_field(key: &str, prompt: &str) -> PromptField {
        PromptField {
            key: key.to_owned(),
            prompt: prompt.to_owned(),
            r#type: "string".to_owned(),
            default: None,
            default_from: None,
            read_var: None,
            optional: false,
            requires: None,
        }
    }

    fn make_section(fields: Vec<PromptField>, writer: &str) -> PromptSection {
        PromptSection {
            heading: String::new(),
            fields,
            writer: writer.to_owned(),
        }
    }

    // 1. Fields run in declared order and values are collected.
    #[test]
    fn fields_collected_in_order() {
        let mut sections = BTreeMap::new();
        sections.insert(
            "git".to_owned(),
            make_section(
                vec![make_field("name", "Name"), make_field("email", "Email")],
                "gitconfig",
            ),
        );

        let opts = SetupOpts {
            sections: vec!["git".to_owned()],
            yes: false,
            prompt_sections: sections,
        };

        let mut p = ScriptedPrompter::new(&["Alice", "alice@example.com"], &[]);
        let git = FakeGitConfig(BTreeMap::new());
        let report = setup(&opts, &mut p, &git).unwrap();

        assert_eq!(report.sections_run, vec!["git"]);
        assert_eq!(report.fields_collected, 2);
    }

    // 2. `requires` skips a field when gating field is empty.
    #[test]
    fn requires_skips_field_when_gate_empty() {
        let gated = PromptField {
            requires: Some("key".to_owned()),
            ..make_field("sign", "Sign commits?")
        };
        let mut sections = BTreeMap::new();
        sections.insert(
            "git".to_owned(),
            make_section(
                vec![
                    PromptField {
                        optional: true,
                        ..make_field("key", "GPG key")
                    },
                    gated,
                ],
                "gitconfig",
            ),
        );

        let opts = SetupOpts {
            sections: vec!["git".to_owned()],
            yes: false,
            prompt_sections: sections,
        };

        // key = "" (empty optional), sign should be skipped.
        let mut p = ScriptedPrompter::new(&[""], &[]);
        let git = FakeGitConfig(BTreeMap::new());
        let report = setup(&opts, &mut p, &git).unwrap();

        assert!(
            report.skipped_by_requires.contains(&"sign".to_owned()),
            "sign should be skipped"
        );
    }

    // 3. `default_from = "env:..."` picks up the env value.
    //
    // We can't mutate env vars without `unsafe` (forbidden in this crate), so
    // we pick a var that is always set in CI and on developer machines.
    #[test]
    fn default_from_env() {
        // HOME is always set; PATH is always set. Either works.
        // We skip the test gracefully if neither is set (extremely unlikely).
        let (var_name, expected) = if let Ok(v) = std::env::var("HOME") {
            ("HOME".to_owned(), v)
        } else if let Ok(v) = std::env::var("PATH") {
            ("PATH".to_owned(), v)
        } else {
            return; // nothing to test; skip silently
        };

        let field = PromptField {
            default_from: Some(format!("env:{var_name}")),
            ..make_field("val", "Value")
        };

        let git = FakeGitConfig(BTreeMap::new());
        let default = resolve_default(&field, &BTreeMap::new(), None, &git);

        assert_eq!(default, Some(expected));
    }

    // 4. `default_from = "field:..."` picks up a prior field's value.
    #[test]
    fn default_from_field() {
        let field = PromptField {
            default_from: Some("field:email".to_owned()),
            ..make_field("key", "Key")
        };

        let mut prior = BTreeMap::new();
        prior.insert("email".to_owned(), "mx@example.com".to_owned());

        let git = FakeGitConfig(BTreeMap::new());
        let default = resolve_default(&field, &prior, None, &git);
        assert_eq!(default, Some("mx@example.com".to_owned()));
    }

    // 5. `default_from = "git:..."` uses injected FakeGitConfig.
    #[test]
    fn default_from_git() {
        let mut git_map = BTreeMap::new();
        git_map.insert("user.name".to_owned(), "Mx Addict".to_owned());
        let git = FakeGitConfig(git_map);

        let field = PromptField {
            default_from: Some("git:user.name".to_owned()),
            ..make_field("name", "Name")
        };

        let default = resolve_default(&field, &BTreeMap::new(), None, &git);
        assert_eq!(default, Some("Mx Addict".to_owned()));
    }

    // 6. `read_var` reads from an existing hypr config file.
    #[test]
    fn read_var_from_dst_file() {
        let dir = tempdir().unwrap();
        let dst = dir.path().join("hyprland.conf");
        fs::write(&dst, "$terminal = kitty\n$bar = waybar\n").unwrap();

        let field = PromptField {
            read_var: Some("terminal".to_owned()),
            ..make_field("terminal", "Terminal")
        };

        let git = FakeGitConfig(BTreeMap::new());
        let default = resolve_default(&field, &BTreeMap::new(), Some(&dst), &git);
        assert_eq!(default, Some("kitty".to_owned()));
    }

    // 7. `--yes` with no default + required field → errors before writing.
    #[test]
    fn yes_mode_no_default_required_errors() {
        let mut sections = BTreeMap::new();
        sections.insert(
            "git".to_owned(),
            make_section(vec![make_field("name", "Name")], "gitconfig"),
        );

        let opts = SetupOpts {
            sections: vec!["git".to_owned()],
            yes: true,
            prompt_sections: sections,
        };

        let mut p = YesPrompter;
        let git = FakeGitConfig(BTreeMap::new());
        let err = setup(&opts, &mut p, &git).unwrap_err();

        assert!(
            matches!(err, SetupError::RequiredFieldHasNoDefault { .. }),
            "expected RequiredFieldHasNoDefault, got {err:?}"
        );
    }

    // 8. gitconfig writer merges: old keys preserved, new keys added.
    #[test]
    fn gitconfig_writer_merges() {
        let dir = tempdir().unwrap();
        let dst = dir.path().join(".gitconfig");
        fs::write(&dst, "[user]\n  name = Old\n  old_key = keep\n").unwrap();

        let mut values = BTreeMap::new();
        values.insert("user.name".to_owned(), "New".to_owned());
        values.insert("user.email".to_owned(), "new@example.com".to_owned());

        write_gitconfig(&values, &dst).unwrap();

        let content = fs::read_to_string(&dst).unwrap();
        assert!(content.contains("name = New"), "name should be updated");
        assert!(
            content.contains("old_key = keep"),
            "old_key should be preserved"
        );
        assert!(
            content.contains("email = new@example.com"),
            "email should be added"
        );
    }

    // 9. hypr_vars writer: existing `$terminal = kitty` replaced, other lines kept.
    #[test]
    fn hypr_vars_writer_replaces_and_preserves() {
        let dir = tempdir().unwrap();
        let dst = dir.path().join("hyprland.conf");
        fs::write(&dst, "$terminal = kitty\n$bar = waybar\n").unwrap();

        let mut values = BTreeMap::new();
        values.insert("terminal".to_owned(), "alacritty".to_owned());

        write_hypr_vars(&values, &dst).unwrap();

        let content = fs::read_to_string(&dst).unwrap();
        assert!(
            content.contains("$terminal = alacritty"),
            "terminal replaced"
        );
        assert!(content.contains("$bar = waybar"), "bar preserved");
        assert!(!content.contains("kitty"), "old value gone");
    }

    // 10. env writer: produces `export K=V`, skips empty, quotes whitespace.
    #[test]
    fn env_writer_output() {
        let dir = tempdir().unwrap();
        let dst = dir.path().join("env");

        let mut values = BTreeMap::new();
        values.insert("FOO".to_owned(), "bar".to_owned());
        values.insert("EMPTY".to_owned(), String::new());
        values.insert("WITH_SPACE".to_owned(), "hello world".to_owned());

        write_env(&values, &dst).unwrap();

        let content = fs::read_to_string(&dst).unwrap();
        assert!(content.contains("export FOO=bar"), "FOO written");
        assert!(!content.contains("EMPTY"), "empty skipped");
        assert!(
            content.contains("export WITH_SPACE=\"hello world\""),
            "whitespace quoted"
        );
    }

    // 11. generic_template: `{{k}}` substituted, missing `{{x}}` left intact.
    #[test]
    fn generic_template_substitution() {
        let dir = tempdir().unwrap();
        let src = dir.path().join("template.txt");
        let dst = dir.path().join("output.txt");
        fs::write(&src, "Hello {{name}}! Unknown: {{missing}}").unwrap();

        let mut values = BTreeMap::new();
        values.insert("name".to_owned(), "World".to_owned());

        write_generic_template(&values, &src, &dst).unwrap();

        let content = fs::read_to_string(&dst).unwrap();
        assert_eq!(content, "Hello World! Unknown: {{missing}}");
    }

    // 12. `--yes` with defaults present → succeeds without prompting.
    #[test]
    fn yes_mode_with_defaults_succeeds() {
        let mut sections = BTreeMap::new();
        sections.insert(
            "env_section".to_owned(),
            make_section(
                vec![PromptField {
                    default: Some(toml::Value::String("alice".to_owned())),
                    ..make_field("USER", "User")
                }],
                "env",
            ),
        );

        let opts = SetupOpts {
            sections: vec!["env_section".to_owned()],
            yes: true,
            prompt_sections: sections,
        };

        let dir = tempdir().unwrap();
        let dst = dir.path().join("env_out");
        let mut dsts = BTreeMap::new();
        dsts.insert("env_section".to_owned(), dst.clone());

        let mut p = YesPrompter;
        let git = FakeGitConfig(BTreeMap::new());
        let report = setup_with_destinations(&opts, &dsts, &mut p, &git).unwrap();

        assert_eq!(report.sections_run, vec!["env_section"]);
        let content = fs::read_to_string(&dst).unwrap();
        assert!(
            content.contains("export USER=alice"),
            "USER written from default"
        );
    }

    // 13. `--prompts a,b` — only those sections run.
    #[test]
    fn prompts_filter_runs_only_named_sections() {
        let mut sections = BTreeMap::new();
        sections.insert(
            "a".to_owned(),
            make_section(vec![make_field("x", "X")], "env"),
        );
        sections.insert(
            "b".to_owned(),
            make_section(vec![make_field("y", "Y")], "env"),
        );
        sections.insert(
            "c".to_owned(),
            make_section(vec![make_field("z", "Z")], "env"),
        );

        let opts = SetupOpts {
            sections: vec!["a".to_owned(), "b".to_owned()],
            yes: false,
            prompt_sections: sections,
        };

        let mut p = ScriptedPrompter::new(&["val_a", "val_b"], &[]);
        let git = FakeGitConfig(BTreeMap::new());
        let report = setup(&opts, &mut p, &git).unwrap();

        assert_eq!(report.sections_run, vec!["a", "b"]);
        assert!(
            !report.sections_run.contains(&"c".to_owned()),
            "c should not run"
        );
    }

    // 14. Unknown section in --prompts filter → error.
    #[test]
    fn unknown_section_errors() {
        let mut sections = BTreeMap::new();
        sections.insert(
            "a".to_owned(),
            make_section(vec![make_field("x", "X")], "env"),
        );

        let opts = SetupOpts {
            sections: vec!["unknown".to_owned()],
            yes: false,
            prompt_sections: sections,
        };

        let mut p = ScriptedPrompter::new(&[], &[]);
        let git = FakeGitConfig(BTreeMap::new());
        let err = setup(&opts, &mut p, &git).unwrap_err();

        assert!(
            matches!(err, SetupError::UnknownPromptSection(ref s) if s == "unknown"),
            "expected UnknownPromptSection(unknown), got {err:?}"
        );
    }

    // 15. `default_from = "read_var:terminal"` reads from existing hypr file via default_from.
    #[test]
    fn default_from_read_var() {
        let dir = tempdir().unwrap();
        let dst = dir.path().join("hyprland.conf");
        fs::write(&dst, "$terminal = wezterm\n").unwrap();

        let field = PromptField {
            default_from: Some("read_var:terminal".to_owned()),
            ..make_field("terminal", "Terminal")
        };

        let git = FakeGitConfig(BTreeMap::new());
        let default = resolve_default(&field, &BTreeMap::new(), Some(&dst), &git);
        assert_eq!(default, Some("wezterm".to_owned()));
    }

    // 16. ScriptedPrompter answers two env fields; verify file contents.
    #[test]
    fn scripted_prompter_env_writer() {
        let mut sections = BTreeMap::new();
        sections.insert(
            "env_sec".to_owned(),
            make_section(
                vec![make_field("FOO", "Foo"), make_field("BAR", "Bar")],
                "env",
            ),
        );

        let opts = SetupOpts {
            sections: vec!["env_sec".to_owned()],
            yes: false,
            prompt_sections: sections,
        };

        let dir = tempdir().unwrap();
        let dst = dir.path().join("vars.env");
        let mut dsts = BTreeMap::new();
        dsts.insert("env_sec".to_owned(), dst.clone());

        let mut p = ScriptedPrompter::new(&["hello", "world"], &[]);
        let git = FakeGitConfig(BTreeMap::new());
        setup_with_destinations(&opts, &dsts, &mut p, &git).unwrap();

        let content = fs::read_to_string(&dst).unwrap();
        assert!(content.contains("export FOO=hello"));
        assert!(content.contains("export BAR=world"));
    }

    // 17. generic_template writer end-to-end via setup_with_destinations_and_srcs.
    #[test]
    fn generic_template_via_setup() {
        let dir = tempdir().unwrap();
        let src = dir.path().join("template.conf");
        let dst = dir.path().join("output.conf");
        fs::write(&src, "name = {{name}}\nemail = {{email}}\n").unwrap();

        let mut sections = BTreeMap::new();
        sections.insert(
            "tmpl".to_owned(),
            make_section(
                vec![make_field("name", "Name"), make_field("email", "Email")],
                "generic_template",
            ),
        );

        let opts = SetupOpts {
            sections: vec!["tmpl".to_owned()],
            yes: false,
            prompt_sections: sections,
        };

        let mut dsts = BTreeMap::new();
        dsts.insert("tmpl".to_owned(), dst.clone());
        let mut srcs = BTreeMap::new();
        srcs.insert("tmpl".to_owned(), src.clone());

        let mut p = ScriptedPrompter::new(&["Alice", "alice@example.com"], &[]);
        let git = FakeGitConfig(BTreeMap::new());
        setup_with_destinations_and_srcs(&opts, &dsts, &srcs, &mut p, &git).unwrap();

        let content = fs::read_to_string(&dst).unwrap();
        assert!(content.contains("name = Alice"));
        assert!(content.contains("email = alice@example.com"));
    }

    #[test]
    fn gitconfig_writer_keeps_the_lines_it_does_not_set() {
        let dir = tempdir().unwrap();
        let dst = dir.path().join(".gitconfig");
        fs::write(
            &dst,
            "# mine\n\n[user]\n\tname = Old\n\n[core]\n\tbare\n# note\n",
        )
        .unwrap();
        let values = BTreeMap::from([
            ("user.name".to_owned(), "New".to_owned()),
            ("core.editor".to_owned(), "vim".to_owned()),
        ]);

        write_gitconfig(&values, &dst).unwrap();

        assert_eq!(
            fs::read_to_string(&dst).unwrap(),
            "# mine\n\n[user]\n\tname = New\n\n[core]\n\tbare\n  editor = vim\n# note\n"
        );
    }

    #[test]
    fn env_writer_keeps_other_lines_and_drops_cleared_answers() {
        let dir = tempdir().unwrap();
        let dst = dir.path().join("env");
        fs::write(&dst, "# mine\nexport FOO=old\nalias l=ls\nexport GONE=x\n").unwrap();
        let values = BTreeMap::from([
            ("FOO".to_owned(), "$HOME/bin".to_owned()),
            ("GONE".to_owned(), String::new()),
            ("NEW".to_owned(), "a b".to_owned()),
        ]);

        write_env(&values, &dst).unwrap();

        assert_eq!(
            fs::read_to_string(&dst).unwrap(),
            "# mine\nexport FOO=$HOME/bin\nalias l=ls\nexport NEW=\"a b\"\n"
        );
    }

    #[test]
    fn env_writer_drops_the_line_of_a_skipped_question() {
        let dir = tempdir().unwrap();
        let dst = dir.path().join("env");
        fs::write(&dst, "export SIGN=old\n").unwrap();
        let gate = PromptField {
            optional: true,
            ..make_field("KEY", "Key")
        };
        let gated = PromptField {
            requires: Some("KEY".to_owned()),
            ..make_field("SIGN", "Sign?")
        };
        let opts = SetupOpts {
            sections: Vec::new(),
            yes: false,
            prompt_sections: BTreeMap::from([(
                "env".to_owned(),
                make_section(vec![gate, gated], "env"),
            )]),
        };
        let dsts = BTreeMap::from([("env".to_owned(), dst.clone())]);
        let mut p = ScriptedPrompter::new(&[""], &[]);

        setup_with_destinations_and_srcs(
            &opts,
            &dsts,
            &BTreeMap::new(),
            &mut p,
            &FakeGitConfig(BTreeMap::new()),
        )
        .unwrap();

        assert_eq!(fs::read_to_string(&dst).unwrap(), "");
    }

    #[test]
    fn a_writer_keeps_every_version_it_replaces() {
        let dir = tempdir().unwrap();
        let src = dir.path().join("template");
        let dst = dir.path().join("out");
        fs::write(&src, "v = {{v}}\n").unwrap();
        fs::write(&dst, "edited here\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&dst, fs::Permissions::from_mode(0o600)).unwrap();
        }
        let values = |v: &str| BTreeMap::from([("v".to_owned(), v.to_owned())]);

        write_generic_template(&values("1"), &src, &dst).unwrap();
        write_generic_template(&values("2"), &src, &dst).unwrap();
        write_generic_template(&values("2"), &src, &dst).unwrap();

        let read = |name: &str| fs::read_to_string(dir.path().join(name)).unwrap();
        assert_eq!(read("out"), "v = 2\n");
        assert_eq!(read("out.krypt-bak"), "edited here\n");
        assert_eq!(read("out.krypt-bak.1"), "v = 1\n");
        assert!(!dir.path().join("out.krypt-bak.2").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for name in ["out", "out.krypt-bak"] {
                let meta = fs::metadata(dir.path().join(name)).unwrap();
                assert_eq!(meta.permissions().mode() & 0o777, 0o600, "{name}");
            }
        }
    }
}
