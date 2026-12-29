// Atelier SDK v2（Node）：单层、全异步、无遗留别名。15 项能力见 docs/sdk/nodejs.md。
"use strict";

const { AsyncLocalStorage } = require("node:async_hooks");
const handlerScope = new AsyncLocalStorage();
const crypto = require("crypto");
const fs = require("fs");
const net = require("net");
const os = require("os");
const path = require("path");

const TERMINAL = new Set(["completed", "execution_failed", "target_invalid", "contract_invalid", "response_contract_invalid"]);
// Submitted identities survive local waiting deadlines until receipts or connection close.
const SYSTEM_EVENTS = new Map([
  ["LogEvent", { target: "kernel.logger", kind: "log" }],
  ["NotifyEvent", { target: "kernel.notify", kind: "notify" }],
  ["ObservationEvent", { target: "kernel.observer", kind: "observation" }],
  ["DomainEvent", { target: "kernel.events", kind: "domain_event" }],
  ["TelemetryEvent", { target: "kernel.telemetry", kind: "telemetry" }],
]);

function encodeFrame(frame) {
  const envelope = { ...frame };
  let payload = Buffer.alloc(0);
  if (frame.frame_type === "send") {
    const { params = {}, data = {} } = frame;
    payload = Buffer.from(JSON.stringify({ params, data }));
    delete envelope.params;
    delete envelope.data;
  } else if (frame.frame_type === "receipt" || frame.frame_type === "stream_chunk") {
    payload = Buffer.from(JSON.stringify(frame.data === undefined ? null : frame.data));
    delete envelope.data;
  } else if (frame.frame_type === "log") {
    payload = Buffer.from(JSON.stringify(frame.record));
    delete envelope.record;
  }
  const metadata = Buffer.from(JSON.stringify(envelope));
  const header = Buffer.alloc(20);
  header.write("AK02");
  header.writeBigUInt64BE(BigInt(metadata.length), 4);
  header.writeBigUInt64BE(BigInt(payload.length), 12);
  return [header, metadata, payload];
}

// Fill a section from incoming chunks. Concatenate once, only after it has arrived.
async function* readFrames(input) {
  const utf8 = new TextDecoder("utf-8", { fatal: true });
  let parts = [], remaining = 4, versionRead = false, bodySize, frame;
  for await (const chunk of input) {
    let offset = 0;
    while (offset < chunk.length) {
      const n = Math.min(remaining, chunk.length - offset);
      parts.push(chunk.subarray(offset, offset + n));
      remaining -= n;
      offset += n;
      if (remaining) continue;
      const bytes = parts.length === 1 ? parts[0] : Buffer.concat(parts);
      parts = [];
      if (!versionRead) {
        if (bytes.toString("latin1") !== "AK02") throw Error("IPC version mismatch");
        versionRead = true;
        remaining = 16;
        continue;
      }
      if (bodySize === undefined) {
        remaining = Number(bytes.readBigUInt64BE(0));
        bodySize = Number(bytes.readBigUInt64BE(8));
        if (!remaining || !Number.isSafeInteger(remaining) || !Number.isSafeInteger(bodySize))
          throw Error("invalid IPC section length");
        continue;
      }
      if (!frame) {
        frame = JSON.parse(utf8.decode(bytes));
        if (bodySize) { remaining = bodySize; continue; }
        if (["deliver", "stream_chunk"].includes(frame.frame_type)) throw Error("missing IPC payload");
      } else {
        const body = JSON.parse(utf8.decode(bytes));
        if (frame.frame_type === "deliver") {
          frame.params = body.params;
          frame.data = body.data;
        } else if (["receipt", "stream_chunk"].includes(frame.frame_type)) {
          frame.data = body;
        } else throw Error("unexpected IPC payload");
      }
      yield frame;
      remaining = 4;
      versionRead = false;
      bodySize = frame = undefined;
    }
  }
  if (parts.length || versionRead) throw Error("truncated IPC frame");
}

class DomainRequestError extends Error {
  constructor(status, data = null, messageId = null) {
    super(status);
    this.status = status;
    this.data = data;
    this.message_id = messageId;
  }
}

class DomainExecutionFailed extends Error {
  constructor(payload) {
    super(JSON.stringify(payload));
    this.payload = payload;
  }
}

function handlerException(error) {
  let reason;
  try {
    reason = String(error?.message || error);
  } catch {
    reason = "could not format exception";
  }
  return { error: "handler_exception", reason };
}

class FileNamespace {
  constructor(root, submit, prefix = "vfs://") {
    this.root = path.resolve(root);
    this._submit = submit;
    this.prefix = prefix;
    this.cache = new Map();
    this.byPhysical = new Map();
  }
  matches(p) {
    return typeof p === "string" && p.startsWith(this.prefix);
  }
  normalize(p) {
    const raw = String(p).slice(this.prefix.length).replace(/\\/g, "/").replace(/^\/+/, "");
    return raw.split("/").filter((x) => x && x !== "." && x !== "..").join("/") || "unnamed";
  }
  resolve(p, forWrite) {
    const virtual = this.normalize(p);
    let physical = this.cache.get(virtual);
    if (!physical) {
      if (!forWrite) throw Object.assign(new Error("virtual file not found: " + p), { code: "ENOENT" });
      const objectId = crypto.randomUUID().replace(/-/g, "");
      physical = path.join(this.root, objectId);
      fs.mkdirSync(this.root, { recursive: true });
      this.cache.set(virtual, physical);
      this.byPhysical.set(path.resolve(physical), objectId);
      this._submit(virtual, objectId);
    }
    return physical;
  }
  objectId(p) {
    const physical = this.cache.get(this.normalize(p));
    return physical ? this.byPhysical.get(path.resolve(physical)) || null : null;
  }
  objectIdForPath(physical) {
    try {
      return this.byPhysical.get(path.resolve(physical)) || null;
    } catch (_) {
      return null;
    }
  }
}

