//! `krypt` — cross-platform, config-driven dotfiles manager.
//!
//! This is the CLI entrypoint. Real logic lives in `krypt-core`. This crate
//! is intentionally thin: clap wiring + delegation.

mod docgen;

use std::fs;
use std::io::Write as _;
use std::path::{
    Path,
    PathBuf,
};
use std::process::ExitCode;
use std::time::{
    Duration,
    SystemTime,
    UNIX_EPOCH,
};

use clap::{
    Parser,
    Subcommand,
    ValueEnum,
};
use clap_complete::Shell;
use color_eyre::Result;
use krypt_core::adopt::{
    AdoptEditsOpts,
    AdoptError,
    AdoptOpts,
    adopt,
    adopt_edits,
    same_path,
};
use krypt_core::battery::{
    BatteryError,
    BatteryReader,
    default_reader,
};
use krypt_core::copy::ExecError;
use krypt_core::deploy::{
    DeployError,
    DeployOpts,
    LinkReport,
    UnlinkReport,
    link,
    relink,
    unlink,
};
use krypt_core::dispatch::{
    DispatchError,
    DispatchOpts,
    list_in_group,
    run_in_group,
};
use krypt_core::doctor::{
    DoctorOpts,
    doctor,
};
use krypt_core::init::{
    InitError,
    InitOpts,
    init,
};
use krypt_core::manifest::{
    DriftStatus,
    Manifest,
    detect_drift,
};
use krypt_core::notify::{
    AutoNotifier,
    NotifyBackend,
    detect,
};
use krypt_core::paths::{
    Platform,
    Resolver,
};
use krypt_core::runner::Notifier as _;
use krypt_core::setup::{
    RealGitConfig,
    RealPrompter,
    SetupError,
    SetupOpts,
    YesPrompter,
};
use krypt_core::tool_config::ToolConfig;
use krypt_core::update::{
    HookSummary,
    UpdateError,
    UpdateOpts,
    update,
};
use krypt_pkg::deps::{
    DepsError,
    DepsOpts,
    check_deps,
    install_deps,
};
use krypt_pkg::manager::RealRunner;

#[derive(Copy, Clone, Debug, ValueEnum)]
enum PlatformArg {
    Linux,
    Macos,
    Windows,
}

impl From<PlatformArg> for Platform {
    fn from(p: PlatformArg) -> Self {
        match p {
            PlatformArg::Linux => Platform::Linux,
            PlatformArg::Macos => Platform::Macos,
            PlatformArg::Windows => Platform::Windows,
        }
    }
}

/// The `krypt` command line. Its `--help` summary is the package `description`
/// in `Cargo.toml` (`about` with no value), not this comment.
#[derive(Parser, Debug)]
#[command(
    name    = "krypt",
    version,
    about,
    long_about = None,
    propagate_version = true,
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,

    /// Print the completion script for SHELL and exit.
    #[arg(long, value_enum, value_name = "SHELL", exclusive = true)]
    completions: Option<Shell>,

    /// Print the krypt man page and exit.
    #[arg(long, exclusive = true)]
    man: bool,

    /// Write the man pages of krypt and its subcommands into DIR and exit.
    #[arg(long, value_name = "DIR", exclusive = true)]
    man_dir: Option<PathBuf>,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Print version information and exit.
    Version,

    /// Parse and validate a `.krypt.toml` file.
    ///
    /// Exits 0 on success, non-zero with a pretty error on failure.
    Validate {
        /// Path to the config file to check. Defaults to `.krypt.toml` in
        /// the current directory, else the repo `krypt init` recorded.
        path: Option<PathBuf>,
    },

    /// Resolve and print every known path variable.
    ///
    /// Useful for sanity-checking that XDG paths land where you expect on
    /// the current host, and for debugging `[paths]` overrides.
    Paths {
        /// Apply `[paths]` overrides from this config. Defaults to
        /// `.krypt.toml` in the current directory, else the repo `krypt init`
        /// recorded, when either exists. Pass `--no-config` to skip.
        #[arg(long)]
        config: Option<PathBuf>,

        /// Don't read overrides from any config file.
        #[arg(long, conflicts_with = "config")]
        no_config: bool,
    },

    /// Compare deployed files on disk against the manifest.
    ///
    /// Reports each entry as `clean`, `drifted` (hash mismatch), or
    /// `missing` (file gone). Exits 0 on clean, 1 if any drift found.
    Diff {
        /// Path to the manifest. Defaults to
        /// `${XDG_STATE}/krypt/manifest.json`.
        #[arg(long)]
        manifest: Option<PathBuf>,
    },

    /// Deploy every entry in `.krypt.toml`. Idempotent.
    ///
    /// Re-deploys files whose destination matches the manifest hash, or
    /// already holds the source's content, silently. Conflicts
    /// (destinations with any other content) are skipped unless `--force`
    /// is set.
    ///
    /// Manifest entries the config no longer produces are pruned: a file
    /// still as krypt wrote it is deleted, an edited one is left in place.
    /// Not done when `--platform` overrides the host. Nothing is deleted
    /// either, with a warning saying why, while the deployed files came from
    /// another repo that is still there, an `include` matches no file, or a
    /// `src_glob` they came from matches none. Files deployed from a repo that
    /// is gone are left on disk.
    Link(DeployArgs),

    /// Remove every file recorded in the manifest.
    ///
    /// Drifted destinations are kept by default — pass `--force` to
    /// delete them anyway. Edited `[[template]]` destinations are always kept,
    /// as is a file `adopt` imported that no `link` has written since.
    Unlink {
        /// Manifest path. Defaults to `${XDG_STATE}/krypt/manifest.json`.
        #[arg(long)]
        manifest: Option<PathBuf>,
        /// Don't touch disk; print what would be removed.
        #[arg(long)]
        dry_run: bool,
        /// Delete drifted destinations too.
        #[arg(long)]
        force: bool,
    },

    /// `unlink` followed by `link`. Useful after big `.krypt.toml`
    /// edits where you want a clean re-deploy.
    Relink(DeployArgs),

    /// Clone a dotfiles repo and write the tool config.
    ///
    /// After `init`, run `krypt link` from anywhere to deploy your dotfiles;
    /// commands find the repo through the tool config it writes.
    Init(InitArgs),

    /// Pull the dotfiles repo and re-deploy.
    ///
    /// Reads the tool config to find the repo, fast-forward-pulls it via gix
    /// (HTTPS only — no SSH; see `krypt init --help`), then re-runs `link`.
    ///
    /// Refuses to run while the repo has uncommitted changes, or untracked
    /// files in the way of what the new commits write: commit, move or discard
    /// them first.
    Update(UpdateArgs),

    /// Copy files from their deployed location into the dotfiles repo.
    ///
    /// With no PATHS, copies the edits of every deployed file that changed
    /// since `krypt link` wrote it back to its source in the repo, and
    /// refreshes the manifest. `[[template]]` destinations are left out: they
    /// hold per-machine values (a git identity, a monitor layout) that do not
    /// belong in the template.
    ///
    /// With PATHS, each one krypt deployed has its edits copied back —
    /// a template destination too, when named — and each one it did not is
    /// imported into the repo as a new source (the repo-relative path is its
    /// path under `$HOME`), recorded in the manifest, and a `[[link]]` block
    /// to paste into `.krypt.toml` is printed. Files are copied, never moved.
    #[command(name = "adopt", alias = "adopt-edits")]
    Adopt(AdoptArgs),

    /// Run a full diagnostic health-check.
    ///
    /// Prints one status line per check. Use `--json` for machine-readable
    /// output suitable for bug reports or scripting. Exits 0 when all
    /// checks pass, 1 when one or more need attention.
    Doctor(DoctorArgs),

    /// Run the interactive setup wizard defined by `[prompts.*]` sections.
    ///
    /// Reads prompt sections from `.krypt.toml`, asks the user questions, and
    /// writes the collected values to destination files using the section's
    /// configured writer (gitconfig, hypr_vars, env, generic_template), then
    /// runs the `[[hook]] when = "post-setup"` hooks.
    Setup(SetupArgs),

    /// Install packages listed in `[[deps]]` using the appropriate package manager.
    ///
    /// Each group is installed by the first manager detected on this OS that
    /// lists packages for it (Windows: scoop, then winget). Use `--manager` to
    /// allow only one. Entries written `cargo:<crate>` are built with
    /// `cargo install --locked` instead. Groups are filtered by
    /// `required_platforms`; use `--group` to target a single group. Use
    /// `--dry-run` to see what would be installed without touching the system,
    /// or `--check` to ask each manager whether it can install every package.
    Deps(DepsArgs),

    /// Send a desktop notification.
    ///
    /// Dispatches a notification via the best available backend for the
    /// current platform. On Linux: `notify-send`. On macOS: `terminal-notifier`
    /// (if installed) or `osascript`. On Windows: PowerShell
    /// `System.Windows.Forms.MessageBox`. Falls back to stderr when nothing
    /// is available.
    ///
    /// Windows note: BurntToast is NOT used — `System.Windows.Forms.MessageBox`
    /// ships with every .NET install. BurntToast requires `Install-Module
    /// BurntToast` and is a third-party dependency.
    ///
    /// Backend values for `--backend`: auto, notify-send, osascript,
    /// terminal-notifier, powershell, stderr.
    Notify(NotifyArgs),

    /// List or run `[[command]] group = "menu"` entries from `.krypt.toml`.
    ///
    /// With no NAME argument, prints all available menus (platform-filtered by
    /// default; use `--all` to show everything). With NAME, runs that menu's
    /// step sequence. Positional arguments after `--` are forwarded to steps as
    /// `{0}`..`{9}`. Use `--dry-run` to print the step plan without executing.
    Menu(MenuArgs),

    /// Report battery status, log readings to a CSV file, or clear the log.
    ///
    /// `krypt battery report` — prints current percentage, status, and
    /// estimated time to empty (when discharging and sysfs data is available).
    ///
    /// `krypt battery log [--log-file <path>]` — appends one CSV row to the
    /// log file (default: `~/.local/log/bathist.log`), creating the file and
    /// its parent directories if needed. Compatible with the `.batlog` bash
    /// script format.
    ///
    /// `krypt battery clear [--log-file <path>]` — deletes the log file.
    Battery(BatteryArgs),

    /// Run a command from any `[[command]]` group in `.krypt.toml`.
    ///
    /// `krypt <group>` lists commands in that group. `krypt <group> <name>`
    /// runs the named command. `--dry-run` prints the plan without executing.
    /// Args after `--` are forwarded to steps as `{0}`..`{9}`.
    #[command(external_subcommand)]
    External(Vec<String>),
}

