#!/usr/bin/env bash
# Bump the Dint Voice version everywhere it is declared.
#
#   script/bump-version.sh 0.2.0
#   script/bump-version.sh 0.2.0-beta.1     (a '-' makes the GitHub release a prerelease)
#
# Updates:
#   Cargo.toml                    [workspace.package] version (all crates inherit it)
#   apps/desktop/tauri.conf.json  "version" (only if the file has one)
#   apps/desktop/ui/package.json  "version"
#   package.json                  "version"
#   Cargo.lock                    workspace crate versions (cargo update --workspace, offline)
#
# Works on macOS (BSD tools) and Linux; needs bash and python3.
set -euo pipefail

if [ $# -ne 1 ]; then
  echo "usage: $0 <version>   e.g. $0 0.2.0" >&2
  exit 2
fi

version="${1#v}"
semver_re='^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-[0-9A-Za-z.-]+)?(\+[0-9A-Za-z.-]+)?$'
if ! [[ "$version" =~ $semver_re ]]; then
  echo "error: '$version' is not a valid semver version (X.Y.Z or X.Y.Z-pre)" >&2
  exit 2
fi

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

python3 - "$version" <<'PY'
import json, re, sys
from pathlib import Path

version = sys.argv[1]

def bump_cargo(path: Path) -> None:
    text = path.read_text(encoding="utf-8")
    m = re.search(r"^\[workspace\.package\]\s*$", text, re.M)
    if not m:
        sys.exit(f"error: no [workspace.package] section in {path}")
    start = m.end()
    nxt = re.search(r"^\[", text[start:], re.M)
    end = start + nxt.start() if nxt else len(text)
    section, n = re.subn(r'^(version\s*=\s*)"[^"]*"', rf'\g<1>"{version}"', text[start:end], count=1, flags=re.M)
    if n != 1:
        sys.exit(f"error: no version key in [workspace.package] of {path}")
    path.write_text(text[:start] + section + text[end:], encoding="utf-8")
    print(f"  {path}: {version}")

def bump_json(path: Path, required: bool) -> None:
    if not path.exists():
        if required:
            print(f"  {path}: missing, skipped")
        return
    text = path.read_text(encoding="utf-8")
    data = json.loads(text)
    if "version" not in data:
        print(f"  {path}: no top-level \"version\", skipped")
        return
    # Replace only the top-level "version" value, keeping the file's own formatting.
    old = data["version"]
    pattern = re.compile(r'("version"\s*:\s*)"' + re.escape(str(old)) + '"')
    new_text, n = pattern.subn(rf'\g<1>"{version}"', text, count=1)
    if n != 1 or json.loads(new_text).get("version") != version:
        sys.exit(f"error: could not update version in {path}")
    path.write_text(new_text, encoding="utf-8")
    print(f"  {path}: {old} -> {version}")

print("Bumping version:")
bump_cargo(Path("Cargo.toml"))
bump_json(Path("apps/desktop/tauri.conf.json"), required=False)
bump_json(Path("apps/desktop/ui/package.json"), required=True)
bump_json(Path("package.json"), required=True)
PY

if command -v cargo >/dev/null 2>&1; then
  # Refresh the lock file entries of the workspace crates (no network, no build).
  cargo update --workspace --offline --quiet 2>/dev/null || cargo update --workspace --quiet
  echo "  Cargo.lock: updated"
else
  echo "  Cargo.lock: cargo not found, run 'cargo update --workspace' yourself"
fi

cat <<EOF

Next steps:
  git diff                                   # review
  git commit -am "Release v${version}"
  git tag v${version}
  git push origin HEAD
  git push origin v${version}                # starts .github/workflows/release.yml

Then publish the draft release on GitHub (see docs/RELEASING.md).
EOF
