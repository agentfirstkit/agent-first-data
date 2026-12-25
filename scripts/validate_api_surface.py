#!/usr/bin/env python3
"""Cross-check the shared AFDATA API surface across all four SDKs.

Reads spec/api-surface.json and diffs it against each SDK's real exports, in
both directions:

- A name in the manifest that the language does not export is stale: something
  was deleted or renamed without updating the manifest, or vice versa.
- An export the manifest does not name is undeclared: add it to `groups` beside
  its equivalents in the other languages, or to `language_only` when it is
  deliberately one language's own, or do not export it.

`groups` is the shared contract, so a group must name a symbol in more than one
language. A group of kind "type" may carry `members`, the operations of the
type, checked the same two ways per language (see check_members). That is what
keeps a convenience emitter or a builder step from existing in three SDKs and
quietly missing from the fourth.

A Rust `pub use` block directly preceded by a `#[cfg(feature = "...")]` that is
not on by default is feature-gated: it needs no manifest entry, but one that
names it still counts as found.
"""

import ast
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
MANIFEST = ROOT / "spec" / "api-surface.json"

LANGUAGES = ("rust", "python", "typescript", "go")


def fail(messages: list[str]) -> None:
    print("api-surface validation failed:", file=sys.stderr)
    for m in messages:
        print(f"  - {m}", file=sys.stderr)
    raise SystemExit(1)


def default_features() -> set[str]:
    """The features Cargo.toml turns on by default."""
    text = (ROOT / "Cargo.toml").read_text()
    m = re.search(r"^default\s*=\s*\[(.*?)\]", text, re.MULTILINE | re.DOTALL)
    return set(re.findall(r'"([^"]+)"', m.group(1))) if m else set()


def is_optional_cfg(cfg_line: str, defaults: set[str]) -> bool:
    """Whether a `#[cfg(...)]` really makes the export below it optional.

    A `#[cfg(feature = "cli")]` export is public API for everyone who did not
    opt out, so exempting it from the reverse check the way a genuinely
    optional feature is exempted hides real drift: gating the CLI block took 37
    symbols out of the check at a stroke, and `ResolvedDocs` was exported with
    no manifest entry while this script still printed ok.

    Conservative on purpose — a cfg naming any on-by-default feature counts as
    always-exported, so the strict direction applies.
    """
    if not cfg_line.startswith("#[cfg("):
        return False
    features = re.findall(r'feature\s*=\s*"([^"]+)"', cfg_line)
    if not features:
        return True
    return not any(feature in defaults for feature in features)


def extract_rust() -> tuple[set[str], set[str]]:
    """Returns `(always_exported, feature_gated_exported)`.

    `always_exported` backs both directions of the cross-check.
    `feature_gated_exported` (behind a directly-preceding `#[cfg(feature =
    "...")]`) only backs the forward "manifest name must exist" direction —
    it's exempt from the reverse "must be declared" direction, so most
    Rust-only optional-feature symbols never need a manifest entry.

    Rust groups in modules what the other SDKs export flat, so the crate root
    and the modules in `RUST_MODULES` are read as one surface.
    """
    source = ROOT / "rust" / "src"
    root = (source / "lib.rs").read_text()
    defaults = default_features()
    always, gated = rust_exports(root, defaults)
    for module in RUST_MODULES:
        m = re.search(rf"^(?:(#\[cfg\(.*\)\])\n)?pub mod {module};", root, re.MULTILINE)
        if not m:
            fail([f"rust/src/lib.rs has no public module `{module}`"])
        path = source / f"{module}.rs"
        if not path.exists():
            path = source / module / "mod.rs"
        module_always, module_gated = rust_exports(path.read_text(), defaults)
        if is_optional_cfg(m.group(1) or "", defaults):
            gated |= module_always | module_gated
        else:
            always |= module_always
            gated |= module_gated
    return always, gated


# The public Rust modules whose items the manifest covers. The others
# (`document`, `skill`, `secret`, ...) are capabilities it does not describe.
RUST_MODULES = ("cli", "lint", "schema", "slug")


