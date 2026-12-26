#!/usr/bin/env python3
"""Choose which ci.yml check jobs a pull request needs, from its changed files.

Reads the changed paths, one per line, on stdin. Prints two step outputs, each
a JSON object of true (run it) and false (skip it): `run` has each job id in
JOBS, and `linux-checks` each check in LINUX_CHECKS. Also writes a Markdown
table of the choices and their reasons to the file named by
$GITHUB_STEP_SUMMARY when that is set.

A path no rule below recognises selects every job: a file this script does not
know about is one it cannot prove harmless. `--all REASON` selects every job
without reading stdin (pushes, tags and manual runs). A job in MAIN_ONLY is
selected whenever $GITHUB_REF is `refs/heads/main`, and skipped on every other
ref, whichever files changed. `--self-test` checks the
rules against fixed path lists.

Follows tmxr's .github/scripts/ci-scope.py, minus its crate dependency graph:
a change to any crate selects the same jobs whichever crate it is. The checks
in linux, windows and macos cover the whole workspace, and the binary that build
and distro compile, krypt-cli, depends on every other crate.
"""

import json
import os
import re
import subprocess
import sys
import unittest
from fnmatch import fnmatch
from pathlib import Path

# Every job in ci.yml that this script gates, in its order there. ci-result
# fails the run when its needs and this list differ, so a new job must be
# added to both; one gated on a name missing here would read null and be
# skipped on every event.
JOBS = [
    "linux",
    "windows",
    "macos",
    "distro",
    "build",
    "rehearse-release",
]

# Checks the linux job turns on only when a changed file is one of their
# inputs: a new advisory can fail them with nothing changed here, which must not
# fail an unrelated pull request. Selecting one selects linux too.
LINUX_CHECKS = ["deny", "audit"]

# Jobs that run on main alone, as a dry run of the release, whatever files
# changed: no path selects them, and `restrict_to_ref` selects them on main.
MAIN_ONLY = ["rehearse-release"]
MAIN_REF = "refs/heads/main"

# Jobs that compile, lint or scan the workspace's code: any crate selects them.
CODE_JOBS = ["linux", "windows", "macos", "distro", "build"]

# Paths that change what every job and check builds or how it runs. `dir/*`
# covers everything under dir.
EVERYTHING = [
    ".github/workflows/*",
    ".github/scripts/*",
    ".github/distro/*",
    ".cargo/*",
    "Cargo.toml",
    "Cargo.lock",
    "rust-toolchain.toml",
]

# Paths no check job reads.
NOTHING = [
    "docs/*",
    "*.md",
    ".editorconfig",
    ".git-blame-ignore-revs",
    # Read by GitHub and Dependabot, not by any job.
    ".github/ISSUE_TEMPLATE/*",
    ".github/PULL_REQUEST_TEMPLATE.md",
    ".github/CODEOWNERS",
    ".github/dependabot.yml",
    # Release packaging: read only by the publish jobs, which run on tags, and
    # by the release rehearsal, which runs on main.
    "pkg/*",
]

# Paths outside the crates that some jobs read. Checked before NOTHING, so
# README.md is not caught by `*.md`.
EXTRA = {
    "deny.toml": ["deny"],
    # Only linux checks formatting.
    "rustfmt.toml": ["linux"],
    "clippy.toml": ["linux", "windows", "macos"],
    # cargo-machete, which linux runs, skips files .gitignore lists, so it can
    # change machete's verdict.
    ".gitignore": ["linux"],
    # The build job packages both into every release archive.
    "README.md": ["build"],
    "LICENSE": ["build"],
}


def matches(path, patterns):
    """`dir/*` covers everything under dir; other patterns match the whole
    path, and a pattern without a slash matches a root-level file only."""
    return any(
        path.startswith(p[:-1]) if p.endswith("/*") else fnmatch(path, p)
        for p in patterns
        if "/" in p or "/" not in path
    )