class AtelierDomain {
  constructor(domain) {
    this.domain = domain;
    this._handlers = new Map();
    this._contracts = [];
    this._pending = new Map();
    this._results = new Map();
    this._streamConsumers = new Map();
    this._streamProducers = new Map();
    // 显式超时后帧已经写进管道：内核仍可能回执，归属必须保留，不能丢掉内核发出的回执。
    this._orphans = new Map();
    this._transportClosed = false;
    this._stats = {
      dropped_orphan_receipts: 0,
      local_backpressure: 0,
      unmatched_receipts: 0,
      malformed_frames: 0,
      unknown_statuses: 0,
      dropped_frames: 0,
    };
    this._events = { receipt: [], log: [], notify: [], observation: [], telemetry: [], domain_event: [] };
    this._seq = 1;
    this._namespace = null;
    this._handles = new WeakMap();
    this._vfsFiles = new Map();
    this._stagingFiles = new Map();
    this._filesRoot = null;
    this._logger = new Logger(this);
    this._closed = false;
    this._input = null;
    this._output = null;
    this._writing = null;
    this._paths = IPC_PATHS;
  }

  // 能力 2：注册处理器
  handler(name, fn, contract) {
    this._handlers.set(name, fn);
    this._contracts.push({ ...contract, name });
    return this;
  }

  // 能力 3：发消息（返回消息 id）
  async send(targets, messageType, params = {}, data = {}, options = {}) {
    return this._submit(targets, messageType, params, data, options.timeout ?? null);
  }

  async _submit(targets, messageType, params, data, timeout, consumer = null, session = null, tracking = {}, abandoned = null) {
    if (this._closed || this._transportClosed) {
      // 端到端已关闭：这条消息不可能交给内核，必须显式拒绝而不是静默丢弃后等超时。
      this._stats.local_backpressure += 1;
      throw new DomainRequestError(
        "local_backpressure",
        { submitted: false, reason: this._closed ? "sdk closed" : "transport closed" },
        null
      );
    }
    const names = typeof targets === "string" ? [targets] : [...new Set(targets)];
    if (!names.length) throw new TypeError("targets required");
    // 超时是调用方的选择，不是 SDK 的策略：不传就一直等内核的初始回执。
    params = this._encodeFiles(params);
    data = this._encodeFiles(data);
    const seq = this._seq++;
    const promise = new Promise((resolve, reject) => {
      this._pending.set(seq, { targets: names, ids: new Map(), resolve, reject, seq, tracking });
    });
    if (consumer) {
      consumer.seq = seq;
      this._streamConsumers.set(seq, consumer);
    }
    try {
      const frame = { frame_type: "send", seq, targets: names, message_type: messageType, params, data };
      if (session) frame.session = session;
      if (consumer) frame.accepts_stream = true;
      const writing = this._write(frame, false, tracking);
      if (writing === false) {
        this._stats.local_backpressure += 1;
        throw new DomainRequestError("local_backpressure", { submitted: false, reason: "transport closed" }, null);
      }
      if (writing instanceof Promise) writing.catch(error => this._pending.get(seq)?.reject(error));
      const ids = await withTimeout(abandoned ? Promise.race([promise, abandoned]) : promise, timeout);
      return typeof targets === "string" ? ids[0] : ids;
    } catch (error) {
      const entry = this._pending.get(seq);
      if (entry && error instanceof DomainRequestError && ["timeout", "invocation_abandoned"].includes(error.status)) {
        if (tracking.seq !== undefined) this._rememberOrphan(seq, entry);
        else error.data = { submitted: false };
      }
      throw error;
    } finally {
      this._pending.delete(seq);
    }
  }

  _rememberOrphan(seq, entry) {
    for (const messageId of entry.ids.values()) {
      const result = this._results.get(messageId);
      if (result) {
        result.orphan = true;
        if (result.terminal && !result.waiters) this._results.delete(messageId);
      }
    }
    if (entry.ids.size < entry.targets.length) {
      this._orphans.set(seq, { targets: entry.targets, ids: entry.ids });
    }
  }

  // 能力 4：请求（send + 等终态 + forget）
  async request(target, messageType, params = {}, data = {}, options = {}) {
    const { timeout = null, session = null, onChunk, signal } = options;
    if (typeof target !== "string") throw new TypeError("expected one target");
    if (onChunk !== undefined && typeof onChunk !== "function") {
      throw new TypeError("expected an onChunk callback");
    }
    const consumer = onChunk === undefined ? null : { onChunk };
    const interaction = Boolean(consumer || (session && session.operation !== "close"));
    const tracking = {};
    let reject;
    const failed = signal || consumer ? new Promise((_, fail) => { reject = fail; }) : null;
    if (consumer) consumer.reject = reject;
    failed?.catch(() => {});
    const abort = () => reject(new DomainRequestError("invocation_abandoned", { submitted: tracking.seq !== undefined }));
    if (signal?.aborted) throw new DomainRequestError("invocation_abandoned", { submitted: false });
    signal?.addEventListener("abort", abort, { once: true });
    let messageId;
    try {
      messageId = await this._submit(target, messageType, params, data, timeout, consumer, session, tracking, failed);
      return await this._waitResult(messageId, timeout, failed, tracking);
    } finally {
      signal?.removeEventListener("abort", abort);
      if (consumer) this._streamConsumers.delete(consumer.seq);
      if (interaction && tracking.seq !== undefined && !tracking.terminal && !consumer?.terminal) {
        this._write({ frame_type: "cancel_invocation", seq: tracking.seq });
      }
      if (messageId !== undefined) this.forgetResult(messageId);
    }
  }

