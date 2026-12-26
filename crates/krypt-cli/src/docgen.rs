//! `--completions`, `--man` and `--man-dir`, which the packages run for the
//! files they install. All three work from the command tree alone: no config,
//! repo or home directory is read.

use std::io::{
    self,
    Write,
};

use clap::CommandFactory as _;
use clap::error::ErrorKind;
use clap_complete::{
    Generator as _,
    Shell,
};
use color_eyre::Result;
use color_eyre::eyre::WrapErr as _;

use crate::Cli;

/// Does what the documentation flag in `cli` asks. `false` when it has none,
/// leaving the command line to the subcommands.
pub(crate) fn run(cli: &Cli) -> Result<bool> {
    if let Some(shell) = cli.completions {
        refuse_command(cli, "--completions <SHELL>");
        write_completions(shell, &mut io::stdout().lock()).wrap_err("writing completions")?;
    } else if cli.man {
        refuse_command(cli, "--man");
        write_man(&mut io::stdout().lock()).wrap_err("writing the man page")?;
    } else if let Some(dir) = &cli.man_dir {
        refuse_command(cli, "--man-dir <DIR>");
        clap_mangen::generate_to(Cli::command(), dir)
            .wrap_err_with(|| format!("writing man pages into {}", dir.display()))?;
    } else {
        return Ok(false);
    }
    Ok(true)
}

/// Exits with a usage error when `flag` came with a subcommand. clap's
/// `exclusive` refuses other arguments, but does not count a subcommand, an
/// external one (`krypt <group>`) included.
fn refuse_command(cli: &Cli, flag: &str) {
    if cli.command.is_some() {
        Cli::command()
            .error(
                ErrorKind::ArgumentConflict,
                format!("the argument '{flag}' cannot be used with a subcommand"),
            )
            .exit();
    }
}

fn write_completions(shell: Shell, out: &mut dyn Write) -> io::Result<()> {
    let mut cmd = Cli::command();
    cmd.set_bin_name("krypt");
    cmd.build();
    // Not `clap_complete::generate`, which panics on a failed write.
    shell.try_generate(&cmd, out)
}

/// The root page, the same as the `krypt.1` that `--man-dir` writes.
fn write_man(out: &mut dyn Write) -> io::Result<()> {
    // As `clap_mangen::generate_to` does: a `help` subcommand has no page for
    // this one to name.
    clap_mangen::Man::new(Cli::command().disable_help_subcommand(true)).render(out)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::ffi::OsStr;
    use std::fs;

    use assert_fs::TempDir;
    use clap::{
        Parser as _,
        ValueEnum as _,
    };

    use super::*;

    /// The pages `--man-dir` owes: one for `cmd` and one for each visible
    /// subcommand under it, each named after the path to its command.
    fn man_page_names(cmd: &clap::Command, name: &str, names: &mut BTreeSet<String>) {
        let page = format!("{name}.1");
        assert!(names.insert(page), "two commands share the page {name}.1");
        for sub in cmd.get_subcommands().filter(|sub| !sub.is_hide_set()) {
            man_page_names(sub, &format!("{name}-{}", sub.get_name()), names);
        }
    }

    #[test]
    fn completions_name_the_subcommands_for_every_shell() {
        for &shell in Shell::value_variants() {
            let mut out = Vec::new();
            write_completions(shell, &mut out).expect("write completions");
            let script = String::from_utf8(out).expect("completions are UTF-8");
            assert!(script.contains("battery"), "{shell}: {script:?}");
        }
    }

    #[test]
    fn man_dir_writes_a_page_for_every_command_and_nothing_else() {
        let dir = TempDir::new().expect("create temp dir");
        let cli = Cli::try_parse_from([
            OsStr::new("krypt"),
            OsStr::new("--man-dir"),
            dir.path().as_os_str(),
        ])
        .expect("parse --man-dir");
        assert!(run(&cli).expect("write man pages"));

        let mut expected = BTreeSet::new();
        man_page_names(&Cli::command(), "krypt", &mut expected);
        assert!(expected.contains("krypt-battery-log.1"), "{expected:?}");
        let written: BTreeSet<String> = fs::read_dir(dir.path())
            .expect("read temp dir")
            .map(|entry| {
                let name = entry.expect("read entry").file_name();
                name.into_string().expect("page names are UTF-8")
            })
            .collect();
        assert_eq!(written, expected);

        for name in &written {
            let page = fs::read_to_string(dir.path().join(name)).expect("read page");
            let title = name.trim_end_matches(".1");
            assert!(
                page.contains(&format!(".TH {title} 1 ")),
                "{name}: {page:?}"
            );
        }
    }
}
