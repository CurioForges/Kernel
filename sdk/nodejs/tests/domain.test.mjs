import test from "node:test";
import { PassThrough } from "node:stream";
import assert from "node:assert/strict";
import { createRequire } from "node:module";

const require = createRequire(import.meta.url);
const { AtelierDomain } = require("../index.js");

function makeDomain() {
  const domain = new AtelierDomain("test");
  domain.frames = [];
  domain._write = (frame, _, tracking) => {
    if (tracking) tracking.seq = frame.seq;
    return domain.frames.push(frame);
  };
  return domain;
}

const tick = () => new Promise((resolve) => setTimeout(resolve, 0));

function receipt(domain, messageId, target, status, data, seq) {
  domain._receiveResult({ frame_type: "receipt", message_id: messageId, target, status, data, seq });
}

// ── 消息路径 ──────────────────────────────────────────────────────────
test("send resolves the message id", async () => {
  const domain = makeDomain();
  const task = domain.send("t.h", "T", { p: 1 }, { d: 2 });
  await tick();
  const frame = domain.frames[0];
  assert.equal(frame.frame_type, "send");
  assert.deepEqual(frame.targets, ["t.h"]);
  assert.deepEqual(frame.params, { p: 1 });
  assert.deepEqual(frame.data, { d: 2 });
  receipt(domain, "m1", "t.h", "sent", null, frame.seq);
  assert.equal(await task, "m1");
});

test("request returns the terminal data and forgets the result", async () => {
  const domain = makeDomain();
  const task = domain.request("t.h", "T");
  await tick();
  const frame = domain.frames[0];
  receipt(domain, "m2", "t.h", "sent", null, frame.seq);
  await tick();
  receipt(domain, "m2", "t.h", "completed", { ok: true });
  const result = await task;
  assert.deepEqual(result.data, { ok: true });
  assert.equal(domain._results.has("m2"), false);
});

test("non-completed terminal rejects", async () => {
  const domain = makeDomain();
  const task = domain.request("t.h", "T");
  await tick();
  const frame = domain.frames[0];
  receipt(domain, "m3", "t.h", "sent", null, frame.seq);
  await tick();
  receipt(domain, "m3", "t.h", "execution_failed", { error: "boom" });
  await assert.rejects(task);
});

test("waitResult on an unknown id rejects", async () => {
  const domain = makeDomain();
  await assert.rejects(domain.waitResult("nope"));
});

test("waitResult rejects a non-completed terminal", async () => {
  const domain = makeDomain();
  const pending = domain.send("t.h", "T");
  await tick();
  const frame = domain.frames[0];
  receipt(domain, "m4", "t.h", "sent", null, frame.seq);
  assert.equal(await pending, "m4");
  const task = domain.waitResult("m4");
  receipt(domain, "m4", "t.h", "execution_failed", { error: "boom" });
  await assert.rejects(task);
});

test("waitResults preserves receipts and errors in input order", async () => {
  const domain = makeDomain();
  const first = domain.send("t.h", "T");
  const second = domain.send("t.h", "T");
  await tick();
  const [f1, f2] = domain.frames;
  receipt(domain, "m5", "t.h", "sent", null, f1.seq);
  receipt(domain, "m6", "t.h", "sent", null, f2.seq);
  assert.deepEqual(await Promise.all([first, second]), ["m5", "m6"]);
  const task = domain.waitResults(["m5", "m6"]);
  receipt(domain, "m6", "t.h", "completed", { n: 2 });
  receipt(domain, "m5", "t.h", "execution_failed", { error: "boom" });
  const results = await task;
  assert.deepEqual(results.map((result) => result.status), ["rejected", "fulfilled"]);
  assert.equal(results[0].reason.message_id, "m5");
  assert.equal(results[0].reason.status, "execution_failed");
  assert.deepEqual(results[0].reason.data, { error: "boom" });
  assert.equal(results[1].value.message_id, "m6");
  assert.deepEqual(results[1].value.data, { n: 2 });
  assert.equal(domain.stats().results, 0);
});