  async openSession(target, messageType, params = {}, data = {}, options = {}) {
    return this.request(target, messageType, params, data, { ...options, session: { operation: "open" } });
  }

  async closeSession(target, sessionId) {
    return this.request(target, "SessionClose", {}, {}, { session: { operation: "close", session_id: sessionId } });
  }

  async emitStream(messageId, data) {
    const producer = this._streamProducers.get(messageId);
    if (!producer) throw new TypeError("message has no active result stream");
    const emission = producer.previous.then(async () => {
      const index = producer.index;
      if (producer.cancellation.signal.aborted) throw new DomainExecutionFailed(producer.cancellation.signal.reason);
      if (this._transportClosed) {
        throw new DomainRequestError("transport_closed", { submitted: true }, messageId);
      }
      const acknowledged = new Promise((resolve, reject) => { producer.credit = { resolve, reject }; });
      try {
        const writing = this._write({ frame_type: "stream_chunk", message_id: messageId, index, data: this._encodeFiles(data) });
        if (!writing) {
          throw new DomainRequestError("transport_closed", { submitted: true }, messageId);
        }
        await Promise.all([writing, acknowledged]);
        producer.index++;
      } finally {
        producer.credit = null;
      }
    });
    producer.previous = emission;
    return emission;
  }

  // 能力 5：等待 / 遗忘
  async waitResult(messageId, options = {}) {
    return this._waitResult(messageId, options.timeout ?? null);
  }

  async _waitResult(messageId, timeout, streamFailure = null, tracking = null) {
    const entry = this._results.get(messageId);
    if (!entry) {
      throw new DomainRequestError("unknown_message", { message_id: messageId }, messageId);
    }
    entry.waiters++;
    try {
      const result = streamFailure ? Promise.race([entry.promise, streamFailure]) : entry.promise;
      const receipt = await withTimeout(result, timeout);
      entry.observed = true;
      if (tracking) tracking.terminal = true;
      if (receipt.status !== "completed") {
        throw new DomainRequestError(receipt.status, receipt.data, messageId);
      }
      return receipt;
    } finally {
      entry.waiters--;
      if ((entry.observed || (entry.orphan && entry.terminal)) && !entry.waiters) this._results.delete(messageId);
    }
  }

  async waitResults(messageIds, options = {}) {
    return Promise.allSettled(messageIds.map((id) => this.waitResult(id, options)));
  }

  forgetResult(messageId) {
    const entry = this._results.get(messageId);
    if (entry?.waiters) throw new DomainRequestError("result_in_use", null, messageId);
    return this._results.delete(messageId);
  }

  // 本地队列与丢回执的可观测性：这些计数只描述 SDK 自己的内存，不代表内核状态。
  stats() {
    return {
      pending: this._pending.size,
      results: this._results.size,
      orphans: this._orphans.size,
      dropped_orphan_receipts: this._stats.dropped_orphan_receipts,
      local_backpressure: this._stats.local_backpressure,
      unmatched_receipts: this._stats.unmatched_receipts,
      malformed_frames: this._stats.malformed_frames,
      unknown_statuses: this._stats.unknown_statuses,
      dropped_frames: this._stats.dropped_frames,
      transport_closed: this._transportClosed,
    };
  }

  // 能力 6：上报回执
  reportReceipt(messageId, target, status, data = {}) {
    this._reportReceipt(messageId, target, status, data);
  }

  _reportReceipt(messageId, target, status, data = {}, handlerResult = false) {
    this._write({ frame_type: "receipt", message_id: messageId, target, status, data }, handlerResult);
  }

  // 能力 8：本域存储
  async _storage(messageType, params, data = {}) {
    return (await this.request("kernel.storage", messageType, params, data)).data;
  }
  async storageInsert(recordId, category, data, upsert = true, options = {}) {
    return this._storageWrite("StorageInsert", { record_id: recordId, category, upsert }, data, options);
  }
  async storageUpdate(recordId, data, patch = true, options = {}) {
    return this._storageWrite("StorageUpdate", { record_id: recordId, patch }, data, options);
  }
  async _storageWrite(messageType, params, data, options) {
    if (options.expected_revision !== undefined) params.expected_revision = options.expected_revision;
    return this._storage(messageType, params, data);
  }
  async storageAssociationQuery(groupId) {
    const params = groupId === undefined ? {} : { group_id: groupId };
    return this._storage("StorageAssociationQuery", params);
  }
  async storageDelete(recordId, category) {
    const params = {};
    if (recordId !== undefined) params.record_id = recordId;
    if (category !== undefined) params.category = category;
    return this._storage("StorageDelete", params);
  }
  async storageQuery(options = {}) {
    const params = options.aggregate === undefined ? { limit: 500 } : {};
    for (const key of ["domain", "record_id", "category", "filter", "limit", "page", "order_by", "cursor", "aggregate"]) {
      if (options[key] !== undefined) params[key] = options[key];
    }
    return this._storage("StorageQuery", params);
  }

  // 能力 9：查询
  async _query(target, messageType, params) {
    return (await this.request(target, messageType, params)).data;
  }
  async queryLogs(params = {}) {
    return this._query("kernel.logger", "QueryLogs", params);
  }
  async queryHandlers(params = {}) {
    return this._query("kernel.registry", "QueryHandlers", params);
  }
  async queryRuntime(params = {}) {
    return this._query("kernel.runtime", "QueryRuntime", params);
  }
  async queryObserver(params = {}) {
    return this._query("kernel.observer", "QueryObserver", params);
  }
  async queryProgress() {
    return this._query("kernel.logger", "QueryProgress", {});
  }

