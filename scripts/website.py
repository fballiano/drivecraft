#!/usr/bin/env python3
"""Makes the website from docs/, with the links of the latest release:

    scripts/website.py <output folder>

docs/index.html is a complete page: its download links open the page of the
latest release. This script writes a copy with these changes:

- A link with data-file="<name>" gets the address of that file. {v} in the
  name is the version.
- A line with a data-file or a data-needs that the release does not have goes
  away. So keep each such line complete in itself.
- <!-- website:version --> becomes the version, and <!-- website:stars -->
  becomes the number of GitHub stars.

.github/workflows/website.yml runs it. It reads the public GitHub API, with
GH_TOKEN if it is set, and needs only the standard library of Python.
"""

import html
import json
import os
import re
import shutil
import sys
import urllib.request
from pathlib import Path

REPOSITORY = "fballiano/drivecraft"
DOCS = Path(__file__).resolve().parent.parent / "docs"
FILE = re.compile(r'data-(?:file|needs)="([^"]+)"')
LINK = re.compile(r'data-file="([^"]+)" href="[^"]*"')


def github(path):
    request = urllib.request.Request(f"https://api.github.com/repos/{REPOSITORY}{path}")
    request.add_header("Accept", "application/vnd.github+json")
    if token := os.environ.get("GH_TOKEN"):
        request.add_header("Authorization", f"Bearer {token}")
    with urllib.request.urlopen(request, timeout=30) as response:
        return json.load(response)


def short(number):
    """516 stays 516, and 1234 becomes 1.2k."""
    return str(number) if number < 1000 else f"{number // 100 / 10:g}k"


def build(page, version, files, stars):
    """The page with the links. `files` has the address of each file name."""
    lines = []
    links = 0
    for line in page.splitlines(keepends=True):
        names = [name.replace("{v}", version) for name in FILE.findall(line)]
        missing = [name for name in names if name not in files]
        if missing:
            print(f"::warning::Release {version} does not have {', '.join(missing)}")
            continue
        line, count = LINK.subn(
            lambda m: f'href="{html.escape(files[m[1].replace("{v}", version)])}"', line
        )
        links += count
        lines.append(line)
    if links == 0:
        sys.exit(f"Release {version} has no file of the page.")
    page = "".join(lines)
    count = short(stars)
    for marker, text in {
        "version": f"Version {html.escape(version)}.",
        "stars": f'<span class="stars" role="img" aria-label="{count} stars">★ {count}</span>',
    }.items():
        marker = f"<!-- website:{marker} -->"
        if marker not in page:
            sys.exit(f"docs/index.html does not have {marker}")
        page = page.replace(marker, text)
    print(f"Version {version}, {links} links, {stars} stars")
    return page


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    out = Path(sys.argv[1])
    release = github("/releases/latest")
    page = build(
        (DOCS / "index.html").read_text(encoding="utf-8"),
        release["tag_name"].removeprefix("v"),
        {asset["name"]: asset["browser_download_url"] for asset in release["assets"]},
        github("")["stargazers_count"],
    )
    shutil.copytree(DOCS, out, dirs_exist_ok=True)
    (out / "index.html").write_text(page, encoding="utf-8")


if __name__ == "__main__":
    main()