// ── 能力转发 ──────────────────────────────────────────────────────────
async function capture(domain, coro) {
  const task = coro;
  await tick();
  const frame = domain.frames[domain.frames.length - 1];
  receipt(domain, "x", frame.targets[0], "sent", null, frame.seq);
  await tick();
  receipt(domain, "x", frame.targets[0], "completed", { done: true });
  await task;
  return frame;
}

test("storageInsert routes to kernel.storage", async () => {
  const domain = makeDomain();
  const frame = await capture(domain, domain.storageInsert("rec", "cat", { value: 1 }, true));
  assert.equal(frame.targets[0], "kernel.storage");
  assert.equal(frame.message_type, "StorageInsert");
  assert.equal(frame.params.record_id, "rec");
  assert.equal(frame.params.category, "cat");
});

test("storageQuery defaults only list and page limits and forwards explicit conflicts", async () => {
  const domain = makeDomain();
  for (const options of [{}, { page: true }, { aggregate: "count" }, { aggregate: "exists", limit: 500 }]) {
    const frame = await capture(domain, domain.storageQuery(options));
    assert.equal(frame.message_type, "StorageQuery");
    assert.deepEqual(frame.params, options.aggregate ? options : { limit: 500, ...options });
  }
});

test("queryLogs routes to kernel.logger", async () => {
  const domain = makeDomain();
  const frame = await capture(domain, domain.queryLogs({ limit: 5 }));
  assert.equal(frame.targets[0], "kernel.logger");
  assert.equal(frame.message_type, "QueryLogs");
});

test("storageAssociationQuery omits an unspecified group", async () => {
  const domain = makeDomain();
  for (const [args, params] of [[[], {}], [["job-status"], { group_id: "job-status" }]]) {
    const frame = await capture(domain, domain.storageAssociationQuery(...args));
    assert.deepEqual(frame.targets, ["kernel.storage"]);
    assert.equal(frame.message_type, "StorageAssociationQuery");
    assert.deepEqual(frame.params, params);
    assert.deepEqual(frame.data, {});
  }
});

test("supervisorRestart routes to kernel.supervisor", async () => {
  const domain = makeDomain();
  const frame = await capture(domain, domain.supervisorRestart("web"));
  assert.equal(frame.targets[0], "kernel.supervisor");
  assert.equal(frame.message_type, "RestartDomain");
  assert.deepEqual(frame.params, { domain: "web" });
});

test("subscribeLogs routes to kernel.logger", async () => {
  const domain = makeDomain();
  const frame = await capture(domain, domain.subscribeLogs());
  assert.equal(frame.targets[0], "kernel.logger");
  assert.equal(frame.message_type, "SubscribeLogs");
});

test("notify routes to kernel.notify", async () => {
  const domain = makeDomain();
  const frame = await capture(domain, domain.notify("info", "hello", "Hi"));
  assert.equal(frame.targets[0], "kernel.notify");
  assert.equal(frame.data.message, "hello");
});

// ── 编解码 ────────────────────────────────────────────────────────────
test("_encodeFiles turns a tracked handle into a logical-path reference", () => {
  const domain = makeDomain();
  const handle = { read() {}, virtual_path: "a/b.bin", owner: "v2node" };
  assert.deepEqual(domain._encodeFiles({ f: handle }), {
    f: { __atelier_file__: { owner: "v2node", virtual_path: "a/b.bin" } },
  });
});

test("_encodeFiles recurses into arrays and objects", () => {
  const domain = makeDomain();
  const handle = { read() {}, virtual_path: "a/c.bin", owner: "v2node" };
  assert.deepEqual(domain._encodeFiles({ a: [handle] }), {
    a: [{ __atelier_file__: { owner: "v2node", virtual_path: "a/c.bin" } }],
  });
});

test("_decodeFiles leaves non-references untouched", async () => {
  const domain = makeDomain();
  assert.deepEqual(await domain._decodeFiles({ n: 1, s: "x" }), { n: 1, s: "x" });
});