#[derive(clap::Args, Debug)]
struct InitArgs {
    /// Remote URL to clone (positional).
    #[arg(conflicts_with = "from")]
    url: Option<String>,

    /// Remote URL to clone (flag form — alias for the positional URL).
    #[arg(long, conflicts_with = "url")]
    from: Option<String>,

    /// Create an empty `.krypt.toml` stub without cloning. Mutually
    /// exclusive with providing a URL.
    #[arg(long, conflicts_with = "url", conflicts_with = "from")]
    bare: bool,

    /// Replace the repo path if it already exists. The old directory is moved
    /// aside, to a name starting `<repo>.old`, and never deleted.
    #[arg(long)]
    force: bool,

    /// Override the default repo path (`${XDG_CONFIG}/krypt/repo`).
    #[arg(long)]
    repo_path: Option<PathBuf>,
}

#[derive(clap::Args, Debug)]
struct UpdateArgs {
    /// Override the path to `.krypt.toml` (defaults to `<repo_path>/.krypt.toml`).
    #[arg(long)]
    config: Option<PathBuf>,

    /// Change nothing: skip the fetch and pull, and plan `link` and the hooks
    /// against the repo as it is checked out now.
    #[arg(long)]
    dry_run: bool,

    /// Skip all post-update hooks.
    #[arg(long)]
    skip_hooks: bool,

    /// On link: overwrite real conflicts. Edited `[[template]]` destinations are
    /// always kept.
    #[arg(long)]
    force: bool,
}

#[derive(clap::Args, Debug)]
struct AdoptArgs {
    /// Files to adopt, at their deployed location. Omit to adopt the edits
    /// of every changed deployed file.
    paths: Vec<PathBuf>,

    /// Repo-relative source path for a new file, instead of its path under
    /// `$HOME`. Required for a new file outside `$HOME`; takes exactly one
    /// PATH.
    #[arg(long)]
    src: Option<PathBuf>,

    /// The dotfiles repo. Defaults to the directory of `.krypt.toml` in the
    /// current directory, else the repo `krypt init` recorded.
    #[arg(long)]
    repo_path: Option<PathBuf>,

    /// Override the manifest path (`${XDG_STATE}/krypt/manifest.json`).
    #[arg(long)]
    manifest: Option<PathBuf>,

    /// Overwrite a file already in the repo when importing a new file.
    #[arg(long)]
    force: bool,

    /// Print what would be adopted without touching disk.
    #[arg(long)]
    dry_run: bool,
}

#[derive(clap::Args, Debug)]
struct DoctorArgs {
    /// Emit machine-readable JSON instead of the human-readable report.
    #[arg(long)]
    json: bool,

    /// Override the path to `.krypt.toml`.
    #[arg(long)]
    config: Option<PathBuf>,

    /// Override the manifest path.
    #[arg(long)]
    manifest: Option<PathBuf>,

    /// Override the path to the tool config (`${XDG_CONFIG}/krypt/config.toml`).
    #[arg(long)]
    tool_config: Option<PathBuf>,

    /// Override the repo path.
    #[arg(long)]
    repo_path: Option<PathBuf>,
}

#[derive(clap::Args, Debug)]
struct DepsArgs {
    /// Path to `.krypt.toml`. Defaults to `.krypt.toml` in the current
    /// directory, else the repo `krypt init` recorded.
    #[arg(long)]
    config: Option<PathBuf>,

    /// Override the detected package manager (e.g. `apt`, `pacman`).
    #[arg(long)]
    manager: Option<String>,

    /// Install only this dependency group.
    #[arg(long)]
    group: Option<String>,

    /// Print what would be installed without touching the system.
    #[arg(long)]
    dry_run: bool,

