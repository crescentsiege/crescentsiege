#!/usr/bin/env python3
"""Refresh automatic entries in the engine's pinned requirement trace (Python 3.11+)."""

import argparse
from collections import defaultdict
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[1]
ID = r"[A-Z]{2,5}-[0-9]{3}[A-Z]?"
DEFINITION = re.compile(rf"^- \*\*({ID})\.\*\*")
MENTION = re.compile(rf"(?<![\w-])({ID})(?![\w-])")
NAME_MENTION = re.compile(r"(?:^|_)([a-z]{2,5})_([0-9]{3}[a-z]?)(?=_|$)", re.I)
HEADER = re.compile(r"^[ \t]*\[(?:id|file)\s*\.[^\n]+\][ \t]*(?:#.*)?$", re.M)

RUST_TEXT = re.compile(
    r'(?P<comment>//[^\n]*|/\*)'
    r'|\b(?:b|c)?r(?P<hashes>\#*)"(?s:.*?)"(?P=hashes)'
    r'|"(?:[^"\\]|\\[\s\S])*"'
    r"|'(?:[^'\\\n]|\\(?:u\{[0-9a-fA-F_]+\}|x[0-9a-fA-F]{2}|.))'"
)
ATTRIBUTES = r"(?:#\s*\[[^\]]*\]\s*)+"
TEST_FN = re.compile(
    rf"(?P<attrs>{ATTRIBUTES})(?:pub\s*(?:\([^)]*\)\s*)?)?"
    r"(?:async\s+|unsafe\s+)*fn\s+(?P<name>\w+)\b[^;{]*\{"
)
TEST_ATTR = re.compile(r"#\s*\[\s*(?:tokio\s*::\s*)?test\s*(?=\(|\])")
MODULE = re.compile(rf"(?P<attrs>{ATTRIBUTES})?\bmod\s+(?P<name>\w+)\s*\{{")
CFG_TEST = re.compile(r"#\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]")


def git(spec, *args):
    return subprocess.check_output(["git", "-C", spec, *args], text=True)


def side(file):
    prefix = file[:2]
    if prefix == "1C":
        return "assets"
    if prefix in {"30", "31", "32", "33", "70", "71"} or prefix.startswith("4"):
        return "server"
    return "client"


def requirements(spec, pin):
    seen = {}
    names = git(spec, "ls-tree", "--name-only", f"{pin}:specs").splitlines()
    for file in names:
        if not file.endswith(".md") or file.startswith("5"):
            continue
        ids = []
        for number, line in enumerate(git(spec, "show", f"{pin}:specs/{file}").splitlines(), 1):
            match = DEFINITION.match(line)
            if match:
                identifier = match[1]
                if identifier in seen:
                    previous_file, previous_line = seen[identifier]
                    message = f"{identifier}: duplicate definition at {previous_file}:{previous_line} and {file}:{number}"
                    if previous_file != file:
                        raise ValueError(message)
                    print(message, file=sys.stderr)
                    continue
                seen[identifier] = (file, number)
                ids.append(identifier)
        yield file, ids


def rust_source(text):
    """Blank comments and literals without changing offsets; keep the comment spans."""
    masked = []
    comments = []
    start = 0
    while match := RUST_TEXT.search(text, start):
        end = match.end()
        if match["comment"] == "/*":
            depth = 1
            for delimiter in re.finditer(r"/\*|\*/", text[end:]):
                depth += 1 if delimiter[0] == "/*" else -1
                if depth == 0:
                    end += delimiter.end()
                    break
            else:
                end = len(text)
        if match["comment"]:
            comments.append((match.start(), end))
        masked.extend((text[start:match.start()], " " * (end - match.start())))
        start = end
    masked.append(text[start:])
    return "".join(masked), comments


def brace_ends(code):
    openings = []
    ends = {}
    for match in re.finditer(r"[{}]", code):
        if match[0] == "{":
            openings.append(match.start())
        elif openings:
            ends[openings.pop()] = match.end()
    return ends


