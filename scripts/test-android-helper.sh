#!/bin/sh
# Runs the phone-side helper's tests that need no phone: the plain-Java
# classes, compiled and run with the Mac's own JDK (17 or newer).
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
SOURCES="$ROOT/android/helper/src/dev/abin/phonebridge"
TESTS="$ROOT/android/helper/test/dev/abin/phonebridge"
OUT="$ROOT/android/helper/build/test"

JAVA_HOME=${JAVA_HOME:-$(/usr/libexec/java_home 2>/dev/null || true)}
for candidate in "$JAVA_HOME" /opt/homebrew/opt/openjdk@17 /opt/homebrew/opt/openjdk /usr/local/opt/openjdk@17 /usr/local/opt/openjdk; do
  if [ -n "$candidate" ] && [ -x "$candidate/bin/javac" ]; then
    JAVA_HOME=$candidate
    break
  fi
done
[ -x "${JAVA_HOME:-}/bin/javac" ] || { echo "test-android-helper: no JDK found; set JAVA_HOME" >&2; exit 1; }

rm -rf "$OUT"
mkdir -p "$OUT"
"$JAVA_HOME/bin/javac" --release 11 -d "$OUT" "$SOURCES/UplinkRecovery.java" "$SOURCES/CallIndicators.java" \
  "$SOURCES/DeviceMute.java" "$SOURCES/PhoneMutes.java" "$SOURCES/MuteGuard.java" "$TESTS"/*Test.java
for test in "$TESTS"/*Test.java; do
  "$JAVA_HOME/bin/java" -cp "$OUT" "dev.abin.phonebridge.$(basename "$test" .java)"
done
rm -rf "$OUT"