  // 能力 10：监督
  async _supervisor(action, params) {
    return (await this.request("kernel.supervisor", action, params)).data;
  }
  async supervisorStart(domain, spec) {
    const params = { domain };
    if (spec !== undefined) params.spec = spec;
    return this._supervisor("StartDomain", params);
  }
  async supervisorStop(domain) {
    return this._supervisor("StopDomain", { domain });
  }
  async supervisorRestart(domain) {
    return this._supervisor("RestartDomain", { domain });
  }
  async supervisorUpdate(domain, spec, probeHandler) {
    const params = { domain };
    if (spec !== undefined) params.spec = spec;
    if (probeHandler !== undefined) params.probe_handler = probeHandler;
    return this._supervisor("UpdateDomain", params);
  }

  // 能力 11：订阅
  async _subscribe(kind, topic, enabled) {
    return (await this.request(`kernel.${kind}`, (enabled ? "Subscribe" : "Unsubscribe") + topic, {})).data;
  }
  async subscribeLogs() { return this._subscribe("logger", "Logs", true); }
  async unsubscribeLogs() { return this._subscribe("logger", "Logs", false); }
  async subscribeTelemetry() { return this._subscribe("telemetry", "Telemetry", true); }
  async unsubscribeTelemetry() { return this._subscribe("telemetry", "Telemetry", false); }
  async subscribeNotify() { return this._subscribe("notify", "Notify", true); }
  async unsubscribeNotify() { return this._subscribe("notify", "Notify", false); }
  async subscribeObserver() { return this._subscribe("observer", "Observer", true); }
  async unsubscribeObserver() { return this._subscribe("observer", "Observer", false); }
  async subscribeDomainEvents() { return this._subscribe("events", "DomainEvents", true); }
  async unsubscribeDomainEvents() { return this._subscribe("events", "DomainEvents", false); }

  // 能力 12：通知
  async notify(level, message, title = "", details = {}) {
    return (await this.request("kernel.notify", title || "Notification", { severity: level, level }, { title, message, details })).data;
  }

  // ── 能力 13：C4 文件对象（逻辑路径寻址；object_id 只在核心里） ──────────
  _vpath(p) {
    return typeof p === "string" && p.startsWith("vfs://")
      ? p.slice("vfs://".length).replace(/^\/+/, "")
      : null;
  }

  _stagingDir() {
    const filesRoot = this._filesRoot || process.env.ATELIER_FILES_ROOT;
    if (!filesRoot) throw new Error("C4: ATELIER_FILES_ROOT 未设置，无法定位暂存目录");
    const absolute = path.resolve(filesRoot);
    const owner = path.basename(absolute);
    const dir = path.join(path.dirname(absolute), ".staging", owner);
    fs.mkdirSync(dir, { recursive: true });
    return dir;
  }

  _newStaging() {
    return path.join(this._stagingDir(), `${crypto.randomUUID()}.part`);
  }

  async _adopt(virtualPath, staging) {
    try {
      const meta = (await this.request("kernel.storage", "StorageObjectPut", {
        virtual_path: virtualPath,
        staging_path: staging,
      })).data;
      this._stagingFiles.delete(virtualPath);
      this._vfsFiles.set(virtualPath, meta);
      return meta;
    } catch (error) {
      this._stagingFiles.set(virtualPath, staging);
      throw error;
    }
  }

  _sendAdopt(virtualPath, staging) {
    this._stagingFiles.set(virtualPath, staging);
    this._write({
      frame_type: "send",
      seq: this._seq++,
      targets: ["kernel.storage"],
      message_type: "StorageObjectPut",
      params: { virtual_path: virtualPath, staging_path: staging },
      data: {},
    });
  }

  async _resolveRead(virtualPath) {
    let meta = this._vfsFiles.get(virtualPath);
    if (!meta) {
      meta = (await this.request("kernel.storage", "StorageObjectGet", { virtual_path: virtualPath })).data;
      this._vfsFiles.set(virtualPath, meta);
    }
    return meta;
  }

  _resolveReadSync(virtualPath) {
    const meta = this._vfsFiles.get(virtualPath);
    if (!meta) throw new Error(`vfs 同步读取需要先 getObject()/listObjects(): ${virtualPath}`);
    return meta;
  }

  _cleanStaleStaging() {
    const dir = this._stagingDir();
    const cutoff = Date.now() - 24 * 3600 * 1000;
    for (const name of fs.readdirSync(dir)) {
      const file = path.join(dir, name);
      try {
        if (fs.statSync(file).mtimeMs < cutoff) fs.rmSync(file, { force: true });
      } catch (_) {
        /* 清理失败不影响主流程 */
      }
    }
  }

  enableFileInterception(root) {
    this._filesRoot = root || process.env.ATELIER_FILES_ROOT || ".";
    this._cleanStaleStaging();
    this._patchFs();
    const sdk = this;
    globalThis.__atelierVfs = {
      matches: (p) => sdk._vpath(p) !== null,
      vpath: (p) => sdk._vpath(p),
      resolve: (p, forWrite) => {
        const vp = sdk._vpath(p);
        if (!vp) return p;
        if (!forWrite) return sdk._resolveReadSync(vp).physical_path;
        let staging = sdk._stagingFiles.get(vp);
        if (!staging || !fs.existsSync(staging)) {
          staging = sdk._newStaging();
          sdk._stagingFiles.set(vp, staging);
        }
        return staging;
      },
      commit: (p) => {
        const vp = sdk._vpath(p);
        const staging = vp && sdk._stagingFiles.get(vp);
        if (staging) sdk._sendAdopt(vp, staging);
        return vp;
      },
      remove: (p) => {
        const vp = sdk._vpath(p);
        if (!vp) return null;
        sdk._write({
          frame_type: "send",
          seq: sdk._seq++,
          targets: ["kernel.storage"],
          message_type: "StorageObjectDelete",
          params: { virtual_path: vp },
          data: {},
        });
        sdk._vfsFiles.delete(vp);
        return vp;
      },
    };
    return this;
  }

