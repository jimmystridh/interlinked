import { test } from "node:test";
import assert from "node:assert/strict";
import {
  Connection,
  applyUpdates,
  mergePage,
  pairingCode,
} from "../src/remote/mobile/sync.js";
test("a fresh snapshot removes stale Sessions and Projects after a disconnect", () => {
  const catalog = {};
  const session = { id: "a", title: "original" };
  const snapshot = { threads: [session], projects: [{ id: "p" }] };
  applyUpdates(catalog, [
    { kind: "snapshot", snapshot },
    { kind: "thread.updated", thread: { ...session, title: "updated" } },
  ]);
  assert.equal(catalog.sessions.get("a").title, "updated");
  applyUpdates(catalog, [
    { kind: "thread.removed", threadId: "a" },
    { kind: "project.removed", projectId: "p" },
  ]);
  assert.equal(catalog.sessions.size + catalog.projects.size, 0);
  applyUpdates(catalog, [
    { kind: "thread.updated", thread: { id: "b" } },
    { kind: "snapshot", snapshot },
  ]);
  assert.deepEqual([...catalog.sessions.values()], [session]);
});
test("streamed replacements keep older pages without repeating the live row", () => {
  const early = { id: "a", ordinal: 0 };
  const live = { id: "b", ordinal: 1, text: "finished" };
  assert.deepEqual(
    mergePage(
      [early, { ...live, text: "partial" }, { id: "stale", ordinal: 2 }],
      [live],
    ),
    [early, live],
  );
});
test("disconnect rejects pending sends without invoking subscription retries", async () => {
  const connection = new Connection(
    () => {},
    () => {},
    assert.fail,
  );
  const frames = [];
  connection.socket = {
    readyState: 1,
    send: (frame) => frames.push(JSON.parse(frame)),
    close() {},
  };
  const stop = connection.subscribe(
    "orchestration.subscribeShell",
    {},
    () => {},
    assert.fail,
  );
  const pending = connection.call("orchestration.dispatchCommand", {
    commandId: "same",
  });
  connection.disconnect();
  stop();
  await assert.rejects(pending, /Connection lost/);
  assert.equal(connection.pending.size, 0);
  assert.equal(frames.length, 2);
});

test("a pairing code is accepted as typed, pasted or scanned", () => {
  assert.equal(pairingCode("0123 4567 8901"), "012345678901");
  assert.equal(
    pairingCode("https://mac.example.ts.net:3774/#pair=012345678901"),
    "012345678901",
  );
  assert.equal(pairingCode("0123 4567 890"), null);
});