    /// Install nothing; ask each package's manager whether it can install it,
    /// and exit 1 if any package is unknown. Needs up-to-date package lists
    /// (e.g. `apt-get update`, `pacman -Sy`). Arch packages missing from the
    /// sync databases are looked up in the AUR.
    #[arg(long, conflicts_with = "dry_run")]
    check: bool,
}

#[derive(clap::Args, Debug)]
struct NotifyArgs {
    /// Notification title.
    title: String,

    /// Notification body.
    body: String,

    /// Override the notification backend.
    ///
    /// Values: auto, notify-send, osascript, terminal-notifier, powershell, stderr.
    /// Overrides `[meta] notify_backend` from config.
    #[arg(long)]
    backend: Option<String>,

    /// Path to `.krypt.toml` to read `[meta] notify_backend` from.
    /// Defaults to `.krypt.toml` in the current directory, else the repo
    /// `krypt init` recorded; silently ignored if the file does not exist.
    #[arg(long)]
    config: Option<PathBuf>,
}

#[derive(clap::Args, Debug)]
struct SetupArgs {
    /// Path to `.krypt.toml`. Defaults to `.krypt.toml` in the current
    /// directory, else the repo `krypt init` recorded.
    #[arg(long)]
    config: Option<PathBuf>,

    /// Run only the comma-separated list of `[prompts.<name>]` sections.
    /// If omitted, all sections are run in BTreeMap order.
    #[arg(long, value_delimiter = ',')]
    prompts: Option<Vec<String>>,

    /// Non-interactive: pre-fill every field with its computed default.
    /// Exits with an error if a required field has no default.
    #[arg(long)]
    yes: bool,

    /// Parse and collect values but do not write any destination files, and
    /// print the post-setup hooks instead of running them.
    #[arg(long)]
    dry_run: bool,

    /// Skip all post-setup hooks.
    #[arg(long)]
    skip_hooks: bool,
}

#[derive(clap::Args, Debug)]
struct DeployArgs {
    /// Path to `.krypt.toml`. Defaults to `.krypt.toml` in the current
    /// directory, else the repo `krypt init` recorded.
    #[arg(long)]
    config: Option<PathBuf>,

    /// Manifest path. Defaults to `${XDG_STATE}/krypt/manifest.json`.
    #[arg(long)]
    manifest: Option<PathBuf>,

    /// Override the detected platform (testing escape hatch).
    #[arg(long, value_enum)]
    platform: Option<PlatformArg>,

    /// Don't touch disk; print what would happen.
    #[arg(long)]
    dry_run: bool,

    /// On `link`: overwrite real conflicts. On `relink`: overwrite + force-remove
    /// drifted destinations during the unlink half. Edited `[[template]]`
    /// destinations are always kept.
    #[arg(long)]
    force: bool,
}

#[derive(clap::Args, Debug)]
struct MenuArgs {
    /// Name of the menu to run. Omit to list available menus.
    name: Option<String>,

    /// Print step plan without executing. Process invocations and
    /// notifications are stubbed.
    #[arg(long)]
    dry_run: bool,

    /// Override the path to `.krypt.toml`.
    #[arg(long)]
    config: Option<PathBuf>,

    /// Show all menus including those filtered by platform.
    #[arg(long)]
    all: bool,

    /// Arguments forwarded to menu steps as {0}..{9}.
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    args: Vec<String>,
}

#[derive(clap::Args, Debug)]
struct BatteryArgs {
    #[command(subcommand)]
    cmd: BatterySubcmd,
}

#[derive(clap::Subcommand, Debug)]
enum BatterySubcmd {
    /// Print current battery percentage, status, and time to empty.
    Report,
    /// Append a CSV row to the battery history log file.
    Log {
        /// Override the log file path.
        ///
        /// Defaults to `~/.local/log/bathist.log`.
        #[arg(long)]
        log_file: Option<PathBuf>,
    },
    /// Delete the battery history log file.
    Clear {
        /// Override the log file path.
        ///
        /// Defaults to `~/.local/log/bathist.log`.
        #[arg(long)]
        log_file: Option<PathBuf>,
    },
}

fn main() -> Result<ExitCode> {
    color_eyre::install()?;
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    if docgen::run(&cli)? {
        return Ok(ExitCode::SUCCESS);
    }

    match cli.command {
        Some(Command::Version) | None => cmd_version(),
        Some(Command::Validate { path }) => cmd_validate(path),
        Some(Command::Paths { config, no_config }) => cmd_paths(config, no_config),
        Some(Command::Diff { manifest }) => cmd_diff(manifest),
        Some(Command::Link(args)) => cmd_link(args),
        Some(Command::Unlink {
            manifest,
            dry_run,
            force,
        }) => cmd_unlink(manifest, dry_run, force),
        Some(Command::Relink(args)) => cmd_relink(args),
        Some(Command::Init(args)) => cmd_init(args),
        Some(Command::Update(args)) => cmd_update(args),
        Some(Command::Adopt(args)) => cmd_adopt(args),
        Some(Command::Setup(args)) => cmd_setup(args),
        Some(Command::Doctor(args)) => cmd_doctor(args),
        Some(Command::Deps(args)) => cmd_deps(args),
        Some(Command::Notify(args)) => cmd_notify(args),
        Some(Command::Menu(args)) => cmd_menu(args),
        Some(Command::Battery(args)) => cmd_battery(args),
        Some(Command::External(args)) => cmd_external(args),
    }
}

fn cmd_version() -> Result<ExitCode> {
    println!("krypt {}", env!("CARGO_PKG_VERSION"));
    println!("  core:     {}", krypt_core::VERSION);
    println!("  pkg:      {}", krypt_pkg::VERSION);
    println!("  platform: {}", krypt_platform::VERSION);
    Ok(ExitCode::SUCCESS)
}

