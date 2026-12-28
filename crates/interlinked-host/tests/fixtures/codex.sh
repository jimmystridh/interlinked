#!/bin/sh
set -eu
printf '%s\n' "$@" > args
printf '%s' "$CODEX_HOME" > home
while IFS= read -r line; do
    printf '%s\n' "$line" >> requests
    id=$(printf '%s\n' "$line" | sed -n 's/^{"id":"\([^"]*\)".*/\1/p')
    case "$line" in
      *'"method":"initialize"'*)
        printf '{"id":"%s","result":{"userAgent":"codex-cli/0.180.0","serverInfo":{"name":"codex-cli","version":"0.180.0"}}}\n' "$id" ;;
      *'"method":"thread/fork"'*|*'"method":"thread/resume"'*|*'"method":"thread/start"'*)
        printf '{"id":"%s","result":{"thread":{"id":"session-1","sessionId":"session-1","cliVersion":"0.180.0","createdAt":0,"updatedAt":0,"cwd":"/","modelProvider":"mock","preview":"","source":"cli","ephemeral":false,"status":{"type":"idle"},"turns":[]}}}\n' "$id" ;;
      *'"method":"thread/inject_items"'*)
        if [ -f old-cli ]; then
            printf '{"id":"%s","error":{"code":-32601,"message":"Unsupported"}}\n' "$id"
        elif [ -f disconnect ]; then
            exit 0
        else
            printf '{"id":"%s","result":{}}\n' "$id"
        fi ;;
      *'"method":"thread/compact/start"'*)
        printf '{"id":"%s","result":{}}\n' "$id"
        echo '{"method":"turn/started","params":{"threadId":"session-1","turn":{"id":"compact-1","status":"inProgress","items":[]}}}'
        echo '{"method":"turn/completed","params":{"threadId":"session-1","turn":{"id":"compact-1","status":"completed","items":[]}}}' ;;
      *'"method":"turn/steer"'*)
        printf '{"id":"%s","result":{"turnId":"turn-1"}}\n' "$id"
        echo '{"method":"turn/completed","params":{"threadId":"session-1","turn":{"id":"turn-1","status":"completed","items":[]}}}' ;;
      *'"method":"turn/start"'*)
        printf '{"id":"%s","result":{"turn":{"id":"turn-1","status":"inProgress","items":[]}}}\n' "$id"
        echo '{"method":"item/agentMessage/delta","params":{"threadId":"session-1","turnId":"turn-1","itemId":"hello","delta":"Hi"}}'
        if [ -f questions ]; then
            echo '{"method":"item/completed","params":{"threadId":"session-1","turnId":"turn-1","completedAtMs":1,"item":{"id":"ask","type":"agentMessage","delivery":"async","text":"Wake it?","questions":[{"title":"Wake it?","options":["No","Yes"]},{"title":"How many?"}]}}}'
            continue
        fi
        if [ -f steer ]; then continue; fi
        echo '{"method":"item/started","params":{"threadId":"session-1","turnId":"turn-1","startedAtMs":1,"item":{"id":"r","type":"reasoning","summary":[]}}}'
        echo '{"method":"item/reasoning/summaryTextDelta","params":{"threadId":"session-1","turnId":"turn-1","itemId":"r","summaryIndex":0,"delta":"Checking the build."}}'
        echo '{"method":"item/started","params":{"threadId":"session-1","turnId":"turn-1","startedAtMs":2,"item":{"id":"command-1","type":"commandExecution","command":"cargo check"}}}'
        echo '{"id":"check","method":"item/commandExecution/requestApproval","params":{"threadId":"session-1","turnId":"turn-1","itemId":"command-1","command":"example"}}' ;;
      *'"id":"check"'*)
        if [ ! -f wait-for-stop ]; then
            echo '{"method":"item/started","params":{"threadId":"session-1","turnId":"turn-1","startedAtMs":1,"item":{"id":"edit-1","type":"fileChange","changes":[{"path":"notes.txt","kind":{"type":"add"},"diff":"+test"}]}}}'
            echo '{"id":"edit","method":"item/fileChange/requestApproval","params":{"threadId":"session-1","turnId":"turn-1","itemId":"edit-1","reason":"Write notes"}}'
        fi ;;
      *'"id":"edit"'*)
        echo '{"method":"turn/completed","params":{"threadId":"session-1","turn":{"id":"turn-1","status":"completed","items":[]}}}' ;;
      *'"method":"turn/interrupt"'*)
        printf '{"id":"%s","result":{}}\n' "$id" ;;
    esac
done
