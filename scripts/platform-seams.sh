#!/usr/bin/env bash
# ADR 0002: code for one system lives in a module named after it (`linux.rs`, `macos.rs`,
# `unix.rs`, `windows.rs`), behind an interface the rest of the code calls. This ratchet finds the
# source files outside those modules that still hold code of one system (a `target_os` cfg, a
# `/proc` or `/run` path, a program only one system has) and fails (exit 1) when such a file is
# not in scripts/platform-seams.allow with a reason, or when a file listed there holds none any
# more: the list only shrinks.
#
# Not counted: comment lines, test files (`tests/`, `tests.rs`, `tests_*.rs`, `*_tests.rs`), an
# inline `#[cfg(test)] mod … {` and what follows it, and the lines that pick a system's module
# (`#[cfg(target_os …)]` right above `mod linux;`, `use macos as os;` or `compile_error!`).
# PLATFORM_SEAMS_ROOT points at another tree (the script's own test uses it).
set -euo pipefail
cd "${PLATFORM_SEAMS_ROOT:-$(dirname "$0")/..}"

pattern='target_os|"/proc/|"/run/|systemctl|systemd-|loginctl|bwrap|prlimit|notify-send|wl-paste|xclip'
allow_file=scripts/platform-seams.allow

# file:line: text, for each line of one system outside its module.
hits() {
  awk -v pat="$pattern" '
    FNR == 1 { if (held != "") print held; held = ""; skip = 0; test_attr = 0 }
    skip { next }
    {
      line = $0
      if (held != "") {
        if (line ~ /^[ \t]*(pub(\([a-z]+\))? )?(mod|use) (linux|macos|windows|unix)([^a-z_]|$)/ ||
            line ~ /^[ \t]*compile_error!/) {
          held = ""; next
        }
        print held; held = ""
      }
      if (test_attr && line ~ /^[ \t]*(pub(\([a-z]+\))? )?mod [a-z_0-9]+ *\{/) { skip = 1; next }
      if (line ~ /^[ \t]*#\[cfg\(test\)\][ \t]*$/) test_attr = 1
      else if (line !~ /^[ \t]*#\[/) test_attr = 0
      if (line ~ /^[ \t]*\/\//) next
      if (line !~ pat) next
      text = FILENAME ":" FNR ": " line
      if (line ~ /^[ \t]*#\[cfg\(.*target_os.*\)\][ \t]*$/) { held = text; next }
      print text
    }
    END { if (held != "") print held }
  ' "$@"
}

files=()
while IFS= read -r f; do files+=("$f"); done < <(
  find crates testing -path '*/src/*' -name '*.rs' 2>/dev/null |
    grep -vE '/tests/|/(linux|macos|unix|windows|tests)\.rs$|/tests_[^/]*\.rs$|_tests\.rs$' |
    sort
)
found=""
if ((${#files[@]})); then found=$(hits "${files[@]}"); fi
with=$(printf '%s\n' "$found" | awk -F: 'NF {print $1}' | sort -u)

allowed_lines=$(grep -vE '^\s*(#|$)' "$allow_file" 2>/dev/null || true)
fail=0
while read -r f reason; do
  [ -n "$f" ] || continue
  if [ -z "$reason" ]; then
    echo "$allow_file: $f needs a reason"
    fail=1
  fi
  if ! grep -qxF "$f" <<<"$with"; then
    echo "$allow_file: $f holds no code of one system any more: remove it from the list"
    fail=1
  fi
done <<<"$allowed_lines"
allowed=$(awk 'NF {print $1}' <<<"$allowed_lines")
for f in $with; do
  if ! grep -qxF "$f" <<<"$allowed"; then
    echo "$f holds code of one system outside its module (docs/decisions/0002-platform-compatibility.md):"
    grep -F "$f:" <<<"$found" | sed 's/^/  /'
    fail=1
  fi
done
count=$(grep -c . <<<"$with" || true)
echo "platform seams: $count file(s) still hold code of one system outside its module"
exit "$fail"