def rust_exports(text: str, defaults: set[str]) -> tuple[set[str], set[str]]:
    """The re-exports and own public items of one file, as `(always, gated)`."""
    always: set[str] = set()
    gated: set[str] = set()
    exports = re.compile(
        r"^(?P<cfg>#\[cfg\(.*\)\]\n)?"
        r"(?:#\[.*\]\n|///.*\n)*"
        r"pub (?:"
        r"use (?:\w+::)+(?:\{(?P<many>[^}]*)\}|(?P<one>\w+));"
        r"|(?:const |unsafe )*(?:struct|enum|trait|type|fn|const) (?P<item>\w+)"
        r")",
        re.MULTILINE,
    )
    for m in exports.finditer(text):
        target = gated if is_optional_cfg(m.group("cfg") or "", defaults) else always
        names = m.group("many") or m.group("one") or m.group("item")
        target.update(name.strip() for name in names.split(",") if name.strip())
    return always, gated


def extract_python() -> set[str]:
    text = (ROOT / "python" / "agent_first_data" / "__init__.py").read_text()
    m = re.search(r"__all__\s*=\s*(\[.*?\])", text, re.DOTALL)
    if not m:
        fail(["could not find __all__ in python/agent_first_data/__init__.py"])
    return set(ast.literal_eval(m.group(1)))


def extract_typescript() -> set[str]:
    text = (ROOT / "typescript" / "src" / "index.ts").read_text()
    names: set[str] = set()
    for block in re.findall(r"export \{(.*?)\} from", text, re.DOTALL):
        for entry in block.split(","):
            entry = entry.strip()
            if not entry:
                continue
            entry = re.sub(r"^type\s+", "", entry)
            entry = entry.split(" as ")[0].strip()
            if entry:
                names.add(entry)
    return names


def extract_go() -> set[str]:
    names: set[str] = set()
    for path in sorted((ROOT / "go").glob("*.go")):
        if path.name.endswith("_test.go"):
            continue
        text = path.read_text()
        for m in re.finditer(r"^func (New)?([A-Z]\w*)", text, re.MULTILINE):
            names.add((m.group(1) or "") + m.group(2))
        for m in re.finditer(r"^type ([A-Z]\w*)", text, re.MULTILINE):
            names.add(m.group(1))
    return names


def rust_members(type_name: str) -> set[str]:
    """Public inherent methods of `type_name`, across every `impl` block of it.

    Trait impls (`impl Trait for Type`) are excluded: they are not the type's
    own surface. `document/` is out of scope for the manifest.
    """
    members: set[str] = set()
    header = re.compile(
        r"^impl(?:<[^>]*>)?\s+" + re.escape(type_name) + r"(?:<.*>)?\s*\{$"
    )
    for path in sorted((ROOT / "rust" / "src").glob("*.rs")):
        inside = False
        for line in path.read_text().splitlines():
            if not inside:
                inside = bool(header.match(line))
                continue
            if line == "}":
                inside = False
                continue
            m = re.match(r"    pub (?:const )?fn (\w+)", line)
            if m:
                members.add(m.group(1))
    return members


def python_members(type_name: str) -> set[str]:
    """Public methods of a class, inherited ones included (dunders and
    `_private` names excluded)."""
    members: set[str] = set()
    for path in sorted((ROOT / "python" / "agent_first_data").glob("*.py")):
        tree = ast.parse(path.read_text())
        for node in ast.walk(tree):
            if isinstance(node, ast.ClassDef) and node.name == type_name:
                for base in node.bases:
                    if isinstance(base, ast.Name):
                        members |= python_members(base.id)
                for item in node.body:
                    if isinstance(
                        item, (ast.FunctionDef, ast.AsyncFunctionDef)
                    ) and not item.name.startswith("_"):
                        members.add(item.name)
    return members


def typescript_members(type_name: str) -> set[str]:
    """Public methods of a class, inherited ones included (`private` and
    `protected` members and the constructor excluded)."""
    members: set[str] = set()
    for path in sorted((ROOT / "typescript" / "src").glob("*.ts")):
        if path.name.endswith(".test.ts"):
            continue
        text = path.read_text()
        m = re.search(
            r"^(?:export )?(?:abstract )?class "
            + re.escape(type_name)
            + r"\b(?: extends (\w+))?[^\n]*\{\n(.*?)^\}\n",
            text,
            re.MULTILINE | re.DOTALL,
        )
        if not m:
            continue
        if m.group(1):
            members |= typescript_members(m.group(1))
        for line in m.group(2).splitlines():
            mm = re.match(r"  (?:static )?(?:get )?([a-z]\w*)\s*[(<]", line)
            if mm and mm.group(1) != "constructor":
                members.add(mm.group(1))
    return members


