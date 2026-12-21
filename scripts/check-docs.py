#!/usr/bin/env python3
"""Check local links and Markdown heading fragments in the engine handbook.

No builds, network requests or source writes. Fenced examples and external URLs
are excluded. This is a link check, not a claim that documented behavior is tested.
"""
import argparse
import html
import json
import re
import tempfile
import unicodedata
from pathlib import Path
from urllib.parse import unquote, urlsplit

ROOT = Path(__file__).resolve().parent.parent
FENCE = re.compile(r"^ {0,3}(`{3,}|~{3,})")
INLINE_LINK = re.compile(r'\[[^\]\n]*\]\((<[^>]+>|[^\s)]+)(?:\s+[\"\'][^\n]*?[\"\'])?\)')
REFERENCE = re.compile(r"^ {0,3}\[([^\]]+)\]:\s*(<[^>]+>|\S+)", re.MULTILINE)
REFERENCE_USE = re.compile(r"\[([^\]\n]+)\]\[([^\]\n]*)\]")


def prose_lines(text):
    """Preserve line numbers while excluding fenced examples."""
    fence = None
    for line in text.splitlines():
        marker = FENCE.match(line)
        if marker:
            run = marker.group(1)
            if fence is None:
                fence = run
            elif run[0] == fence[0] and len(run) >= len(fence):
                fence = None
            yield ""
        else:
            yield line if fence is None else ""


def heading_slug(text):
    text = re.sub(r"\[([^\]]+)\]\([^)]*\)", r"\1", text)
    text = re.sub(r"</?(?:a|span|em|strong|code|br)\b[^>]*>", "", text)
    text = html.unescape(text).lower()
    return "".join(
        "-" if char.isspace() else char
        for char in text
        if char in "_-" or char.isspace() or unicodedata.category(char)[0] in "LN"
    )


def anchors(text):
    lines = list(prose_lines(text))
    found = set(re.findall(r'<[^>]+\b(?:id|name)=[\"\']([^\"\']+)[\"\']', "\n".join(lines)))
    counts = {}
    for index, line in enumerate(lines):
        match = re.match(r"^ {0,3}#{1,6}\s+(.+?)\s*#*\s*$", line)
        title = match.group(1) if match else None
        if (
            title is None
            and index
            and re.fullmatch(r" {0,3}(?:=+|-+)\s*", line)
            and lines[index - 1].strip()
        ):
            title = lines[index - 1].strip()
        if title is not None:
            slug = heading_slug(title)
            count = counts.get(slug, 0)
            counts[slug] = count + 1
            found.add(f"{slug}-{count}" if count else slug)
    return found


def links(text):
    prose = "\n".join(prose_lines(text))
    # Inline code may contain regex character classes or illustrative links.
    prose = re.sub(
        r"(?<!`)(`+)(?!`)(.*?)\1(?!`)",
        lambda match: "".join("\n" if char == "\n" else " " for char in match.group()),
        prose,
        flags=re.DOTALL,
    )
    definitions = {match.group(1).casefold(): match.group(2) for match in REFERENCE.finditer(prose)}
    for pattern in (INLINE_LINK, REFERENCE):
        for match in pattern.finditer(prose):
            destination = match.group(1 if pattern is INLINE_LINK else 2).strip("<>")
            yield prose.count("\n", 0, match.start()) + 1, destination, None
    for match in REFERENCE_USE.finditer(prose):
        label = (match.group(2) or match.group(1)).casefold()
        destination = definitions.get(label)
        line = prose.count("\n", 0, match.start()) + 1
        error = None if destination else f"undefined reference [{label}]"
        yield line, (destination or "").strip("<>"), error