  _patchFs() {
    const sdk = this;
    const vpath = (p) => sdk._vpath(p);
    const isWriteMode = (flags) => typeof flags === "string" && /[wax]/.test(flags) && !flags.includes("+");

    for (const name of ["writeFile", "appendFile"]) {
      const original = fs.promises[name];
      if (typeof original === "function") {
        fs.promises[name] = async (p, ...rest) => {
          const vp = vpath(p);
          if (!vp) return original.call(fs.promises, p, ...rest);
          const staging = sdk._newStaging();
          await original.call(fs.promises, staging, ...rest);
          return sdk._adopt(vp, staging);
        };
      }
      const syncOriginal = fs[name + "Sync"];
      if (typeof syncOriginal === "function") {
        fs[name + "Sync"] = (p, ...rest) => {
          const vp = vpath(p);
          if (!vp) return syncOriginal.call(fs, p, ...rest);
          const staging = sdk._newStaging();
          const result = syncOriginal.call(fs, staging, ...rest);
          sdk._sendAdopt(vp, staging);
          return result;
        };
      }
    }

    for (const name of ["readFile", "stat", "access"]) {
      const original = fs.promises[name];
      if (typeof original === "function") {
        fs.promises[name] = async (p, ...rest) => {
          const vp = vpath(p);
          if (!vp) return original.call(fs.promises, p, ...rest);
          const meta = await sdk._resolveRead(vp);
          return original.call(fs.promises, meta.physical_path, ...rest);
        };
      }
      const syncOriginal = fs[name + "Sync"];
      if (typeof syncOriginal === "function") {
        fs[name + "Sync"] = (p, ...rest) => {
          const vp = vpath(p);
          if (!vp) return syncOriginal.call(fs, p, ...rest);
          return syncOriginal.call(fs, sdk._resolveReadSync(vp).physical_path, ...rest);
        };
      }
    }

    for (const name of ["unlink", "rm"]) {
      const original = fs.promises[name];
      if (typeof original === "function") {
        fs.promises[name] = async (p, ...rest) => {
          const vp = vpath(p);
          if (!vp) return original.call(fs.promises, p, ...rest);
          return sdk.deleteObject(vp);
        };
      }
      const syncOriginal = fs[name + "Sync"];
      if (typeof syncOriginal === "function") {
        fs[name + "Sync"] = (p, ...rest) => {
          const vp = vpath(p);
          if (!vp) return syncOriginal.call(fs, p, ...rest);
          sdk._write({
            frame_type: "send",
            seq: sdk._seq++,
            targets: ["kernel.storage"],
            message_type: "StorageObjectDelete",
            params: { virtual_path: vp },
            data: {},
          });
          sdk._vfsFiles.delete(vp);
          return undefined;
        };
      }
    }

    const originalPromiseOpen = fs.promises.open;
    fs.promises.open = async (p, flags, ...rest) => {
      const vp = vpath(p);
      if (!vp) return originalPromiseOpen.call(fs.promises, p, flags, ...rest);
      if (isWriteMode(flags)) {
        const staging = sdk._newStaging();
        const handle = await originalPromiseOpen.call(fs.promises, staging, flags, ...rest);
        const originalClose = handle.close.bind(handle);
        handle.close = async () => {
          await originalClose();
          await sdk._adopt(vp, staging);
        };
        handle.virtual_path = vp;
        handle.owner = sdk.domain;
        return handle;
      }
      const meta = await sdk._resolveRead(vp);
      const handle = await originalPromiseOpen.call(fs.promises, meta.physical_path, flags, ...rest);
      handle.virtual_path = vp;
      handle.owner = meta.owner;
      handle.file_meta = meta;
      return handle;
    };

    const originalCreateWriteStream = fs.createWriteStream;
    fs.createWriteStream = (p, options) => {
      const vp = vpath(p);
      if (!vp) return originalCreateWriteStream.call(fs, p, options);
      const staging = sdk._newStaging();
      const stream = originalCreateWriteStream.call(fs, staging, options);
      stream.on("close", () => {
        sdk._adopt(vp, staging).catch((error) => sdk._logger.error(`vfs 归档失败 ${vp}: ${error.message}`));
      });
      return stream;
    };
  }

  async putObject(virtualPath) {
    const staging = this._stagingFiles.get(virtualPath);
    if (!staging) return this.getObject(virtualPath);
    return this._adopt(virtualPath, staging);
  }

  async getObject(virtualPath, owner) {
    const params = { virtual_path: virtualPath };
    if (owner) params.owner = owner;
    const meta = (await this.request("kernel.storage", "StorageObjectGet", params)).data;
    if (!owner) this._vfsFiles.set(virtualPath, meta);
    return meta;
  }

  async deleteObject(virtualPath, owner) {
    const params = { virtual_path: virtualPath };
    if (owner) params.owner = owner;
    const result = (await this.request("kernel.storage", "StorageObjectDelete", params)).data;
    this._vfsFiles.delete(virtualPath);
    const staging = this._stagingFiles.get(virtualPath);
    this._stagingFiles.delete(virtualPath);
    if (staging) fs.rm(staging, { force: true }, () => {});
    return result;
  }