def choose(paths):
    """{job or linux check: [reasons]}; one with no reason is skipped."""
    reasons = {name: [] for name in JOBS + LINUX_CHECKS}

    def select(names, why):
        if set(names) & set(LINUX_CHECKS):
            names = ["linux", *names]
        for name in names:
            if why not in reasons[name]:
                reasons[name].append(why)

    for path in paths:
        parts = path.split("/")
        if matches(path, EVERYTHING):
            select(JOBS + LINUX_CHECKS, f"`{path}` affects every job")
        elif parts[0] == "crates" and len(parts) > 2:
            why = f"crate `{parts[1]}` changed"
            select(CODE_JOBS, why)
            if parts[2:] == ["Cargo.toml"]:
                select(["deny"], why)
        elif path in EXTRA:
            select(EXTRA[path], f"`{path}` changed")
        elif matches(path, NOTHING):
            continue
        else:
            select(JOBS + LINUX_CHECKS, f"`{path}` matches no rule")
    for job in MAIN_ONLY:
        reasons[job] = []
    return reasons


def restrict_to_ref(reasons, ref):
    """Select the main-only jobs on main and skip them on every other ref."""
    for job in MAIN_ONLY:
        reasons[job] = [f"a run of `{MAIN_REF}` rehearses the release"] if ref == MAIN_REF else []
    return reasons


def summary(reasons, header):
    lines = [f"### Job scope\n\n{header}\n", "| job | runs | why |", "| --- | --- | --- |"]
    rows = [(job, f"`{job}`", "job") for job in JOBS]
    rows += [(check, f"cargo-{check}, in `linux`", "check") for check in LINUX_CHECKS]
    for name, label, kind in rows:
        why = reasons[name]
        none = (
            f"runs on `{MAIN_REF}` only"
            if name in MAIN_ONLY
            else f"no changed file is an input of this {kind}"
        )
        lines.append(
            f"| {label} | {'yes' if why else 'skipped'} | {'; '.join(why) if why else none} |"
        )
    return "\n".join(lines) + "\n"


# What a change that affects everything selects on a pull request.
ALL_ON_PR = set(JOBS + LINUX_CHECKS) - set(MAIN_ONLY)

# What a change to any crate selects, spelled out rather than read from
# CODE_JOBS, so a job dropped there fails the tests.
CRATE_JOBS = {"linux", "windows", "macos", "distro", "build"}