def handbook(root):
    entries = [
        root / path
        for path in (
            "README.md",
            "ARCHITECTURE.md",
            "CONSTITUTION.md",
            "AGENTS.md",
            "scripts/README.md",
            "web/AGENTS.md",
            "crates/engine_cli/AGENTS.md",
        )
    ]
    guides = (root / "docs").rglob("*.md")
    # Reference games are entry points linked from the README. Look only at
    # authored project roots so generated builds and exports stay outside the scan.
    example_readmes = (root / "examples").glob("*/README.md")
    return sorted({*entries, *guides, *example_readmes})


def check(root, documents):
    findings = []
    checked = 0
    cached_anchors = {}
    for source in documents:
        label = str(source.relative_to(root)) if source.is_relative_to(root) else str(source)
        if not source.is_file():
            findings.append(dict(file=label, line=1, target=str(source), reason="document missing"))
            continue
        for line, destination, error in links(source.read_text(encoding="utf-8")):
            parsed = urlsplit(destination)
            if parsed.scheme or parsed.netloc:
                continue
            checked += 1
            target = unquote(parsed.path)
            if not target:
                path = source
            elif target.startswith("/"):
                path = (root / target.lstrip("/")).resolve()
            else:
                path = (source.parent / target).resolve()
            if error is None and not path.exists():
                error = "local target missing"
            fragment = unquote(parsed.fragment)
            if error is None and fragment and path.suffix.lower() == ".md":
                if path not in cached_anchors:
                    cached_anchors[path] = anchors(path.read_text(encoding="utf-8"))
                if fragment not in cached_anchors[path]:
                    error = f"Markdown heading or explicit anchor #{fragment} missing"
            if error:
                findings.append(dict(file=label, line=line, target=destination, reason=error))
    return dict(passed=not findings, documents=len(documents), links_checked=checked, findings=findings)


def self_test():
    with tempfile.TemporaryDirectory(prefix="engine-doc-links-") as temporary:
        root = Path(temporary)
        example = root / "examples" / "demo" / "README.md"
        generated = example.parent / ".engine" / "export" / "README.md"
        generated.parent.mkdir(parents=True)
        example.touch()
        generated.touch()
        documents = handbook(root)
        assert example in documents and generated not in documents
        (root / "other page.md").write_text("# API `Thing<T>`\n\n## Repeat\n\n## Repeat\n\n<a id='explicit'></a>\n", encoding="utf-8")
        source = root / "README.md"
        source.write_text("""# Start
[encoded](other%20page.md#api-thingt)
[duplicate](<other page.md#repeat-1>)
[explicit](other%20page.md#explicit)
[reference][page]
[page]: other%20page.md#repeat
[remote](https://example.invalid/missing)
```markdown
[ignored](missing.md)
## Not a heading
```
~~~
[ignored](missing.md)
~~~
`[ignored](missing.md)` and ``array[x][y]`` are code.
""", encoding="utf-8")
        assert check(root, [source])["passed"]
        assert "not-a-heading" not in anchors(source.read_text())
        with source.open("a", encoding="utf-8") as handle:
            handle.write("[missing](missing.md)\n[bad anchor](other%20page.md#absent)\n[bad reference][absent]\n")
        result = check(root, [source])
        assert not result["passed"] and len(result["findings"]) == 3, result
        assert [row["line"] for row in result["findings"]] == [16, 17, 18], result
    print("Documentation link positive and negative controls passed.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("paths", nargs="*", help="Specific Markdown files; default: repository handbook")
    parser.add_argument("--json", action="store_true", help="Emit structured findings with file and line")
    parser.add_argument("--self-test", action="store_true", help="Run temporary positive/negative controls only")
    args = parser.parse_args()
    if args.self_test:
        self_test()
        return 0
    documents = [Path(path).resolve() for path in args.paths] if args.paths else handbook(ROOT)
    result = check(ROOT, documents)
    if args.json:
        print(json.dumps(result, indent=2))
    else:
        print(f"Checked {result['links_checked']} local links in {result['documents']} documents; {len(result['findings'])} findings.")
        for row in result["findings"]:
            print(f"{row['file']}:{row['line']}: {row['reason']}: {row['target']}")
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
