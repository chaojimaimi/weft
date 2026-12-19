#!/usr/bin/env python3
"""Least-privilege gate for .github/workflows/*.yml (v1.20.24, audit P2-14b).

Rules (the old R3 "secret-holding jobs must hold write" was a reverse
incentive; dropped — see the 2026-12 audit clearance ledger):
  R1  a workflow-level (column-0) `permissions:` key is forbidden.
  R2  every job must declare `permissions:` with an explicit `contents:`
      key, and `secrets.` must not appear outside any job block. A job
      declaration this parser cannot verify (inline mapping, quoted key,
      list item, content before the first job key) is itself an R2
      violation — the gate fails closed.
  R4  a privileged job (permissions contain `contents: write`, or the job
      references `secrets.`) must not contain build trigger words
      (`cargo `, `npm `, `pip install`, `make `).
  R5  every `uses: actions/checkout` line must pair with
      `persist-credentials: false` inside its step block.
  R6  every `uses:` must be pinned to a 40-hex commit SHA.

Parsing is line-level, stdlib-only, and intentionally fail-closed for these
2-space-indented files: jobs are anchored on the column-0 `jobs:` key, and
inside that block only a simple `  name:` key line (nothing after the colon)
starts a job; any other line at indent <= 2, or any indented content before
the first job key, is reported as an unparseable job declaration instead of
being merged into the previous job's body. Comments are stripped before any
rule matches (full-line comments are skipped; inline ` #` truncates the
line). R5 pairing is indentation-agnostic: each `uses: actions/checkout`
line owns a step block that runs to the next line whose indent is <= the
owning list item's indent (the line's own indent when it starts with `- `,
otherwise its indent minus 2), so a checkout can never escape the check by
re-indenting its `steps:`. The `contents:` value is normalized (matching
outer quotes stripped, lowercased) before the `write` comparison.

Exemption: release.yml is the dormant notarization channel (dispatch-only,
no Developer ID secrets configured) — exempt from R1/R2/R4/R5, NOT from R6;
it must be split like sparkle-release.yml before being enabled (ledger
P2-14b).

Usage:
  python3 -I scripts/ci_permissions_check.py             # gate: exit 0/1
  python3 -I scripts/ci_permissions_check.py --self-test # built-in bad cases
"""

import re
import shutil
import sys
import tempfile
from pathlib import Path

TRIGGER_WORDS = ("cargo ", "npm ", "pip install", "make ")

TOP_KEY = re.compile(r"^[A-Za-z][\w.-]*:")
JOB_KEY = re.compile(r"^  ([A-Za-z][\w.-]*):\s*$")
PERMS_KEY = re.compile(r"^\s+permissions:")
CONTENTS_KEY = re.compile(r"^\s+contents:")
USES_LINE = re.compile(r"^\s*(?:-\s+)?uses:")
CHECKOUT_USES = re.compile(r"^\s*(?:-\s+)?uses:\s*actions/checkout\b")
PINNED_SHA = re.compile(r"@[0-9a-f]{40}(?![0-9a-f])")

# release.yml is the dormant notarization channel (workflow_dispatch-only,
# no Developer ID secrets configured): exempt from R1/R2/R4/R5 until it is
# split like sparkle-release.yml. R6 (SHA pinning) still applies. See the
# 2026-12 audit clearance ledger (P2-14b).
RULE_EXEMPTS = {"release.yml": {"R1", "R2", "R4", "R5"}}


def strip_comment(line):
    """Full-line comment -> empty; otherwise truncate at the first ` #`."""
    if line.lstrip().startswith("#"):
        return ""
    cut = line.find(" #")
    return line[:cut] if cut != -1 else line


def normalize_scalar(value):
    """Strip matching outer quotes and lowercase (`"write"` -> `write`)."""
    value = value.strip()
    if len(value) >= 2 and value[0] == value[-1] and value[0] in ("'", '"'):
        value = value[1:-1]
    return value.lower()


class Job:
    def __init__(self, name, start_line):
        self.name = name
        self.start_line = start_line
        self.body = []  # [(lineno, code_line)] after the job key line


def indent_of(line):
    return len(line) - len(line.lstrip())


def checkout_blocks(job):
    """Yield (checkout_lineno, block_lines) for every actions/checkout use.

    Indentation-agnostic: the block starts at the checkout line and runs to
    (excluding) the next body line whose indent is <= the owning list item's
    indent — the line's own indent when it starts with `- `, else indent-2.
    Every checkout line therefore lands in exactly one checked block.
    """
    body = job.body
    for i, (lineno, line) in enumerate(body):
        if not CHECKOUT_USES.match(line):
            continue
        item_indent = indent_of(line)
        if not line.lstrip().startswith("- "):
            item_indent -= 2
        block = []
        for nxt_lineno, nxt in body[i + 1:]:
            if indent_of(nxt) <= item_indent:
                break
            block.append((nxt_lineno, nxt))
        yield lineno, block


