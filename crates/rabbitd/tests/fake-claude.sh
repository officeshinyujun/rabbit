#!/bin/sh
# Scripted stand-in for `claude`: no model, behaviour chosen by markers in the
# message. Records its arguments and stdin next to itself.
here=$(dirname "$0")
case "$1" in
  --version) echo "9.9.9 (Claude Code)"; exit 0 ;;
  auth)
    if [ -f "$here/logged-out" ]; then echo '{"loggedIn": false}'; exit 1; fi
    echo '{"loggedIn": true}'; exit 0 ;;
esac
printf '%s\n' "$*" >> "$here/args.log"
case "$*" in
  *--resume*)
    if [ -f "$here/lost" ]; then
      echo 'No conversation found with session ID: fake-1' >&2
      exit 1
    fi ;;
esac
mode_file=
for arg in "$@"; do
  [ "$flag" = --append-system-prompt-file ] && mode_file=$arg
  [ "$flag" = --model ] && model=$arg
  [ "$flag" = --effort ] && effort=$arg
  flag=$arg
done
[ -n "$mode_file" ] && cat "$mode_file" >> "$here/modes.log"
# A CLI from before the flag.
if [ -n "$effort" ] && [ -f "$here/no-effort-flag" ]; then
  echo "error: unknown option '--effort'" >&2
  exit 1
fi
# A value the CLI does not take is ignored with a warning, as the real one does.
if [ "$effort" = max ] && [ -f "$here/reject-max" ]; then
  echo "Warning: Unknown --effort value 'max'" >&2
  effort=
fi

say() { printf '%s\n' "$1"; }
result() {
  say "{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"session_id\":\"fake-1\"$1}"
}
text() {
  say "{\"type\":\"stream_event\",\"api_message_id\":\"m\",\"event\":{\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"$1\"}}}"
}
done_text() {
  say "{\"type\":\"assistant\",\"message\":{\"id\":\"m\",\"content\":[{\"type\":\"text\",\"text\":\"$1\"}]}}"
}
use() {
  say "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"tool_use\",\"id\":\"$1\",\"name\":\"$2\",\"input\":$3}]}}"
}
ask_permission() {
  say "{\"type\":\"control_request\",\"request_id\":\"$1\",\"request\":{\"subtype\":\"can_use_tool\",\"tool_name\":\"$3\",\"tool_use_id\":\"$2\",\"input\":$4}}"
}
tool_result() {
  say "{\"type\":\"user\",\"message\":{\"content\":[{\"type\":\"tool_result\",\"tool_use_id\":\"$1\",\"content\":\"$2\",\"is_error\":$3}]}}"
}

