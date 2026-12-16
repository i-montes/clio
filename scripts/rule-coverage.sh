#!/usr/bin/env bash
# S-04: every rule id of docs/security.md has a test that runs, or an entry in
# scripts/rule-coverage.exempt that says, with a reason, where else it is checked (a CI job, a host
# script, a part of the system that is not built yet). A rule added without either fails the build
# (exit 1): it does not wait for someone to remember to add it to a list. The acceptance tests of the
# specs are enforced for the specs listed in scripts/rule-coverage.enforced.
# RULE_COVERAGE_ROOT points at another tree (the script's own test uses it).
set -euo pipefail
cd "${RULE_COVERAGE_ROOT:-$(dirname "$0")/..}"
fail=0
enforced=$(grep -vE '^\s*(#|$)' scripts/rule-coverage.enforced 2>/dev/null || true)
is_enforced() { echo "$enforced" | grep -qx "$1"; }
all_exempt=$(grep -vE '^\s*(#|$)' scripts/rule-coverage.exempt 2>/dev/null || true)
# `macos:S-xx reason`: why a rule whose only tests are Linux's does not exist on macOS.
exempt_lines=$(echo "$all_exempt" | grep -v '^macos:' || true)
macos_lines=$(echo "$all_exempt" | grep '^macos:' | sed 's/^macos://' || true)
exempt=$(echo "$exempt_lines" | awk 'NF {print $1}')

# grep exits 1 when nothing matches; that must not stop the script.
ids=$({ grep -rhoE --include='*.md' 'S-[0-9]{2}' docs/security.md docs/specs || true; } | sort -u)
# A rule counts as tested when a test that runs says so: a `// S-xx` comment just above a
# `#[test]` (no `#[ignore]`), or a test function named `sNN_...`. A mention in a helper, in an
# ignored test or in a plain comment does not count. Each is printed with `linux` when only Linux
# builds it (`#[cfg(target_os = "linux")]` on it, or `#![cfg(...)]` on its file), else `both`.
dirs=()
for d in crates testing; do
  if [ -d "$d" ]; then dirs+=("$d"); else echo "warning: directory not found: $d" >&2; fi
done
rules_in_tests() {
  awk '
    FNR == 1 { ids = ""; test = 0; ignored = 0; gap = 99; linux = 0; filelinux = 0 }
    /^#!\[cfg\(target_os = "linux"\)\]/ { filelinux = 1 }
    /^[[:space:]]*\/\/\/?.*S-[0-9][0-9]/ {
      ids = ""; s = $0
      while (match(s, /S-[0-9][0-9]/)) { ids = ids " " substr(s, RSTART, RLENGTH); s = substr(s, RSTART + RLENGTH) }
      gap = 0; test = 0; ignored = 0; linux = 0; next
    }
    { gap++ }
    /^[[:space:]]*#\[cfg\(target_os = "linux"\)\]/ { linux = 1 }
    /^[[:space:]]*#\[test\]/ { test = 1 }
    /^[[:space:]]*#\[ignore/ { ignored = 1 }
    /^[[:space:]]*(pub )?fn / {
      if (test && !ignored) {
        tag = (linux || filelinux) ? "linux" : "both"
        if (gap <= 6) { k = split(ids, a, " "); for (i = 1; i <= k; i++) print a[i], tag }
        if (match($0, /fn s_?[0-9][0-9]_/)) { n = substr($0, RSTART, RLENGTH); gsub(/[^0-9]/, "", n); print "S-" n, tag }
      }
      ids = ""; test = 0; ignored = 0; gap = 99; linux = 0
    }
  ' "$@" | grep -E '^S-[0-9]{2} (linux|both)$' || true
}
export -f rules_in_tests
found=$({ [ "${#dirs[@]}" -gt 0 ] && find "${dirs[@]}" -path '*/tests/*.rs' -print0 | xargs -0 -r bash -c 'rules_in_tests "$@"' _ || true; } | sort -u)
tested=$(echo "$found" | awk 'NF {print $1}' | sort -u)
on_macos=$(echo "$found" | awk '$2 == "both" {print $1}' | sort -u)
missing=$(comm -23 <(echo "$ids") <(echo "$tested"))

