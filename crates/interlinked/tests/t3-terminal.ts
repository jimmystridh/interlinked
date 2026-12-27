// Run from a T3 Code packages/contracts directory with its Effect dependency installed.
import { Effect, Layer, Schema, Stream, Schedule, Redacted, Fiber } from "effect";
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
  return Schema.decodeUnknownSync(Schema.toCodecJson(schema))(await response.json());
};
const descriptor = await decode(ExecutionEnvironmentDescriptor, "/.well-known/t3/environment");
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
assert(sessionGrantsScope(session,"terminal:operate"));
const list=await decode(OrchestrationV2ShellHttpSnapshot,"/api/orchestration/shell",{headers});
const threadId=list.threads.find(t=>t.title.includes("Retry billing client")).id;
const terminalId="term-1";
const ids={threadId,terminalId};

async function connect(action){
const { ticket } = await decode(AuthWebSocketTicketResult, "/api/auth/websocket-ticket/rpc", {
  method: "POST",
  headers,
});
const ws = "ws://" + url.host + "/ws?orchestrationProtocol=2&wsTicket=" + Redacted.value(ticket);
const transport = RpcClient.layerProtocolSocket({
  retryPolicy: Schedule.recurs(0),
}).pipe(
  Layer.provide(RpcSerialization.layerJson),
  Layer.provide(
    Socket.layerWebSocket(ws).pipe(Layer.provide(Socket.layerWebSocketConstructorGlobal)),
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
    yield* action(client,first);
  }).pipe(Effect.scoped, Effect.provide(transport), Effect.timeout("15 seconds")),
);
}

await connect((client,first)=>Effect.gen(function*(){
  const initial = yield* first(client["terminal.attach"]({...ids,cwd:"/not-a-trusted-path", cols:80,rows:24}));
  assert.equal(initial.type,"snapshot");
  assert(initial.snapshot.cwd.endsWith("/code/acme-api/services/billing"));
  const metadata=yield* first(client.subscribeTerminalMetadata({}));
  assert(metadata.terminals.some(t=>t.threadId===threadId&&t.terminalId===terminalId));
  yield* client["terminal.resize"]({...ids,cols:91,rows:19});
  yield* client["terminal.write"]({...ids,data:"pwd; stty size; printf 'term-%d\\n' 42\r"});
}));
await connect((client,first)=>Effect.gen(function*(){
  let session;
  for(let i=0;i<50;i++){
    yield* Effect.sleep("100 millis");
    session=yield* first(client["terminal.observe"](ids));
    if(session.snapshot.history.includes("term-42"))break;
  }
  assert.match(session.snapshot.history,/19 91/);
  assert.match(session.snapshot.history,/term-42/);
  assert.equal(session.snapshot.cols,91);
  yield* client["terminal.clear"](ids);
  yield* client["terminal.close"](ids);
  const metadata=yield* first(client.subscribeTerminalMetadata({}));
  assert.equal(metadata.terminals.length,0);
}));
console.log("T3 terminal and scrollback across socket reconnect passed");