# The CLI's PreToolUse hook for a write; `$2` is the tool call it belongs to.
hook() {
  say "{\"type\":\"control_request\",\"request_id\":\"h$1\",\"request\":{\"subtype\":\"hook_callback\",\"callback_id\":\"rabbit-write-gate\",\"input\":{\"tool_name\":\"Write\",\"tool_use_id\":\"${2:-k$$}\",\"tool_input\":{\"file_path\":\"$1\"}}}}"
  IFS= read -r reply
  printf 'hook %s %s\n' "$1" "$reply" >> "$here/stdin.log"
}
draw() {
  dir=$(echo .rabbit/mockups/*)
  # A 1440x900 header, then the name.
  printf '\211PNG\r\n\032\n\0\0\0\015IHDR\0\0\005\240\0\0\003\204%s' "$1" > "$dir/$1.png"
  printf 'list %s\n' "$1" > "$dir/$1.caption"
  printf 'moved the button\n\nkept the tokens\n' > "$dir/$1.notes"
  echo "https://www.figma.com/design/abc/x?node-id=$1" > "$dir/$1.url"
}

n=0
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$here/stdin.log"
  case "$line" in
    *'"subtype":"initialize"'*)
      say '{"type":"control_response","response":{"subtype":"success","response":{"commands":[{"name":"alpha","description":"A"}],"models":[{"value":"default","displayName":"Default"},{"value":"haiku","displayName":"Haiku X","description":"Quick"},{"value":"sonnet","displayName":"Sonnet X","supportsEffort":true,"supportedEffortLevels":["low","high","later"]},{"value":"old","displayName":"Old","overflow":true}]}}}' ;;
    *'"subtype":"get_settings"'*)
      [ -f "$here/no-settings" ] && continue
      id=${line#*'"request_id":"'}
      id=${id%%'"'*}
      # Model "plain" takes no effort; "capped" stops at high.
      case "$model:$effort" in
        plain:*) level=null ;;
        capped:xhigh | capped:max) level='"high"' ;;
        *) level="\"${effort:-medium}\"" ;;
      esac
      say "{\"type\":\"control_response\",\"response\":{\"subtype\":\"success\",\"request_id\":\"$id\",\"response\":{\"applied\":{\"model\":\"claude-$model\",\"effort\":$level}}}}" ;;
    *'"subtype":"interrupt"'*)
      case "$busy" in slow) busy=; result ',"terminal_reason":"aborted_streaming"' ;; esac ;;
    *'"type":"user"'*)
      n=$((n + 1))
      case "$line" in *'[die-early]'*) exit 7 ;; esac
      say '{"type":"system","subtype":"init","model":"claude-'"$model"'","session_id":"fake-1","skills":["alpha"],"slash_commands":["alpha"]}'
      case "$line" in
        *'[slow]'*) busy=slow; text "working" ;;
        *'[stuck]'*) busy=stuck; text "stuck" ;;
        *'[tool]'*)
          use "t$$-$n" Bash '{"command":"ls"}'
          ask_permission "p$$-$n" "t$$-$n" Bash '{"command":"ls"}'
          IFS= read -r reply
          case "$reply" in
            *'"behavior":"allow"'*) tool_result "t$$-$n" "a.txt" false ;;
            *) tool_result "t$$-$n" "denied" true ;;
          esac
          result "" ;;
        *'[ask]'*)
          questions='{"questions":[{"question":"Color?","header":"c","multiSelect":false,"options":[{"label":"Red","description":""},{"label":"Blue","description":""}]}]}'
          use "q$$-$n" AskUserQuestion "$questions"
          ask_permission "a$$-$n" "q$$-$n" AskUserQuestion "$questions"
          IFS= read -r reply
          printf '%s\n' "$reply" >> "$here/stdin.log"
          done_text "answered"
          result "" ;;
        *'[screen]'*)
          use "e$$-$n" Write "{\"file_path\":\"$PWD/src/ui/main.rs\"}"
          hook "$PWD/src/ui/main.rs" "e$$-$n"
          tool_result "e$$-$n" "no" true
          result "" ;;
        *'[declare]'*)
          use "g$$-$n" mcp__rabbit__design_gate '{}'
          ask_permission "m$$-$n" "g$$-$n" mcp__rabbit__design_gate '{}'
          IFS= read -r reply
          tool_result "g$$-$n" "ok" false
          hook "$PWD/src/ui/a.rs"
          hook "$PWD/$(echo .rabbit/mockups/*)/notes.md"
          notes="{\"file_path\":\"$PWD/$(echo .rabbit/mockups/*)/notes.md\"}"
          ask_permission "w$$-$n" "w$$-$n" Write "$notes"
          IFS= read -r reply
          printf 'mockwrite %s\n' "$reply" >> "$here/stdin.log"
          say "{\"type\":\"control_request\",\"request_id\":\"b$$\",\"request\":{\"subtype\":\"hook_callback\",\"callback_id\":\"rabbit-write-gate\",\"input\":{\"tool_name\":\"Bash\",\"tool_use_id\":\"bash$$\",\"tool_input\":{\"command\":\"make shots\"}}}}"
          IFS= read -r reply
          printf 'shell %s\n' "$reply" >> "$here/stdin.log"
          echo changed > outside.txt
          draw one
          result "" ;;
        *'[draw]'*) draw two; result "" ;;
        *'[hook]'*) hook "$PWD/src/ui/after.rs"; result "" ;;
        *'[die]'*) echo "boom" >&2; exit 7 ;;
        *) text "ec"; text "ho"; done_text "echo"; result "" ;;
      esac ;;
  esac
done
