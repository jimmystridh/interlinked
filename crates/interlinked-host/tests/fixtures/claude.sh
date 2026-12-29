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
printf '%s' "${CLAUDE_CONFIG_DIR-<unset>}" > home
session=session-1
while [ "$#" -gt 1 ]; do
    case "$1" in
        --mcp-config) cp "$2" mcp.json ;;
        --session-id) session=$2 ;;
        --resume) if [ -f reuse ]; then session=$2; fi ;;
    esac
    shift
done
while IFS= read -r line; do
    printf '%s\n' "$line" >> requests
    case "$line" in
      *'"type":"control_request"'*)
        if [ -f startup-error ]; then
            echo 'EPERM: operation not permitted, scandir /private-token' >&2
            exit 1
        fi
        id=$(printf '%s\n' "$line" | sed -n 's/.*"request_id":"\([^"]*\)".*/\1/p')
        case "$line" in
          *'"stop_task"'*)
            if [ -f direct-message ]; then
                printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{}}}\n' "$id"
                echo '{"type":"system","subtype":"task_notification","session_id":"session-1","task_id":"build","run_id":"job","status":"stopped"}'
                continue
            fi
            if [ -f refuse-stop ]; then
                rm refuse-stop
                printf '{"type":"control_response","response":{"subtype":"error","request_id":"%s","error":"Not ready"}}\n' "$id"
                continue
            fi
            printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{}}}\n' "$id"
            if [ -f stop-approval ]; then
                echo '{"type":"control_cancel_request","request_id":"review-approval"}'
            fi
            if [ -f no-confirmation ]; then continue; fi
            echo '{"type":"system","subtype":"task_notification","session_id":"session-1","task_id":"a1","run_id":"run-2","status":"stopped"}'
            continue ;;
          *'"set_permission_mode"'*)
            if [ -f refuse-mode ]; then
                printf '{"type":"control_response","response":{"subtype":"error","request_id":"%s","error":"Auto unavailable"}}\n' "$id"
                continue
            fi ;;
        esac
        printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{}}}\n' "$id" ;;
      *'"type":"user"'*)
        if [ -f direct-message ]; then
            echo '{"type":"system","subtype":"init","session_id":"session-1"}'
            echo '{"type":"system","subtype":"task_started","session_id":"session-1","task_type":"local_agent","task_id":"early","run_id":"e","tool_use_id":"fork","description":"Review","accepts_messages":true}'
            echo '{"type":"system","subtype":"task_started","session_id":"session-1","task_type":"local_agent","task_id":"later","run_id":"s","tool_use_id":"other","description":"Sibling"}'
            echo '{"type":"system","subtype":"task_started","session_id":"session-1","task_type":"local_bash","task_id":"build","run_id":"job","description":"Build"}'
            echo '{"type":"result","subtype":"success","duration_ms":42,"duration_api_ms":40,"is_error":false,"num_turns":1,"session_id":"session-1","result":"Started both"}'
            echo '{"type":"assistant","parent_tool_use_id":"fork","session_id":"session-1","message":{"role":"assistant","model":"small","content":[{"type":"text","text":"fixture output"},{"type":"tool_use","id":"cmd","name":"Bash","input":{"command":"cargo test"}}]}}'
            continue
        fi
        if [ -f individual-stop ]; then
            if [ -f launched ]; then
                echo '{"type":"system","subtype":"task_notification","session_id":"session-1","task_id":"a2","run_id":"other","status":"completed"}'
                echo '{"type":"result","subtype":"success","duration_ms":42,"duration_api_ms":40,"is_error":false,"num_turns":1,"session_id":"session-1","result":"Second result"}'
                echo '{"type":"system","subtype":"session_state_changed","session_id":"session-1","state":"idle"}'
            else
                : > launched
                echo '{"type":"system","subtype":"init","session_id":"session-1"}'
                echo '{"type":"system","subtype":"task_started","session_id":"session-1","task_type":"local_agent","task_id":"a1","run_id":"run-1","description":"First"}'
                echo '{"type":"system","subtype":"task_started","session_id":"session-1","task_type":"local_agent","task_id":"a1","run_id":"run-2","description":"Revived"}'
                echo '{"type":"system","subtype":"task_started","session_id":"session-1","task_type":"local_agent","task_id":"a2","run_id":"other","description":"Second"}'
                echo '{"type":"result","subtype":"success","duration_ms":42,"duration_api_ms":40,"is_error":false,"num_turns":1,"session_id":"session-1","result":"Started both"}'
                if [ -f stop-approval ]; then
                    echo '{"type":"control_request","request_id":"review-approval","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"review check"}}}'
                fi
                echo '{"type":"system","subtype":"session_state_changed","session_id":"session-1","state":"idle"}'
            fi
            continue
        fi
        if [ -f reuse ]; then
            printf '{"type":"system","subtype":"init","session_id":"%s"}\n' "$session"
            # A tool result larger than the SDK default must still allow the turn to finish.
            printf '{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"large","content":"'
            head -c 1250000 /dev/zero | tr "\000" x
            printf '"}]}}\n'
            printf '{"type":"result","subtype":"success","duration_ms":42,"duration_api_ms":40,"is_error":false,"num_turns":1,"session_id":"%s","result":"Done"}\n' "$session"
            printf '{"type":"system","subtype":"session_state_changed","session_id":"%s","state":"idle"}\n' "$session"
            if [ -f spontaneous ]; then
                barrier wake
                printf '{"type":"result","subtype":"success","duration_ms":42,"duration_api_ms":40,"is_error":false,"num_turns":1,"session_id":"%s","result":"Native continuation"}\n' "$session"
                printf '{"type":"system","subtype":"session_state_changed","session_id":"%s","state":"idle"}\n' "$session"
            fi
            continue
        fi
        if [ -f late-child ]; then
            echo '{"type":"system","subtype":"init","session_id":"session-1"}'
            echo '{"type":"system","subtype":"task_started","session_id":"session-1","task_type":"local_agent","task_id":"a1","run_id":"zz","description":"Review","is_backgrounded":true}'
            echo '{"type":"result","subtype":"success","duration_ms":42,"duration_api_ms":40,"is_error":false,"num_turns":1,"session_id":"session-1","result":"Started review"}'
            echo '{"type":"system","subtype":"session_state_changed","session_id":"session-1","state":"idle"}'
            echo '{"type":"system","subtype":"background_tasks_changed","session_id":"session-1","tasks":[]}'
            if [ -f missing-notification ]; then continue; fi
            barrier complete
            echo '{"type":"system","subtype":"task_notification","session_id":"session-1","task_id":"a1","run_id":"zz","status":"completed"}'
            echo '{"type":"result","subtype":"success","duration_ms":42,"duration_api_ms":40,"is_error":false,"num_turns":1,"session_id":"session-1","result":"Review finished"}'
            continue
        fi
        if [ -f background-idle ]; then
            echo '{"type":"system","subtype":"init","session_id":"session-1"}'
            echo '{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"call","content":"Agent resumed"}]},"tool_use_result":{"success":true,"resumedAgentId":"a1","revivedAgentId":"a1"}}'
            echo '{"type":"result","subtype":"success","duration_ms":42,"duration_api_ms":40,"is_error":false,"num_turns":1,"session_id":"session-1","result":"Running"}'
            if [ ! -f wait-for-stop ]; then
                echo '{"type":"system","subtype":"task_notification","session_id":"session-1","task_id":"a1","status":"failed","summary":"Build failed"}'
                echo '{"type":"system","subtype":"session_state_changed","session_id":"session-1","state":"idle"}'
            fi
            continue
        fi
        if [ -f background-agents ]; then
            case "$line" in
                *follow-up*)
                    echo '{"type":"system","subtype":"task_notification","session_id":"session-1","task_id":"a1","run_id":"old","status":"stopped"}'
                    echo '{"type":"system","subtype":"task_progress","session_id":"session-1","task_id":"a1","run_id":"run-2","last_tool_name":"Read","usage":{"tool_uses":7}}'
                    echo '{"type":"result","subtype":"success","duration_ms":42,"duration_api_ms":40,"is_error":false,"num_turns":1,"session_id":"session-1","result":"Still working"}'
                    echo '{"type":"system","subtype":"task_notification","session_id":"session-1","task_id":"a1","run_id":"run-2","status":"completed"}'
                    echo '{"type":"system","subtype":"background_tasks_changed","session_id":"session-1","tasks":[]}'
                    echo '{"type":"stream_event","uuid":"event-2","session_id":"session-1","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Finished"}}}'
                    echo '{"type":"system","subtype":"session_state_changed","session_id":"session-1","state":"idle"}'
                    echo '{"type":"result","subtype":"success","duration_ms":42,"duration_api_ms":40,"is_error":false,"num_turns":1,"session_id":"session-1","result":"Both finished"}' ;;
                *)
                    echo '{"type":"system","subtype":"init","session_id":"session-1"}'
                    echo '{"type":"system","subtype":"session_state_changed","session_id":"session-1","state":"running"}'
                    echo '{"type":"system","subtype":"task_started","session_id":"session-1","task_id":"a1","run_id":"run-2","task_type":"local_agent","description":"Review library","is_backgrounded":false}'
                    echo '{"type":"system","subtype":"task_updated","session_id":"session-1","task_id":"a1","run_id":"run-2","patch":{"is_backgrounded":true}}'
                    echo '{"type":"system","subtype":"background_tasks_changed","session_id":"session-1","tasks":[{"task_id":"a1","run_id":"run-2","task_type":"local_agent","description":"Review library"},{"task_id":"a2","task_type":"local_agent","description":"Check Mac app"},{"task_id":"watch","task_type":"local_agent","ambient":true}]}'
                    echo '{"type":"result","subtype":"success","duration_ms":42,"duration_api_ms":40,"is_error":false,"num_turns":1,"session_id":"session-1","result":"Started both"}'
                    echo '{"type":"system","subtype":"task_notification","session_id":"session-1","task_id":"a2","status":"completed"}' ;;
            esac
            continue
        fi
        if [ -f planning ]; then
            echo '{"type":"system","subtype":"init","session_id":"session-1","permissionMode":"plan"}'
            echo '{"type":"assistant","message":{"id":"message","model":"test","type":"message","role":"assistant","content":[{"type":"tool_use","id":"todos","name":"TodoWrite","input":{"todos":[{"content":"Inspect","status":"in_progress"}]}}]},"session_id":"session-1"}'
            echo '{"type":"control_request","request_id":"exit-plan","request":{"subtype":"can_use_tool","tool_name":"ExitPlanMode","input":{"plan":"1. Verify"}}}'
            continue
        fi
        if [ -f resumed-plan ]; then
            printf '{"type":"system","subtype":"init","session_id":"%s","permissionMode":"plan"}\n' "$session"
        else
            printf '{"type":"system","subtype":"init","session_id":"%s"}\n' "$session"
        fi
        printf '{"type":"stream_event","uuid":"event-1","session_id":"%s","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Hi"}}}\n' "$session"
        if [ -f after-mode ]; then
            case "$line" in
                *next-tool*) ;;
                *) continue ;;
            esac
        fi
        if [ -f steer ]; then
            case "$line" in
                *redirect*) echo '{"type":"result","subtype":"success","duration_ms":42,"duration_api_ms":40,"is_error":false,"num_turns":1,"session_id":"session-1","result":"Received","usage":{"input_tokens":100,"cache_read_input_tokens":510}}' ;;
            esac
            continue
        fi
        if [ -f questions ]; then
            echo '{"type":"control_request","request_id":"questions","request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","input":{"questions":[{"header":"Scope","question":"Which?","multiSelect":true,"options":[{"label":"A","description":"First"},{"label":"B"}]},{"question":"Why?"}]}}}'
            continue
        fi
        echo '{"type":"control_request","request_id":"check","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"example"}}}' ;;
      *'"type":"control_response"'*)
        printf '{"type":"result","subtype":"success","duration_ms":42,"duration_api_ms":40,"is_error":false,"num_turns":1,"session_id":"%s","result":"Hi there"}\n' "$session" ;;
    esac
done