fn cmd_setup(args: SetupArgs) -> Result<ExitCode> {
    let config_path = resolve_config(args.config)?;

    let cfg = krypt_core::include::load_with_includes(&config_path)
        .map_err(|e| color_eyre::eyre::eyre!("loading config: {e}"))?;

    // Destinations come from the [[template]] entries naming each section,
    // resolved as `krypt link` resolves them: sources under the repo, `[paths]`
    // overrides applied, other platforms' templates left out.
    let repo_root = config_path.parent().unwrap_or(Path::new("."));
    let resolver = krypt_core::deploy::build_resolver(None, &cfg);
    let targets = krypt_core::setup::template_targets(&cfg, repo_root, &resolver)
        .map_err(|e| color_eyre::eyre::eyre!("resolving template destination: {e}"))?;

    // Every section runs when none are named; sections whose templates are
    // all for other platforms are dropped either way.
    let requested = args
        .prompts
        .unwrap_or_else(|| cfg.prompts.keys().cloned().collect());
    let (skipped_by_platform, sections): (Vec<String>, Vec<String>) = requested
        .into_iter()
        .partition(|name| targets.platform_skipped.contains(name));
    for name in &skipped_by_platform {
        println!("skipping prompt section {name:?}: its templates are for other platforms");
    }
    if sections.is_empty() {
        println!("no prompts to run on {}", resolver.platform());
        return Ok(run_post_setup_hooks(&cfg, args.skip_hooks, args.dry_run));
    }

    let opts = SetupOpts {
        sections,
        yes: args.yes,
        prompt_sections: cfg.prompts.clone(),
    };

    let (dsts, srcs) = if args.dry_run {
        Default::default()
    } else {
        (targets.dsts, targets.srcs)
    };

    let result = if args.yes {
        let mut p = YesPrompter;
        let git = RealGitConfig;
        krypt_core::setup::setup_with_destinations_and_srcs(&opts, &dsts, &srcs, &mut p, &git)
    } else {
        let mut p = RealPrompter;
        let git = RealGitConfig;
        krypt_core::setup::setup_with_destinations_and_srcs(&opts, &dsts, &srcs, &mut p, &git)
    };

    match result {
        Ok(report) => {
            let dry_label = if args.dry_run { " (dry-run)" } else { "" };
            println!("\nsetup complete{dry_label}:");
            println!("  sections: {}", report.sections_run.join(", "));
            println!("  fields:   {}", report.fields_collected);
            if !args.dry_run {
                for f in &report.files_written {
                    println!("  wrote:    {}", f.display());
                }
            }
            if !report.skipped_by_requires.is_empty() {
                println!(
                    "  skipped (requires):  {}",
                    report.skipped_by_requires.join(", ")
                );
            }
            Ok(run_post_setup_hooks(&cfg, args.skip_hooks, args.dry_run))
        }
        Err(SetupError::UnknownPromptSection(name)) => {
            eprintln!("error: unknown prompt section {name:?}");
            Ok(ExitCode::from(2))
        }
        Err(SetupError::UnknownWriter(w)) => {
            eprintln!("error: unknown writer {w:?}");
            Ok(ExitCode::from(2))
        }
        Err(SetupError::RequiredFieldHasNoDefault { key }) => {
            eprintln!(
                "error: required field {key:?} has no default; cannot run unattended (--yes)"
            );
            Ok(ExitCode::from(2))
        }
        Err(e) => {
            eprintln!("error: {e}");
            Ok(ExitCode::from(1))
        }
    }
}

fn cmd_validate(path: Option<PathBuf>) -> Result<ExitCode> {
    let path = resolve_config(path)?;
    match krypt_core::include::load_with_includes(&path) {
        Ok(_) => {
            println!("✓ {} parsed and validated successfully", path.display());
            Ok(ExitCode::SUCCESS)
        }
        Err(e) => {
            eprintln!("✗ {e}");
            Ok(ExitCode::from(2))
        }
    }
}

fn cmd_paths(config: Option<PathBuf>, no_config: bool) -> Result<ExitCode> {
    let mut resolver = Resolver::new();

    let config = resolve_config(config)?;
    if !no_config && config.exists() {
        match krypt_core::include::load_with_includes(&config) {
            Ok(cfg) => {
                resolver = resolver.with_overrides(cfg.paths.into_iter().collect());
                println!("# Overrides loaded from: {}", config.display());
            }
            Err(e) => {
                eprintln!("warning: ignoring {} ({e})", config.display());
            }
        }
    }

    let names = resolver.known_vars();
    let width = names.iter().map(|n| n.len()).max().unwrap_or(0);
    let mut had_error = false;

    for name in names {
        match resolver.resolve_var(&name) {
            Ok(v) => println!("{name:width$}  {v}"),
            Err(e) => {
                eprintln!("{name:width$}  <error: {e}>");
                had_error = true;
            }
        }
    }

    Ok(if had_error {
        ExitCode::from(2)
    } else {
        ExitCode::SUCCESS
    })
}

fn cmd_diff(manifest_path: Option<PathBuf>) -> Result<ExitCode> {
    let path = match manifest_path {
        Some(p) => p,
        None => default_manifest_path()?,
    };

    let Some(manifest) = Manifest::load(&path).map_err(color_eyre::eyre::Report::msg)? else {
        eprintln!("no manifest at {} — nothing deployed yet", path.display());
        return Ok(ExitCode::SUCCESS);
    };

    let drift = detect_drift(&manifest);
    let mut dirty = 0usize;
    let mut edited = 0usize;
    let width = drift
        .iter()
        .map(|d| d.dst.to_string_lossy().len())
        .max()
        .unwrap_or(0);

    for d in &drift {
        let dst = d.dst.to_string_lossy();
        match d.status {
            DriftStatus::Clean => println!("clean    {dst:width$}"),
            // A template's per-machine values, not drift: kept by `link`.
            DriftStatus::Drifted if d.is_local_edit() => {
                println!("edited   {dst:width$}");
                edited += 1;
            }
            DriftStatus::Drifted => {
                println!("drifted  {dst:width$}");
                dirty += 1;
            }
            DriftStatus::DstMissing => {
                println!("missing  {dst:width$}");
                dirty += 1;
            }
        }
    }

    if dirty == 0 {
        if edited == 0 {
            println!("\n{} entries, all clean", drift.len());
        } else {
            println!(
                "\n{} entries, all clean ({edited} templates edited on this machine)",
                drift.len()
            );
        }
        Ok(ExitCode::SUCCESS)
    } else {
        println!("\n{}/{} entries dirty", dirty, drift.len());
        Ok(ExitCode::from(1))
    }
}

fn default_manifest_path() -> Result<PathBuf> {
    let r = Resolver::new();
    let state = r
        .resolve_var("XDG_STATE")
        .map_err(|e| color_eyre::eyre::eyre!("resolving XDG_STATE: {e}"))?;
    Ok(PathBuf::from(state).join("krypt").join("manifest.json"))
}

/// The config file every command reads, in the repo root.
const CONFIG_FILE: &str = ".krypt.toml";

/// The `.krypt.toml` a command reads: `flag` when given; else `.krypt.toml` in
/// the current directory, so a command run inside a dotfiles checkout uses
/// that checkout; else the one in the repo `krypt init` recorded in the tool
/// config. When neither exists, `.krypt.toml` in the current directory, for
/// the command's own "not found" error to name.
fn resolve_config(flag: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(path) = flag {
        return Ok(path);
    }
    let here = PathBuf::from(CONFIG_FILE);
    if here.exists() {
        return Ok(here);
    }
    let tc_path = ToolConfig::default_path()
        .map_err(|e| color_eyre::eyre::eyre!("resolving tool config path: {e}"))?;
    let recorded = ToolConfig::load(&tc_path)
        .map_err(|e| color_eyre::eyre::eyre!("reading tool config: {e}"))?
        .map(|tc| tc.repo.path.join(CONFIG_FILE))
        .filter(|path| path.exists());
    Ok(recorded.unwrap_or(here))
}

/// The dotfiles repo root: `flag` when given, else the directory holding the
/// `.krypt.toml` [`resolve_config`] finds. Errors when there is none, rather
/// than guessing a directory to write into.
fn resolve_repo(flag: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(path) = flag {
        return Ok(path);
    }
    let config = resolve_config(None)?;
    if !config.exists() {
        color_eyre::eyre::bail!(
            "no dotfiles repo found: no {CONFIG_FILE} in the current directory and none \
             recorded by `krypt init`; pass --repo-path"
        );
    }
    let config = std::path::absolute(&config)
        .map_err(|e| color_eyre::eyre::eyre!("resolving {}: {e}", config.display()))?;
    Ok(config.parent().map(Path::to_path_buf).unwrap_or(config))
}

