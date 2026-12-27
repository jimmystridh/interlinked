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
assert.deepEqual(
  AuthEnvironmentScope.literals.filter((scope) => sessionGrantsScope(session, scope)),
  ["orchestration:read", "orchestration:operate", "filesystem:read", "filesystem:write", "source-control:write"],
);
const shell = await decode(OrchestrationV2ShellHttpSnapshot, "/api/orchestration/shell", {
  headers,
});
const external = shell.threads.find((t) => t.title.includes("Fix flaky webhook"));
assert(external);
assert.equal(external.status, "running");
assert.equal(external.activeRunId, null);
assert.equal(external.group, null);
const linux = shell.threads.find((t) => t.title === "Linux billing server");
const thread = shell.threads.find((t) => t.title.includes("Windows invoicing tests"));
assert(thread);
assert(linux);
assert.equal(linux.group.name, "Linux");
assert.equal(thread.group.name, "Windows");
assert.notEqual(linux.group.id, thread.group.id);
assert.notEqual(linux.projectId, thread.projectId);
for (const row of [linux, thread]) {
  const project = shell.projects.find((p) => p.id === row.projectId);
  assert.equal(project.title, row.group.name + " · billing");
}
const runtime = process.env.T3_CLIENT_RUNTIME;
if (runtime) {
  const { buildThreadListItems } = await import(runtime + "/src/state/threadListLayout.ts");
  const { toggleThreadGroupCollapse } = await import(runtime + "/src/state/threadGroups.ts");
  const { scopeProject, scopeThreadShell } = await import(runtime + "/src/state/models.ts");
  const { buildHomeProjectScopes, resolveHomeProjectFilterScope } = await import(
    runtime + "/src/state/homeProjectScopes.ts"
  );
  const environmentId = descriptor.environmentId;
  const copies = (row, count) =>
    Array.from({ length: count }, (_, n) =>
      scopeThreadShell(environmentId, {
        ...row,
        id: row.id + "-" + n,
        title: "Check invoice " + n,
      }),
    );
  const input = {
    environmentId,
    threads: [...copies(thread, 105), ...copies(linux, 4)],
    searchQuery: "",
    projectTitleByKey: new Map(shell.projects.map((p) => [environmentId + ":" + p.id, p.title])),
    now: new Date().toISOString(),
  };
  const projects = shell.projects.map((p) => scopeProject(environmentId, p));
  const projectGroupingMode = "repository";
  const scopes = buildHomeProjectScopes({ environmentId, projects, projectGroupingMode });
  const selectedProjectKey = scopes.find((s) =>
    s.projects.some((p) => p.id === linux.projectId)
  ).key;
  const scope = resolveHomeProjectFilterScope(scopes, projects, {
    selectedProjectKey, projectGroupingMode,
  });
  const filtered = buildThreadListItems({ ...input, projectRefs: scope.projectRefs });
  assert.equal(filtered.items.length, 4);
  assert(filtered.items.every((item) => item.thread.projectId === linux.projectId));
  console.log("T3 mobile project picker isolates same-named folders on different computers");
  const collapsed = buildThreadListItems({
    ...input,
    toggledGroupKeys: new Set(toggleThreadGroupCollapse([], "active", thread.group.id)),
  });
  assert.equal(collapsed.groupHeadings.length, 2);
  for (const list of [collapsed, buildThreadListItems({ ...input, searchQuery: "linux" })]) {
    assert.equal(list.items.length, 4);
    assert(list.items.every((item) => item.thread.group.id === linux.group.id));
  }
  console.log("T3 group collapse and project search passed");
}
const detail = await decode(
  OrchestrationV2ThreadBoundedSnapshot,
  "/api/orchestration/threads/" + thread.id + "/bounded",
  { headers },
);
assert(detail.projection.visibleTurnItems.length > 0);
assert.deepEqual(detail.projection.thread.group, thread.group);
const command = detail.projection.visibleTurnItems.find(
  (row) => row.item.type === "command_execution",
)?.item;
assert.equal(command?.input, "cargo test billing");
assert.equal(command.status, "completed");
assert(!detail.projection.messages.some((m) => m.text.includes("exec_command")));
if (runtime) {
  await import(runtime + "/../shared/src/testing/i18n.ts");
  const { buildThreadFeed, deriveThreadFeedPresentation } = await import(
    runtime + "/src/work-log/threadFeed.ts"
  );
  const feed = (snapshot) => {
    const rows = buildThreadFeed(snapshot.projection.visibleTurnItems);
    const collapsed = deriveThreadFeedPresentation(rows, null, new Set());
    const expanded = new Set(
      collapsed.filter((row) => row.type === "run-fold").map((row) => row.runId),
    );
    return deriveThreadFeedPresentation(rows, null, expanded);
  };
  const multiple = await decode(
    OrchestrationV2ThreadBoundedSnapshot,
    "/api/orchestration/threads/" + linux.id + "/bounded",
    { headers },
  );
  assert(
    feed(detail).some(
      (row) =>
        row.type === "activity-group" &&
        ["Ran 1 command", "cargo test billing"].includes(row.activities[0]?.groupStandIn?.label),
    ),
  );
  assert(
    feed(multiple).some((row) => row.type === "work-toggle" && row.summary === "Ran 2 commands"),
  );
  console.log("T3 mobile command summaries passed");
}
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
    const config = yield* first(client.subscribeServerConfig({ sparseSettings: true }));
    assert.equal(config.config.environment.environmentId, descriptor.environmentId);
    assert.deepEqual(
      config.config.providers.map((provider) => provider.instanceId),
      ["codex", "claudeAgent", "antigravity"],
    );
    const settings = yield* client["server.getSettings"]({});
    assert.equal(settings.defaultRuntimeMode, "approval-required");
    const previews = yield* client["preview.list"]({threadId:thread.id});
    assert.deepEqual(previews.sessions, []);
    const welcome = yield* first(client.subscribeServerLifecycle({}));
    assert.equal(welcome.type, "welcome");
    const snapshot = yield* first(client["orchestration.subscribeShell"]({}));
    assert.equal(snapshot.snapshot.threads.length, shell.threads.length);
    const stream = yield* first(client["orchestration.subscribeThread"]({ threadId: thread.id }));
    assert.equal(stream.projection.thread.id, thread.id);
    const waiting = snapshot.snapshot.threads.find((t) => t.status === "waiting");
    assert.equal(waiting.providerInstanceId, "claudeAgent");
    const live = yield* first(client["orchestration.subscribeThread"]({ threadId: waiting.id }));
    const projection = (threadId) => client["orchestration.getThreadProjection"]({ threadId });
    const dispatch = (type, commandId, fields = {}) =>
      client["orchestration.dispatchCommand"]({
        type,
        commandId,
        threadId: waiting.id,
        ...fields,
      });
    const namedGroup = {id:"review", name:"In review"};
    yield* dispatch("thread.group.set","set-group",{threadId:thread.id,group:namedGroup,expectedGroup:thread.group});
    yield* dispatch("thread.pin","star",{threadId:thread.id,orderKey:"a0"});
    const grouped=yield* projection(thread.id);
    assert.deepEqual(grouped.thread.group, namedGroup);
    assert(grouped.thread.pinnedAt);
    yield* dispatch("thread.unpin","unstar",{threadId:thread.id});
    yield* dispatch("thread.group.set","clear-group",{threadId:thread.id,group:null,expectedGroup:namedGroup});
    console.log("T3 settings, browser tabs, groups and pinning passed");
    yield* dispatch("thread.visit", "open-phone", {
      threadId: thread.id,
      opened: true,
      visitedAt: "2026-03-12T12:00:00.000Z",
    });
    const opened = yield* projection(thread.id);
    assert(opened.thread.lastVisitedAt);
    yield* dispatch("thread.mark-unread", "mark-unread", { threadId: thread.id });
    assert.equal((yield* projection(thread.id)).thread.lastVisitedAt, null);
    const action = (text, messageId) => dispatch("message.dispatch", messageId, {
      threadId: thread.id, messageId, text, createdBy: "user", creationSource: "mobile",
      attachments: [], dispatchMode: { type: "start_immediately" },
    });
    yield* action("!draft still thinking", "save-text");
    yield* action("!help", "all-commands");
    const guide = yield* projection(thread.id);
    assert.equal(guide.runtimeRequests.length, 0);
    const helpText = guide.messages.at(-1).text;
    for (const command of [
      "!help", "!actions", "!fork", "!fork 2", "!fresh your message", "!draft",
      "!draft your text", "!draft clear", "!read", "!resume", "!preview 3000", "!rewind 2",
    ]) {
      assert(helpText.includes("`" + command + "`"), command);
    }
    yield* action("!help fork", "one-command");
    const forkHelp = (yield* projection(thread.id)).messages.at(-1).text;
    assert(forkHelp.includes("!fork 2") && !forkHelp.includes("!rewind"));
    yield* action("!actions", "menu-help");
    const helpMenu = (yield* projection(thread.id)).turnItems.at(-1);
    assert(helpMenu.questions[0].options.some((o) => o.label === "Command help"));
    yield* dispatch("runtime-request.respond", "choose-help", {
      threadId: thread.id, requestId: helpMenu.requestId, answers: { actions: "Command help" },
    });
    assert.equal((yield* projection(thread.id)).messages.at(-1).text, helpText);
    yield* action("!actions", "open-actions");
    const menu = (yield* projection(thread.id)).turnItems.at(-1);
    assert.equal(menu.type, "user_input_request");
    assert(menu.questions[0].options.some((o) => o.label === "Review rewind"));
    yield* dispatch("runtime-request.respond", "choose-action", {
      threadId: thread.id, requestId: menu.requestId, answers: { actions: "Show shared draft" },
    });
    assert.match((yield* projection(thread.id)).messages.at(-1).text, /still thinking/);
    yield* action("!draft clear", "clear-text");
    yield* client["orchestration.dispatchCommand"]({
      type: "thread.fork", commandId: "branch", sourceThreadId: thread.id,
      targetThreadId: "branch-target", sourcePoint: { type: "latest_stable" },
      createdBy: "user", creationSource: "mobile",
    });
    const childFork = yield* projection("branch-target");
    assert.equal(childFork.thread.lineage.parentThreadId, thread.id);
    assert.equal(childFork.thread.lineage.relationshipToParent, "fork");
    assert.equal(childFork.thread.forkedFrom.threadId, thread.id);
    yield* dispatch("message.dispatch", "reader", {
      threadId: thread.id,
      messageId: "reader-request",
      text: "!read",
      createdBy: "user",
      creationSource: "mobile",
      attachments: [],
      dispatchMode: { type: "start_immediately" },
    });
    const reader = yield* projection(thread.id);
    assert.match(reader.messages.at(-1).text, /Continue reading/);
    assert.equal(reader.messages.at(-2).id, "reader-request");
    console.log("T3 read state and private reader link passed");
    const cwd = process.env.T3_TEST_PROJECT!;
    const mobileProject = shell.projects.find((p) => p.workspaceRoot === cwd);
    assert(mobileProject);
    const draft = shell.threads.find((t) => t.projectId === mobileProject.id);
    assert(draft);
    const branch = yield* first(client.subscribeVcsBranch({ cwd }));
    assert.equal(branch.refName, "main");
    const status = yield* first(client.subscribeVcsStatus({ cwd }));
    assert.equal(status.local.isRepo, true);
    const refs = yield* client["vcs.listRefs"]({ cwd });
    assert.equal(refs.refs[0].name, "main");
    const files = yield* client["projects.listEntries"]({ cwd });
    const relativePath = files.entries[0].path;
    assert.equal(relativePath, "example.txt");
    const document = yield* client["projects.readFile"]({ cwd, relativePath });
    assert.equal(document.contents, "one 🪴\n");
    yield* client["projects.writeFile"]({ cwd, relativePath, contents: "two 🪴\n" });
    const dirty = yield* client["vcs.refreshStatus"]({ cwd });
    assert.equal(dirty.workingTree.insertions, 1);
    const patch = yield* client["review.getDiffPreview"]({ cwd });
    assert.match(patch.sources[0].diff, /[+]two/);
    const commit = yield* first(client["git.runStackedAction"]({
      actionId: "test-commit", action: "commit", expectedBranch: "main",
      cwd, commitMessage: "test commit", filePaths: [relativePath],
    }));
    assert.equal(commit.result.commit.status, "created");
    if (process.env.T3_MOCK_GITHUB === "yes") {
      const projectId = mobileProject.id;
      const ref = { projectId, number: 7, repository: "example/mobile-fixture" };
      const pulls = yield* client["pullRequests.list"]({ projectId, state: "open" });
      assert.equal(pulls.entries[0].number, 7);
      const pr = yield* client["pullRequests.detail"](ref);
      assert.equal(pr.checks[0].status, "failure");
      assert.deepEqual(pr.capabilities.mergeMethods, ["merge", "squash"]);
      const stats = yield* client["pullRequests.listStats"]({ refs: [ref] });
      assert.equal(stats.stats[0].deletions, 1);
      const discussion = yield* client["pullRequests.activity"](ref);
      assert.equal(discussion.comments[0].body, "Look here");
      const diff = yield* Effect.promise(async () => {
        const { PullRequestDiffResult } = await import("./src/pullRequest.ts");
        return decode(PullRequestDiffResult, "/api/pull-requests/diff", {
          method: "POST", headers: { ...headers, "content-type": "application/json" },
          body: JSON.stringify(ref),
        });
      });
      assert.match(diff.patch, /[+]two/);
      yield* client["pullRequests.submitReview"]({
        ...ref, expectedHeadSha: pr.headSha, verdict: "approve", body: "Reviewed", comments: [],
      });
      console.log("T3 GitHub list, detail, checks, discussion, HTTP diff and review passed");
    }
    const tree = yield* client["vcs.createWorktree"]({
      cwd, refName: "main", newRefName: "feature/phone", path: null,
    });
    yield* dispatch("thread.metadata.update", "use-tree", {
      threadId: draft.id, branch: tree.worktree.refName, worktreePath: tree.worktree.path,
    });
    const fork = yield* projection(draft.id);
    assert.equal(fork.thread.worktreePath, tree.worktree.path);
    assert.equal(fork.thread.branch, "feature/phone");
    console.log("T3 mobile file edit, Git, diff, commit and worktree passed");
    const trace = yield* projection(external.id);
    const failed = trace.turnItems.find(
      (i) => i.type === "command_execution" && i.exitCode === 101,
    );
    assert(failed);
    const full = yield* client["orchestration.getTurnItem"]({
      threadId: external.id,
      itemId: failed.id,
    });
    assert.match(full.item.output, /assertion failed/);
    assert.equal(
      full.item.completedAt.epochMilliseconds - full.item.startedAt.epochMilliseconds,
      14000,
    );
    const edit = trace.turnItems.find((i) => i.type === "file_change");
    assert.deepEqual([edit.additions, edit.deletions], [2, 2]);
    assert.match(edit.diffStr, /^\+.*Clock/m);
    const checkpoint = trace.checkpoints.find((c) => c.files.some((f) => f.path === edit.fileName));
    assert(checkpoint);
    if (runtime) {
      const { deriveThreadCheckpointSummaries } = yield* Effect.promise(
        () => import(runtime + "/src/state/threadCheckpoints.ts"),
      );
      assert(
        deriveThreadCheckpointSummaries(trace).some((c) =>
          c.files.some((f) => f.path === edit.fileName && f.additions === 2 && f.deletions === 2),
        ),
      );
    }
    const review = yield* client["orchestration.getTurnDiff"]({
      threadId: external.id,
      fromTurnCount: checkpoint.appRunOrdinal - 1,
      toTurnCount: checkpoint.appRunOrdinal,
    });
    assert.match(review.diff, /^diff --git /m);
    assert.match(review.diff, /^\+.*Clock/m);
    const agent = trace.subagents[0];
    assert.equal(agent.status, "completed");
    assert(agent.childThreadId);
    const family = yield* client["orchestration.getThreadFamily"]({
      threadId: agent.childThreadId,
    });
    assert(
      family.threads.some(
        (t) => t.id === agent.childThreadId && t.lineage.parentThreadId === external.id,
      ),
    );
    const child = yield* projection(agent.childThreadId);
    assert.equal(child.thread.lineage.parentThreadId, external.id);
    assert(child.messages.some((m) => m.text.includes("mocked")));
    console.log("Command details, timings, file changes and child sessions passed");
    const file = { type: "file", name: "note.txt", mimeType: "text/plain", sizeBytes: 5 };
    const upload = yield* client["attachments.createUploadUrl"](file);
    const put = () => fetch(base + upload.relativeUrl, { method: "POST", body: "hello" });
    assert.equal((yield* Effect.promise(put)).status, 204);
    assert.equal((yield* Effect.promise(put)).status, 403);
    const attachment = { ...file, id: upload.attachmentId };
    const asset = yield* client["assets.createUrl"]({
      resource: { _tag: "attachment", attachmentId: attachment.id },
    });
    assert.equal(
      yield* Effect.promise(async () => (await fetch(base + asset.relativeUrl)).text()),
      "hello",
    );
    const queued = {
      text: "First",
      messageId: "q1",
      attachments: [attachment],
      dispatchMode: { type: "queue_after_active" },
      createdBy: "user",
      creationSource: "mobile",
    };
    yield* dispatch("message.dispatch", "enqueue", queued);
    yield* dispatch("message.dispatch", "enqueue", queued);
    yield* dispatch("message.dispatch", "enqueue-two", {
      ...queued,
      text: "Second",
      freshContext: true,
      context: { version: 1, records: [
        { version: 1, contextId: "log", label: "Shell", kind: "terminal", terminalId: "test",
          terminalLabel: "Terminal", lineStart: 1, lineEnd: 1, text: "fixture output" },
        { version: 1, contextId: "src", label: "File", kind: "mention", path: "example.txt" },
        { version: 1, contextId: "ref", label: "Thread", kind: "thread", title: thread.title,
          environmentId: descriptor.environmentId, threadId: thread.id },
      ] },
      messageId: "q2",
      attachments: [],
    });
    const pending = yield* projection(waiting.id);
    if (runtime) {
      const { deriveThreadQueueWorkflowState } = yield* Effect.promise(
        () => import(runtime + "/src/state/threadWorkflows.ts"),
      );
      assert.equal(deriveThreadQueueWorkflowState(pending).queuedRuns.length, 2);
    }
    const runs = pending.runs.filter((r) => r.status === "queued");
    assert.equal(runs.length, 2);
    assert.equal(runs[1].freshContext, true);
    assert.match(pending.messages.find((m) => m.id === "q2").text, /fixture output.*example.txt.*All 18 billing tests passed/);
    assert.equal(pending.messages.find((m) => m.id === "q1").attachments[0].id, attachment.id);
    yield* dispatch("queued-run.edit", "edit", { runId: runs[0].id, text: "Revised" });
    yield* dispatch("queued-run.reorder", "move", { runId: runs[1].id, beforeRunId: runs[0].id });
    const changed = yield* projection(waiting.id);
    assert.equal(changed.runs.find((r) => r.id === runs[1].id).queuePosition, 1);
    assert.equal(changed.messages.find((m) => m.id === "q1").text, "Revised");
    for (const run of runs)
      yield* dispatch("queued-run.cancel", "cancel-" + run.id, { runId: run.id });
    assert(!(yield* projection(waiting.id)).runs.some((r) => r.status === "queued"));
    console.log("Attachment upload, preview, queue edits, reorder and cancellation passed");
    const archive = () =>
      client["orchestration.getArchivedShellSnapshot"]({ compactShell: true, compactIds: true });
    const archived = (yield* archive()).threads.find((t) => t.title.includes("weather"));
    assert(archived);
    assert((yield* projection(archived.id)).thread.archivedAt);
    yield* dispatch("thread.unarchive", "restore", { threadId: archived.id });
    assert(!(yield* archive()).threads.some((t) => t.id === archived.id));
    const idle = shell.threads.find((t) => t.title.includes("Rebase"));
    assert(idle);
    yield* dispatch("thread.archive", "archive", { threadId: idle.id });
    assert((yield* archive()).threads.some((t) => t.id === idle.id));
    yield* dispatch("thread.unarchive", "restore-idle", { threadId: idle.id });
    assert(!(yield* archive()).threads.some((t) => t.id === idle.id));
    console.log("Archive, listing, reading and restore passed");
    const request = live.projection.runtimeRequests[0];
    assert.equal(request.kind, "command");
    assert.equal(live.projection.visibleTurnItems.at(-1).item.type, "approval_request");
    yield* client["orchestration.dispatchCommand"]({
      commandId: "respond",
      type: "runtime-request.respond",
      threadId: waiting.id,
      requestId: request.id,
      decision: "decline",
    });
    const asked = yield* projection(waiting.id);
    const question = asked.turnItems.at(-1);
    assert.equal(question.type, "user_input_request");
    assert.equal(asked.runtimeRequests.length, 1);
    assert.equal(asked.runtimeRequests[0].kind, "user_input");
    assert.equal(asked.runtimeRequests[0].id, question.requestId);
    const [q] = question.questions;
    assert.equal(q.question, "Which tests?");
    assert.equal(q.options[1].description, "Smoke tests only");
    const saved = live.projection.turnItems.find((i) => i.questionAnswer);
    assert.equal(saved.questions[0].question, "Can you wake the Linux machine for testing?");
    assert.equal(saved.status, "completed");
    let selected = q.options[1].label;
    if (runtime) {
      const { derivePendingThreadRequests } = yield* Effect.promise(
        () => import(runtime + "/src/state/threadRequests.ts"),
      );
      const { userInputs } = derivePendingThreadRequests(asked);
      assert.equal(userInputs.length, 1);
      assert.equal(userInputs[0].questions[0].id, "tests");
      const { getQuestionAnswerHistory } = yield* Effect.promise(
        () => import(runtime + "/src/work-log/userInput.ts"),
      );
      assert.equal(getQuestionAnswerHistory(saved.questionAnswer, saved.questions).preview, "I’ll wake it");
      const { resolvePendingUserInputAnswer } = yield* Effect.promise(
        () => import(runtime + "/src/state/pendingUserInput.ts"),
      );
      selected = resolvePendingUserInputAnswer(q, { selectedOptionValues: [selected] });
      assert.equal(selected, "Quick tests");
      assert.equal(resolvePendingUserInputAnswer(q, { customAnswer: "Other" }), "Other");
    }
    yield* dispatch("runtime-request.respond", "answer", {
      requestId: question.requestId,
      answers: { [q.id]: selected },
    });
    assert.equal((yield* projection(waiting.id)).runtimeRequests.length, 0);
    console.log("Question history, choices, custom answers and live response passed");
    yield* client["orchestration.dispatchCommand"]({
      commandId: "stop",
      type: "run.interrupt",
      threadId: waiting.id,
      runId: waiting.activeRunId,
    });
    const catalogChanges = yield* client["orchestration.subscribeShell"]({}).pipe(
      Stream.filter((s) => s.kind === "thread.updated" && s.thread.id === "another"),
      Stream.runHead,
      Effect.forkScoped,
    );
    const updates = yield* client["orchestration.subscribeThread"]({
      threadId: thread.id,
    }).pipe(
      Stream.filter(
        (s) => s.kind === "snapshot" && s.projection.messages.some((m) => m.id === "message"),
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
    assert.deepEqual(launched.projection.thread.group, thread.group);
    assert.equal((yield* Fiber.join(catalogChanges))._tag, "Some");
    console.log("T3 HTTP and RPC contracts passed");
  }).pipe(Effect.scoped, Effect.provide(transport), Effect.timeout("60 seconds")),
);
