#!/bin/bash
# Run rabbit and rebuild + restart it whenever a source file changes.
# Stop with Ctrl-C or by closing the app window.
#
# Running sessions survive a restart: the server keeps working while one is
# busy, so server (rabbitd) changes only take effect once it is idle.
cd "$(dirname "$0")" || exit 1
set -m # the app gets its own process group: Ctrl-C reaches it once, via stop

watched=(crates Cargo.toml ../ultima/rust)
stamp=$(mktemp -t rabbit-dev) || exit 1
app=

built() { stat -f %Fm "target/debug/$1" 2>/dev/null; }
start() { target/debug/rabbit & app=$!; }
stop() {
    [ -n "$app" ] || return 0
    kill -TERM "$app" 2>/dev/null
    wait "$app" 2>/dev/null
    app=
}
trap 'stop; rm -f "$stamp"' EXIT
trap 'exit 130' INT TERM HUP

if pgrep -f 'target/release/rabbitd' >/dev/null; then
    echo "dev: 켜져 있는 release 서버에 붙게 됩니다. release 앱을 닫고 'pkill rabbitd' 후 다시 실행하세요." >&2
fi

cargo build --workspace || exit 1
start

while sleep 1; do
    if ! kill -0 "$app" 2>/dev/null; then
        echo "dev: 앱이 닫혀서 끝냅니다."
        app=
        break
    fi
    changed=$(find "${watched[@]}" -name target -prune -o \
        \( -name '*.rs' -o -name '*.toml' \) -newer "$stamp" -print -quit)
    [ -n "$changed" ] || continue
    sleep 0.3 # let a multi-file save finish
    touch "$stamp"
    app_before=$(built rabbit)
    server_before=$(built rabbitd)
    if ! cargo build --workspace; then
        echo "dev: 빌드 실패. 이전 앱을 그대로 둡니다." >&2
        continue
    fi
    server_changed=
    [ "$(built rabbitd)" != "$server_before" ] && server_changed=1
    [ "$(built rabbit)" != "$app_before" ] || [ -n "$server_changed" ] || continue
    stop
    if [ -n "$server_changed" ] && pgrep -f 'target/debug/rabbitd' >/dev/null; then
        echo "dev: 세션이 실행 중이라 서버는 이전 버전입니다. 끝난 뒤 'pkill rabbitd' 하면 새 서버가 뜹니다." >&2
    fi
    start
done
