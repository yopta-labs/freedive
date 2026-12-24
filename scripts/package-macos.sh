#!/bin/sh
set -eu

fail() {
    printf 'FreeDive: %s\n' "$*" >&2
    exit 1
}

[ "$#" -le 2 ] || fail "Использование: $0 [путь к freedive] [каталог выпуска]"
[ "$(uname -s)" = Darwin ] || fail 'Для упаковки нужна macOS с Xcode Command Line Tools.'
root=$(CDPATH='' cd "$(dirname "$0")/.." && pwd -P)
mac="$root/packaging/macos"
binary=${1:-"$root/target/release/freedive"}
output=${2:-"$root/target/dist"}
[ -f "$binary" ] && [ -x "$binary" ] || fail "Не найден исполняемый файл $binary"
[ "$(xcrun lipo -archs "$binary")" = arm64 ] || fail 'Нужна сборка freedive для Apple Silicon (arm64).'
version=$(awk '
    /^\[/ { package = ($1 == "[package]") }
    package && /^version[[:space:]]*=/ { split($0, fields, "\""); print fields[2]; exit }
' "$root/Cargo.toml")
printf '%s\n' "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+(-rc\.[1-9][0-9]*)?$' || fail 'Проверьте версию в Cargo.toml.'

[ "$("$binary" --version)" = "freedive $version" ] || fail "Версия CLI должна совпадать с Cargo.toml ($version)."
mkdir -p "$output"
output=$(CDPATH='' cd "$output" && pwd -P)
stage=$(mktemp -d "$output/.freedive.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
trap 'exit 1' HUP INT TERM
app="$stage/volume/FreeDive.app"
bin="$app/Contents/MacOS"
resources="$app/Contents/Resources"
info="$app/Contents/Info.plist"
dmg="FreeDive-$version-arm64.dmg"
archive=freedive-aarch64-apple-darwin.tar.gz
mkdir -p "$bin" "$resources"
sed "s/@VERSION@/$version/g; s/@BUNDLE_VERSION@/${version%%-*}/g" "$mac/Info.plist" > "$info"
plutil -lint "$info"
minimum=$(plutil -extract LSMinimumSystemVersion raw "$info")
identifier=$(plutil -extract CFBundleIdentifier raw "$info")
install -m 755 "$binary" "$bin/freedive"
install -m 644 "$root/docs/reaction.html" "$resources/"
install -m 644 "$root/docs/reaction.html" "$resources/practice.html"
install -m 644 "$root/LICENSE-MIT" "$root/LICENSE-APACHE" "$root/NOTICE" "$resources/"
cp -R "$root/THIRD_PARTY_LICENSES" "$resources/"
xcrun --sdk macosx clang -O2 -arch arm64 -mmacosx-version-min="$minimum" -fobjc-arc -fblocks \
    -framework Foundation -framework AppKit -framework CoreGraphics -framework Security -framework AVFoundation \
    "$mac/Launcher.m" "$mac/VoicePanel.m" "$mac/VoiceProcess.m" "$mac/VoiceKeychain.m" -o "$bin/FreeDiveLauncher"
xcrun --sdk macosx swiftc "$mac/Icon.swift" -o "$stage/icon"
"$stage/icon" "$stage/FreeDive.iconset"
iconutil -c icns "$stage/FreeDive.iconset" -o "$resources/FreeDive.icns"

# Подписываем вложенный исполняемый файл до подписи всей программы.
codesign --force --sign - --timestamp=none --identifier "$identifier.cli" "$bin/freedive"
codesign --force --sign - --timestamp=none "$app"
codesign --verify --strict --deep "$app"
ln -s /Applications "$stage/volume/Applications"
hdiutil create -quiet -volname FreeDive -srcfolder "$stage/volume" -fs HFS+ -format UDZO "$stage/$dmg"
hdiutil verify -quiet "$stage/$dmg"

(
    cd "$stage"
    COPYFILE_DISABLE=1 tar -czf "$archive" -C "$bin" freedive -C "$resources" LICENSE-MIT LICENSE-APACHE NOTICE THIRD_PARTY_LICENSES
    shasum -a 256 "$dmg" "$archive" > SHA256SUMS
    shasum -a 256 -c SHA256SUMS
    mv -f "$dmg" "$archive" SHA256SUMS "$output/"
)
printf 'Файлы выпуска FreeDive %s готовы в %s\n' "$version" "$output"