fn default_repo_path() -> Result<PathBuf> {
    let r = Resolver::new();
    let cfg = r
        .resolve_var("XDG_CONFIG")
        .map_err(|e| color_eyre::eyre::eyre!("resolving XDG_CONFIG: {e}"))?;
    Ok(PathBuf::from(cfg).join("krypt").join("repo"))
}

fn cmd_init(args: InitArgs) -> Result<ExitCode> {
    let url = args.from.or(args.url);

    let repo_path = match args.repo_path {
        Some(p) => p,
        None => default_repo_path()?,
    };

    let tool_config_path = ToolConfig::default_path()
        .map_err(|e| color_eyre::eyre::eyre!("resolving tool config path: {e}"))?;

    let opts = InitOpts {
        url,
        repo_path,
        tool_config_path,
        bare: args.bare,
        force: args.force,
    };

    match init(&opts) {
        Ok(report) => {
            println!("initialized repo at {}", report.repo_path.display());
            println!(
                "tool config written to {}",
                report.tool_config_path.display()
            );
            Ok(ExitCode::SUCCESS)
        }
        Err(InitError::MissingUrl) => {
            eprintln!("error: must provide URL or --bare");
            Ok(ExitCode::from(2))
        }
        Err(InitError::RepoExists { path }) => {
            eprintln!(
                "error: {} already exists; nothing was changed (--force moves it aside and \
                 starts a new one)",
                path.display()
            );
            Ok(ExitCode::from(1))
        }
        Err(e) => {
            eprintln!("error: {e}");
            Ok(ExitCode::from(1))
        }
    }
}

fn cmd_update(args: UpdateArgs) -> Result<ExitCode> {
    let tool_config_path = ToolConfig::default_path()
        .map_err(|e| color_eyre::eyre::eyre!("resolving tool config path: {e}"))?;

    let manifest_path = default_manifest_path()?;

    let opts = UpdateOpts {
        tool_config_path,
        config_path: args.config,
        manifest_path,
        dry_run: args.dry_run,
        skip_hooks: args.skip_hooks,
        force: args.force,
    };

    match update(&opts) {
        Ok(report) => {
            if let Some(warn) = &report.version_warning {
                eprintln!("{warn}");
            }
            if opts.dry_run {
                println!("pull:  skipped (dry-run: nothing fetched)");
            } else {
                println!("pull:  {}", if report.pulled { "ok" } else { "up to date" });
            }
            println!("link:");
            print_link_report(&report.link, opts.dry_run);
            print_hook_summary(&report.hooks);
            Ok(if report.link.conflicts_skipped > 0 {
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            })
        }
        Err(UpdateError::ToolConfigMissing { .. }) => {
            eprintln!(
                "error: {}",
                UpdateError::ToolConfigMissing {
                    path: opts.tool_config_path
                }
            );
            eprintln!("hint:  run `krypt init` to set up your dotfiles repo first");
            Ok(ExitCode::from(2))
        }
        Err(UpdateError::DirtyWorkingTree) => {
            eprintln!("error: {}", UpdateError::DirtyWorkingTree);
            Ok(ExitCode::from(1))
        }
        Err(e) => {
            eprintln!("error: {e}");
            Ok(ExitCode::from(1))
        }
    }
}

fn deploy_opts_from(args: &DeployArgs) -> Result<DeployOpts> {
    let manifest_path = match &args.manifest {
        Some(p) => p.clone(),
        None => default_manifest_path()?,
    };
    Ok(DeployOpts {
        config_path: resolve_config(args.config.clone())?,
        manifest_path,
        platform: args.platform.map(Into::into),
        dry_run: args.dry_run,
        force: args.force,
    })
}

fn cmd_link(args: DeployArgs) -> Result<ExitCode> {
    let opts = deploy_opts_from(&args)?;
    let r = link(&opts).map_err(color_eyre::eyre::Report::msg)?;
    print_link_report(&r, opts.dry_run);
    Ok(if r.conflicts_skipped > 0 {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    })
}

fn cmd_unlink(manifest: Option<PathBuf>, dry_run: bool, force: bool) -> Result<ExitCode> {
    let manifest_path = match manifest {
        Some(p) => p,
        None => default_manifest_path()?,
    };
    let opts = DeployOpts {
        config_path: PathBuf::new(),
        manifest_path,
        platform: None,
        dry_run,
        force,
    };
    let r = unlink(&opts).map_err(color_eyre::eyre::Report::msg)?;
    print_unlink_report(&r, dry_run);
    Ok(if r.drift_skipped > 0 {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    })
}

fn cmd_relink(args: DeployArgs) -> Result<ExitCode> {
    let opts = deploy_opts_from(&args)?;
    let (u, l) = relink(&opts).map_err(|e| {
        // These are all found before `relink` removes anything.
        if matches!(
            e,
            DeployError::Config(_)
                | DeployError::Include(_)
                | DeployError::Plan(_)
                | DeployError::Exec(ExecError::SourceMissing(_))
        ) {
            eprintln!("nothing was deleted: fix the error and run `krypt relink` again");
        }
        color_eyre::eyre::Report::msg(e)
    })?;
    println!("unlink:");
    print_unlink_report(&u, opts.dry_run);
    println!("link:");
    print_link_report(&l, opts.dry_run);
    Ok(if l.conflicts_skipped > 0 || u.drift_skipped > 0 {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    })
}

fn print_link_report(r: &LinkReport, dry_run: bool) {
    let verb = if dry_run { "would write" } else { "wrote" };
    println!("  {verb}: {}", r.written);
    if r.idempotent_rewrites > 0 {
        println!("  idempotent re-deploys: {}", r.idempotent_rewrites);
    }
    if r.templates_kept > 0 {
        println!(
            "  templates kept: {} (edited on this machine)",
            r.templates_kept
        );
    }
    let pruned = r.pruned_removed + r.pruned_kept + r.pruned_missing;
    if r.pruned_kept > 0 && pruned == r.pruned_kept {
        // All a held run reports, and it prunes nothing.
        let verb = if dry_run { "would keep" } else { "kept" };
        println!("  {verb}: {pruned} (no longer in the config, left on disk)");
    } else if pruned > 0 {
        let verb = if dry_run { "would prune" } else { "pruned" };
        println!(
            "  {verb}: {pruned} (removed {}, kept {}, {} already gone)",
            r.pruned_removed, r.pruned_kept, r.pruned_missing
        );
    }
    if r.conflicts_skipped > 0 {
        println!(
            "  conflicts skipped: {} (re-run with --force to overwrite)",
            r.conflicts_skipped
        );
    }
}

fn print_unlink_report(r: &UnlinkReport, dry_run: bool) {
    let verb = if dry_run { "would remove" } else { "removed" };
    println!("  {verb}: {}", r.removed);
    if r.already_missing > 0 {
        println!("  already missing: {}", r.already_missing);
    }
    if r.templates_kept > 0 {
        println!(
            "  templates kept: {} (edited on this machine)",
            r.templates_kept
        );
    }
    if r.drift_skipped > 0 {
        println!(
            "  drifted (kept): {} (re-run with --force to delete)",
            r.drift_skipped
        );
    }
}

