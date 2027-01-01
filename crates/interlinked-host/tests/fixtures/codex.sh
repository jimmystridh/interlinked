#!/bin/sh
set -eu
printf 'start %s\n' "$$" >> lifecycle
trap 'printf "exit %s\n" "$$" >> lifecycle' EXIT
barrier() {
    count=0
    while [ ! -f "$1" ]; do
        count=$((count+1))
        if [ "$count" -ge 500 ]; then exit 90; fi
        sleep 0.02
    done
}
printf '%s\n' "$@" > args
printf '%s' "$CODEX_HOME" > home
turns=0
while IFS= read -r line; do
    printf '%s\n' "$line" >> requests
    # Starting a process per message can take longer than the tests wait.
    id=
    case "$line" in '{"id":"'*) id=${line#'{"id":"'}; id=${id%%\"*} ;; esac
    thread=session-1
    case "$line" in *'"threadId":"'*) thread=${line##*'"threadId":"'}; thread=${thread%%\"*} ;; esac
    case "$line" in
      *'"method":"initialize"'*)
        printf '{"id":"%s","result":{"userAgent":"codex-cli/0.180.0","serverInfo":{"name":"codex-cli","version":"0.180.0"}}}\n' "$id" ;;
      *'"method":"thread/fork"'*|*'"method":"thread/resume"'*|*'"method":"thread/start"'*)
        case "$line" in *'"method":"thread/fork"'*) thread=session-1 ;; esac
        printf '{"id":"%s","result":{"thread":{"id":"%s","sessionId":"%s","cliVersion":"0.180.0","createdAt":0,"updatedAt":0,"cwd":"/","modelProvider":"mock","preview":"","source":"cli","ephemeral":false,"status":{"type":"idle"},"turns":[]}}}\n' "$id" "$thread" "$thread" ;;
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
        if [ -f direct-message ] || [ "$thread" = early ]; then
            printf '{"id":"%s","result":{"turnId":"e"}}\n' "$id"
            continue
        fi
        if [ -f stall-steer ]; then : > steering; continue; fi
        printf '{"id":"%s","result":{"turnId":"turn-1"}}\n' "$id"
        echo '{"method":"turn/completed","params":{"threadId":"session-1","turn":{"id":"turn-1","status":"completed","items":[]}}}' ;;
      *'"id":"review-'*)
        dest=${id#review-}
        if [ -f defer-close ] && [ -f send-close ]; then
            echo '{"method":"thread/closed","params":{"threadId":"early"}}'
        fi
        printf '{"method":"turn/completed","params":{"threadId":"%s","turn":{"id":"t-%s","status":"completed","items":[]}}}\n' "$dest" "$dest" ;;
      *'"method":"thread/unsubscribe"'*)
        if [ -f old-cli ]; then printf '{"id":"%s","error":{"code":-32601,"message":"Unsupported"}}\n' "$id"; continue; fi
        printf '{"id":"%s","result":{"status":"unsubscribed"}}\n' "$id"
        if [ -f defer-close ] && [ "$thread" = early ]; then continue; fi
        printf '{"method":"thread/closed","params":{"threadId":"%s"}}\n' "$thread" ;;
      *'"method":"turn/start"'*)
        turns=$((turns+1))
        if [ -f planning ]; then
            printf '{"id":"%s","result":{"turn":{"id":"root-%s","status":"inProgress","items":[]}}}\n' "$id" "$turns"
            if [ "$turns" = 1 ]; then
                echo '{"method":"turn/plan/updated","params":{"threadId":"session-1","turnId":"root-1","plan":[{"step":"Inspect","status":"inProgress"}]}}'
                echo '{"method":"item/completed","params":{"threadId":"session-1","turnId":"root-1","completedAtMs":1,"item":{"id":"proposal","type":"plan","text":"1. Verify"}}}'
            fi
            printf '{"method":"turn/completed","params":{"threadId":"session-1","turn":{"id":"root-%s","status":"completed","items":[]}}}\n' "$turns"
            continue
        fi
        if [ -f concurrent-child ] && [ "$thread" = session-1 ]; then
            printf '{"id":"%s","result":{"turn":{"id":"root-%s","status":"inProgress","items":[]}}}\n' "$id" "$turns"
            if [ "$turns" = 1 ]; then
                echo '{"method":"turn/started","params":{"threadId":"early","turn":{"id":"e","status":"inProgress","items":[]}}}'
                echo '{"method":"item/completed","params":{"threadId":"early","turnId":"e","completedAtMs":1,"item":{"id":"r","type":"agentMessage","text":"First result"}}}'
                echo '{"method":"item/completed","params":{"threadId":"session-1","turnId":"root-1","completedAtMs":1,"item":{"id":"spawn","type":"collabAgentToolCall","tool":"spawnAgent","receiverThreadIds":["early","later"],"status":"completed"}}}'
                echo '{"method":"turn/started","params":{"threadId":"later","turn":{"id":"s","status":"inProgress","items":[]}}}'
                if [ -f direct-message ]; then
                    echo '{"method":"item/started","params":{"threadId":"early","turnId":"e","startedAtMs":1,"item":{"id":"call","type":"commandExecution","processId":"17","command":"cargo test"}}}'
                    echo '{"method":"item/commandExecution/outputDelta","params":{"threadId":"early","turnId":"e","itemId":"call","delta":"fixture output"}}'
                fi
                echo '{"method":"turn/completed","params":{"threadId":"session-1","turn":{"id":"root-1","status":"completed","items":[]}}}'
            elif [ -f individual-stop ]; then
                echo '{"method":"item/started","params":{"threadId":"early","turnId":"e","startedAtMs":1,"item":{"id":"call","type":"mcpToolCall","server":"fixture","tool":"test"}}}'
                echo '{"id":"sibling","method":"item/commandExecution/requestApproval","params":{"threadId":"later","turnId":"s","itemId":"command","command":"sibling check"}}'
            elif [ ! -f stop-follow-up ]; then
                echo '{"method":"turn/completed","params":{"threadId":"early","turn":{"id":"e","status":"completed","items":[]}}}'
                echo '{"method":"turn/completed","params":{"threadId":"early","turn":{"id":"e","status":"completed","items":[]}}}'
                echo '{"method":"item/completed","params":{"threadId":"later","turnId":"s","completedAtMs":2,"item":{"id":"b","type":"agentMessage","text":"Second result"}}}'
                echo '{"method":"turn/completed","params":{"threadId":"later","turn":{"id":"s","status":"completed","items":[]}}}'
                echo '{"method":"turn/completed","params":{"threadId":"session-1","turn":{"id":"root-2","status":"completed","items":[]}}}'
            fi
            continue
        fi
        if [ -f multiplex ]; then
            if [ -f early-routing ]; then
                printf '{"method":"item/completed","params":{"threadId":"%s","turnId":"previous","completedAtMs":1,"item":{"id":"old","type":"agentMessage","text":"old reply"}}}\n' "$thread"
                printf '{"id":"stale-%s","method":"item/commandExecution/requestApproval","params":{"threadId":"%s","turnId":"previous","itemId":"old","command":"stale"}}\n' "$thread" "$thread"
                printf '{"method":"item/agentMessage/delta","params":{"threadId":"%s","turnId":"t-%s","itemId":"hello","delta":"early output"}}\n' "$thread" "$thread"
            fi
            printf '{"id":"review-%s","method":"item/commandExecution/requestApproval","params":{"threadId":"%s","turnId":"t-%s","itemId":"command","command":"run %s"}}\n' "$thread" "$thread" "$thread" "$thread"
            printf '{"id":"%s","result":{"turn":{"id":"t-%s","status":"inProgress","items":[]}}}\n' "$id" "$thread"
            continue
        fi
        if [ -f reuse ]; then
            printf '{"id":"%s","result":{"turn":{"id":"fixture-%s","status":"inProgress","items":[]}}}\n' "$id" "$turns"
            printf '{"method":"turn/completed","params":{"threadId":"%s","turn":{"id":"fixture-%s","status":"completed","items":[]}}}\n' "$thread" "$turns"
            if [ -f spontaneous ]; then
                barrier wake
                printf '{"method":"turn/started","params":{"threadId":"%s","turn":{"id":"automatic","status":"inProgress","items":[]}}}\n' "$thread"
                printf '{"method":"item/completed","params":{"threadId":"%s","turnId":"automatic","completedAtMs":1,"item":{"id":"auto","type":"agentMessage","text":"Native continuation"}}}\n' "$thread"
                printf '{"method":"turn/completed","params":{"threadId":"%s","turn":{"id":"automatic","status":"completed","items":[]}}}\n' "$thread"
            fi
            continue
        fi
        if [ -f late-child ]; then
            printf '{"id":"%s","result":{"turn":{"id":"root-%s","status":"inProgress","items":[]}}}\n' "$id" "$turns"
            printf '{"method":"item/completed","params":{"threadId":"%s","turnId":"root-%s","completedAtMs":1,"item":{"id":"launch","type":"collabAgentToolCall","tool":"spawnAgent","receiverThreadIds":["child-a"],"status":"completed"}}}\n' "$thread" "$turns"
            echo '{"method":"turn/started","params":{"threadId":"child-a","turn":{"id":"child-turn","status":"inProgress","items":[]}}}'
            printf '{"method":"item/completed","params":{"threadId":"%s","turnId":"root-%s","completedAtMs":1,"item":{"id":"parent","type":"agentMessage","text":"Started review"}}}\n' "$thread" "$turns"
            printf '{"method":"turn/completed","params":{"threadId":"%s","turn":{"id":"root-%s","status":"completed","items":[]}}}\n' "$thread" "$turns"
            barrier complete
            if [ -f late-approval ]; then
                echo '{"id":"late","method":"item/commandExecution/requestApproval","params":{"threadId":"child-a","turnId":"child-turn","itemId":"command","command":"review check"}}'
            fi
            echo '{"method":"item/completed","params":{"threadId":"child-a","turnId":"child-turn","completedAtMs":2,"item":{"id":"review","type":"agentMessage","text":"Review finished"}}}'
            echo '{"method":"turn/completed","params":{"threadId":"child-a","turn":{"id":"child-turn","status":"completed","items":[]}}}'
            if [ -f late-withdraw ]; then
                barrier withdraw
                echo '{"method":"serverRequest/resolved","params":{"threadId":"child-a","requestId":"late"}}'
            fi
            echo '{"method":"fixture/drained","params":{}}'
            if [ -f revive-child ]; then
                barrier wake
                echo '{"method":"turn/started","params":{"threadId":"child-a","turn":{"id":"revived","status":"inProgress","items":[]}}}'
                echo '{"method":"item/completed","params":{"threadId":"child-a","turnId":"revived","completedAtMs":3,"item":{"id":"extra","type":"agentMessage","text":"Follow-up findings"}}}'
                echo '{"method":"turn/completed","params":{"threadId":"child-a","turn":{"id":"revived","status":"completed","items":[]}}}'
            fi
            continue
        fi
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
      *'"id":"sibling"'*)
        echo '{"method":"item/completed","params":{"threadId":"later","turnId":"s","completedAtMs":2,"item":{"id":"b","type":"agentMessage","text":"Second result"}}}'
        echo '{"method":"turn/completed","params":{"threadId":"later","turn":{"id":"s","status":"completed","items":[]}}}'
        echo '{"method":"turn/completed","params":{"threadId":"session-1","turn":{"id":"root-2","status":"completed","items":[]}}}' ;;
      *'"method":"turn/interrupt"'*)
        if [ -f individual-stop ] && [ "$thread" = early ]; then
            echo '{"method":"turn/completed","params":{"threadId":"early","turn":{"id":"e","status":"interrupted","items":[]}}}'
            continue
        fi
        if [ -f silence-interrupts ]; then continue; fi
        printf '{"id":"%s","result":{}}\n' "$id" ;;
    esac
done
