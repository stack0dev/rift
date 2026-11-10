#!/bin/sh
# Lists the test directories that earlier test runs left in the temporary directory.
# Newer tests remove their directories, so this is for old leftovers only.
#   sh scripts/clean-test-dirs.sh            list the directories and print a count
#   sh scripts/clean-test-dirs.sh --delete   remove them, one at a time
set -eu

base="${TMPDIR:-/tmp}"
base="${base%/}"

# The names the old test helpers gave their directories, before the process id.
prefixes="
rift-behavior-test-
rift-bench-task-
rift-cli-test-
rift-format-
rift-io-
rift-lint-cli-
rift-project-test-
rift-review-io-
rift-review-io2-
rift-review-io3-
rift-review-lnt5-
rift-review-wal-
rift-review-wal2-
rift-review-wal3-
rift-review3-
rift-review3b-
rift-review3c-
rift-try-fmt-
rift-versions-
rift-wal-
"

delete=no
case "${1:-}" in
  "") ;;
  --delete) delete=yes ;;
  *)
    echo "usage: sh scripts/clean-test-dirs.sh [--delete]" >&2
    exit 2
    ;;
esac

count=0
for prefix in $prefixes; do
  # Only real directories: not files, sockets, or links.
  found=$(find "$base" -maxdepth 1 -type d -name "$prefix*")
  [ -n "$found" ] || continue
  while IFS= read -r path; do
    case "${path##*/}" in
      rift-[0-9]*) continue ;; # the daemon socket directory
    esac
    count=$((count + 1))
    if [ "$delete" = yes ]; then
      rm -r -- "$path"
    else
      echo "$path"
    fi
  done <<EOF
$found
EOF
done

if [ "$delete" = yes ]; then
  echo "removed $count directories"
else
  echo "$count directories (run with --delete to remove them)"
fi
