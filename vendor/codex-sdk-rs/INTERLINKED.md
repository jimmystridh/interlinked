Source is jimmystridh/codex-sdk-rs at 10be9d6aad03cd8a2e9afb76c9f34a43673a65b5 (Apache-2.0).
Interlinked extends src/transport.rs and src/async_client.rs for synchronous notification
observation on the sole reader, transport exit, process identity, selective thread
unsubscribe and child turn interruption. Remove the workspace patch when these
operations ship upstream. Turn subscriptions are unchanged. Approval futures capture the
route in reader order and still run asynchronously with withdrawal support.
