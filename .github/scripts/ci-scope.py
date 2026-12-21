#!/usr/bin/env python3
"""Choose which ci.yml check jobs a pull request needs, from its changed files.

Reads the changed paths, one per line, on stdin. Prints one JSON object mapping
each job id in JOBS to true (run it) or false (skip it), and writes a Markdown
table of the choices and their reasons to the file named by
$GITHUB_STEP_SUMMARY when that is set.

A path no rule below recognises selects every job: a file this script does not
know about is one it cannot prove harmless. `--all REASON` selects every job
without reading stdin (pushes, tags and manual runs). A job in MAIN_ONLY is
selected whenever $GITHUB_REF is `refs/heads/main`, and skipped on every other
ref, whichever files changed. `--self-test` checks the
rules against fixed path lists.

Follows tmxr's .github/scripts/ci-scope.py, minus its crate dependency graph:
a change to any crate selects the same jobs whichever crate it is. fmt, clippy,
test and machete cover the whole workspace, and the binary that build and
distro compile, krypt-cli, depends on every other crate.
"""

import json
import os
import sys
import unittest
from fnmatch import fnmatch

# Every job in ci.yml that this script gates, in its order there. ci-result
# fails the run when its needs and this list differ, so a new job must be
# added to both; one gated on a name missing here would read null and be
# skipped on every event.
JOBS = [
    "fmt",
    "clippy",
    "test",
    "distro",
    "deny",
    "audit",
    "machete",
    "build",
    "rehearse-release",
]

# Jobs that run on main alone, as a dry run of the release, whatever files
# changed: no path selects them, and `restrict_to_ref` selects them on main.
MAIN_ONLY = ["rehearse-release"]
MAIN_REF = "refs/heads/main"

# Jobs that compile, lint or scan the workspace's code: any crate selects them.
CODE_JOBS = ["fmt", "clippy", "test", "distro", "machete", "build"]

# Paths that change what every job builds or how it runs. `dir/*` covers
# everything under dir.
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
    "rustfmt.toml": ["fmt"],
    "clippy.toml": ["clippy"],
    # cargo-machete skips files .gitignore lists, so it can change machete's
    # verdict.
    ".gitignore": ["machete"],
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
    """{job: [reasons]}; a job with no reason is skipped."""
    reasons = {job: [] for job in JOBS}

    def select(jobs, why):
        for job in jobs:
            if why not in reasons[job]:
                reasons[job].append(why)

    for path in paths:
        parts = path.split("/")
        if matches(path, EVERYTHING):
            select(JOBS, f"`{path}` affects every job")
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
            select(JOBS, f"`{path}` matches no rule")
    for job in MAIN_ONLY:
        reasons[job] = []
    return reasons


def restrict_to_ref(reasons, ref):
    """Select the main-only jobs on main and skip them on every other ref."""
    for job in MAIN_ONLY:
        reasons[job] = [f"a run of `{MAIN_REF}` rehearses the release"] if ref == MAIN_REF else []
    return reasons


def summary(reasons, header):
    lines = [f"### PR job scope\n\n{header}\n", "| job | runs | why |", "| --- | --- | --- |"]
    for job in JOBS:
        why = reasons[job]
        none = (
            f"runs on `{MAIN_REF}` only"
            if job in MAIN_ONLY
            else "no changed file is an input of this job"
        )
        lines.append(
            f"| `{job}` | {'yes' if why else 'skipped'} | {'; '.join(why) if why else none} |"
        )
    return "\n".join(lines) + "\n"


class Rules(unittest.TestCase):
    def run_for(self, *paths):
        return {j for j, why in choose(paths).items() if why}

    def test_docs_only_runs_nothing(self):
        self.assertEqual(
            self.run_for("docs/backlog.md", "CHANGELOG.md", "pkg/homebrew/krypt.rb.in"),
            set(),
        )

    def test_unknown_path_runs_everything(self):
        self.assertEqual(
            self.run_for("docs/a.md", "scripts/new.sh"), set(JOBS) - set(MAIN_ONLY)
        )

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
            self.assertEqual(self.run_for(p), set(JOBS) - set(MAIN_ONLY), p)

    def test_main_only_jobs_follow_the_ref_not_the_files(self):
        picked = lambda ref: {
            j
            for j, why in restrict_to_ref(choose(["Cargo.lock"]), ref).items()
            if why
        }
        self.assertEqual(picked(MAIN_REF), set(JOBS))
        self.assertEqual(picked("refs/pull/1/merge"), set(JOBS) - set(MAIN_ONLY))
        self.assertEqual(picked("refs/tags/v1.0.0"), set(JOBS) - set(MAIN_ONLY))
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
        self.assertEqual(self.run_for("crates/krypt-core/src/update.rs"), set(CODE_JOBS))

    def test_crate_markdown_counts_as_the_crate(self):
        self.assertEqual(self.run_for("crates/krypt-pkg/README.md"), set(CODE_JOBS))

    def test_crate_manifest_adds_deny_not_audit(self):
        self.assertEqual(
            self.run_for("crates/krypt-cli/Cargo.toml"), set(CODE_JOBS) | {"deny"}
        )

    def test_root_files_select_their_jobs(self):
        for path, jobs in EXTRA.items():
            self.assertEqual(self.run_for(path), set(jobs), path)
        self.assertEqual(self.run_for("deny.toml"), {"deny"})
        self.assertEqual(self.run_for("rustfmt.toml"), {"fmt"})
        self.assertEqual(self.run_for("clippy.toml"), {"clippy"})
        self.assertEqual(self.run_for(".gitignore"), {"machete"})
        self.assertEqual(self.run_for("README.md", "LICENSE"), {"build"})


def main():
    args = sys.argv[1:]
    if args == ["--self-test"]:
        result = unittest.main(argv=[sys.argv[0]], exit=False).result
        sys.exit(0 if result.wasSuccessful() else 1)
    if args[:1] == ["--all"] and len(args) == 2:
        reasons = restrict_to_ref(
            {job: [args[1]] for job in JOBS}, os.environ.get("GITHUB_REF", "")
        )
        header = f"Every job runs: {args[1]}."
    elif not args:
        paths = [line.strip() for line in sys.stdin if line.strip()]
        reasons = restrict_to_ref(choose(paths), os.environ.get("GITHUB_REF", ""))
        header = f"Chosen from the files this pull request changes ({len(paths)})."
    else:
        sys.exit("usage: ci-scope.py [--all REASON | --self-test] < changed-paths")
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a") as f:
            f.write(summary(reasons, header))
    print(json.dumps({job: bool(why) for job, why in reasons.items()}))


if __name__ == "__main__":
    main()
