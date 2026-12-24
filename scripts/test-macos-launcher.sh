#!/bin/sh
set -eu

root=$(CDPATH='' cd "$(dirname "$0")/.." && pwd -P)
mac="$root/packaging/macos"
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT

test_launcher() {
    name="$1"
    shift
    xcrun --sdk macosx clang -O2 -mmacosx-version-min=11.0 -fobjc-arc -fblocks \
        -Wall -Wextra -Werror -framework Foundation "$@" -o "$stage/$name"
    HOME="$stage" CFFIXED_USER_HOME="$stage" TMPDIR="$stage" "$stage/$name"
}

test_launcher LauncherTests -framework AppKit -framework CoreGraphics -framework Security -framework AVFoundation \
    "$mac/LauncherTests.m" "$mac/VoicePanel.m" "$mac/VoiceProcess.m" "$mac/VoiceKeychain.m"
test_launcher VoiceProcessTests "$mac/VoiceProcess.m" "$mac/VoiceProcessTests.m"
test_launcher VoiceKeychainTests -framework Security "$mac/VoiceKeychainTests.m"
test_launcher VoicePanelTests -framework AppKit -framework AVFoundation "$mac/VoicePanelTests.m" "$mac/VoiceProcess.m"
