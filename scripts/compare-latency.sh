#!/bin/sh
set -eu
root=$(CDPATH='' cd "$(dirname "$0")/.." && pwd -P)
cd "$root"
base=0baa3fe55e14b1707b11973ef3cca96ea41c6b5a
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
git archive -o "$stage/base.tar" "$base"
tar -xf "$stage/base.tar" -C "$stage"
mkdir -p "$stage/examples"
sed 's/freedive::/deskdive::/g' src/latency.rs >"$stage/examples/reaction.rs"
cat >>"$stage/examples/reaction.rs" <<'RS'
#[tokio::main]
async fn main() {
    let pacing = std::env::args().nth(1).map(|v|serde_json::from_value(v.into()).unwrap());
    let report = run(50,pacing).await.unwrap();
    println!("{}",serde_json::to_string(&report).unwrap());
}
RS
(cd "$stage" && CARGO_TARGET_DIR="$stage/target" cargo build --release --locked --example reaction)
CARGO_TARGET_DIR="$root/target" cargo build --release --locked
printf '%s\n' 'DeskDive (default)'
"$stage/target/release/examples/reaction"
printf '%s\n' 'FreeDive (default)'
"$root/target/release/freedive" latency --samples 50 --json
printf '%s\n' 'DeskDive (fast)'
"$stage/target/release/examples/reaction" fast
printf '%s\n' 'FreeDive (standard)'
"$root/target/release/freedive" latency --samples 50 --pacing standard --json
