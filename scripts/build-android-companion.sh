#!/bin/sh
# Tests and builds the optional companion app (android/companion) into an APK
# signed with this Mac's debug key.
#
# Needs a JDK (17 or newer) and the Android SDK's platform + build-tools.
# Set JAVA_HOME / ANDROID_HOME to override the locations searched below.
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
APP="$ROOT/android/companion"
OUT="$APP/build"
APK="$OUT/phonebridge-companion.apk"
# Wireless debugging arrived in Android 11.
MIN_API=30
KEYSTORE="$HOME/.android/debug.keystore"

fail() {
  echo "build-android-companion: $*" >&2
  exit 1
}

newest() {
  ls "$1" 2>/dev/null | sort -V | tail -n 1
}

for SDK in "${ANDROID_HOME:-}" "${ANDROID_SDK_ROOT:-}" "$HOME/Library/Android/sdk" \
  /opt/homebrew/share/android-commandlinetools /usr/local/share/android-commandlinetools ""; do
  if [ -n "$SDK" ] && [ -d "$SDK/platforms" ] && [ -d "$SDK/build-tools" ]; then break; fi
done
[ -n "$SDK" ] || fail "no Android SDK found; set ANDROID_HOME."
for JAVA_HOME in "${JAVA_HOME:-}" "$(/usr/libexec/java_home -v 17+ 2>/dev/null || true)" \
  /opt/homebrew/opt/openjdk@17 /opt/homebrew/opt/openjdk /usr/local/opt/openjdk@17 /usr/local/opt/openjdk ""; do
  # java_home can answer with an older JDK, whose javac rejects --release.
  if [ -n "$JAVA_HOME" ] && "$JAVA_HOME/bin/javac" --release 11 -version >/dev/null 2>&1; then break; fi
done
[ -n "$JAVA_HOME" ] || fail "no JDK found; set JAVA_HOME."
export JAVA_HOME

PLATFORM=$(newest "$SDK/platforms")
TOOLS="$SDK/build-tools/$(newest "$SDK/build-tools")"
ANDROID_JAR="$SDK/platforms/$PLATFORM/android.jar"
[ -f "$ANDROID_JAR" ] || fail "missing $ANDROID_JAR"

rm -rf "$OUT"
mkdir -p "$OUT/test" "$OUT/gen" "$OUT/classes" "$OUT/dex"

"$JAVA_HOME/bin/javac" --release 11 -d "$OUT/test" \
  "$APP/src/dev/abin/phonebridge/companion/Status.java" \
  "$APP/src/dev/abin/phonebridge/companion/Drops.java" "$APP"/test/dev/abin/phonebridge/companion/*Test.java
for test in "$APP"/test/dev/abin/phonebridge/companion/*Test.java; do
  "$JAVA_HOME/bin/java" -cp "$OUT/test" "dev.abin.phonebridge.companion.$(basename "$test" .java)"
done

"$TOOLS/aapt2" compile --dir "$APP/res" -o "$OUT/res.zip"
"$TOOLS/aapt2" link -I "$ANDROID_JAR" --manifest "$APP/AndroidManifest.xml" --java "$OUT/gen" \
  --min-sdk-version "$MIN_API" --target-sdk-version 36 --version-code 1 --version-name 0.1.0 \
  -o "$OUT/unsigned.apk" "$OUT/res.zip"
"$JAVA_HOME/bin/javac" -nowarn --release 11 -cp "$ANDROID_JAR" -d "$OUT/classes" \
  $(find "$APP/src" "$OUT/gen" -name '*.java')
"$TOOLS/d8" --min-api "$MIN_API" --lib "$ANDROID_JAR" --output "$OUT/dex" $(find "$OUT/classes" -name '*.class')
(cd "$OUT/dex" && zip -q "$OUT/unsigned.apk" classes.dex)
"$TOOLS/zipalign" -f 4 "$OUT/unsigned.apk" "$APK"

if [ ! -f "$KEYSTORE" ]; then
  mkdir -p "$(dirname "$KEYSTORE")"
  "$JAVA_HOME/bin/keytool" -genkeypair -keystore "$KEYSTORE" -storepass android -keypass android \
    -alias androiddebugkey -keyalg RSA -keysize 2048 -validity 10000 -dname "CN=Android Debug,O=Android,C=US"
fi
"$TOOLS/apksigner" sign --ks "$KEYSTORE" --ks-pass pass:android --key-pass pass:android "$APK"
"$TOOLS/apksigner" verify "$APK"
echo "Built $APK"
