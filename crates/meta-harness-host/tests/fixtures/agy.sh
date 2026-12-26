#!/bin/sh
set -eu
[ "$1" = acp ] && [ "$2" = --stdio ]
while IFS= read -r message; do
    printf '%s\n' "$message" >> requests
    id=$(printf '%s\n' "$message" | sed -n 's/.*"id":\([0-9][0-9]*\),.*/\1/p')
    result='{}'
    case "$message" in
        *'"method":"initialize"'*) result='{"protocolVersion":1,"agentCapabilities":{"sessionCapabilities":{"resume":{}}}}' ;;
        *'"method":"session/resume"'*)
            if [ -f mismatch ]; then result='{"sessionId":"wrong"}'
            else result='{"modes":{"currentModeId":"default"},"configOptions":[{"id":"model"}]}'
            fi ;;
        *'"method":"session/prompt"'*)
            turn="$id"
            echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"session-1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hello"}}}}'
            echo '{"jsonrpc":"2.0","id":"permission","method":"session/request_permission","params":{"sessionId":"session-1","toolCall":{"title":"Run tests"},"options":[{"optionId":"allow","kind":"allow_once"}]}}'
            continue ;;
        *'"id":"permission"'*) id="$turn"; result='{"stopReason":"end_turn"}' ;;
    esac
    printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$result"
done