def permissions_of(job):
    """Return (declared, contents_value) for the job's permissions block."""
    body = job.body
    for i, (_, line) in enumerate(body):
        if PERMS_KEY.match(line):
            perms_indent = indent_of(line)
            value = None
            j = i + 1
            while j < len(body):
                nxt = body[j][1]
                if indent_of(nxt) <= perms_indent:
                    break
                if CONTENTS_KEY.match(nxt) and value is None:
                    value = nxt.split(":", 1)[1].strip()
                j += 1
            return True, value
    return False, None


def scan_file(path, rel):
    """Return violations as `rel:line RULE message` strings."""
    violations = []
    code = []
    for idx, raw in enumerate(path.read_text(encoding="utf-8").splitlines()):
        line = strip_comment(raw)
        if line.strip():
            code.append((idx + 1, line))

    exempt = RULE_EXEMPTS.get(path.name, set())

    # R1: workflow-level permissions at column 0.
    if "R1" not in exempt:
        for lineno, line in code:
            if line.startswith("permissions:"):
                violations.append(
                    f"{rel}:{lineno} R1 workflow-level 'permissions:' "
                    f"— declare permissions per job instead"
                )

    # Split into job blocks (anchored on the column-0 `jobs:` key). Fail
    # closed: only simple `  name:` key lines start a job; anything else at
    # indent <= 2 (inline-map job, quoted key, list item) or indented
    # content before the first job key is unparseable, not body content.
    jobs = []
    unparseable = []
    in_jobs = False
    current = None
    for lineno, line in code:
        if TOP_KEY.match(line):
            in_jobs = line.startswith("jobs:")
            current = None
        elif in_jobs:
            match = JOB_KEY.match(line)
            if match:
                current = Job(match.group(1), lineno)
                jobs.append(current)
            elif current is not None and indent_of(line) > 2:
                current.body.append((lineno, line))
            else:
                unparseable.append(lineno)
    job_lines = {job.start_line for job in jobs}
    for job in jobs:
        job_lines.update(lineno for lineno, _ in job.body)

    for job in jobs:
        declared, contents_value = permissions_of(job)
        uses_secrets = any("secrets." in line for _, line in job.body)
        privileged = (
            contents_value is not None
            and normalize_scalar(contents_value) == "write"
        ) or uses_secrets

        # R2 (part 1): every job declares permissions with explicit contents.
        if "R2" not in exempt:
            if not declared:
                violations.append(
                    f"{rel}:{job.start_line} R2 job '{job.name}' does not "
                    f"declare 'permissions:'"
                )
            elif contents_value is None:
                violations.append(
                    f"{rel}:{job.start_line} R2 job '{job.name}' declares "
                    f"'permissions:' without an explicit 'contents:' key"
                )

        # R4: privileged jobs must not run build tooling.
        if "R4" not in exempt and privileged:
            for lineno, line in job.body:
                word = next((w for w in TRIGGER_WORDS if w in line), None)
                if word:
                    violations.append(
                        f"{rel}:{lineno} R4 privileged job '{job.name}' runs "
                        f"build tooling ({word.strip()})"
                    )
                    break

        # R5: every checkout line pairs with persist-credentials: false.
        if "R5" not in exempt:
            for checkout_lineno, block in checkout_blocks(job):
                if not any("persist-credentials: false" in line
                           for _, line in block):
                    violations.append(
                        f"{rel}:{checkout_lineno} R5 'actions/checkout' in "
                        f"job '{job.name}' lacks 'persist-credentials: false'"
                    )

    # R2 (part 1b): unparseable job declarations fail closed.
    if "R2" not in exempt:
        for lineno in unparseable:
            violations.append(
                f"{rel}:{lineno} R2 unparseable job declaration — cannot "
                f"verify its permissions"
            )

    # R2 (part 2): no secrets outside job blocks.
    if "R2" not in exempt:
        for lineno, line in code:
            if lineno not in job_lines and "secrets." in line:
                violations.append(
                    f"{rel}:{lineno} R2 'secrets.' referenced outside any "
                    f"job block"
                )

    # R6: every uses: pinned to a 40-hex SHA (all files, incl. exempt ones).
    for lineno, line in code:
        if USES_LINE.match(line) and not PINNED_SHA.search(line):
            violations.append(
                f"{rel}:{lineno} R6 'uses:' is not pinned to a 40-hex commit SHA"
            )

    return violations


