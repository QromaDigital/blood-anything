#!/bin/sh
# Makes a real Blood port of each small original in demo/ports, end to end: bridge, record, build,
# diff, fuzz and gate must pass, and the same port with one planted mistake must fail `diff`.
#   scripts/real-ports.sh <blood-anything> [language...]
set -eu
[ $# -ge 1 ] || { sed -n '2,4p' "$0" >&2; exit 2; }
tool="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
shift
ports=$(cd "$(dirname "$0")/.." && pwd)/demo/ports
work=$(mktemp -d)
trap 'rm -rf "${work:?}"' EXIT
failed=
step() { # step <name> <command...>: run quietly, show the output only when it fails
  name=$1
  shift
  "$@" > "$work/out.txt" 2>&1 && return 0
  echo "$lang: $name FAILED"
  tail -60 "$work/out.txt"
  return 1
}
port() {
  case $lang in
    go) unit=text ;;
    ruby) unit=lib/text.rb ;;
    php) unit=src/text.php ;;
    csharp) unit=Text.cs ;;
    java) unit=src/main/java/demo/Text.java ;;
    swift) unit=Sources/Text/Text.swift ;;
    c) unit=src/text.c ;;
    *) echo "no original for $lang" && return 1 ;;
  esac
  cp -R "$ports/$lang" "$work/$lang"
  cd "$work/$lang"
  mv port.blood "$work/right.blood"
  git init -q .
  crate=blood/text-blood
  step bridge "$tool" bridge . "$unit" --name text-blood || return 1
  step record "$tool" record $crate || return 1
  sed 's/while y != 0 {/while y > 0 {/' "$work/right.blood" > $crate/src/port.blood
  if cmp -s "$work/right.blood" $crate/src/port.blood; then echo "$lang: nothing planted"; return 1; fi
  step "build of the wrong port" "$tool" build $crate || return 1
  if "$tool" diff $crate > "$work/wrong.txt" 2>&1; then echo "$lang: the wrong port PASSED"; return 1; fi
  grep -qi gcd "$work/wrong.txt" || { cat "$work/wrong.txt"; return 1; }
  cp "$work/right.blood" $crate/src/port.blood
  step build "$tool" build $crate || return 1
  step diff "$tool" diff $crate || return 1
  grep -i match "$work/out.txt" | tail -1 | sed "s/^/$lang: /"
  step fuzz "$tool" fuzz $crate || return 1
  tail -1 "$work/out.txt" | sed "s/^/$lang: /"
  step gate "$tool" gate $crate || return 1
  echo "$lang: wrong port caught, gate passed"
  # The build needs the NDK only. DEVICE_ABIS names the ABIs to run on the connected device.
  if [ "$lang" = java ] && [ -n "${ANDROID_NDK_HOME:-}" ]; then
    step "Android build" "$tool" build $crate --profile android || return 1
    for library in arm64-v8a/libtext_port.so armeabi-v7a/libtext_blood.so x86_64/libtext_blood.so; do
      [ -s "$crate/jniLibs/$library" ] || { echo "$lang: no $library"; return 1; }
    done
    echo "$lang: built for Android"
    for abi in ${DEVICE_ABIS:-}; do
      mkdir -p "$work/$abi" && cp -R "$crate/jniLibs/$abi" "$work/$abi/"
      step "diff on $abi" "$tool" diff $crate --profile android --jni-libs "$work/$abi" || return 1
      grep -i match "$work/out.txt" | tail -1 | sed "s/^/$lang on $abi: /"
    done
    if [ -n "${DEVICE_ABIS:-}" ]; then
      abi=${DEVICE_ABIS%% *}
      sed 's/while y != 0 {/while y > 0 {/' "$work/right.blood" > $crate/src/port.blood
      step "wrong Android build" "$tool" build $crate --profile android --abi "$abi" --jni-libs "$work/wrong" || return 1
      if "$tool" diff $crate --profile android --jni-libs "$work/wrong" > "$work/wrong.txt" 2>&1; then echo "$lang on $abi: the wrong port PASSED"; return 1; fi
      grep -qi gcd "$work/wrong.txt" || { cat "$work/wrong.txt"; return 1; }
      echo "$lang on $abi: wrong port caught"
    fi
  fi
}
for lang in ${*:-go ruby php csharp java swift c}; do
  (port) || failed="$failed $lang"
done
[ -z "$failed" ] || { echo "Failed:$failed"; exit 1; }
