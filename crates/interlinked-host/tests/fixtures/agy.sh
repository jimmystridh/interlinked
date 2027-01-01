#!/bin/sh
set -eu
[ "$1" = acp ] && [ "$2" = --stdio ]
printf 'start %s\n' "$$" >> lifecycle
# Sets id to the last numeric "id" in a message, without starting a process.
read_id() {
    id=
    rest=$1
    while :; do
        case "$rest" in *'"id":'*) rest=${rest#*'"id":'} ;; *) break ;; esac
        number=${rest%%,*}
        case "$number" in ''|*[!0-9]*) ;; *) id=$number ;; esac
    done
}
while IFS= read -r message; do
    printf '%s\n' "$message" >> requests
    read_id "$message"
    result='{}'
    case "$message" in
        *'"method":"initialize"'*) result='{"protocolVersion":1,"agentCapabilities":{"sessionCapabilities":{"resume":{}}}}' ;;
        *'"method":"session/resume"'*)
            if [ -f mismatch ]; then result='{"sessionId":"wrong"}'
            else result='{"modes":{"currentModeId":"default"},"configOptions":[{"id":"model"}]}'
            fi ;;
        *'"method":"session/prompt"'*)
            turn="$id"
            if [ -f parked-acp ]; then
                printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id"
                while [ ! -f wake ]; do sleep 0.02; done
                echo '{"method":"session/update","params":{"sessionId":"other","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"foreign"}}}}'
                echo '{"method":"session/update","params":{"sessionId":"session-1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"parked review"}}}}'
                continue
            fi
            if [ -f late-acp ]; then
                echo '{"method":"session/update","params":{"sessionId":"session-1","update":{"sessionUpdate":"tool_call","toolCallId":"review","title":"Review","status":"in_progress"}}}'
                printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id"
                if [ -f wait-command ]; then
                    IFS= read -r follow
                    printf '%s\n' "$follow" >> requests
                    case "$follow" in
                        *'"method":"session/cancel"'*) exit 0 ;;
                        *'"method":"session/prompt"'*) read_id "$follow" ;;
                        *) exit 92 ;;
                    esac
                    printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id"
                else
                    while [ ! -f complete ]; do sleep 0.02; done
                fi
                echo '{"method":"session/update","params":{"sessionId":"session-1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"late review"}}}}'
                echo '{"method":"session/update","params":{"sessionId":"session-1","update":{"sessionUpdate":"tool_call_update","toolCallId":"review","status":"completed"}}}'
                continue
            fi
            if [ -f orphan-tool ]; then
                echo '{"method":"session/update","params":{"sessionId":"session-1","update":{"sessionUpdate":"tool_call","toolCallId":"orphan","title":"Background check","status":"in_progress"}}}'
                printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id"
                continue
            fi
            if [ -f reuse ]; then
                printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id"
                continue
            fi
            if [ -f live-task ]; then
                echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"other","update":{"sessionUpdate":"tool_call","toolCallId":"not-ours","status":"in_progress"}}}'
                echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"session-1","update":{"sessionUpdate":"tool_call","toolCallId":"build","title":"Test","rawInput":{"command":"cargo test"},"status":"in_progress"}}}'
                echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"session-1","update":{"sessionUpdate":"tool_call_update","toolCallId":"build","content":[{"type":"content","content":{"type":"text","text":"fixture output"}}]}}}'
                echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"session-1","update":{"sessionUpdate":"tool_call_update","toolCallId":"build","status":"completed"}}}'
            fi
            if [ -f planning ]; then
                echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"session-1","update":{"sessionUpdate":"plan","entries":[{"content":"Inspect","status":"in_progress","priority":"medium"}]}}}'
            fi
            echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"session-1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hello"}}}}'
            echo '{"jsonrpc":"2.0","id":"permission","method":"session/request_permission","params":{"sessionId":"session-1","toolCall":{"title":"Run tests"},"options":[{"optionId":"allow","kind":"allow_once"}]}}'
            continue ;;
        *'"id":"permission"'*) id="$turn"; result='{"stopReason":"end_turn"}' ;;
    esac
    printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$result"
done