BAD_R1 = """\
name: bad
on:
  push:
    branches: [main]

permissions:
  contents: write

jobs:
  build:
    runs-on: ubuntu-latest
    permissions:
      contents: read
    steps:
      - uses: actions/checkout@1111111111111111111111111111111111111111
        with:
          persist-credentials: false
"""

BAD_R2 = """\
name: bad
on:
  workflow_dispatch:

jobs:
  build:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@2222222222222222222222222222222222222222
        with:
          persist-credentials: false
"""

BAD_R2B = """\
name: bad
on:
  workflow_dispatch:

jobs:
  build:
    runs-on: ubuntu-latest
    permissions:
      contents: read
    steps:
      - uses: actions/checkout@3333333333333333333333333333333333333333
        with:
          persist-credentials: false
  sneaky: {runs-on: ubuntu-latest, permissions: {contents: write}, steps: [{uses: actions/checkout@4444444444444444444444444444444444444444, with: {ref: main}}]}
"""

BAD_R4 = """\
name: bad
on:
  workflow_dispatch:

jobs:
  release:
    runs-on: ubuntu-latest
    permissions:
      contents: write
    steps:
      - name: Build
        run: cargo build --release
"""

BAD_R4B = """\
name: bad
on:
  workflow_dispatch:

jobs:
  release:
    runs-on: ubuntu-latest
    permissions:
      contents: "write"
    steps:
      - name: Build
        run: cargo build --release
"""

BAD_R5 = """\
name: bad
on:
  workflow_dispatch:

jobs:
  build:
    runs-on: ubuntu-latest
    permissions:
      contents: read
    steps:
      - uses: actions/checkout@5555555555555555555555555555555555555555
        with:
          ref: main
"""

BAD_R5B = """\
name: bad
on:
  workflow_dispatch:

jobs:
  build:
    runs-on: ubuntu-latest
    permissions:
      contents: read
    steps:
        - uses: actions/checkout@6666666666666666666666666666666666666666
          with:
            ref: main
"""

BAD_R6 = """\
name: bad
on:
  workflow_dispatch:

jobs:
  build:
    runs-on: ubuntu-latest
    permissions:
      contents: read
    steps:
      - uses: actions/checkout@v4
        with:
          persist-credentials: false
"""

SELF_TEST_CASES = [
    ("bad_r1.yml", "R1", BAD_R1),
    ("bad_r2.yml", "R2", BAD_R2),
    ("bad_r2b.yml", "R2", BAD_R2B),
    ("bad_r4.yml", "R4", BAD_R4),
    ("bad_r4b.yml", "R4", BAD_R4B),
    ("bad_r5.yml", "R5", BAD_R5),
    ("bad_r5b.yml", "R5", BAD_R5B),
    ("bad_r6.yml", "R6", BAD_R6),
]


def self_test():
    """Each built-in bad workflow must trip exactly its one rule (temp dir)."""
    tmp = Path(tempfile.mkdtemp(prefix="ci-permissions-selftest-"))
    try:
        missing = []
        for fname, rule, content in SELF_TEST_CASES:
            path = tmp / fname
            path.write_text(content, encoding="utf-8")
            found = scan_file(path, fname)
            rules = {v.split(" ", 2)[1] for v in found}
            if rules == {rule}:
                print(f"self-test {fname} ({rule}): triggered -> {found[0]}")
            else:
                missing.append(fname)
                print(f"self-test {fname} ({rule}): FAILED (got {sorted(rules) or 'no violations'})")
                for v in found:
                    print(f"    {v}")
        if missing:
            print(f"self-test FAILED: {len(missing)} case(s) not clean: {' '.join(missing)}")
            return 1
        print(f"self-test OK: all {len(SELF_TEST_CASES)} cases triggered "
              f"(R1; R2 inline-less + inline-map; R4 plain + quoted write; "
              f"R5 normal + deep indent; R6)")
        return 0
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


def main(argv):
    if argv == ["--self-test"]:
        return self_test()
    if argv:
        print(f"usage: {Path(sys.argv[0]).name} [--self-test]", file=sys.stderr)
        return 2
    root = Path(__file__).resolve().parents[1]
    workflows = root / ".github" / "workflows"
    if not workflows.is_dir():
        print(f"ci_permissions_check: no workflows directory at {workflows}", file=sys.stderr)
        return 2
    violations = []
    for path in sorted(workflows.glob("*.yml")):
        violations.extend(scan_file(path, path.relative_to(root).as_posix()))
    if violations:
        for v in violations:
            print(v)
        print(f"FAILED: {len(violations)} violation(s)")
        return 1
    print("OK: all workflows satisfy the least-privilege gate (R1/R2/R4/R5/R6)")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
