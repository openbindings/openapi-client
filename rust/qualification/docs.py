"""Check README excerpts against compiled examples and matrix evidence paths.

Run with --write to refresh include regions after editing an example. The default
is read-only and is run by verify.py. Paths in markers are repository-relative.
"""
import re
import sys
import textwrap
from pathlib import Path

root = Path(__file__).resolve().parents[2]
pattern = re.compile(
    r"<!-- include: (rust/[^ #]+)#([^ ]+) -->\n```rust,ignore\n(.*?)\n```\n"
    r"<!-- endinclude -->", re.DOTALL
)


def excerpt(match):
    path, region, _ = match.groups()
    example = root / path
    assert example.suffix == ".rs" and example.parent.name == "examples", path
    source = example.read_text()
    start = f"// docs-start: {region}\n"
    end = f"// docs-end: {region}"
    assert source.count(start) == source.count(end) == 1, (path, region)
    body = textwrap.dedent(source.split(start, 1)[1].split(end, 1)[0]).strip()
    return (f"<!-- include: {path}#{region} -->\n```rust,ignore\n{body}\n```\n"
            "<!-- endinclude -->")


def local(document, target):
    """The file a link names, or None. Pages in a crate name files outside it by their address on GitHub."""
    path = re.sub(r"^https://github\.com/openbindings/openapi-client/(blob|tree)/main/", "/", target).split("#", 1)[0]
    if not path or ":" in path:
        return None
    return (root / path[1:] if path.startswith("/") else document.parent / path).resolve()


count = 0
for name in ["rust/README.md", "rust/client/README.md"]:
    path = root / name
    content = path.read_text()
    refreshed, found = pattern.subn(excerpt, content)
    count += found
    assert found, f"No compiled-example includes in {name}"
    assert content.count("```rust") == found, f"Untracked Rust snippet in {name}"
    if "--write" in sys.argv:
        path.write_text(refreshed)
    else:
        assert content == refreshed, f"Stale excerpts in {name}; run python3 rust/qualification/docs.py --write"

matrix = (root / "rust/client/CAPABILITIES.md").read_text()
rows = [line for line in matrix.splitlines() if re.match(r"\| [A-Z][0-9]{2} \|", line)]
assert rows, "No capability/policy rows"


def ci_jobs(path):
    """The .github/workflows/rust.yml jobs that run this evidence file."""
    relative = path.relative_to(root / "rust").as_posix()
    if relative.startswith(("qualification/host/", "qualification/fetch-consumer/",
                            "fetch/tests/")):
        return {"rust-hosts"}  # build-fetch.py and the Chromium/workerd probes
    if relative == "qualification/companion_api.py":
        return {"rust-native", "rust-hosts"}  # verify.py and build-fetch.py
    return {"rust-native"}  # verify.py


for row in rows:
    columns = row.split("|")[1:-1]
    assert len(columns) == 9, f"Wrong matrix column count: {row}"
    evidence = re.findall(r"\]\(([^)]+)\)", columns[7])
    assert evidence, f"No test or case linked: {columns[0]}"
    jobs = set()
    for target in evidence:
        path = local(root / "rust/client/CAPABILITIES.md", target)
        assert path, f"Not a file here: {target}"
        assert path.is_relative_to(root), target
        assert path.is_file(), f"Missing evidence: {target}"
        directories = set(path.relative_to(root).parts[:-1])
        assert (directories & {"tests", "qualification", "examples"}
                or path.name.endswith("_tests.rs")), f"Not a test or case: {target}"
        jobs |= ci_jobs(path)
    expected = ", ".join(f"`{job}`" for job in ["rust-native", "rust-hosts"] if job in jobs)
    assert columns[8].strip() == expected, f"{columns[0].strip()} CI jobs: {expected}"
print(f"Checked {count} compiled-example excerpts and {len(rows)} capability/policy rows")

# Keep subject-named example/test links usable in both repository docs and rustdoc.
references = [root / "README.md", root / "rust/README.md", root / "docs/policies.md",
              *[root / "rust/client" / name for name in (
                  "README.md", "EXACT.md", "LOADING.md", "GRAPH.md", "SCHEMAS.md",
                  "FORMS.md", "HOSTS.md", "SERIALIZATION.md", "CAPABILITIES.md")]]
for document in references:
    for target in re.findall(r"\]\(([^)]+)\)", document.read_text()):
        path = local(document, target)
        assert path is None or path.exists(), (document, target)
print("Checked local documentation links")
