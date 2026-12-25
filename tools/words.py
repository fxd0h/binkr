# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

"""Looks for words that must not be published: names of games and projects, machine names, private paths, e-mail addresses
other than the author's. Every file must name its licence and its author.

The names are kept as hashes, so that this list does not publish them itself. To add one:
    python3 tools/words.py --hash "some name"
Upper and lower case, spaces and punctuation do not matter: "Some-Name" and "somename" are the same.
"""
import hashlib
import re
import subprocess
import sys

HASHES = set("""
060305ba2bbd5593
0662e53056d7278b
0f47dd87cde8f88e
21665ca201d4070f
259e0910245e5597
28c9483d0805aa42
2ea9915e1582f7bb
3e5e2cac8b6b9334
4d157c399bcf1851
501d5acb4acc06d8
62f385917c82d24e
6a27fe1e3d58fbbe
776581edab473928
77f17d47f27689dd
7c7c1e458ba78519
861a59ab8affe8eb
87842f8fbb6c97f8
91a6df2a6c0e3d2d
a258ea5dca9b0070
b39a60f59bbf47bd
b6d5ee9d665b412e
c048de2cc9b83add
ca76beee0fb8f8ea
ce654ac2b0607d78
d227e95f8e2c3bc2
d2882518d60c0133
da8e7d4da78a3374
dd3abbb97c2553ba
dea7cd279319a43d
dfd33717784e7177
e53dc25ffe6dd473
e7d94ec93ffb435f
f5861b7940189a0c
""".split())
PATTERNS = {
    "private path": r"/Users/\w|/home/\w|/private/|/Volumes/|~/|\bDocuments/|/tmp\b",
    "private source": r"(?i)bink2.?kernels|\bSPEC\.md\b|\bnotes/",
    "e-mail address": r"[\w.+-]+@[\w-]+\.[a-z]{2,}",
    "machine on a private net": r"\b(?:10|192\.168)\.\d+\.\d+(?:\.\d+)?\b|\b[\w-]+\.local\b",
}
MOST_WORDS = 4
OWNER = "fxd0h <weimaraner@gmail.com>"
HEAD = ("SPDX-License-Identifier: GPL-3.0-only", "Copyright (C) 2026 " + OWNER)
NO_HEAD = ("LICENSE", "Cargo.lock", "CODE_OF_CONDUCT.md", ".github/PULL_REQUEST_TEMPLATE.md")
PICTURE = re.compile(r"docs/assets/[\w-]+\.(?:png|jpg|webp)")


def mark(name):
    return hashlib.sha256(re.sub(r"[^a-z0-9]", "", name.lower()).encode()).hexdigest()[:16]


def main():
    if sys.argv[1:2] == ["--hash"]:
        return print(mark(sys.argv[2]))
    listed = subprocess.run(["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"], capture_output=True, check=True, text=True).stdout
    found = files = 0
    for path in filter(None, listed.split("\0")):
        files += 1
        if PICTURE.fullmatch(path):
            continue
        with open(path, "rb") as f:
            data = f.read()
        if b"\0" in data:
            print(f"{path}: not a text")
            found += 1
            continue
        text = data.decode("utf-8")
        if path not in NO_HEAD and not all(line in text for line in HEAD):
            print(f"{path}: no licence and author line")
            found += 1
        for number, line in enumerate([path] + text.replace(OWNER, "").splitlines()):
            hits = [] if path == "tools/words.py" else [name for name, p in PATTERNS.items() if re.search(p, line)]
            words = re.findall(r"[a-z0-9]+", re.sub(r"(?<=[a-z])(?=[A-Z])", " ", line).lower())
            if any(mark("".join(words[i:j])) in HASHES for i in range(len(words)) for j in range(i + 1, min(i + MOST_WORDS, len(words)) + 1)):
                hits.append("name")
            for hit in hits:
                print(f"{path}:{number}: {hit}")
                found += 1
    print(f"{files} files, {found} findings")
    sys.exit(found > 0)


main()
