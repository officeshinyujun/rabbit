#!/bin/sh
# Build the web client into web/dist (what rabbitd serves).
# Needs: rustup target add wasm32-unknown-unknown
#        cargo install wasm-bindgen-cli --version <the one in Cargo.lock>
set -eu
cd "$(dirname "$0")/.."

target=${CARGO_TARGET_DIR:-target}
bindgen=$(command -v wasm-bindgen || echo "$HOME/.cargo/bin/wasm-bindgen")
want=$(awk '/^name = "wasm-bindgen"$/ { getline; gsub(/version = |"/, ""); print; exit }' Cargo.lock)
have=$("$bindgen" --version 2>/dev/null | awk '{ print $2 }') || have=
if [ "$have" != "$want" ]; then
    echo "build.sh: needs wasm-bindgen $want (found: ${have:-none}):" >&2
    echo "  cargo install wasm-bindgen-cli --version $want --locked" >&2
    exit 1
fi

cargo build -p rabbit-app --bin rabbit --target wasm32-unknown-unknown --profile web
rm -rf web/dist
"$bindgen" --target web --no-typescript --remove-name-section --remove-producers-section \
    --out-dir web/dist --out-name rabbit \
    "$target/wasm32-unknown-unknown/web/rabbit.wasm"
cp web/index.html web/boot.js crates/rabbit-app/assets/icon.png web/dist/
ls -l web/dist
# rabbitd looks for the bundle in `web` beside its executable.
for profile in debug release; do
    mkdir -p "target/$profile"
    ln -sfn ../../web/dist "target/$profile/web"
done