// ── C4 CRUD / 事件 / 日志 / 端口 ──────────────────────────────────────
test("putObject adopts the staged file", async () => {
  const domain = makeDomain();
  domain._stagingFiles.set("evidence/x", "/tmp/staging/evidence/x.part");
  const frame = await capture(domain, domain.putObject("evidence/x"));
  assert.equal(frame.targets[0], "kernel.storage");
  assert.equal(frame.message_type, "StorageObjectPut");
  assert.equal(frame.params.virtual_path, "evidence/x");
  assert.equal(frame.params.staging_path, "/tmp/staging/evidence/x.part");
});

test("getObject routes by logical path", async () => {
  const domain = makeDomain();
  const frame = await capture(domain, domain.getObject("abc"));
  assert.equal(frame.message_type, "StorageObjectGet");
  assert.deepEqual(frame.params, { virtual_path: "abc" });
});

test("getObject cross-domain passes owner", async () => {
  const domain = makeDomain();
  const frame = await capture(domain, domain.getObject("abc", "other"));
  assert.deepEqual(frame.params, { virtual_path: "abc", owner: "other" });
});

test("deleteObject routes by logical path", async () => {
  const domain = makeDomain();
  const frame = await capture(domain, domain.deleteObject("abc"));
  assert.equal(frame.message_type, "StorageObjectDelete");
  assert.deepEqual(frame.params, { virtual_path: "abc" });
});

test("listObjects routes to kernel.storage", async () => {
  const domain = makeDomain();
  const frame = await capture(domain, domain.listObjects());
  assert.equal(frame.message_type, "StorageObjectList");
  assert.deepEqual(frame.params, {});
});

test("listObjects cross-domain passes owner", async () => {
  const domain = makeDomain();
  const frame = await capture(domain, domain.listObjects("other"));
  assert.deepEqual(frame.params, { owner: "other" });
});

test("events dispatch to callbacks", () => {
  const domain = makeDomain();
  const seen = [];
  domain.onLog((payload) => seen.push(payload));
  domain._emit("log", { level: "info" });
  domain._emit("log", { level: "warn" });
  assert.deepEqual(seen.map((item) => item.level), ["info", "warn"]);
});

test("event callback failure does not break emit", () => {
  const domain = makeDomain();
  domain.onTelemetry(() => {
    throw new Error("boom");
  });
  domain._emit("telemetry", { ok: true });
});

test("bindings defaults to an empty object", () => {
  assert.deepEqual(makeDomain().bindings, {});
});

test("logger writes a dedicated log frame", () => {
  const domain = makeDomain();
  domain.logger.info("hello", { phase: "start", tag: "x" });
  const frame = domain.frames[domain.frames.length - 1];
  // 日志走专用 log 帧：不分配消息身份，也不产生四阶段回执。
  assert.equal(frame.frame_type, "log");
  assert.equal(frame.targets, undefined);
  assert.equal(frame.record.level, "info");
  assert.equal(frame.record.message, "hello");
  assert.equal(frame.record.component, "test");
  assert.equal(frame.record.layer, "DOMAIN");
  assert.equal(frame.record.phase, "start");
  assert.equal(frame.record.tag, "x");
});

// ── 本地限制与内核终态的边界 ──────────────────────────────────────────
test("no submission window: many in-flight sends are all accepted", async () => {
  const domain = makeDomain();
  const tasks = [];
  for (let i = 0; i < 20; i += 1) tasks.push(domain.send("t.h", "T", {}, {}, { timeout: 5 }));
  await tick();
  assert.equal(domain.stats().pending, 20);
  domain.frames.forEach((frame, index) => receipt(domain, `m-${index}`, "t.h", "sent", null, frame.seq));
  const ids = await Promise.all(tasks);
  assert.equal(ids.length, 20);
  assert.equal(domain.stats().pending, 0);
});