class Rules(unittest.TestCase):
    def run_for(self, *paths):
        return {name for name, why in choose(paths).items() if why}

    def test_workflow_reads_each_linux_check(self):
        # ci-result compares JOBS with the workflow; a check missing from
        # LINUX_CHECKS, or read by the linux job under another name, would be
        # off on every event with nothing to say so.
        workflow = Path(__file__).parent.parent / "workflows" / "ci.yml"
        reads = re.findall(
            r"^ *([\w-]+): \$\{\{ "
            r"fromJSON\(needs\.changes\.outputs\.linux-checks\)\['([\w-]+)'\] \}\}$",
            workflow.read_text(encoding="utf-8"),
            re.MULTILINE,
        )
        self.assertEqual(sorted(reads), sorted((c, c) for c in LINUX_CHECKS))

    def test_all_prints_everything_true(self):
        # Pushes, tags and manual runs take this path. The names are spelled
        # out, so one dropped from the lists above fails here.
        for ref, on_main in ((MAIN_REF, True), ("refs/tags/v1.0.0", False)):
            env = {**os.environ, "GITHUB_REF": ref}
            env.pop("GITHUB_STEP_SUMMARY", None)
            printed = subprocess.run(
                [sys.executable, __file__, "--all", "test"],
                env=env,
                check=True,
                capture_output=True,
                text=True,
            ).stdout
            outputs = dict(line.split("=", 1) for line in printed.splitlines())
            self.assertEqual(
                {output: json.loads(value) for output, value in outputs.items()},
                {
                    "run": {
                        "linux": True,
                        "windows": True,
                        "macos": True,
                        "distro": True,
                        "build": True,
                        "rehearse-release": on_main,
                    },
                    "linux-checks": {"deny": True, "audit": True},
                },
                ref,
            )

    def test_docs_only_runs_nothing(self):
        self.assertEqual(
            self.run_for(
                "docs/backlog.md",
                "CHANGELOG.md",
                ".git-blame-ignore-revs",
                "pkg/homebrew/krypt.rb.in",
            ),
            set(),
        )

    def test_unknown_path_runs_everything(self):
        self.assertEqual(self.run_for("docs/a.md", "scripts/new.sh"), ALL_ON_PR)

    def test_ci_inputs_run_everything(self):
        for p in (
            ".github/workflows/ci.yml",
            ".github/scripts/ci-scope.py",
            ".github/distro/check-deps.sh",
            ".cargo/config.toml",
            "Cargo.toml",
            "Cargo.lock",
            "rust-toolchain.toml",
        ):
            self.assertEqual(self.run_for(p), ALL_ON_PR, p)

    def test_main_only_jobs_follow_the_ref_not_the_files(self):
        picked = lambda ref: {
            j
            for j, why in restrict_to_ref(choose(["Cargo.lock"]), ref).items()
            if why
        }
        self.assertEqual(picked(MAIN_REF), set(JOBS + LINUX_CHECKS))
        self.assertEqual(picked("refs/pull/1/merge"), ALL_ON_PR)
        self.assertEqual(picked("refs/tags/v1.0.0"), ALL_ON_PR)
        self.assertEqual(
            {j for j, why in restrict_to_ref(choose([]), MAIN_REF).items() if why},
            set(MAIN_ONLY),
        )

    def test_github_metadata_runs_nothing(self):
        self.assertEqual(
            self.run_for(".github/dependabot.yml", ".github/ISSUE_TEMPLATE/bug_report.md"),
            set(),
        )

    def test_crate_source_runs_the_code_jobs(self):
        self.assertEqual(self.run_for("crates/krypt-core/src/update.rs"), CRATE_JOBS)

    def test_crate_markdown_counts_as_the_crate(self):
        self.assertEqual(self.run_for("crates/krypt-pkg/README.md"), CRATE_JOBS)

    def test_crate_manifest_adds_deny_not_audit(self):
        self.assertEqual(self.run_for("crates/krypt-cli/Cargo.toml"), CRATE_JOBS | {"deny"})

    def test_root_files_select_their_jobs(self):
        for path, names in EXTRA.items():
            linux = {"linux"} if set(names) & set(LINUX_CHECKS) else set()
            self.assertEqual(self.run_for(path), set(names) | linux, path)
        self.assertEqual(self.run_for("deny.toml"), {"linux", "deny"})
        self.assertEqual(self.run_for("rustfmt.toml"), {"linux"})
        self.assertEqual(self.run_for("clippy.toml"), {"linux", "windows", "macos"})
        self.assertEqual(self.run_for(".gitignore"), {"linux"})
        self.assertEqual(self.run_for("README.md", "LICENSE"), {"build"})


def main():
    args = sys.argv[1:]
    if args == ["--self-test"]:
        result = unittest.main(argv=[sys.argv[0]], exit=False).result
        sys.exit(0 if result.wasSuccessful() else 1)
    if args[:1] == ["--all"] and len(args) == 2:
        reasons = restrict_to_ref(
            {name: [args[1]] for name in JOBS + LINUX_CHECKS},
            os.environ.get("GITHUB_REF", ""),
        )
        header = f"Every job this ref can run is selected: {args[1]}."
    elif not args:
        paths = [line.strip() for line in sys.stdin if line.strip()]
        reasons = restrict_to_ref(choose(paths), os.environ.get("GITHUB_REF", ""))
        header = f"Chosen from the files this pull request changes ({len(paths)})."
    else:
        sys.exit("usage: ci-scope.py [--all REASON | --self-test] < changed-paths")
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a") as f:
            f.write(summary(reasons, header))
    for output, names in (("run", JOBS), ("linux-checks", LINUX_CHECKS)):
        print(f"{output}={json.dumps({name: bool(reasons[name]) for name in names})}")


if __name__ == "__main__":
    main()