total=$(echo "$ids" | grep -c . || true)
count=$(echo "$missing" | grep -c . || true)
exempt_n=$(echo "$exempt" | grep -c . || true)
echo "rule coverage: $((total - count))/$total rules referenced by a test; exempt: $exempt_n (checked elsewhere, scripts/rule-coverage.exempt)"
for id in $missing; do
  echo "$exempt" | grep -qx "$id" || { echo "error: $id has no test and is not exempt: write its test, or say in scripts/rule-coverage.exempt where else it is checked" >&2; fail=1; }
done
# An exemption must say why, must still be needed, and must name a rule that exists: otherwise it
# would hide a rule for good.
while read -r id reason; do
  [ -n "$id" ] || continue
  [ -n "$reason" ] || { echo "error: $id is exempt without a reason" >&2; fail=1; }
  echo "$ids" | grep -qx "$id" || { echo "error: $id is exempt but no document defines it" >&2; fail=1; }
  echo "$tested" | grep -qx "$id" && { echo "error: $id is exempt but has a test: remove it from scripts/rule-coverage.exempt" >&2; fail=1; }
done <<<"$exempt_lines"
# macOS: a rule whose every test is Linux's alone is not checked there. It fails unless a
# `macos:` line says why the rule does not exist on macOS; that line must still be needed.
macos_exempt=$(echo "$macos_lines" | awk 'NF {print $1}')
for id in $(comm -23 <(echo "$tested") <(echo "$on_macos")); do
  echo "$macos_exempt" | grep -qx "$id" || { echo "error: $id is tested only on Linux: give it a test that runs on macOS too, or say in scripts/rule-coverage.exempt (macos:$id <why>) why it does not exist there" >&2; fail=1; }
done
while read -r id reason; do
  [ -n "$id" ] || continue
  [ -n "$reason" ] || { echo "error: macos:$id is exempt without a reason" >&2; fail=1; }
  echo "$on_macos" | grep -qx "$id" && { echo "error: macos:$id is exempt but has a test that runs on macOS: remove it" >&2; fail=1; }
  echo "$tested" | grep -qx "$id" || { echo "error: macos:$id is exempt but has no Linux test either" >&2; fail=1; }
done <<<"$macos_lines"
# An entry whose spec was deleted would otherwise stop being checked without a sound.
for e in $enforced; do
  case $e in
    spec-*) ls docs/specs/"${e#spec-}"-spec-v*.md >/dev/null 2>&1 || { echo "error: $e is enforced but its spec file is gone" >&2; fail=1; } ;;
  esac
done

# Acceptance tests: the numbered list under "Pruebas de aceptación" in docs/specs/<crate>-spec-v*.md.
# A test covers number n when it is named t<n>_… (t06_t17_… covers both) or says "spec-<crate> #<n>".
for spec in docs/specs/*-spec-v*.md; do
  [ -e "$spec" ] || continue
  name=$(basename "$spec" | sed -E 's/-spec-v.*//')
  # A few specs describe behaviour that lives in another crate.
  crate=$name
  case $name in
    clio-models) crate=clio-brain ;;
    clio-day-zero) crate=clio-node ;;
  esac
  want=$(awk '/^#+ .*Pruebas de aceptación/{on=1; next} /^#/{on=0} on && /^[0-9]+\./{sub(/\..*/, ""); print}' "$spec" | sort -u)
  have=$({ grep -rhoE 'fn t[0-9]+(_t[0-9]+)*_' "crates/$crate" 2>/dev/null | grep -oE 't[0-9]+' | tr -d t
           grep -rhoE "spec-$name #[0-9]+" "crates/$crate" 2>/dev/null | grep -oE '[0-9]+$'
         } | sed -E 's/^0+//' | sort -u || true)
  gap=$(comm -23 <(echo "$want") <(echo "$have") | sort -n)
  n=$(echo "$want" | grep -c . || true)
  g=$(echo "$gap" | grep -c . || true)
  echo "spec-$name: $((n - g))/$n acceptance tests have a test"
  if [ "$g" -gt 0 ]; then
    echo "warning: spec-$name acceptance tests without a test:"
    echo "$gap" | sed 's/^/  #/'
    if is_enforced "spec-$name"; then echo "error: spec-$name is enforced and has untested acceptance tests" >&2; fail=1; fi
  fi
done
exit "$fail"