test("a submission that timed out locally still accepts the kernel receipt", async () => {
  const domain = makeDomain();
  await assert.rejects(domain.send("t.h", "T", {}, {}, { timeout: 0.01 }));
  assert.equal(domain.stats().orphans, 1);

  // 帧已经写进管道；内核的回执迟到时，SDK 必须仍然认出它属于谁。
  const seq = domain.frames[0].seq;
  receipt(domain, "m-late", "t.h", "sent", null, seq);
  assert.equal(domain._results.has("m-late"), true);
  assert.equal(domain.stats().orphans, 0);

  const waiting = domain.waitResult("m-late", { timeout: 1 });
  receipt(domain, "m-late", "t.h", "completed", { ok: 1 });
  const value = await waiting;
  assert.deepEqual(value.data, { ok: 1 });
  assert.equal(domain.stats().results, 0);
});

test("orphans survive the old limit and release on receipts and shutdown", async () => {
  const domain = makeDomain();
  const calls = Array.from({ length: 4097 }, () =>
    assert.rejects(domain.send(["t.h", "t.other"], "T", {}, {}, { timeout: 0 }), { status: "timeout" }));
  await Promise.all(calls);
  const first = domain.frames[0].seq;
  assert.equal(domain.stats().orphans, 4097);
  receipt(domain, "wrong", "unknown.target", "sent", null, first);
  receipt(domain, "oldest", "t.h", "started", null, first);
  assert.equal(domain.stats().results, 1);
  receipt(domain, "oldest", "t.h", "completed", null, first);
  assert.equal(domain.stats().results, 0);
  assert.equal(domain.stats().orphans, 4097);
  receipt(domain, "other", "t.other", "target_invalid", null, first);
  assert.equal(domain.stats().orphans, 4096);
  assert.equal(domain.stats().results, 0);
  assert.equal(domain.stats().dropped_orphan_receipts, 0);
  assert.equal(domain.stats().unmatched_receipts, 1);
  domain.shutdown();
  assert.equal(domain.stats().orphans, 0);
});

test("a send that fails to encode never leaves pending or orphan identities", async () => {
  const domain = new AtelierDomain("test");
  domain._output = { write: () => assert.fail("unserializable frame written") };
  await assert.rejects(domain.send("t.h", "T", {}, { invalid: 1n }), TypeError);
  assert.equal(domain.stats().pending, 0);
  assert.equal(domain.stats().orphans, 0);
});

test("unknown_message names the message id", async () => {
  const domain = makeDomain();
  await assert.rejects(domain.waitResult("never-seen"), (error) => {
    assert.equal(error.status, "unknown_message");
    assert.equal(error.data.message_id, "never-seen");
    return true;
  });
});

// ── 传输失败与可观测性 ────────────────────────────────────────────────
test("send after shutdown is rejected locally instead of waiting for a timeout", async () => {
  const domain = makeDomain();
  domain._closed = true;
  await assert.rejects(domain.send("t.h", "T"), (error) => {
    assert.equal(error.status, "local_backpressure");
    assert.equal(error.data.submitted, false);
    assert.equal(error.data.reason, "sdk closed");
    return true;
  });
});

test("transport loss settles a pending send instead of hanging", async () => {
  const domain = makeDomain();
  const task = domain.send("t.h", "T");
  await tick();
  domain._onTransportClosed("socket closed");
  await assert.rejects(task, (error) => error.status === "transport_closed");
  assert.equal(domain.stats().transport_closed, true);
});

test("transport loss rejects a waiting result", async () => {
  const domain = makeDomain();
  const send = domain.send("t.h", "T");
  await tick();
  receipt(domain, "m-wait", "t.h", "sent", null, domain.frames[0].seq);
  await send;
  const waiting = domain.waitResult("m-wait", { timeout: 30 });
  await tick();
  domain._onTransportClosed("eof");
  await assert.rejects(waiting, (error) => error.status === "transport_closed");
});

test("an unknown receipt status is counted instead of being treated as non-terminal", () => {
  const domain = makeDomain();
  domain._receiveResult({ frame_type: "receipt", message_id: "m", target: "t.h", status: "weird_status", seq: 1 });
  assert.equal(domain.stats().unknown_statuses, 1);
});

