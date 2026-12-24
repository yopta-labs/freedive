#!/bin/sh
set -eu

version=${FREEDIVE_VERSION:-latest}
bin=${FREEDIVE_INSTALL_DIR:-${XDG_BIN_HOME:-$HOME/.local/bin}}
repo=https://github.com/yopta-labs/freedive
if [ "$version" = latest ]; then
    base=${FREEDIVE_BASE_URL:-$repo/releases/latest/download}
else
    base=${FREEDIVE_BASE_URL:-$repo/releases/download/$version}
fi

fail() {
    printf 'FreeDive: %s\n' "$1" >&2
    exit 1
}

case "$(uname -s)" in
    Linux) platform=unknown-linux-gnu ;;
    Darwin) platform=apple-darwin ;;
    *) fail "Unsupported operating system: $(uname -s)" ;;
esac
case "$(uname -m)" in
    x86_64|amd64) arch=x86_64 ;;
    arm64|aarch64) arch=aarch64 ;;
    *) fail "Unsupported architecture: $(uname -m)" ;;
esac
asset=freedive-$arch-$platform.tar.gz
mkdir -p "$bin"
bin=$(CDPATH='' cd "$bin" && pwd)
[ ! -d "$bin/freedive" ] || fail "$bin/freedive is a directory"
stage=$(mktemp -d "$bin/.freedive.XXXXXXXX")
trap 'rm -rf "$stage"' 0
trap 'exit 1' HUP INT TERM

# Переход к сборке допустим только при отсутствии архива.
fetch() {
    url=${base%/}/$1
    if command -v curl >/dev/null 2>&1; then
        if code=$(curl -fsSL -o "$stage/$1" -w '%{http_code}' "$url"); then
            return 0
        fi
    elif command -v wget >/dev/null 2>&1; then
        if wget -S -O "$stage/$1" "$url" 2>"$stage/response"; then
            return 0
        fi
        code=$(awk '/^[[:space:]]*HTTP\// {code=$2} END {print code}' "$stage/response")
    else
        fail 'Install curl or wget to download FreeDive.'
    fi
    case "$code" in
        404|410) return 44 ;;
        *) return 1 ;;
    esac
}

if fetch "$asset"; then
    fetch SHA256SUMS || fail 'Could not download SHA256SUMS.'
    expected=$(awk -v name="$asset" '
        { sub(/\r$/, ""); sub(/^\*/, "", $2); sub(/^\.\//, "", $2) }
        NF == 2 && $2 == name { n++; hash=tolower($1) }
        END { if (n != 1 || length(hash) != 64 || hash ~ /[^0-9a-f]/) exit 1; print hash }
    ' "$stage/SHA256SUMS") || fail "Missing or invalid SHA256SUMS entry for $asset."
    if command -v sha256sum >/dev/null 2>&1; then
        actual=$(sha256sum <"$stage/$asset")
    elif command -v shasum >/dev/null 2>&1; then
        actual=$(shasum -a 256 <"$stage/$asset")
    else
        fail 'Install sha256sum or shasum to verify the download.'
    fi
    [ "${actual%% *}" = "$expected" ] || fail "SHA256 mismatch for $asset."
    printf 'SHA256 verified: %s\n' "$asset"
    # Extract only the binary, whether at the root or in a release directory.
    tar -tzf "$stage/$asset" >"$stage/contents"
    entry=$(awk -F/ '$NF == "freedive" { n++; file=$0 } END { if (n != 1) exit 1; print file }' "$stage/contents") ||
        fail "Expected one freedive executable in $asset."
    tar -xOzf "$stage/$asset" -- "$entry" >"$stage/freedive"
else
    status=$?
    [ "$status" = 44 ] || fail "Could not download $asset."
    if [ "${FREEDIVE_NO_BUILD:-0}" = 1 ] || ! command -v cargo >/dev/null 2>&1; then
        fail "No prebuilt archive available for $arch-$platform at $version."
    fi
    if [ "$version" = latest ]; then
        if command -v curl >/dev/null 2>&1; then
            location=$(curl -fsSI --proto '=https' -o /dev/null -w '%{redirect_url}' "$repo/releases/latest") ||
                fail 'Could not resolve the latest release tag.'
        else
            wget -S --spider "$repo/releases/latest" 2>"$stage/tag-response" ||
                fail 'Could not resolve the latest release tag.'
            location=$(awk 'tolower($1) == "location:" { sub(/\r$/, "", $2); print $2; exit }' "$stage/tag-response")
        fi
        case "$location" in
            "$repo"/releases/tag/*) version=${location#"$repo/releases/tag/"} ;;
            *) fail 'Unexpected release redirect. Set FREEDIVE_VERSION to a release tag.' ;;
        esac
        printf '%s\n' "$version" | grep -Eq '^v[0-9]+\.[0-9]+\.[0-9]+(-rc\.[0-9]+)?$' ||
            fail 'Invalid release tag.'
    fi
    printf 'No %s available. Building FreeDive %s with Cargo.\n' "$asset" "$version" >&2
    cargo install --locked --git "$repo" --tag "$version" --root "$stage/build"
    mv "$stage/build/bin/freedive" "$stage/freedive"
fi

[ -s "$stage/freedive" ] || fail 'The downloaded executable is empty.'
chmod 755 "$stage/freedive"
mv -f "$stage/freedive" "$bin/freedive"
printf 'Installed %s/freedive\n' "$bin"
case ":${PATH:-}:" in
    *":$bin:"*) ;;
    *)
        quoted=$(printf '%s' "$bin" | sed "s/'/'\\\\''/g")
        printf "Install directory is not on PATH. Run:\nexport PATH='%s':\$PATH\n" "$quoted" >&2
        ;;
esac
printf 'Next step: freedive doctor\n'
