#!/bin/sh
# Records blood/app/cases.jsonl with the Rust program and replays it on the Blood one, with the
# Rust program to fall back on (every case must match) and without (counts what Blood answers).
#   scripts/check-blood-port.sh <Rust program> <Blood program>
set -eu
[ $# -eq 2 ] || { sed -n '2,4p' "$0" >&2; exit 2; }
full() { echo "$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"; }
rust=$(full "$1") blood=$(full "$2")
"$rust" --version && test -f "$blood"
cases=$(cd "$(dirname "$0")/.." && pwd)/blood/app/cases.jsonl
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/a" && cd "$work/a"
git init -q .
cp "$cases" .
# `spec approve` saves the time; nothing else at this depth is a time.
"$rust" app record . --no-traps --inputs cases.jsonl --normalize 'approved=(?m)^      "at": "[^"]*"' -- "$rust" > ../record.txt 2>&1 || { cat ../record.txt; exit 1; }
grep '^Recorded' ../record.txt
cp -R . ../b
(cd ../b && BLOOD_ANYTHING_RUST="$work/none" "$rust" app replay . --build "$blood" > ../alone.txt 2>&1 || true) &
code=0
BLOOD_ANYTHING_RUST=$rust "$rust" app replay . --build "$blood" > ../full.txt 2>&1 || code=$?
wait
[ $code -eq 0 ] || cat ../full.txt
echo "With the Rust program: $(grep 'cases passed' ../full.txt)"
echo "Blood alone: $(grep 'cases passed' ../alone.txt)"
exit $code