  async listObjects(owner) {
    const data = (await this.request("kernel.storage", "StorageObjectList", owner ? { owner } : {})).data;
    if (!owner) for (const item of data.objects || []) this._vfsFiles.set(item.virtual_path, item);
    return data;
  }
  _encodeFiles(value) {
    if (value && typeof value === "object" && (typeof value.read === "function" || typeof value.close === "function") && typeof value.virtual_path === "string" && typeof value.owner === "string") {
      return { __atelier_file__: { owner: value.owner, virtual_path: value.virtual_path } };
    }
    if (Array.isArray(value)) return value.map((item) => this._encodeFiles(item));
    if (value && typeof value === "object" && value.constructor === Object) {
      return Object.fromEntries(Object.entries(value).map(([key, item]) => [key, this._encodeFiles(item)]));
    }
    return value;
  }

  async _decodeFiles(value) {
    if (Array.isArray(value)) {
      const out = [];
      for (const item of value) out.push(await this._decodeFiles(item));
      return out;
    }
    if (value && typeof value === "object" && value.constructor === Object) {
      const keys = Object.keys(value);
      const ref = value.__atelier_file__;
      if (keys.length === 1 && ref && typeof ref === "object") {
        let meta;
        try {
          meta = await this.getObject(ref.virtual_path, ref.owner);
        } catch (error) {
          if (!(error instanceof DomainRequestError)) throw error;
          throw new DomainExecutionFailed({ error: "handler_exception", reason: error.status, cause: error.data });
        }
        const handle = await fs.promises.open(meta.physical_path, "r+");
        handle.virtual_path = ref.virtual_path;
        handle.owner = ref.owner || meta.owner;
        handle.file_meta = meta;
        return handle;
      }
      const entries = [];
      for (const [key, item] of Object.entries(value)) {
        entries.push([key, await this._decodeFiles(item)]);
      }
      return Object.fromEntries(entries);
    }
    return value;
  }

  // 能力 14：日志
  get logger() {
    return this._logger;
  }

  // 能力 15：端口
  get bindings() {
    try {
      return JSON.parse(process.env.ATELIER_PORT_BINDINGS || "{}");
    } catch (_) {
      return {};
    }
  }

  // 能力 7：事件
  on(kind, fn) {
    this._events[kind].push(fn);
    return this;
  }
  onReceipt(fn) { return this.on("receipt", fn); }
  onLog(fn) { return this.on("log", fn); }
  onNotify(fn) { return this.on("notify", fn); }
  onObservation(fn) { return this.on("observation", fn); }
  onDomainEvent(fn) { return this.on("domain_event", fn); }
  onReadyResult(fn) {
    (this._events.ready_result ??= []).push(fn);
    return this;
  }
  onTelemetry(fn) { return this.on("telemetry", fn); }
  _emit(kind, payload) {
    for (const fn of this._events[kind]) {
      try {
        const result = fn(payload);
        if (kind === "domain_event" || kind === "ready_result") Promise.resolve(result).catch(() => {});
      } catch (_) {}
    }
  }

  // 能力 1：生命周期
  async runAsync({ onStart, onClose, storageAssociations } = {}) {
    if (!this._paths) throw new Error("IPC endpoints are not configured (ATELIER_IPC_IN / ATELIER_IPC_OUT)");
    this._streams = openStreams(this._paths);
    this._input = this._streams.input;
    this._setOutput(this._streams.output);
    this._readLoop();
    try {
      await this.request("kernel.registry", "RegisterHandlers", { handlers: this._contracts });
    } catch (error) {
      const details = error instanceof DomainRequestError ? JSON.stringify(error.data) : String(error);
      await this._reportStartupError('handler registration: ' + details);
      this.shutdown();
      throw error;
    }
    if (onStart) {
      try {
        await onStart();
      } catch (error) {
        await this._reportStartupError(String(error && error.message || error));
        throw error;
      }
    }
    const ready = { frame_type: "ready" };
    if (storageAssociations !== undefined) ready.storage_associations = storageAssociations;
    this._write(ready);
    this._done = new Promise((resolve) => { this._finish = resolve; });
    await this._done;
    if (onClose) await onClose();
  }
  async _reportStartupError(error) {
    // The caller can exit immediately after a failed start. Flush both sections.
    if (this._transportClosed || this._output.destroyed) return;
    await new Promise(resolve => {
      const writing = this._write({ frame_type: "ready", error }, false, null, resolve);
      if (writing instanceof Promise) writing.then(ok => { if (!ok) resolve(); }, resolve);
    });
  }
  run(options) {
    return this.runAsync(options);
  }
  shutdown() {
    this._closed = true;
    this._onTransportClosed("sdk closed");
    if (this._finish) this._finish();
    if (this._streams?.input) this._streams.input.destroy();
    if (this._streams?.output) this._streams.output.destroy();
  }

  _causalContext() {
    const current = handlerScope.getStore();
    if (!current || current.scope.domain !== this) return { root: true };
    const { scope, period } = current;
    if (!scope.active) return { message_id: scope.messageId, expired: true };
    return { message_id: scope.messageId, ...(period?.active ? { period_instance: period.id } : {}) };
  }

  _scopeEvent(event, scope, fields = {}) {
    try {
      this._write({ frame_type: "log", record: {}, context: { event, message_id: scope.messageId, ...fields } });
    } catch {
      this._stats.dropped_frames += 1;
    }
  }

  /** Capture the current handler context for a separately scheduled callback. */
  captureContext() {
    const current = handlerScope.getStore();
    if (!current || !current.scope.active || current.scope.domain !== this) throw new Error("no active handler scope");
    return (callback) => handlerScope.run(current, callback);
  }