/// Run the post-setup hooks and print their summary, returning the exit code
/// `krypt setup` ends with: failure when a hook failed without
/// `ignore_failure`.
fn run_post_setup_hooks(cfg: &krypt_core::config::Config, skip: bool, dry_run: bool) -> ExitCode {
    match krypt_core::hooks::run(Some(cfg), krypt_core::hooks::POST_SETUP, skip, dry_run) {
        Ok(summary) => {
            print_hook_summary(&summary);
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(1)
        }
    }
}

fn print_hook_summary(h: &HookSummary) {
    if h.total == 0 {
        return;
    }
    println!("hooks:");
    if h.dry_run {
        println!("  (dry-run: hooks not executed)");
        return;
    }
    if h.skipped_by_flag > 0 {
        println!("  skipped (--skip-hooks): {}", h.skipped_by_flag);
        return;
    }
    if h.ran > 0 {
        println!("  ran: {}", h.ran);
    }
    if h.skipped_by_predicate > 0 {
        println!("  skipped (predicate): {}", h.skipped_by_predicate);
    }
    if h.failed_ignored > 0 {
        println!("  failed (ignored): {}", h.failed_ignored);
    }
}

fn cmd_adopt(args: AdoptArgs) -> Result<ExitCode> {
    let repo_path = resolve_repo(args.repo_path)?;
    let manifest_path = match args.manifest {
        Some(p) => p,
        None => default_manifest_path()?,
    };
    let paths = args
        .paths
        .iter()
        .map(|p| {
            std::path::absolute(p)
                .map_err(|e| color_eyre::eyre::eyre!("resolving {}: {e}", p.display()))
        })
        .collect::<Result<Vec<_>>>()?;

    // `--src` names the source of one new file; check before anything is copied.
    if args.src.is_some() {
        let [path] = paths.as_slice() else {
            eprintln!("error: --src takes exactly one PATH, got {}", paths.len());
            return Ok(ExitCode::from(2));
        };
        let deployed = Manifest::load(&manifest_path)
            .map_err(color_eyre::eyre::Report::msg)?
            .is_some_and(|m| m.entries.keys().any(|dst| same_path(dst, path)));
        if deployed {
            eprintln!(
                "error: --src is for a new file; {} is already deployed from the repo",
                path.display()
            );
            return Ok(ExitCode::from(2));
        }
    }

    let edits = match adopt_edits(&AdoptEditsOpts {
        manifest_path: manifest_path.clone(),
        repo_path: repo_path.clone(),
        only: paths.clone(),
        dry_run: args.dry_run,
    }) {
        Ok(report) => report,
        Err(e) => {
            eprintln!("error: {e}");
            return Ok(ExitCode::from(1));
        }
    };

    let verb = if args.dry_run {
        "would adopt"
    } else {
        "adopted"
    };
    for a in &edits.adopted {
        println!(
            "{verb} edits: {} -> repo:{}",
            a.dst.display(),
            a.src.display()
        );
    }
    if edits.templates_skipped > 0 {
        println!(
            "left alone: {} changed [[template]] destination(s); name one to adopt it",
            edits.templates_skipped
        );
    }
    if edits.missing > 0 {
        println!("missing on disk: {}", edits.missing);
    }
    if paths.is_empty() || edits.clean > 0 {
        println!("unchanged: {}", edits.clean);
    }

    let mut code = ExitCode::SUCCESS;
    for dst in edits.unmatched {
        let opts = AdoptOpts {
            dst,
            src_override: args.src.clone(),
            repo_path: repo_path.clone(),
            manifest_path: manifest_path.clone(),
            force: args.force,
            dry_run: args.dry_run,
            resolver: Resolver::new(),
        };
        match adopt(&opts) {
            Ok(report) => {
                println!("\n{}", report.link_suggestion);
                if args.dry_run {
                    println!("\n(dry-run: no files written)");
                } else {
                    println!("\nimported: {:?} -> repo:{:?}", report.dst, report.src);
                }
            }
            Err(e) => code = adopt_error(e),
        }
    }
    Ok(code)
}

/// Print why importing a new file failed and return the exit code for it.
fn adopt_error(e: AdoptError) -> ExitCode {
    match e {
        AdoptError::DstMissing(p) => {
            eprintln!("error: does not exist: {}", p.display());
            ExitCode::from(1)
        }
        AdoptError::OutsideHome { dst } => {
            eprintln!(
                "error: {} is outside $HOME; provide --src <rel> to name the repo-relative path",
                dst.display()
            );
            ExitCode::from(2)
        }
        AdoptError::RepoCollision { src } => {
            eprintln!(
                "error: repo already has {}; use --force to overwrite, or --src to pick a different name",
                src.display()
            );
            ExitCode::from(1)
        }
        e => {
            eprintln!("error: {e}");
            ExitCode::from(1)
        }
    }
}

fn cmd_deps(args: DepsArgs) -> Result<ExitCode> {
    let config = krypt_core::include::load_with_includes(&resolve_config(args.config)?)
        .map_err(|e| color_eyre::eyre::eyre!("loading config: {e}"))?;

    let current_platform = Platform::current().as_str();
    let groups: Vec<krypt_pkg::deps::DepGroup> = config
        .deps
        .into_iter()
        .filter(|g| {
            let rp = &g.required_platforms;
            rp.is_empty() || rp.iter().any(|p| p == "all" || p == current_platform)
        })
        .map(|g| krypt_pkg::deps::DepGroup {
            group: g.group,
            pacman: g.pacman,
            apt: g.apt,
            dnf: g.dnf,
            brew: g.brew,
            scoop: g.scoop,
            scoop_buckets: g.scoop_buckets,
            winget: g.winget,
        })
        .collect();

    let opts = DepsOpts {
        groups,
        manager: args.manager,
        group_filter: args.group,
        dry_run: args.dry_run,
    };
    let runner = RealRunner::default();

    let deps_error = |e: DepsError| match e {
        DepsError::NoManagerDetected => {
            eprintln!("error: no package manager detected; install one or use --manager <name>");
            ExitCode::from(2)
        }
        DepsError::UnknownManager(name) => {
            eprintln!("error: unknown package manager '{name}'");
            ExitCode::from(2)
        }
        e => {
            eprintln!("error: {e}");
            ExitCode::from(1)
        }
    };

    if args.check {
        let report = match check_deps(&opts, &runner) {
            Ok(r) => r,
            Err(e) => return Ok(deps_error(e)),
        };
        println!("manager: {} (check)", report.managers_used.join(", "));
        if !report.found.is_empty() {
            println!("found: {}", report.found.join(", "));
        }
        if !report.skipped_unavailable.is_empty() {
            println!(
                "skipped (no packages for this manager): {}",
                report.skipped_unavailable.join(", ")
            );
        }
        for pkg in &report.missing {
            eprintln!("missing: {pkg}");
        }
        for (pkg, err) in &report.failed {
            eprintln!("failed: {pkg}: {err}");
        }
        return Ok(if report.missing.is_empty() && report.failed.is_empty() {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(1)
        });
    }

    let report = match install_deps(&opts, &runner) {
        Ok(r) => r,
        Err(e) => return Ok(deps_error(e)),
    };

    let dry_label = if args.dry_run { " (dry-run)" } else { "" };
    println!("manager: {}{}", report.managers_used.join(", "), dry_label);

    if !report.already_installed.is_empty() {
        println!("already installed: {}", report.already_installed.join(", "));
    }
    if !report.installed.is_empty() {
        let verb = if args.dry_run {
            "would install"
        } else {
            "installed"
        };
        println!("{}: {}", verb, report.installed.join(", "));
    }
    if !report.skipped_unavailable.is_empty() {
        println!(
            "skipped (no packages for this manager): {}",
            report.skipped_unavailable.join(", ")
        );
    }
    if !report.failed.is_empty() {
        for (pkg, err) in &report.failed {
            eprintln!("failed: {pkg}: {err}");
        }
        return Ok(ExitCode::from(1));
    }

    Ok(ExitCode::SUCCESS)
}

