#!/bin/sh
# Scripted stand-in for `opencode acp`: no model, behaviour chosen by markers in
# the message and by files next to the script. Records what it was given.
here=$(dirname "$0")
# Reading the permission rules, before a session.
if [ "$1" = debug ]; then
  printf '%s\n' "$*" >> "$here/debug.log"
  [ -f "$here/debug-fails" ] && { echo 'sk-secret' >&2; echo 'sk-secret'; exit 2; }
  if [ -f "$here/agents.json" ]; then
    cat "$here/agents.json"
  else
    echo '[{"id":"build","permissions":[{"action":"*","resource":"*","effect":"allow"}]}]'
  fi
  exit 0
fi
printf '%s\n' "$*" >> "$here/args.log"
printf '%s\n' "${OPENCODE_CONFIG_CONTENT-}" >> "$here/config.log"
file=$(printf '%s' "${OPENCODE_CONFIG_CONTENT-}" | sed -n 's/.*"instructions":\["\([^"]*\)".*/\1/p')
[ -n "$file" ] && { cat "$file" > "$here/instructions.log"; printf '%s' "$file" > "$here/instructions.path"; }
[ -f "$here/die" ] && { echo 'bad config' >&2; exit 3; }

say() { printf '%s\n' "$1"; }
reply() { say "{\"jsonrpc\":\"2.0\",\"id\":$1,\"result\":$2}"; }
fail() { say "{\"jsonrpc\":\"2.0\",\"id\":$1,\"error\":{\"code\":$2,\"message\":\"$3\"$4}}"; }
update() { say "{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"sessionId\":\"${sid:-ses_1}\",\"update\":$1}}"; }
chunk() { update "{\"sessionUpdate\":\"$1\",\"messageId\":\"$2\",\"content\":{\"type\":\"text\",\"text\":\"$3\"}$4}"; }
options='[{"optionId":"once","kind":"allow_once","name":"Allow once"},{"optionId":"always","kind":"allow_always","name":"Always allow"},{"optionId":"reject","kind":"reject_once","name":"Reject"}]'
# ask <rpc id> <tool call id> [options]
ask() {
  say "{\"jsonrpc\":\"2.0\",\"id\":$1,\"method\":\"session/request_permission\",\"params\":{\"sessionId\":\"$sid\",\"toolCall\":{\"toolCallId\":\"$2\",\"name\":\"shell\",\"title\":\"ls\",\"kind\":\"execute\",\"rawInput\":{\"command\":\"ls\"},\"locations\":[{\"path\":\"/tmp/a\"}]},\"options\":${3:-$options}}}"
}
# What OpenCode sends for a tool: announced empty, then with its input.
tool() {
  update "{\"sessionUpdate\":\"tool_call\",\"toolCallId\":\"$1\",\"name\":\"shell\",\"title\":\"shell\",\"kind\":\"execute\",\"status\":\"pending\",\"rawInput\":{}}"
  update "{\"sessionUpdate\":\"tool_call_update\",\"toolCallId\":\"$1\",\"status\":\"in_progress\",\"title\":\"ls\",\"rawInput\":{\"command\":\"ls\"}}"
}
tool_done() {
  update "{\"sessionUpdate\":\"tool_call_update\",\"toolCallId\":\"$1\",\"status\":\"$2\",\"content\":[{\"type\":\"content\",\"content\":{\"type\":\"text\",\"text\":\"$3\"}}]}"
}
# The client's answer to the last request.
answer() {
  IFS= read -r line
  printf '%s\n' "$line" >> "$here/stdin.log"
}
end() { reply "$prompt" "{\"stopReason\":\"${1:-end_turn}\"$2}"; }

model=a/plain
effort=default
agent=build
config() {
  more=
  [ -f "$here/ollama" ] && more=',{"value":"ollama-cloud/qwen","name":"Ollama Cloud / Qwen"}'
  printf '[{"id":"model","name":"Model","category":"model","type":"select","currentValue":"%s","options":[{"value":"a/plain","name":"A / Plain"},{"group":"a","name":"A","options":[{"value":"a/think","name":"A / Think"}]}%s]}' "$model" "$more"
  if [ "$model" = ollama-cloud/qwen ]; then
    printf ',{"id":"effort","name":"Effort","category":"thought_level","type":"select","currentValue":"%s","options":[{"value":"none","name":"None"},{"value":"low","name":"Low"},{"value":"max","name":"Max"},{"value":"default","name":"Default"}]}' "$effort"
  fi
  if [ "$model" = a/think ]; then
    printf ',{"id":"effort","name":"Effort","category":"thought_level","type":"select","currentValue":"%s","options":[{"value":"low","name":"Low"},{"value":"high","name":"High"},{"value":"default","name":"Default"}]}' "$effort"
  fi
  printf ',{"id":"mode","name":"Session Mode","category":"mode","type":"select","currentValue":"%s","options":[{"value":"build","name":"Build","description":"Does"},{"value":"plan","name":"Plan"}]}]' "$agent"
}

