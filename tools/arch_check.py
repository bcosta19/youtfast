"""Checks the workspace's crate layers against docs/ARCHITECTURE.md.

The "Crate layers" diagram in docs/ARCHITECTURE.md is the policy: each node
`L<n>["<n> · crate & crate<br/>…"]` puts its crates on layer n. A crate may
depend only on crates of a lower layer: never on its own layer or a higher
one. Every dependency kind counts (normal, build and dev, on every target),
read from `cargo metadata --no-deps`, so nothing is compiled or downloaded.
Every workspace crate must sit on exactly one layer of the diagram, and every
crate the diagram names must be a workspace member.

Usage: python3 tools/arch_check.py
"""

import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
ARCHITECTURE = ROOT / "docs/ARCHITECTURE.md"

NODE = re.compile(r'L(\d+)\s*\[\s*"(\d+)\s*·\s*([^<"]+)(?:<br\s*/?>[^"]*)?"\s*\]')


def layers(text):
    """Maps each crate the diagram names to its layer number."""
    section = ("\n" + text).partition("\n## Crate layers\n")[2].partition("\n## ")[0]
    diagrams = re.findall(r"^```mermaid[ \t]*\n(.*?)^```[ \t]*$", section, re.M | re.S)
    if len(diagrams) != 1:
        raise ValueError("expected one Mermaid block under '## Crate layers'")
    layer_of = {}
    nodes = set()
    arrows = []
    for raw in diagrams[0].splitlines():
        row = raw.strip()
        if not row or row.startswith("%%") or row == "flowchart TB":
            continue
        if re.fullmatch(r"L\d+(?:\s*-->\s*L\d+)+", row):
            chain = [int(n) for n in re.findall(r"L(\d+)", row)]
            arrows.extend(zip(chain, chain[1:]))
            continue
        match = NODE.fullmatch(row)
        if not match:
            raise ValueError(f"unexpected layer diagram row: {row}")
        node, number, names = match.groups()
        if int(node) in nodes:
            raise ValueError(f"duplicate node L{node}")
        nodes.add(int(node))
        if node != number:
            raise ValueError(f"node L{node} is labelled layer {number}")
        for name in re.split(r"\s*(?:&|,)\s*", names.strip()):
            if name in layer_of:
                raise ValueError(f"{name} is on layers {layer_of[name]} and {node}")
            layer_of[name] = int(node)
    if not layer_of:
        raise ValueError("no crate layers found under '## Crate layers'")
    order = sorted(nodes, reverse=True)
    if sorted(arrows) != sorted(zip(order, order[1:])):
        raise ValueError("arrows must connect consecutive layers from highest to lowest")
    return layer_of


def violations(layer_of, packages):
    """Returns one message per broken rule; packages are `cargo metadata` packages."""
    members = {package["name"] for package in packages}
    paths = {p["name"]: Path(p["manifest_path"]).parent for p in packages if "manifest_path" in p}
    errors = [f"{name}: workspace crate missing from the layer diagram"
              for name in sorted(members - layer_of.keys())]
    errors += [f"{name}: on the layer diagram but not a workspace crate"
               for name in sorted(layer_of.keys() - members)]
    for package in sorted(packages, key=lambda package: package["name"]):
        name = package["name"]
        if name not in layer_of:
            continue
        for dependency in package["dependencies"]:
            target = dependency["name"]
            if target not in members or target not in layer_of:
                continue
            if target in paths and (not dependency.get("path") or Path(dependency["path"]) != paths[target]):
                continue  # A package from another source with the same name.
            if layer_of[target] < layer_of[name]:
                continue
            kind = dependency["kind"] or "normal"
            if dependency.get("target"):
                kind += f", {dependency['target']}"
            where = "its own layer" if layer_of[target] == layer_of[name] else "a higher layer"
            location = ""
            if name in paths:
                path = paths[name] / "Cargo.toml"
                location = f"{path.relative_to(ROOT) if path.is_relative_to(ROOT) else path}:1: "
            errors.append(f"{location}{name} (layer {layer_of[name]}) depends on {target} "
                          f"(layer {layer_of[target]}, {where}) [{kind}]")
    return errors


def metadata_for(root, resolved=False):
    mode = "--all-features" if resolved else "--no-deps"
    return json.loads(subprocess.check_output(
        ["cargo", "metadata", "--format-version", "1", mode, "--locked"], cwd=root))


def workspace(metadata):
    members = set(metadata["workspace_members"])
    return [package for package in metadata["packages"] if package["id"] in members]


def resolved_violations(layer_of, metadata):
    """Check paths through non-members (including patched dependencies) by package ID."""
    names = {p["id"]: p["name"] for p in metadata["packages"]}
    members = set(metadata["workspace_members"])
    edges = {n["id"]: n["dependencies"] for n in metadata["resolve"]["nodes"]}
    for origin in sorted(members):
        seen = set()
        pending = [(origin,)]
        while pending:
            path = pending.pop()
            for dest in edges[path[-1]]:
                if dest in seen:
                    continue
                seen.add(dest)
                if dest not in members:
                    pending.append((*path, dest))
                elif layer_of[names[dest]] >= layer_of[names[origin]]:
                    yield "resolved dependency must descend: " + " -> ".join(names[i] for i in (*path, dest))


def main():
    try:
        packages = workspace(metadata_for(ROOT))
    except (OSError, subprocess.CalledProcessError, ValueError) as error:
        print(f"arch-check: cannot read cargo metadata: {error}", file=sys.stderr)
        return 1
    try:
        layer_of = layers(ARCHITECTURE.read_text(encoding="utf-8"))
    except ValueError as error:
        print(f"arch-check: docs/ARCHITECTURE.md: {error}", file=sys.stderr)
        return 1
    errors = violations(layer_of, packages)
    for error in errors:
        print(f"arch-check: {error}", file=sys.stderr)
    if errors:
        print("arch-check: a crate depends only on lower layers; a module needing "
              "a higher layer belongs in that layer (docs/ARCHITECTURE.md)", file=sys.stderr)
        return 1
    print(f"arch-check: ok ({len(packages)} crates on {len(set(layer_of.values()))} layers)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
