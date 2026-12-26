// Run from a T3 Code packages/contracts directory with its Effect dependency installed.
import {
  Effect,
  Layer,
  Schema,
  Stream,
  Schedule,
  Redacted,
  Fiber,
} from "effect";
import { RpcClient, RpcSerialization } from "effect/rpc";
import { Socket } from "effect/socket";
import { WsRpcGroup } from "./src/rpc.ts";
import {
  AuthAccessTokenResult,
  AuthSessionState,
  AuthEnvironmentScope,
  sessionGrantsScope,
  sessionHasLegacyPermissions,
  AuthWebSocketTicketResult,
} from "./src/auth.ts";
import { ExecutionEnvironmentDescriptor } from "./src/environment.ts";
import {
  OrchestrationV2ShellHttpSnapshot,
  OrchestrationV2ThreadBoundedSnapshot,
} from "./src/orchestrationV2.ts";
import assert from "node:assert/strict";

const url = new URL(process.env.PAIR_URL!);
const base = url.origin;
const credential = new URLSearchParams(url.hash.slice(1)).get("token")!;
const decode = async (schema, path, init = {}) => {
  const response = await fetch(base + path, {
    signal: AbortSignal.timeout(8000),
    ...init,
  });
  assert.equal(response.status, 200, path);
  return Schema.decodeUnknownSync(Schema.toCodecJson(schema))(
    await response.json(),
  );
};
const descriptor = await decode(
  ExecutionEnvironmentDescriptor,
  "/.well-known/t3/environment",
);
assert.equal(descriptor.label, "Interlinked");
const grant = await decode(AuthAccessTokenResult, "/oauth/token", {
  method: "POST",
  body: new URLSearchParams({
    grant_type: "urn:ietf:params:oauth:grant-type:token-exchange",
    subject_token: credential,
    subject_token_type: "urn:t3:params:oauth:token-type:environment-bootstrap",
    requested_token_type: "urn:ietf:params:oauth:token-type:access_token",
  }),
});
const headers = {
  authorization: "Bearer " + grant.access_token,
  "x-t3-orchestration-protocol": "2",
};
const session = await decode(AuthSessionState, "/api/auth/session", {
  headers,
});
assert(session.authenticated);
assert.equal(sessionHasLegacyPermissions(session), false);
assert.deepEqual(
  AuthEnvironmentScope.literals.filter((scope) => sessionGrantsScope(session, scope)),
  ["orchestration:read", "orchestration:operate"],
);
const shell = await decode(
  OrchestrationV2ShellHttpSnapshot,
  "/api/orchestration/shell",
  { headers },
);
const external = shell.threads.find((t) => t.title.includes("Fix flaky webhook"));
assert(external);
assert.equal(external.status, "running");
assert.equal(external.activeRunId, null);
assert(!shell.threads.some((t) => t.title.includes("Linux billing server")));
const thread = shell.threads.find((t) => t.title.includes("Windows invoicing tests"));
assert(thread);

assert(shell.projects.some((p) => p.id === thread.projectId && p.title.includes("office-pc")));
const detail = await decode(
  OrchestrationV2ThreadBoundedSnapshot,
  "/api/orchestration/threads/" + thread.id + "/bounded",
  { headers },
);
assert(detail.projection.visibleTurnItems.length > 0);
const { ticket } = await decode(
  AuthWebSocketTicketResult,
  "/api/auth/websocket-ticket/rpc",
  { method: "POST", headers },
);
const ws =
  "ws://" +
  url.host +
  "/ws?orchestrationProtocol=2&wsTicket=" +
  Redacted.value(ticket);
const transport = RpcClient.layerProtocolSocket({
  retryPolicy: Schedule.recurs(0),
}).pipe(
  Layer.provide(RpcSerialization.layerJson),
  Layer.provide(
    Socket.layerWebSocket(ws).pipe(
      Layer.provide(Socket.layerWebSocketConstructorGlobal),
    ),
  ),
);
const first = (stream) =>
  stream.pipe(
    Stream.runHead,
    Effect.map((o) => o.value),
  );