  /** Observe one directly nested handler period. */
  async period(name, callback) {
    const current = handlerScope.getStore();
    if (!current || !current.scope.active || current.scope.domain !== this || current.period) {
      throw new Error("period requires an active handler and cannot be nested");
    }
    if (typeof name !== "string" || !/^[A-Za-z0-9_-]+$/.test(name)) throw new TypeError("invalid period name");
    const { scope } = current;
    const period = { id: ++scope.nextPeriod, active: true };
    return handlerScope.run({ scope, period }, async () => {
      this._scopeEvent("period_start", scope, { period_instance: period.id, name });
      let status = "failed";
      try {
        const value = await callback();
        status = "completed";
        return value;
      } catch (error) {
        if (error?.name === "AbortError" || (scope.signal?.aborted && error === scope.signal.reason)) {
          status = "cancelled";
        }
        throw error;
      } finally {
        period.active = false;
        this._scopeEvent("period_finish", scope, { period_instance: period.id, status });
      }
    });
  }

  _setOutput(output) {
    this._output = output;
    output.once("error", error => this._onTransportClosed(error.message));
    output.once("close", () => this._onTransportClosed("write stream closed"));
  }

  _write(frame, handlerResult = false, tracking = null, flushed = undefined) {
    if (this._closed || this._transportClosed || !this._output) {
      this._stats.dropped_frames += 1;
      return false;
    }
    if (frame.frame_type === "send") frame = { ...frame, context: this._causalContext() };
    // A timed-out send waiting its turn releases its body with the pending entry.
    const deferred = tracking && this._writing ? frame.seq : undefined;
    if (deferred !== undefined) {
      this._pending.get(deferred).frame = frame;
      frame = null;
    }
    // Synchronous callers can mutate their values as soon as we return. Keep
    // the encoded sections, not the caller's objects, while a prior write drains.
    let snapshot;
    if (!tracking) {
      try {
        snapshot = encodeFrame(frame);
      } catch (error) {
        if (!handlerResult) throw error;
        snapshot = encodeFrame({ ...frame, status: "execution_failed", data: handlerException(error) });
      }
      frame = null;
    }
    const write = () => {
      if (this._transportClosed) return false;
      if (deferred !== undefined) {
        const entry = this._pending.get(deferred);
        if (!entry) return false;
        frame = entry.frame;
        delete entry.frame;
      }
      const parts = snapshot ?? encodeFrame(frame);
      if (tracking) tracking.seq = frame.seq;
      if (!parts[parts.length - 1].length) parts.pop();
      let i = 0;
      const flush = () => {
        if (this._transportClosed) return false;
        while (i < parts.length) {
          const part = parts[i++];
          // false means accepted. Resume at the next section, never replay this one.
          if (this._output.write(part, i === parts.length ? flushed : undefined) === false) {
            return new Promise(resolve => {
              this._resumeWrite = resolve;
              this._output.once("drain", resolve);
            }).then(() => {
              this._resumeWrite = null;
              return flush();
            });
          }
        }
        return true;
      };
      return flush();
    };
    // Serialize writes through the final drain. Tracked sends defer encoding until their turn.
    const result = this._writing ? this._writing.then(write) : write();
    if (result instanceof Promise) {
      const done = () => { if (this._writing === tail) this._writing = null; };
      const tail = result.then(done, done);
      this._writing = tail;
    }
    return result;
  }

  async _readLoop() {
    try {
      for await (const frame of readFrames(this._input)) this._handle(frame);
      this._onTransportClosed("read stream closed");
    } catch (error) {
      this._stats.malformed_frames += 1;
      this._onTransportClosed(String(error?.message || error));
    }
  }

  // transport_closed 结束本地等待，不证明内核已提交权威终态，也不证明远端没有副作用。
  // 见 SDK_CONTRACT.md 的 Local Transport Safeguards。
  _onTransportClosed(reason) {
    if (this._transportClosed) return;
    this._transportClosed = true;
    const error = new DomainRequestError("transport_closed", { submitted: true, reason }, null);
    if (this._resumeWrite) {
      this._output.off("drain", this._resumeWrite);
      this._resumeWrite();
    }
    for (const entry of this._pending.values()) {
      if (entry.tracking.seq !== undefined) entry.reject(error);
      else {
        this._stats.local_backpressure += 1;
        entry.reject(new DomainRequestError("local_backpressure", { submitted: false, reason }));
      }
    }
    this._pending.clear();
    this._orphans.clear();
    for (const producer of this._streamProducers.values()) producer.credit?.reject(error);
    this._streamProducers.clear();
    for (const [messageId, result] of this._results) {
      if (result.waiters > 0) result.reject?.(error);
      this._results.delete(messageId);
    }
  }

  _handle(frame) {
    if (frame.frame_type === "ready_result") {
      if (this._events.ready_result?.length) this._emit("ready_result", frame);
      else if (frame.association_status === "rejected") {
        console.warn("Storage association declaration rejected:", frame.association_warnings);
      }
      return;
    }
    if (frame.frame_type === "receipt") {
      this._receiveResult(frame);
      this._emit("receipt", frame);
      return;
    }
    if (frame.frame_type === "stream_chunk") {
      const consumer = this._streamConsumers.get(frame.seq);
      if (consumer) {
        this._consumeChunk(consumer, frame).catch(consumer.reject);
      }
      return;
    }
    if (frame.frame_type === "stream_credit") {
      const producer = this._streamProducers.get(frame.message_id);
      if (producer?.index === frame.index) producer.credit?.resolve();
      return;
    }
    if (frame.frame_type === "cancel_invocation") {
      const producer = this._streamProducers.get(frame.message_id);
      if (producer) {
        const details = { error: "stream_cancelled", cause: frame.cause };
        producer.cancellation.abort(details);
        producer.credit?.reject(new DomainExecutionFailed(details));
      }
      return;
    }
    if (frame.frame_type !== "deliver") return;
    const event = SYSTEM_EVENTS.get(frame.message_type);
    if (event && frame.target === event.target) {
      this._emit(event.kind, frame.data || {});
      return;
    }
    this._dispatch(frame).catch(() => {});
  }