def test_refs(path, text, mentions):
    code, comments = rust_source(text)
    ends = brace_ends(code)
    modules = [
        (match.end() - 1, ends[match.end() - 1], match["name"])
        for match in MODULE.finditer(code)
        if match.end() - 1 in ends
    ]
    module_braces = {opening for opening, _, _ in modules}
    test_only = [
        (match.start(), ends[match.end() - 1])
        for match in MODULE.finditer(code)
        if match["attrs"] and CFG_TEST.search(match["attrs"]) and match.end() - 1 in ends
    ]
    crate, directory, *parts = path.parts[1:]
    in_tests = directory == "tests"
    test_file = in_tests or "tests" in parts[:-1] or path.stem.endswith(("_test", "_tests")) or path.stem == "tests"
    file_modules = parts[:-1]
    if path.stem not in {"lib", "main", "mod"}:
        file_modules.append(path.stem)
    functions = []
    for match in TEST_FN.finditer(code):
        end = ends.get(match.end() - 1)
        if not end or not TEST_ATTR.search(match["attrs"]):
            continue
        # A function-shaped token inside a macro is not a standalone Rust test.
        if any(left < match.start() < right and left not in module_braces for left, right in ends.items()):
            continue
        start = match.start()
        # Allow contiguous comments immediately before the attribute as well as comments inside the test.
        for comment_start, comment_end in reversed(comments):
            if comment_end <= start and not text[comment_end:start].strip():
                start = comment_start
        identifiers = {
            identifier
            for left, right in comments
            if start <= left < end
            for identifier in MENTION.findall(text[left:right])
        }
        identifiers.update(
            f"{prefix.upper()}-{number.upper()}" for prefix, number in NAME_MENTION.findall(match["name"])
        )
        nested = [name for left, right, name in modules if left < match.start() < right]
        if in_tests:
            reference = f"{crate}/tests/{'/'.join(parts)}::{match['name']}"
        else:
            reference = "::".join([crate, *file_modules, *nested, match["name"]])
        functions.append((reference, identifiers))
        test_only.append((start, end))

    implemented = set()
    direct = defaultdict(set)
    file_mentions = {match[1] for match in mentions}
    for match in mentions:
        if not test_file and not any(start <= match.start() < end for start, end in test_only):
            implemented.add(match[1])
    for reference, identifiers in functions:
        for identifier in identifiers:
            direct[identifier].add(reference)
    fallback = {
        identifier: {reference for reference, _ in functions}
        for identifier in file_mentions - direct.keys()
        if functions
    }
    return implemented, direct, fallback


def evidence():
    implemented = defaultdict(set)
    direct = defaultdict(set)
    fallback = defaultdict(set)
    for crate in sorted((ROOT / "crates").iterdir()):
        paths = [crate / "build.rs"]
        for directory in ("src", "tests", "examples", "benches", "shaders", "fuzz/fuzz_targets"):
            paths.extend((crate / directory).rglob("*"))
        for file in paths:
            if file.suffix not in {".rs", ".wgsl", ".glsl", ".hlsl"} or not file.is_file():
                continue
            path = file.relative_to(ROOT)
            text = file.read_text(encoding="utf-8")
            mentions = list(MENTION.finditer(text))
            if not mentions and not (
                path.suffix == ".rs" and re.search(r"\bfn\s+\w*_[0-9]{3}", text)
            ):
                continue
            if path.suffix == ".rs" and path.parts[2] in {"src", "tests"}:
                implementations, tests, guesses = test_refs(path, text, mentions)
                for identifier, references in tests.items():
                    direct[identifier].update(references)
                for identifier, references in guesses.items():
                    fallback[identifier].update(references)
            elif path.parts[2] == "tests":
                implementations = []
            else:
                implementations = {match[1] for match in mentions}
            for identifier in implementations:
                implemented[identifier].add(path.as_posix())
    return implemented, direct, fallback