def go_members(type_name: str) -> set[str]:
    """Exported methods of a type."""
    members: set[str] = set()
    pattern = re.compile(
        r"^func \(\w+ \*?" + re.escape(type_name) + r"\) ([A-Z]\w*)\(", re.MULTILINE
    )
    for path in sorted((ROOT / "go").glob("*.go")):
        if path.name.endswith("_test.go"):
            continue
        members.update(pattern.findall(path.read_text()))
    return members


MEMBER_EXTRACTORS = {
    "rust": rust_members,
    "python": python_members,
    "typescript": typescript_members,
    "go": go_members,
}


def check_members(group: dict, real: dict[str, set[str]]) -> list[str]:
    """Check the operations of a type group, in both directions, per language.

    A member naming something that does not exist is stale; a public method the
    manifest does not declare is an undeclared addition. A member is a method
    of the type or a free function the language exports in its place, which is
    the only form a language without the type can have.
    """
    failures: list[str] = []
    gid = group["id"]
    for lang in LANGUAGES:
        type_name = group.get(lang)
        actual = MEMBER_EXTRACTORS[lang](type_name) if type_name else set()
        only = set(group.get("language_only", {}).get(lang, []))
        for name in sorted(only - actual):
            failures.append(
                f"{lang}: '{gid}' language_only names '{name}', which is not a public "
                f"method of {type_name}"
            )
        declared = set(only)
        for member in group["members"]:
            name = member.get(lang)
            if name is None:
                continue
            declared.add(name)
            if name not in actual and name not in real[lang]:
                failures.append(
                    f"{lang}: '{gid}' member '{member['id']}' names '{name}', which is "
                    f"neither a public method of {type_name} nor an exported function"
                )
        undeclared = sorted(actual - declared)
        if undeclared:
            failures.append(
                f"{lang}: '{gid}' ({type_name}) has public methods not in the manifest: "
                f"{', '.join(undeclared)} (declare them alongside their equivalents, or make them private)"
            )
    return failures


EXTRACTORS = {
    "python": extract_python,
    "typescript": extract_typescript,
    "go": extract_go,
}


def main() -> int:
    manifest = json.loads(MANIFEST.read_text())
    groups = manifest["groups"]

    real: dict[str, set[str]] = {lang: EXTRACTORS[lang]() for lang in EXTRACTORS}
    gated: dict[str, set[str]] = {lang: set() for lang in LANGUAGES}
    real["rust"], gated["rust"] = extract_rust()
    declared: dict[str, set[str]] = {lang: set() for lang in LANGUAGES}

    failures: list[str] = []

    for group in groups:
        gid = group["id"]
        if group["kind"] not in ("type", "fn"):
            failures.append(f"'{gid}' has unknown kind '{group['kind']}'")
        if sum(group.get(lang) is not None for lang in LANGUAGES) < 2:
            failures.append(
                f"'{gid}' names a symbol in one language only; it belongs in language_only"
            )
        for lang in LANGUAGES:
            name = group.get(lang)
            if name is None:
                continue
            declared[lang].add(name)
            if name not in real[lang] and name not in gated[lang]:
                failures.append(
                    f"{lang}: manifest entry '{gid}' names '{name}', which is not "
                    f"in the SDK's actual exports (renamed, deleted, or manifest is stale)"
                )
        if "members" in group:
            failures.extend(check_members(group, real))
            # A free function that stands for a member is declared by it.
            for member in group["members"]:
                for lang in LANGUAGES:
                    if member.get(lang) in real[lang]:
                        declared[lang].add(member[lang])

    for lang, names in manifest["language_only"].items():
        for name in names:
            if name in declared[lang]:
                failures.append(
                    f"{lang}: '{name}' is both shared and in language_only"
                )
            elif name not in real[lang] and name not in gated[lang]:
                failures.append(
                    f"{lang}: language_only names '{name}', which is not exported"
                )
        declared[lang].update(names)

    for lang in LANGUAGES:
        undeclared = sorted(real[lang] - declared[lang])
        if undeclared:
            failures.append(
                f"{lang}: exported but not in spec/api-surface.json: {', '.join(undeclared)} "
                f"(add it to groups alongside its equivalents in the other languages, "
                f"to language_only if it is deliberately one language's own, or do not "
                f"export it)"
            )

    if failures:
        fail(failures)

    typed = sum(1 for group in groups if "members" in group)
    print(
        f"api-surface ok: {len(groups)} shared symbols cross-checked across {len(LANGUAGES)} "
        f"languages; method sets checked for {typed} types"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