  async _consumeChunk(consumer, frame) {
    await consumer.onChunk(frame.data);
    if (this._streamConsumers.get(frame.seq) !== consumer) return;
    if (!await this._write({ frame_type: "stream_credit", message_id: frame.message_id, index: frame.index })) {
      throw new DomainRequestError("transport_closed", { submitted: true }, frame.message_id);
    }
  }

  _receiveResult(frame) {
    const messageId = frame.message_id;
    const target = frame.target;
    const status = frame.status;
    if (typeof messageId !== "string") return;
    const nonTerminal = status === "sent" || status === "received" || status === "started";
    if (!nonTerminal && !TERMINAL.has(status)) {
      // 内核给出了 SDK 不认识的状态：计入可观测计数，绝不静默当作非终态。
      this._stats.unknown_statuses += 1;
      return;
    }
    // 本地已停止等待的提交同样要认出归属：内核已经发出的回执不能被丢弃。
    const entry = this._pending.get(frame.seq) ?? this._orphans.get(frame.seq);
    let claimed = false;
    if (entry && !entry.ids.has(target) && entry.targets.includes(target)) {
      entry.ids.set(target, messageId);
      let resolve;
      let reject;
      const promise = new Promise((yes, no) => { resolve = yes; reject = no; });
      const result = { target, promise, resolve, reject, waiters: 0, observed: false,
        terminal: false, orphan: this._orphans.has(frame.seq) };
      this._results.set(messageId, result);
      claimed = true;
      if (entry.ids.size === entry.targets.length) {
        entry.resolve?.(entry.targets.map((t) => entry.ids.get(t)));
        this._orphans.delete(frame.seq);
      }
    }
    const result = this._results.get(messageId);
    if (result && result.target === target && !result.terminal && TERMINAL.has(status)) {
      const consumer = this._streamConsumers.get(frame.seq);
      if (consumer) consumer.terminal = true;
      result.terminal = true;
      result.resolve(frame);
      if (result.orphan && !result.waiters) this._results.delete(messageId);
    }
    if (!claimed && !result) {
      // 回执找不到当前连接的待处理归属。
      this._stats.unmatched_receipts += 1;
    }
  }

  async _dispatch(frame) {
    const { message_id: messageId, target } = frame;
    const name = String(target || "").split(".").slice(1).join(".");
    const fn = this._handlers.get(name);
    if (!fn) {
      this.reportReceipt(messageId, target, "target_invalid", { error: "unknown handler" });
      return;
    }
    this.reportReceipt(messageId, target, "received");
    this.reportReceipt(messageId, target, "started");
    if (frame.result_mode === "stream") {
      const cancellation = new AbortController();
      frame.signal = cancellation.signal;
      this._streamProducers.set(messageId, { index: 0, credit: null, previous: Promise.resolve(), cancellation });
    }
    let status = "completed";
    let result;
    try {
      frame.data = await this._decodeFiles(frame.data);
      const scope = { domain: this, messageId, active: true, nextPeriod: 0, signal: frame.signal };
      result = await handlerScope.run({ scope }, async () => {
        this._scopeEvent("handler_enter", scope);
        let outcome = "failed";
        try {
          const value = await fn(frame);
          outcome = "completed";
          return value;
        } catch (error) {
          if (error?.name === "AbortError" || (scope.signal?.aborted && error === scope.signal.reason)) {
            outcome = "cancelled";
          }
          throw error;
        } finally {
          scope.active = false;
          this._scopeEvent("handler_exit", scope, { status: outcome });
        }
      });
    } catch (error) {
      status = "execution_failed";
      result = error instanceof DomainExecutionFailed ? error.payload : handlerException(error);
    } finally {
      this._streamProducers.delete(messageId);
    }
    this._reportReceipt(messageId, target, status, result, true);
  }
}

class Logger {
  constructor(domain) {
    this._domain = domain;
  }
  _log(level, message, fields = {}) {
    // 日志走**专用 log 帧**，不是 `send`：它不分配消息身份、不产生四阶段回执，
    // 由内核直接注入 hub_logs / 活动进度表 / 订阅流。
    const { layer = "DOMAIN", component = this._domain.domain, ...rest } = fields;
    this._domain._write({
      frame_type: "log",
      context: this._domain._causalContext(),
      record: { level, layer, component, message, ...rest },
    });
  }
  debug(message, fields) { this._log("debug", message, fields); }
  info(message, fields) { this._log("info", message, fields); }
  warn(message, fields) { this._log("warn", message, fields); }
  error(message, fields) { this._log("error", message, fields); }
}

function claimIpcPaths() {
  const inPath = process.env.ATELIER_IPC_IN;
  const outPath = process.env.ATELIER_IPC_OUT;
  delete process.env.ATELIER_IPC_IN;
  delete process.env.ATELIER_IPC_OUT;
  delete process.env.ATELIER_IPC_PIPE;
  if (inPath === undefined || outPath === undefined) return null;
  return { inPath, outPath };
}

function openStreams(paths) {
  // 两条单向连接：input 读内核数据（内核→域），output 写内核数据（域→内核）。
  const input = net.createConnection(paths.inPath);
  input.pause();
  const output = net.createConnection(paths.outPath);
  return { input, output, bridge: null };
}

function withTimeout(promise, seconds) {
  if (seconds === null || seconds === undefined) return promise;
  let timer;
  return Promise.race([
    promise,
    new Promise((_, reject) => { timer = setTimeout(() => reject(new DomainRequestError("timeout")), seconds * 1000); }),
  ]).finally(() => clearTimeout(timer));
}

// 与旧 SDK 一致：模块加载时就认领 IPC 端点。
const IPC_PATHS = claimIpcPaths();

module.exports = { AtelierDomain, DomainRequestError, DomainExecutionFailed, FileNamespace, describe: require("./describe.js") };
