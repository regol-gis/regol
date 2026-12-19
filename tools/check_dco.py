#!/usr/bin/env python3
"""Verify DCO sign-offs and CONTRIBUTORS entries for pull request commits."""
import argparse
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
SIGNOFF_RE = re.compile(
    r"^Signed-off-by:\s*(?P<name>[^<>\r\n]+?)\s*<(?P<email>[^<>\s@]+@[^<>\s@]+)>\s*$",
    re.IGNORECASE,
)
EMAIL_SUFFIX_RE = re.compile(r"\s*<[^<>]+>\s*$")
HANDLE_NAME_RE = re.compile(r"^(?P<handle>.+?)\s*\((?P<inner>[^()]+)\)$")
EXEMPT_BOTS = {
    ("dependabot[bot]", "49699333+dependabot[bot]@users.noreply.github.com"),
}


def normalize(text):
    return " ".join(text.split()).casefold()


def parse_contributors(text):
    """Extract normalized contributor identifiers from a CONTRIBUTORS file."""
    paragraphs = [p.strip() for p in re.split(r"\r?\n\s*\r?\n", text.strip()) if p.strip()]
    header_end = None
    for index, paragraph in enumerate(paragraphs):
        if "LICENSE" in paragraph:
            header_end = index
    if header_end is None:
        raise ValueError("CONTRIBUTORS is missing the license notice header")
    names = set()
    for paragraph in paragraphs[header_end + 1 :]:
        for raw_line in paragraph.splitlines():
            line = EMAIL_SUFFIX_RE.sub("", raw_line).strip()
            if not line:
                continue
            names.add(normalize(line))
            match = HANDLE_NAME_RE.fullmatch(line)
            if match:
                names.add(normalize(match.group("handle")))
                names.add(normalize(match.group("inner")))
    if not names:
        raise ValueError("CONTRIBUTORS does not list any contributors")
    return names


def parse_signoffs(message):
    """Return all valid (name, email) Signed-off-by trailers in a commit message."""
    signoffs = []
    for line in message.splitlines():
        match = SIGNOFF_RE.fullmatch(line.strip())
        if match:
            signoffs.append((match.group("name").strip(), match.group("email").strip()))
    return signoffs


def is_exempt_bot(author_name, author_email):
    return (author_name.strip(), author_email.strip().casefold()) in EXEMPT_BOTS


def check_commit(sha, author_name, author_email, message, contributors):
    """Validate one commit against DCO sign-off and CONTRIBUTORS membership."""
    if is_exempt_bot(author_name, author_email):
        return []
    short = sha[:12]
    signoffs = parse_signoffs(message)
    if not signoffs:
        return [
            f"{short}: missing 'Signed-off-by: Name <email>' trailer "
            f"(author: {author_name} <{author_email}>)"
        ]
    errors = []
    author_pair = (normalize(author_name), author_email.strip().casefold())
    if not any(
        (normalize(name), email.strip().casefold()) == author_pair
        for name, email in signoffs
    ):
        errors.append(
            f"{short}: no Signed-off-by trailer matches commit author "
            f"'{author_name} <{author_email}>'"
        )
    for name, _ in signoffs:
        if normalize(name) not in contributors:
            errors.append(f"{short}: '{name}' is not listed in CONTRIBUTORS")
    return errors


def self_test():
    sample = (
        "Header paragraph.\n\n"
        "Contributions are licensed under the LICENSE file.\n\n"
        "bearbin (Alexander Harkness)\n"
        "Jane Doe\n"
        "John Smith <john@example.com>\n"
    )
    contributors = parse_contributors(sample)
    assert "bearbin" in contributors
    assert "alexander harkness" in contributors
    assert "jane doe" in contributors
    assert "john smith" in contributors
    assert "al" not in contributors

    ok_msg = "Fix thing\n\nSigned-off-by: Alexander Harkness <me@bearbin.net>\n"
    assert not check_commit("1234567890ab", "Alexander Harkness", "me@bearbin.net", ok_msg, contributors)
    assert not check_commit(
        "1234567890ab",
        "dependabot[bot]",
        "49699333+dependabot[bot]@users.noreply.github.com",
        "Bump crate\n",
        contributors,
    )
    assert check_commit("1234567890ab", "Alexander Harkness", "me@bearbin.net", "No trailer\n", contributors)
    assert check_commit(
        "1234567890ab",
        "Alexander Harkness",
        "other@bearbin.net",
        ok_msg,
        contributors,
    )
    unlisted_msg = "Fix thing\n\nSigned-off-by: Unlisted Person <u@example.com>\n"
    unlisted_errors = check_commit("1234567890ab", "Unlisted Person", "u@example.com", unlisted_msg, contributors)
    assert any("not listed in CONTRIBUTORS" in error for error in unlisted_errors)


def git_commits(base, head):
    output = subprocess.check_output(
        ["git", "rev-list", "--no-merges", f"{base}..{head}"],
        cwd=ROOT,
        text=True,
    )
    commits = []
    for sha in output.splitlines():
        raw = subprocess.check_output(
            ["git", "show", "-s", "--format=%an%x00%ae%x00%B", sha],
            cwd=ROOT,
            text=True,
        )
        author_name, author_email, message = raw.split("\x00", 2)
        commits.append((sha, author_name, author_email, message))
    return commits


def main():
    self_test()
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", help="base commit SHA for pull request range check")
    parser.add_argument("--head", help="head commit SHA for pull request range check")
    parser.add_argument(
        "--contributors",
        type=Path,
        default=ROOT / "CONTRIBUTORS",
        help="path to the CONTRIBUTORS file",
    )
    args = parser.parse_args()
    if bool(args.base) != bool(args.head):
        parser.error("--base and --head must be provided together")

    dco_path = ROOT / "DCO"
    if not dco_path.is_file() or not dco_path.read_text(encoding="utf-8").strip():
        sys.exit(f"ERROR: missing or empty {dco_path.relative_to(ROOT)}")
    contributors = parse_contributors(args.contributors.read_text(encoding="utf-8"))

    if not args.base:
        print(f"OK: DCO check self-tests passed ({len(contributors)} contributor identifiers loaded)")
        return

    commits = git_commits(args.base, args.head)
    errors = []
    for sha, author_name, author_email, message in commits:
        errors.extend(check_commit(sha, author_name, author_email, message, contributors))

    if errors:
        print("DCO / CONTRIBUTORS check failed:", file=sys.stderr)
        for error in errors:
            print(f"  - {error}", file=sys.stderr)
        print(
            "\nTo fix:\n"
            "  1. Add yourself to CONTRIBUTORS (matching your Signed-off-by name).\n"
            "  2. Sign off your commits: git rebase --signoff origin/main && git push --force-with-lease\n"
            "See CONTRIBUTING.md and DCO for details.",
            file=sys.stderr,
        )
        sys.exit(1)

    print(f"OK: {len(commits)} commit(s) passed DCO and CONTRIBUTORS verification")


if __name__ == "__main__":
    main()