test("a receipt with no submission is counted as unmatched", () => {
  const domain = makeDomain();
  domain._receiveResult({ frame_type: "receipt", message_id: "m-x", target: "t.h", status: "completed", seq: 999 });
  assert.equal(domain.stats().unmatched_receipts, 1);
});

test("IPC reads short sections, consecutive frames and rejects truncated or incompatible input", async () => {
  const parts = [];
  const out = new AtelierDomain("test");
  out._output = { write: b => parts.push(b) };
  const receipt = { frame_type: "receipt", data: "雪🌍" };
  out._write(receipt);
  out._write({ frame_type: "ready" });
  const bytes = Buffer.concat(parts);
  assert.equal(bytes.readBigUInt64BE(12), BigInt(Buffer.byteLength(JSON.stringify(receipt.data))));
  async function run(input) {
    const peer = new AtelierDomain("test");
    const frames = [];
    peer._handle = f => frames.push(f);
    peer._input = Array.from(input, b => Buffer.from([b]));
    await peer._readLoop();
    return [frames, peer._stats.malformed_frames];
  }
  assert.deepEqual(await run(bytes), [[receipt, { frame_type: "ready" }], 0]);
  for (const broken of [Buffer.from("AK01"), bytes.subarray(0, 21),
      Buffer.concat([Buffer.from("AK02"), Buffer.alloc(16, 255)])]) {
    assert.deepEqual(await run(broken), [[], 1]);
  }
});

function pausedDomain(highWaterMark = 4096) {
  const domain = new AtelierDomain("test");
  const output = new PassThrough({ highWaterMark });
  domain._setOutput(output);
  return { domain, output };
}

function readSends(bytes) {
  return readPackets(bytes).map(([frame, body]) => [frame.seq, body.data]);
}

function readPackets(bytes) {
  const packets = [];
  while (bytes.length) {
    assert.equal(bytes.toString("ascii", 0, 4), "AK02");
    const start = 20 + Number(bytes.readBigUInt64BE(4));
    const end = start + Number(bytes.readBigUInt64BE(12));
    assert.ok(end <= bytes.length);
    packets.push([JSON.parse(bytes.subarray(20, start)), JSON.parse(bytes.subarray(start, end))]);
    bytes = bytes.subarray(end);
  }
  return packets;
}

test("IPC waits for drain before encoding the next send and preserves sections", async () => {
  for (const limit of [4096, 8]) {
    const { domain, output } = pausedDomain(limit);
    const body = "a".repeat(65536);
    const first = domain.send("t.h", "T", {}, body);
    const held = output.writableLength;
    assert.ok(output.writableNeedDrain);
    let encoded = 0;
    const invalid = assert.rejects(domain.send("t.h", "T", {}, { invalid: 1n }), TypeError);
    const second = domain.send("t.h", "T", {}, { toJSON() { encoded++; return body + "雪"; } });
    await tick();
    assert.equal(encoded, 0);
    assert.equal(output.writableLength, held);
    assert.equal(output.listenerCount("drain"), 1);
    assert.equal(domain.stats().local_backpressure, 0);
    const parts = [];
    output.on("data", part => parts.push(part));
    await Promise.all([domain._writing, invalid]);
    assert.equal(output.writableLength, 0);
    assert.equal(output.listenerCount("drain"), 0);
    assert.equal(encoded, 1);
    assert.deepEqual(readSends(Buffer.concat(parts)), [[1, body], [3, body + "雪"]]);
    receipt(domain, "m2", "t.h", "sent", null, 3);
    receipt(domain, "m1", "t.h", "sent", null, 1);
    assert.deepEqual(await Promise.all([first, second]), ["m1", "m2"]);
    output.destroy();
  }
});

