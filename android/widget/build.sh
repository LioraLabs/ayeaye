#!/usr/bin/env bash
# Builds talk-to-butler.apk with the bare SDK tools: no Gradle.
# Usage: AYEAYE_URL=https://host.tailnet.ts.net android/widget/build.sh [--install]
set -euo pipefail
: "${AYEAYE_URL:?set AYEAYE_URL to the https address the phone opens Aye, Aye at}"
SDK=${ANDROID_HOME:-$HOME/Android/Sdk}
BT=$(ls -d "$SDK"/build-tools/* | sort -V | tail -1)
JAR=$(ls -d "$SDK"/platforms/android-*/android.jar | sort -V | tail -1)
KEY=${AYEAYE_WIDGET_KEYSTORE:-$HOME/.android/ayeaye-widget.keystore}
cd "$(dirname "$0")"
out=build; rm -rf $out; mkdir -p $out/res/drawable $out/res/values $out/classes
cp ../../share/icon-maskable-192.png $out/res/drawable/icon.png
printf '<resources><string name="ayeaye_url" translatable="false">%s</string></resources>\n' "${AYEAYE_URL%/}" > $out/res/values/url.xml
"$BT"/aapt2 compile --dir res -o $out/res.zip
"$BT"/aapt2 compile --dir $out/res -o $out/gen.zip
"$BT"/aapt2 link -I "$JAR" --manifest AndroidManifest.xml --java $out/gen -o $out/unsigned.apk $out/res.zip $out/gen.zip
javac --release 17 -classpath "$JAR" -d $out/classes $(find src $out/gen -name '*.java')
"$BT"/d8 --min-api 26 --lib "$JAR" --output $out $(find $out/classes -name '*.class')
(cd $out && zip -qj unsigned.apk classes.dex)
[ -f "$KEY" ] || keytool -genkeypair -keystore "$KEY" -storepass android -alias widget -keyalg RSA -validity 36500 -dname CN=ayeaye-widget
"$BT"/zipalign -f 4 $out/unsigned.apk $out/aligned.apk
"$BT"/apksigner sign --ks "$KEY" --ks-pass pass:android --out $out/talk-to-butler.apk $out/aligned.apk
echo "$PWD/$out/talk-to-butler.apk"
[ "${1:-}" = --install ] && "$SDK"/platform-tools/adb install -r $out/talk-to-butler.apk