fn cmd_doctor(args: DoctorArgs) -> Result<ExitCode> {
    let tool_config_path = match args.tool_config {
        Some(p) => p,
        None => ToolConfig::default_path()
            .map_err(|e| color_eyre::eyre::eyre!("resolving tool config path: {e}"))?,
    };
    let manifest_path = match args.manifest {
        Some(p) => p,
        None => default_manifest_path()?,
    };

    let detected_manager = krypt_pkg::detect::pick_default().map(|m| m.name().to_owned());

    let opts = DoctorOpts {
        tool_config_path,
        config_path: args.config,
        manifest_path,
        repo_path: args.repo_path,
        detected_manager,
    };

    let report = doctor(&opts);

    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report)
                .map_err(|e| color_eyre::eyre::eyre!("serializing report: {e}"))?
        );
    } else {
        println!("{}", report.render_text());
    }

    Ok(if report.is_all_green() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

fn cmd_menu(args: MenuArgs) -> Result<ExitCode> {
    let config_path = resolve_config(args.config)?;

    let opts = DispatchOpts {
        config_path,
        args: args.args.clone(),
        dry_run: args.dry_run,
    };

    match args.name {
        None => {
            let entries = match list_in_group("menu", &opts, args.all) {
                Ok(e) => e,
                Err(DispatchError::GroupNotFound { .. }) => {
                    println!("no menus defined");
                    return Ok(ExitCode::SUCCESS);
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    return Ok(ExitCode::from(1));
                }
            };

            if entries.is_empty() {
                println!("no menus defined");
                return Ok(ExitCode::SUCCESS);
            }

            let filtered_count = entries.iter().filter(|e| e.platform_filtered).count();

            println!("Available menus:\n");
            let name_width = entries.iter().map(|e| e.name.len()).max().unwrap_or(0);
            for entry in &entries {
                let platform_note = if entry.platform_filtered {
                    format!(
                        " ({})",
                        entry
                            .platform
                            .as_ref()
                            .map_or("?".into(), ToString::to_string)
                    )
                } else {
                    String::new()
                };
                println!(
                    "  {:<width$}  {}{}",
                    entry.name,
                    entry.description,
                    platform_note,
                    width = name_width,
                );
            }

            if filtered_count > 0 && !args.all {
                println!(
                    "\n{filtered_count} menu(s) filtered out by platform \
                     (run with --all to see)."
                );
            }

            Ok(ExitCode::SUCCESS)
        }

        Some(ref name) => match run_in_group("menu", name, &opts) {
            Ok(report) => {
                if let Some(plan) = report.dry_run_plan {
                    print!("{plan}");
                } else {
                    println!(
                        "ran {name}: {} steps ({} skipped, {} ignored failures)",
                        report.steps_run, report.steps_skipped, report.steps_failed_ignored,
                    );
                }
                Ok(ExitCode::SUCCESS)
            }
            Err(DispatchError::CommandNotFound { .. }) => {
                eprintln!("error: menu {name:?} not found");
                Ok(ExitCode::from(2))
            }
            Err(e) => {
                eprintln!("error: {e}");
                Ok(ExitCode::from(1))
            }
        },
    }
}

fn cmd_external(args: Vec<String>) -> Result<ExitCode> {
    let mut iter = args.into_iter();
    let group = iter
        .next()
        .ok_or_else(|| color_eyre::eyre::eyre!("internal: missing group name"))?;

    let mut name: Option<String> = None;
    let mut dry_run = false;
    let mut config: Option<PathBuf> = None;
    let mut positional: Vec<String> = Vec::new();
    let mut saw_double_dash = false;

    while let Some(arg) = iter.next() {
        if saw_double_dash {
            positional.push(arg);
        } else if arg == "--" {
            saw_double_dash = true;
        } else if arg == "--dry-run" {
            dry_run = true;
        } else if arg == "--config" {
            config = iter.next().map(PathBuf::from);
        } else if let Some(val) = arg.strip_prefix("--config=") {
            config = Some(PathBuf::from(val));
        } else if arg.starts_with("--") {
            eprintln!("error: unknown flag {arg:?}");
            return Ok(ExitCode::from(2));
        } else if name.is_none() {
            name = Some(arg);
        } else {
            positional.push(arg);
        }
    }

    let config_path = resolve_config(config)?;
    let opts = DispatchOpts {
        config_path,
        args: positional,
        dry_run,
    };

    match name {
        None => {
            // List mode: show all commands in the group.
            match list_in_group(&group, &opts, false) {
                Ok(entries) => {
                    if entries.is_empty() {
                        println!("no commands defined in group {group:?}");
                        return Ok(ExitCode::SUCCESS);
                    }
                    let filtered_count = entries.iter().filter(|e| e.platform_filtered).count();
                    println!("Available commands in {group}:\n");
                    let name_width = entries.iter().map(|e| e.name.len()).max().unwrap_or(0);
                    for entry in &entries {
                        let platform_note = if entry.platform_filtered {
                            format!(
                                " ({})",
                                entry
                                    .platform
                                    .as_ref()
                                    .map_or("?".into(), ToString::to_string)
                            )
                        } else {
                            String::new()
                        };
                        println!(
                            "  {:<width$}  {}{}",
                            entry.name,
                            entry.description,
                            platform_note,
                            width = name_width,
                        );
                    }
                    if filtered_count > 0 {
                        println!(
                            "\n{filtered_count} command(s) filtered out by platform \
                             (run with --all to see)."
                        );
                    }
                    Ok(ExitCode::SUCCESS)
                }
                Err(DispatchError::GroupNotFound {
                    name: gname,
                    available,
                }) => {
                    eprintln!(
                        "error: unknown group {gname:?} — no [[command]] entries with group = {gname:?}"
                    );
                    eprintln!();
                    if available.is_empty() {
                        eprintln!("no groups defined in config");
                    } else {
                        eprintln!("available groups:");
                        // Show command counts per group using list_groups result.
                        let cfg_opts = DispatchOpts {
                            config_path: opts.config_path.clone(),
                            args: Vec::new(),
                            dry_run: false,
                        };
                        for g in &available {
                            let count = list_in_group(g, &cfg_opts, true)
                                .map(|e| e.len())
                                .unwrap_or(0);
                            eprintln!("  {g:<20} ({count} commands)");
                        }
                    }
                    Ok(ExitCode::from(1))
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    Ok(ExitCode::from(1))
                }
            }
        }

        Some(ref cmd_name) => match run_in_group(&group, cmd_name, &opts) {
            Ok(report) => {
                if let Some(plan) = report.dry_run_plan {
                    print!("{plan}");
                } else {
                    println!(
                        "ran {group} {cmd_name}: {} steps ({} skipped, {} ignored failures)",
                        report.steps_run, report.steps_skipped, report.steps_failed_ignored,
                    );
                }
                Ok(ExitCode::SUCCESS)
            }
            Err(DispatchError::GroupNotFound {
                name: gname,
                available,
            }) => {
                eprintln!(
                    "error: unknown group {gname:?} — no [[command]] entries with group = {gname:?}"
                );
                if !available.is_empty() {
                    eprintln!();
                    eprintln!("available groups:");
                    let cfg_opts = DispatchOpts {
                        config_path: opts.config_path.clone(),
                        args: Vec::new(),
                        dry_run: false,
                    };
                    for g in &available {
                        let count = list_in_group(g, &cfg_opts, true)
                            .map(|e| e.len())
                            .unwrap_or(0);
                        eprintln!("  {g:<20} ({count} commands)");
                    }
                }
                Ok(ExitCode::from(1))
            }
            Err(DispatchError::CommandNotFound {
                name: cname,
                available_in_group,
                ..
            }) => {
                eprintln!("error: command {cname:?} not found in group {group:?}");
                if !available_in_group.is_empty() {
                    eprintln!("available in {group}: {}", available_in_group.join(", "));
                }
                Ok(ExitCode::from(2))
            }
            Err(e) => {
                eprintln!("error: {e}");
                Ok(ExitCode::from(1))
            }
        },
    }
}

// ─── Battery helpers ──────────────────────────────────────────────────────────

/// Default battery history log path: `${HOME}/.local/log/bathist.log`, with
/// `${HOME}` resolved per platform (`USERPROFILE` on Windows).
fn default_battery_log_path() -> Result<PathBuf> {
    let r = Resolver::new();
    let home = r
        .resolve_var("HOME")
        .map_err(|e| color_eyre::eyre::eyre!("resolving HOME: {e}"))?;
    Ok(PathBuf::from(home).join(".local/log/bathist.log"))
}

/// Format a [`Duration`] as `Xh Ym` (e.g. `4h 12m` or `0h 45m`).
fn format_duration(d: Duration) -> String {
    let total_mins = d.as_secs() / 60;
    let hours = total_mins / 60;
    let mins = total_mins % 60;
    format!("{hours}h {mins}m")
}

/// Format the current time as `YYYY-MM-DD HH:MM:SS` in the system local zone.
///
/// Shells out to `date(1)` to match the existing `.batlog` bash script byte-for-byte
/// (same format, same timezone) so old and new rows in the same log file stay
/// consistent. Falls back to a UTC ISO-8601 timestamp if `date` is unavailable.
fn format_timestamp_local() -> String {
    if let Ok(out) = krypt_platform::process::command("date")
        .arg("+%Y-%m-%d %H:%M:%S")
        .output()
        && out.status.success()
    {
        return String::from_utf8_lossy(&out.stdout).trim().to_string();
    }
    // Fallback: epoch seconds as UTC ISO-8601. Lossy but never blocks logging.
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs();
    format!("epoch:{secs}")
}

fn cmd_battery(args: BatteryArgs) -> Result<ExitCode> {
    let reader = default_reader();
    match args.cmd {
        BatterySubcmd::Report => cmd_battery_report(reader.as_ref()),
        BatterySubcmd::Log { log_file } => {
            let path = match log_file {
                Some(p) => p,
                None => default_battery_log_path()?,
            };
            cmd_battery_log(reader.as_ref(), &path)
        }
        BatterySubcmd::Clear { log_file } => {
            let path = match log_file {
                Some(p) => p,
                None => default_battery_log_path()?,
            };
            cmd_battery_clear(&path)
        }
    }
}

fn cmd_battery_report(reader: &dyn BatteryReader) -> Result<ExitCode> {
    match reader.read() {
        Ok(r) => {
            println!("Battery: {}% ({})", r.percent, r.status);
            if let Some(tte) = r.time_to_empty {
                println!("Time to empty: {}", format_duration(tte));
            }
            Ok(ExitCode::SUCCESS)
        }
        Err(BatteryError::NotFound) => {
            eprintln!("No battery detected.");
            Ok(ExitCode::from(1))
        }
        Err(BatteryError::Unsupported(p)) => {
            eprintln!("Battery reporting not supported on {p}.");
            Ok(ExitCode::from(1))
        }
        Err(e) => {
            eprintln!("error: {e}");
            Ok(ExitCode::from(1))
        }
    }
}

fn cmd_battery_log(reader: &dyn BatteryReader, log_path: &Path) -> Result<ExitCode> {
    let epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs();
    let date_str = format_timestamp_local();

    // Ensure the parent directory exists.
    if let Some(parent) = log_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| color_eyre::eyre::eyre!("creating log directory: {e}"))?;
    }

    let row = match reader.read() {
        Ok(r) => {
            // Format: YYYY-MM-DD HH:MM:SS, <epoch>, NN%, <Status>
            format!(
                "{date_str}, {epoch}, {}%, {}\n",
                r.percent,
                r.status.sysfs_str()
            )
        }
        Err(e) => {
            // Log the error to stderr for operator visibility, but write the
            // error row and exit 0 — matching the bash .batlog script behaviour.
            eprintln!("battery: {e}");
            format!("{date_str}, {epoch}, Error reading battery capacity or device not found.\n")
        }
    };

    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
        .map_err(|e| color_eyre::eyre::eyre!("opening log file: {e}"))?;

    file.write_all(row.as_bytes())
        .map_err(|e| color_eyre::eyre::eyre!("writing log file: {e}"))?;

    Ok(ExitCode::SUCCESS)
}

fn cmd_battery_clear(log_path: &Path) -> Result<ExitCode> {
    println!("Clearing battery history log file");
    println!("{}", log_path.display());

    match fs::remove_file(log_path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // Already absent — that's fine, match bash semantics.
        }
        Err(e) => {
            return Err(color_eyre::eyre::eyre!("removing log file: {e}"));
        }
    }

    Ok(ExitCode::SUCCESS)
}

fn cmd_notify(args: NotifyArgs) -> Result<ExitCode> {
    // Precedence: --backend flag > [meta] notify_backend > auto-detect.
    let config = resolve_config(args.config.clone())?;
    let override_name: Option<String> = if args.backend.is_some() {
        args.backend.clone()
    } else if config.exists() {
        krypt_core::include::load_with_includes(&config)
            .ok()
            .and_then(|c| c.meta.notify_backend)
    } else {
        None
    };

    let backend: NotifyBackend = detect(override_name.as_deref());
    let notifier = AutoNotifier::with_backend(backend);

    match notifier.notify(&args.title, &args.body) {
        Ok(()) => Ok(ExitCode::SUCCESS),
        Err(e) => {
            eprintln!("error: {e}");
            Ok(ExitCode::from(1))
        }
    }
}