def existing_trace(path):
    if not path.exists():
        return "allow_todo = true\n\n", {}, {}
    text = path.read_text(encoding="utf-8")
    parsed = tomllib.loads(text)
    headers = list(HEADER.finditer(text))
    id_blocks = {}
    file_blocks = {}
    for index, header in enumerate(headers):
        block_end = headers[index + 1].start() if index + 1 < len(headers) else len(text)
        block = text[header.start():block_end]
        # Decode quoted or bare TOML keys without reserializing the original row.
        table, entries = next(iter(tomllib.loads(header[0]).items()))
        key = next(iter(entries))
        (id_blocks if table == "id" else file_blocks)[key] = block
    if id_blocks.keys() != parsed.get("id", {}).keys() or file_blocks.keys() != parsed.get("file", {}).keys():
        raise ValueError(f"{path}: expected one [file.*] or [id.*] table per entry")
    first = headers[0].start() if headers else len(text)
    return text[:first], {key: (entry, id_blocks[key]) for key, entry in parsed.get("id", {}).items()}, file_blocks


def quoted(value):
    return json.dumps(value, ensure_ascii=False)


def array(key, values):
    values = sorted(values)
    inline = f"{key} = {quoted(values)}"
    if len(inline) <= 120:
        return inline
    return "\n".join([f"{key} = [", *(f"    {quoted(value)}," for value in values), "]"])


def auto_row(identifier, file, implemented, tested):
    rows = [f"[id.{quoted(identifier)}]", f"file = {quoted(file)}"]
    if implemented:
        rows.append(array("implemented", implemented))
    if tested:
        rows.append(array("tested", tested))
    if not implemented and not tested:
        rows.append('status = "todo"')
    rows.append('source = "auto"')
    return "\n".join(rows) + "\n\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--spec", type=Path, help="spec checkout (default: ../spec or ../../spec)")
    args = parser.parse_args()
    configured_spec = os.environ.get("CS_SPEC_DIR")
    spec = args.spec or (Path(configured_spec) if configured_spec else None) or next(
        (directory for directory in (ROOT.parent / "spec", ROOT.parent.parent / "spec")
         if (directory / ".git").exists()),
        None,
    )
    if spec is None:
        parser.error("no spec checkout found (use --spec)")
    pin = (ROOT / "docs/spec-pin").read_text(encoding="utf-8").strip()
    files = dict(requirements(spec, pin))
    path = ROOT / "docs/trace.toml"
    preamble, previous, file_blocks = existing_trace(path)
    implemented, tests, file_tests = evidence()

    stale = defaultdict(list)
    current_ids = {identifier for ids in files.values() for identifier in ids}
    for identifier, (entry, block) in previous.items():
        if identifier not in current_ids:
            print(f"{identifier}: absent from pinned spec, retaining row for review", file=sys.stderr)
            stale[entry["file"]].append(block)

    blocks = [preamble]
    totals = defaultdict(int)
    for file, ids in files.items():
        owner = side(file)
        totals[owner] += len(ids)
        print(f"{file}: {len(ids)} ({owner})")
        blocks.append(f"[file.{quoted(file)}]\nside = {quoted(owner)}\n\n")
        for identifier in ids:
            entry, block = previous.get(identifier, ({"source": "auto"}, ""))
            if entry.get("source") != "auto":
                blocks.append(block)
            else:
                blocks.append(auto_row(identifier, file, implemented[identifier],
                                       tests[identifier] or file_tests[identifier]))
        blocks.extend(stale.pop(file, []))
    for file, rows in stale.items():
        blocks.append(file_blocks[file])
        blocks.extend(rows)
    path.write_text("".join(block if block.endswith("\n") else f"{block}\n" for block in blocks),
                    encoding="utf-8")
    print(f"Total: {sum(totals.values())} (" + ", ".join(f"{key}: {totals[key]}" for key in sorted(totals)) + ")")


if __name__ == "__main__":
    main()