sid=ses_1
prompt=
busy=
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$here/stdin.log"
  id=${line#*'"id":'}
  id=${id%%[,\}]*}
  case "$line" in
    *'"method":"initialize"'*)
      image=true
      [ -f "$here/no-images" ] && image=false
      resume=',"sessionCapabilities":{"resume":{},"close":{}}'
      [ -f "$here/no-resume" ] && resume=
      reply "$id" "{\"protocolVersion\":1,\"agentCapabilities\":{\"loadSession\":true,\"promptCapabilities\":{\"image\":$image}$resume},\"agentInfo\":{\"name\":\"OpenCode\",\"version\":\"9.9.9\"}}" ;;
    *'"method":"session/new"'*)
      if [ -f "$here/logged-out" ]; then
        fail "$id" -32000 'Authentication required: provider authentication required'
        continue
      fi
      reply "$id" "{\"sessionId\":\"$sid\",\"configOptions\":$(config)}"
      update '{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"review","description":"R"}]}' ;;
    *'"method":"session/resume"'* | *'"method":"session/load"'*)
      sid=${line#*'"sessionId":"'}
      sid=${sid%%'"'*}
      if [ "$sid" = gone ]; then
        fail "$id" -32602 'Invalid params: session not found: gone'
        continue
      fi
      case "$line" in *session/load*) chunk agent_message_chunk old 'from history' ;; esac
      reply "$id" "{\"configOptions\":$(config)}" ;;
    *'"method":"session/set_config_option"'*)
      key=${line#*'"configId":"'}
      key=${key%%'"'*}
      value=${line#*'"value":"'}
      value=${value%%'"'*}
      case "$key:$value" in
        model:a/plain | model:a/think | model:ollama-cloud/qwen) model=$value; effort=default ;;
        effort:*) effort=$value ;;
        mode:build | mode:plan) agent=$value ;;
        *) fail "$id" -32602 "Invalid params: $key not found: $value"; continue ;;
      esac
      reply "$id" "{\"configOptions\":$(config)}" ;;
    *'"method":"session/prompt"'*)
      prompt=$id
      case "$line" in
        *'[slow]'*) busy=1; chunk agent_message_chunk m1 working ;;
        *'[slow-ask]'*) busy=1; tool t1; ask 70 t1 ;;
        *'[slow-cancel]'*) busy=late; chunk agent_message_chunk m1 working ;;
        *'[subagent]'*)
          meta=',"_meta":{"opencode/child-session":{"id":"ses_child","parentID":"ses_1","depth":1}}'
          update '{"sessionUpdate":"tool_call","toolCallId":"call_0","name":"subagent","title":"subagent","kind":"think","status":"pending","rawInput":{}}'
          update '{"sessionUpdate":"tool_call_update","toolCallId":"call_0","status":"in_progress","rawInput":{"agent":"general","description":"look around"}}'
          tool_done call_0 completed 'The subagent is working in the background (sessionID: ses_child).'
          end
          sleep 0.3
          say "{\"jsonrpc\":\"2.0\",\"id\":78,\"method\":\"session/request_permission\",\"params\":{\"sessionId\":\"$sid\",\"toolCall\":{\"toolCallId\":\"ses_child:call_0\",\"name\":\"shell\",\"title\":\"echo child\",\"rawInput\":{\"command\":\"echo child\"}$meta},\"options\":$options}}"
          answer
          chunk agent_message_chunk late 'the subagent'
          chunk agent_message_chunk late ' is done' ;;
        *'[reuse]'*)
          tool call_0
          tool_done call_0 completed first
          update '{"sessionUpdate":"tool_call","toolCallId":"call_0","name":"edit","title":"edit","kind":"edit","status":"pending","rawInput":{}}'
          update '{"sessionUpdate":"tool_call_update","toolCallId":"call_0","status":"in_progress","rawInput":{"path":"src/a.rs","oldString":"a","newString":"b"}}'
          tool_done call_0 completed second
          end ;;
        *'[cancel-error]'*) busy=error; chunk agent_message_chunk m1 working ;;
        *'[tool]'*)
          chunk agent_thought_chunk m1:reasoning:0 hmm
          chunk agent_message_chunk m1 'ec'
          chunk agent_message_chunk m1 'ho'
          tool t1
          ask 71 t1
          answer
          case "$line" in
            *'"optionId":"reject"'*) tool_done t1 failed denied ;;
            *) tool_done t1 completed a.txt ;;
          esac
          chunk agent_message_chunk m2 done
          update '{"sessionUpdate":"usage_update","used":10,"size":100,"cost":{"amount":0.5,"currency":"USD"}}'
          end end_turn ',"usage":{"inputTokens":7,"outputTokens":3,"totalTokens":10}' ;;
        *'[once-only]'*)
          ask 72 t9 '[{"optionId":"yes","kind":"allow_once","name":"Yes"}]'
          answer
          end ;;
        *'[withdraw]'*)
          ask 73 t9
          say '{"jsonrpc":"2.0","method":"$/cancel_request","params":{"requestId":73}}'
          answer
          end ;;
        *'[leave-open]'*) ask 74 t9; busy=1 ;;
        *'[close-midturn]'*)
          ask 75 t9
          answer
          # A second question, after the session began to close.
          ask 76 t10
          answer
          chunk agent_message_chunk m1 'finished anyway'
          end ;;
        *'[child]'*)
          meta=',"_meta":{"opencode/child-session":{"id":"ses_child","parentID":"ses_1","depth":1}}'
          chunk agent_message_chunk m1 'main'
          chunk agent_message_chunk c1 'sub' "$meta"
          update "{\"sessionUpdate\":\"tool_call\",\"toolCallId\":\"ses_child:t1\",\"name\":\"read\",\"status\":\"pending\",\"rawInput\":{\"path\":\"x\"}$meta}"
          update "{\"sessionUpdate\":\"tool_call_update\",\"toolCallId\":\"ses_child:t1\",\"status\":\"failed\",\"rawOutput\":{\"error\":\"nope\"}$meta}"
          chunk agent_message_chunk m1 ' again'
          end ;;
        *'[background]'*)
          say "{\"jsonrpc\":\"2.0\",\"id\":77,\"method\":\"session/request_permission\",\"params\":{\"sessionId\":\"$sid\",\"toolCall\":{\"toolCallId\":\"ses_child:t5\",\"name\":\"shell\",\"_meta\":{\"opencode/child-session\":{\"id\":\"ses_child\"}}},\"options\":$options}}"
          end ;;
        *'[odd]'*)
          say '{"jsonrpc":"2.0","id":"x1","method":"fs/read_text_file","params":{}}'
          answer
          say 'not json'
          update '{"sessionUpdate":"something_new"}'
          model=a/think
          update "{\"sessionUpdate\":\"config_option_update\",\"configOptions\":$(config)}"
          end max_tokens ;;
        *'[provider-error]'*)
          chunk agent_message_chunk m1 partial
          fail "$prompt" -32603 'overloaded' ',"data":{"errorName":"provider.overloaded"}' ;;
        *'[auth-error]'*) fail "$prompt" -32000 'Authentication required' ;;
        *'[die]'*) chunk agent_message_chunk m1 bye; echo boom >&2; exit 7 ;;
        *'[pids]'*)
          # A tool in opencode's group and one in its own, like its server.
          sleep 60 >/dev/null 2>&1 &
          a=$!
          perl -e 'setpgrp; exec "sleep", "60"' >/dev/null 2>&1 &
          b=$!
          sleep 0.3
          chunk agent_message_chunk m1 "$$ $a $b"
          end ;;
        *) chunk agent_message_chunk m1 echo; end ;;
      esac ;;
    *'"method":"session/cancel"'*)
      case "$busy" in
        1) end cancelled ;;
        error) fail "$prompt" -32800 'Request cancelled' ;;
        late) sleep 4; end cancelled ;;
      esac
      busy= ;;
    *'"method":"session/close"'*) reply "$id" '{}' ;;
  esac
done