test("IPC deadline and abandonment distinguish accepted bytes from waiting for drain", async () => {
  const { domain, output } = pausedDomain(8);
  const sent = domain.send("t.h", "T", {}, "first", { timeout: 0 });
  const waiting = domain.send("t.h", "T", {}, "second", { timeout: 0 });
  const controller = new AbortController();
  const cancelled = domain.request("t.h", "T", {}, {}, { signal: controller.signal, onChunk() {} });
  controller.abort();
  await Promise.all([
    assert.rejects(sent, { status: "timeout" }),
    assert.rejects(waiting, { status: "timeout", data: { submitted: false } }),
    assert.rejects(cancelled, { status: "invocation_abandoned", data: { submitted: false } }),
  ]);
  assert.equal(domain.stats().orphans, 1);
  assert.equal(domain.stats().pending, 0);
  const parts = [];
  output.on("data", part => parts.push(part));
  await domain._writing;
  assert.deepEqual(readSends(Buffer.concat(parts)), [[1, "first"]]);
  receipt(domain, "late", "t.h", "completed", null, 1);
  assert.equal(domain.stats().orphans, 0);
  assert.equal(domain.stats().unmatched_receipts, 0);
  output.destroy();
});

test("blocked IPC closes on shutdown, stream close or write error without waiting for drain", async () => {
  for (const cause of ["shutdown", "close", "error"]) {
    const { domain, output } = pausedDomain();
    const first = domain.send("t.h", "T", {}, "a".repeat(65536));
    const second = domain.send("t.h", "T");
    assert.ok(output.writableNeedDrain);
    if (cause === "shutdown") domain.shutdown();
    else output.destroy(cause === "error" ? new Error("output failed") : undefined);
    const reason = { shutdown: "sdk closed", close: "write stream closed", error: "output failed" }[cause];
    await Promise.all([
      assert.rejects(first, { status: "transport_closed", data: { submitted: true, reason } }),
      assert.rejects(second, { status: "local_backpressure", data: { submitted: false, reason } }),
      domain._writing,
    ]);
    assert.equal(output.listenerCount("drain"), 0);
    assert.equal(domain.stats().pending, 0);
    assert.equal(domain.stats().orphans, 0);
    assert.equal(domain.stats().local_backpressure, 1);
    output.destroy();
  }
});

test("paused IPC snapshots synchronous receipts, log fields and handler outcomes exactly once", async () => {
  const { domain, output } = pausedDomain();
  const first = domain._write({ frame_type: "send", seq: 1, targets: ["t.h"], message_type: "T", data: "x".repeat(65536) });
  assert.ok(output.writableNeedDrain);
  const held = output.writableLength;
  const value = { progress: 0.25 };
  let calls = 0;
  const result = { toJSON() { calls++; return value; } };
  domain.reportReceipt("test-message", "test.work", "received", value);
  domain.logger.info("progress", { nested: value });
  domain.handler("work", () => result);
  await domain._dispatch({ message_id: "done", target: "test.work", data: {} });
  const invalid = { bad: 1n };
  domain.handler("bad", () => invalid);
  await domain._dispatch({ message_id: "failed", target: "test.bad", data: {} });
  value.progress = 0.75;
  invalid.bad = 1;
  assert.equal(output.writableLength, held);
  const chunks = [];
  output.on("data", part => chunks.push(part));
  await Promise.all([first, domain._writing]);
  const frames = readPackets(Buffer.concat(chunks));
  assert.equal(frames[1][1].progress, 0.25);
  assert.equal(frames[2][1].nested.progress, 0.25);
  const terminal = frames.filter(([frame]) => ["completed", "execution_failed"].includes(frame.status));
  assert.deepEqual(terminal.map(([f]) => [f.message_id, f.status]), [["done", "completed"], ["failed", "execution_failed"]]);
  assert.equal(terminal[0][1].progress, 0.25);
  assert.equal(terminal[1][1].error, "handler_exception");
  assert.equal(calls, 1);
  output.destroy();
});

test("paused IPC still reports synchronous receipt and log serialization failures to the caller", async () => {
  const { domain, output } = pausedDomain();
  const writing = domain._write({ frame_type: "receipt", data: "x".repeat(65536) });
  assert.ok(output.writableNeedDrain);
  assert.throws(() => domain.reportReceipt("m", "test.work", "received", { bad: 1n }), TypeError);
  assert.throws(() => domain.logger.info("progress", { bad: 1n }), TypeError);
  output.resume();
  await writing;
  output.destroy();
});