await Effect.runPromise(
  Effect.gen(function* () {
    const client = yield* RpcClient.make(WsRpcGroup);
    const config = yield* first(
      client.subscribeServerConfig({ sparseSettings: true }),
    );
    assert.equal(
      config.config.environment.environmentId,
      descriptor.environmentId,
    );
    assert.deepEqual(
      config.config.providers.map((provider) => provider.instanceId),
      ["codex", "claudeAgent", "antigravity"],
    );
    const welcome = yield* first(client.subscribeServerLifecycle({}));
    assert.equal(welcome.type, "welcome");
    const snapshot = yield* first(client["orchestration.subscribeShell"]({}));
    assert.equal(snapshot.snapshot.threads.length, shell.threads.length);
    const stream = yield* first(
      client["orchestration.subscribeThread"]({ threadId: thread.id }),
    );
    assert.equal(stream.projection.thread.id, thread.id);
    const waiting = snapshot.snapshot.threads.find(
      (t) => t.status === "waiting",
    );
    assert.equal(waiting.providerInstanceId, "claudeAgent");
    const live = yield* first(
      client["orchestration.subscribeThread"]({ threadId: waiting.id }),
    );
    const request = live.projection.runtimeRequests[0];
    assert.equal(request.kind, "command");
    assert.equal(
      live.projection.visibleTurnItems.at(-1).item.type,
      "approval_request",
    );
    yield* client["orchestration.dispatchCommand"]({
      commandId: "respond",
      type: "runtime-request.respond",
      threadId: waiting.id,
      requestId: request.id,
      decision: "decline",
    });
    yield* client["orchestration.dispatchCommand"]({
      commandId: "stop",
      type: "run.interrupt",
      threadId: waiting.id,
      runId: waiting.activeRunId,
    });
    const catalogChanges = yield* client["orchestration.subscribeShell"](
      {},
    ).pipe(
      Stream.filter(
        (s) => s.kind === "thread.updated" && s.thread.id === "another",
      ),
      Stream.runHead,
      Effect.forkScoped,
    );
    const updates = yield* client["orchestration.subscribeThread"]({
      threadId: thread.id,
    }).pipe(
      Stream.filter(
        (s) =>
          s.kind === "snapshot" &&
          s.projection.messages.some((m) => m.id === "message"),
      ),
      Stream.runHead,
      Effect.forkScoped,
    );
    yield* Effect.sleep("100 millis");
    const result = yield* client["orchestration.dispatchCommand"]({
      commandId: "command",
      type: "message.dispatch",
      threadId: thread.id,
      messageId: "message",
      text: "From T3",
      createdBy: "user",
      creationSource: "mobile",
      attachments: [],
      dispatchMode: { type: "start_immediately" },
    });
    assert(result.sequence > 0);
    assert.equal((yield* Fiber.join(updates))._tag, "Some");
    const next = yield* client["orchestration.getThreadProjection"]({
      threadId: thread.id,
    });
    assert(next.messages.some((m) => m.id === "message"));
    const launched = yield* client["orchestration.launchThread"]({
      commandId: "launch",
      threadId: "another",
      projectId: thread.projectId,
      title: "New turn",
      runtimeMode: "approval-required",
      interactionMode: "default",
      modelSelection: thread.modelSelection,
      workspaceStrategy: { type: "root" },
      initialMessage: { text: "Hello", attachments: [], messageId: "first" },
    });
    assert.equal(launched.threadId, "another");
    assert.equal((yield* Fiber.join(catalogChanges))._tag, "Some");
    console.log("T3 HTTP and RPC contracts passed");
  }).pipe(
    Effect.scoped,
    Effect.provide(transport),
    Effect.timeout("15 seconds"),
  ),
);
