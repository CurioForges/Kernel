// Atelier SDK v2 type definitions — single-layer AtelierDomain.
// 15 capabilities: lifecycle / handlers / send / request / wait / receipts / events /
// storage / queries / supervisor / subscribe / notify / C4 objects / logger / ports.

export type Json = Record<string, any>;
export type JsonValue = null | boolean | number | string | JsonValue[] | Json;

export interface StorageSelectors {
  domain?: string; record_id?: string; category?: string; filter?: Json;
}

export type StorageOrder = (
  | { column: "created_at" | "updated_at" }
  | { column: "data" | "params"; key: string; type: "integer" | "string" }
) & { direction?: "asc" | "desc" };

export interface HandlerQuery {
  view?: "directory" | "full";
  scope?: "business" | "builtin" | "all";
  domain?: string;
  target?: string;
  handler?: string;
  message_type?: string;
  include_inactive?: boolean;
}

export interface HandlerAddress {
  target: string;
  domain: string;
  handler: string;
  description: string;
}

export interface BusinessHandlerGeneration {
  instance_id: number;
  status: "spawning" | "active" | "faulted" | "stopped";
}

export interface BusinessHandlerDetails extends HandlerAddress, BusinessHandlerGeneration {
  kind?: "business";
  contract: HandlerContract & { name: string };
}

export interface BuiltinHandlerDetails extends HandlerAddress {
  kind: "builtin";
  contract: {
    name: string;
    purpose: string;
    version: number;
    messages: {
      message_type?: string;
      message_type_mode?: "caller_defined";
      frame_type?: string;
      purpose: string;
      protocol: "domain_message" | "domain_to_kernel_frame" | "kernel_to_domain_event";
      reply: "completed_receipt" | "none";
      params_schema?: Json | boolean;
      data_schema: Json | boolean;
      result_schema: Json | boolean | null;
      example: { params?: JsonValue; data: JsonValue; result?: JsonValue };
      [field: string]: unknown;
    }[];
  };
}

export type HandlerDirectoryEntry = HandlerAddress & {
  version: number;
  message_types: string[];
  caller_defined_message_types?: true;
} & (
  {
    kind: "builtin";
    frame_types?: string[];
    accepts_other_message_types?: true;
  } | ({ kind: "business"; streaming_message_types?: string[]; session_message_types?: string[] } & BusinessHandlerGeneration)
);

export interface HandlerQueryResult<Row = HandlerDirectoryEntry | BusinessHandlerDetails | BuiltinHandlerDetails> {
  count: number;
  routes: string[];
  handlers: Row[];
  description: string | null;
}

export interface MessageReceipt {
  message_id: string;
  target: string;
  status: "sent" | "received" | "started" | "completed" | "execution_failed" | "target_invalid" | "contract_invalid" | "response_contract_invalid";
  data?: JsonValue;
  seq?: number;
  [key: string]: any;
}

export interface Message {
  message_id: string;
  target: string;
  message_type: string;
  source_domain: string;
  params: Json;
  data: JsonValue;
  session?: { session_id: string; opening: boolean };
  result_mode?: "stream";
  signal?: AbortSignal;
}

export interface RequestOptions {
  timeout?: number;
  signal?: AbortSignal;
  onChunk?: (chunk: JsonValue) => void | Promise<void>;
  session?: { operation: "open" } | { operation: "call" | "close"; session_id: string };
}

export type Handler = (msg: Message) => unknown | Promise<unknown>;

export interface HandlerContract {
  purpose: string;
  version: number;
  messages: ((
    | { message_type: string; message_type_mode?: never }
    | { message_type?: never; message_type_mode: "caller_defined" }
  ) & {
    params_schema: Json | boolean;
    data_schema: Json | boolean;
    result_schema: Json | boolean;
    interaction_mode?: "ordinary" | "session";
  } & ({
    result_mode?: "single";
    example: { params: Json; data: unknown; result: unknown };
  } | {
    result_mode: "stream";
    chunk_schema: Json | boolean;
    example: { params: Json; data: unknown; result: unknown; chunk: unknown };
  }))[];
}

/** SDK 不提供任何策略开关：超时与结果寿命由调用方显式决定。 */

export interface TransportStats {
  pending: number;
  results: number;
  orphans: number;
  dropped_orphan_receipts: number;
  local_backpressure: number;
  unmatched_receipts: number;
  malformed_frames: number;
  unknown_statuses: number;
  dropped_frames: number;
  transport_closed: boolean;
}

export declare class DomainRequestError extends Error {
  /** Preserve the status and any result data and message ID. Both optional values default to null. */
  constructor(status: string, data?: Json | null, messageId?: string | null);
  status: string;
  data: Json | null;
  message_id: string | null;
}

export declare class DomainExecutionFailed extends Error {
  /** Attach structured failure data to an error returned by a handler. */
  constructor(payload: Json);
  payload: Json;
}

export declare class FileNamespace {
  /** Create a local path mapping rooted at an absolute directory. The prefix defaults to vfs://. */
  constructor(root: string, submit: (virtualPath: string, objectId: string) => void, prefix?: string);
  root: string;
  prefix: string;
  cache: Map<string, string>;
  byPhysical: Map<string, string>;
  /** Check whether a string starts with this namespace's prefix. */
  matches(path: string): boolean;
  /** Normalize separators and remove empty, dot and parent components. An empty name becomes unnamed. */
  normalize(path: string): string;
  /** Resolve a cached path. A missing read throws ENOENT. A missing write allocates an ID and calls submit. */
  resolve(path: string, forWrite: boolean): string;
  /** Look up the cached object ID for a virtual path, or return null. */
  objectId(path: string): string | null;
  /** Look up the cached object ID for a physical path, or return null. */
  objectIdForPath(physical: string): string | null;
}

export interface Logger {
  /** Write a DEBUG frame with optional fields. Log frames have no message ID or delivery receipt. */
  debug(message: string, fields?: Json): void;
  /** Write an INFO frame. Omitted layer and component default to DOMAIN and the domain ID. */
  info(message: string, fields?: Json): void;
  /** Write a WARN frame. Log frames have no message ID or delivery receipt. */
  warn(message: string, fields?: Json): void;
  /** Write an ERROR frame. Log frames have no message ID or delivery receipt. */
  error(message: string, fields?: Json): void;
}

export interface StorageAssociationMember {
  domain: string;
  record_id: string;
  path: string;
}

export interface StorageAssociationDeclaration {
  group_id: string;
  record_id: string;
  path: string;
}

export interface StorageAssociation {
  group_id: string;
  state: "active" | "suspended";
  revision: string;
  members: (StorageAssociationMember & { authorized: boolean })[];
}

export interface ReadyAssociationResult {
  frame_type: "ready_result";
  association_status: "applied" | "rejected";
  association_warnings: {
    domain: string;
    group_id?: string;
    record_id?: string;
    path?: string;
    reason: string;
    state: string;
    detail?: string;
  }[];
}

export interface StorageAssociationWriteOptions {
  /** Match these group IDs against the revision strings returned by the kernel. A mismatch rejects the write. */
  expected_revision?: Record<string, string>;
}

/** A domain client. Methods implemented as kernel requests resolve with the completed receipt or
 * its data, and reject with DomainRequestError for a failed receipt. Event callbacks are local
 * registrations. Subscribe separately to request a kernel stream.
 */
export declare class AtelierDomain {
  /** Create a domain client. runAsync opens its IPC streams. */
  constructor(domain: string);
  domain: string;

  // 2. handlers
  /** Store a handler and its contract locally and return this client. runAsync submits the contracts before readiness. */
  handler(name: string, fn: Handler, contract: HandlerContract): this;

  // 3/4/5. messages
  /** 字符串目标返回单个消息 ID，数组目标返回有序去重列表。timeout 单位为秒，省略时等待初始回执且无本地截止时间。
   * @throws {DomainRequestError} Transport rejection or local timeout. A timeout after submission leaves delivery uncertain.
   * @throws {TypeError} An empty target list is invalid.
   * @example const id = await domain.send("worker.ping", "ping", {}, {}, { timeout: 5 });
   */
  send(target: string, messageType: string, params?: Json, data?: JsonValue, options?: { timeout?: number }): Promise<string>;
  /** Send to multiple targets and return one ID per distinct target in input order. See the single-target overload for timeout behavior. */
  send(targets: string[], messageType: string, params?: Json, data?: JsonValue, options?: { timeout?: number }): Promise<string[]>;
  /** Submit and return the completed receipt. Consume its data directly under the processor contract.
   * Timeout is in seconds and applies separately
   * to the initial receipt and the terminal receipt. Omit it for no local deadline.
   * Once the initial receipt supplies a message ID, the request releases its result slot
   * on exit, including after a local timeout.
   * @throws {DomainRequestError} A local timeout has status "timeout". A timed-out
   * stream or session interaction requests kernel cancellation. A local timeout
   * does not establish the remote outcome.
   */
  request(target: string, messageType: string, params?: Json, data?: JsonValue, options?: RequestOptions): Promise<MessageReceipt>;
  /** Send one increment from a streaming handler and wait for the caller to consume it. */
  emitStream(messageId: string, data: JsonValue): Promise<void>;
  /** Open a session. The completed receipt data contains session_id and result. */
  openSession(target: string, messageType: string, params?: Json, data?: JsonValue, options?: Omit<RequestOptions, "session">): Promise<MessageReceipt>;
  closeSession(target: string, sessionId: string): Promise<MessageReceipt>;
  /** Wait for a local result. Timeout is in seconds. Omit it for no local deadline.
   * @throws {DomainRequestError} An unknown ID or unsuccessful terminal receipt rejects the wait.
   * A local timeout has status "timeout" and leaves the result available for a later wait.
   */
  waitResult(messageId: string, options?: { timeout?: number }): Promise<MessageReceipt>;
  /** Wait concurrently and return one fulfilled or rejected result per ID in input order. Timeout is in seconds
   * for each wait. Omit it for no local deadline.
   * A fulfilled result contains the completed receipt. A rejected result contains the original wait error.
   * A local timeout does not cancel other waits or remove the timed-out result.
   */
  waitResults(messageIds: string[], options?: { timeout?: number }): Promise<PromiseSettledResult<MessageReceipt>[]>;
  /** Release a local result. Returns false for an untracked ID and throws result_in_use while a waiter holds it. */
  forgetResult(messageId: string): boolean;
  /** 本地传输计数；不代表内核状态。 */
  stats(): TransportStats;

  // 6. receipts
  /** Write a receipt frame with empty data by default. Its return value carries no acknowledgement. */
  reportReceipt(messageId: string, target: string, status: string, data?: JsonValue): void;

  // 7. events
  /** Append a local event callback and return this client. Dispatch ignores synchronous exceptions from callbacks. */
  on(kind: "log" | "notify" | "observation" | "telemetry" | "receipt", fn: (payload: Json) => void): this;
  on(kind: "domain_event", fn: (payload: Json) => void | Promise<void>): this;
  /** Observe incoming delivery receipts locally. Use waitResult for the outcome of a particular message. */
  onReceipt(fn: (frame: MessageReceipt) => void): this;
  /** Register a local live-log and progress callback. Use subscribeLogs to start the stream. */
  onLog(fn: (payload: Json) => void): this;
  /** Register a local notification callback. Use subscribeNotify to start the stream. */
  onNotify(fn: (payload: Json) => void): this;
  /** Register a local observation callback. Register it before subscribeObserver to receive the initial state snapshot. */
  onObservation(fn: (payload: Json) => void): this;
  /** Register before subscribing to receive the snapshot. Async callbacks can overlap. */
  onDomainEvent(fn: (payload: Json) => void | Promise<void>): this;
  /** Receive the local Ready association result without blocking application startup. */
  onReadyResult(fn: (result: ReadyAssociationResult) => void | Promise<void>): this;
  /** Register a local telemetry callback. Use subscribeTelemetry to start the stream. */
  onTelemetry(fn: (payload: Json) => void): this;

  // 8. storage
  /** Insert in the calling domain's store. upsert defaults to true, allowing replacement for an existing ID.
   * With upsert=false, an existing ID written by another message rejects the call. Returns the record ID
   * and insertion, upsert or replay status. Supplied association options are forwarded.
   */
  storageInsert(recordId: string, category: string, data: Json, upsert?: boolean, options?: StorageAssociationWriteOptions): Promise<Json>;
  /** Recursively patch the record's data by default, or replace it with patch=false.
   * Returns updated_count and, when updated, the resulting data. Association conflicts reject the write.
   */
  storageUpdate(recordId: string, data: Json, patch?: boolean, options?: StorageAssociationWriteOptions): Promise<Json>;
  /** Discover all groups and their member bindings. */
  storageAssociationQuery(groupId?: undefined): Promise<{ groups: StorageAssociation[] }>;
  /** Read one group's state, revision and member bindings. An unknown group rejects with association_not_found in the error data. */
  storageAssociationQuery(groupId: string): Promise<StorageAssociation>;
  /** Delete from the calling domain's store and return deleted_count. recordId takes precedence over
   * category. Supply at least one selector. A match protected by an association rejects the whole delete.
   */
  storageDelete(recordId?: string, category?: string): Promise<Json>;
  /** Count all matches in one read and return { domain, count }. Aggregate mode does not add a default
   * limit. Omit limit, page, order_by and cursor. Conflicting options reject with invalid_storage_query in the error data.
   * @example const { count } = await domain.storageQuery({ category: "jobs", aggregate: "count" });
   */
  storageQuery(options: StorageSelectors & { aggregate: "count" }): Promise<{ domain: string; count: number }>;
  /** Check for any match and return { domain, exists }. Aggregate mode does not add a default
   * limit. Omit limit, page, order_by and cursor. Conflicting options reject with invalid_storage_query in the error data.
   */
  storageQuery(options: StorageSelectors & { aggregate: "exists" }): Promise<{ domain: string; exists: boolean }>;
  /** Read records from the calling domain by default. Non-aggregate queries default to limit=500
   * and return { domain, count, items }, where count is the number of returned items. With page=true,
   * the result also includes has_more and next_cursor. Forward next_cursor unchanged to fetch the
   * next page. Invalid options or cursors reject with invalid_storage_query in the error data.
   */
  storageQuery(options?: StorageSelectors & {
    limit?: number;
    page?: boolean; order_by?: StorageOrder; cursor?: string | null;
  }): Promise<Json>;

  // 9. queries
  /** Read persisted logs newest-first. The kernel defaults to 200 rows. Continue with before_id
   * set to next_before_id when has_more is true. Returns logs, total and the paging fields.
   */
  queryLogs(params?: Json): Promise<Json>;
  /** Capture the active scope for an independently scheduled callback. */
  captureContext(): <T>(callback: () => T) => T;
  /** Observe one direct period inside a running handler. */
  period<T>(name: string, callback: () => T | Promise<T>): Promise<T>;
  /** Read full business handler contracts by default. Optional selectors narrow the shared catalog. */
  queryHandlers(params?: HandlerQuery & { view?: "full"; scope?: "business" }): Promise<HandlerQueryResult<BusinessHandlerDetails>>;
  /** Read summarized handler rows, including literal message types and any applicable frame types. */
  queryHandlers(params: HandlerQuery & { view: "directory" }): Promise<HandlerQueryResult<HandlerDirectoryEntry>>;
  /** Read full built-in handler contracts, including request, event and reply declarations. */
  queryHandlers(params: HandlerQuery & { view?: "full"; scope: "builtin" }): Promise<HandlerQueryResult<BuiltinHandlerDetails>>;
  /** Read the requested catalog view and scope. Returns count, routes, handlers and a description. */
  queryHandlers(params: HandlerQuery): Promise<HandlerQueryResult>;
  /** Read topology, process state and runtime counts. Supply domain or domain_id to select a domain. */
  queryRuntime(params?: Json): Promise<Json>;
  /** Read recent observations as { count, events }. The kernel defaults to 100 events and caps the limit at 1000. */
  queryObserver(params?: Json): Promise<Json>;
  /** Read currently active progress records as { progress, count }. */
  queryProgress(): Promise<Json>;

  // 10. supervisor
  /** Start a process with the supplied specification, or use its saved specification when omitted.
   * Returns the process ID and started status. Spec-bearing starts on persistent hosts report assembly_status pending.
   */
  supervisorStart(domain: string, spec?: Json): Promise<Json>;
  /** Stop the managed process and retain its spec. Returns was_running to distinguish a completed stop from no running process. */
  supervisorStop(domain: string): Promise<Json>;
  /** Respawn the process with its saved spec. Returns the new process ID and restarted status or rejects on failure. */
  supervisorRestart(domain: string): Promise<Json>;
  /** Update using the supplied spec, which must include domain_id and command. The domain argument
   * supplies the effective identity. When spec is omitted, the kernel uses the saved spec.
   * probeHandler is forwarded as probe_handler
   * for compatibility and ignored by the kernel.
   * A persistent update finishes after its candidate is ready and committed, with a kernel readiness deadline
   * of 5000 ms. Changing an active public port binding rejects the update. Success returns
   * status, new_pid, old_pid and instance_id, with association_warnings when present. A stopped
   * domain can return started. Candidate failure rejects the call and preserves the active process.
   * @example await domain.supervisorUpdate("worker");
   */
  supervisorUpdate(domain: string, spec?: Json, probeHandler?: string): Promise<Json>;

  // 11. subscribe
  /** Enable live logs and progress using the kernel's default filters. Returns subscribed status. */
  subscribeLogs(): Promise<Json>;
  /** Stop live logs and progress. Local onLog callbacks remain registered. */
  unsubscribeLogs(): Promise<Json>;
  /** Enable live telemetry for this domain. Returns subscribed status. */
  subscribeTelemetry(): Promise<Json>;
  /** Stop live telemetry. Local onTelemetry callbacks remain registered. */
  unsubscribeTelemetry(): Promise<Json>;
  /** Enable live notifications for this domain. Returns subscribed status. */
  subscribeNotify(): Promise<Json>;
  /** Stop live notifications. Local onNotify callbacks remain registered. */
  unsubscribeNotify(): Promise<Json>;
  /** Enable observations and receive the current domain-state snapshot. Set onObservation before subscribing. */
  subscribeObserver(): Promise<Json>;
  /** Stop observations. Local onObservation callbacks remain registered. */
  unsubscribeObserver(): Promise<Json>;
  /** Subscribe this generation to its object snapshot and committed changes. */
  subscribeDomainEvents(): Promise<Json>;
  /** Stop accepting new domain events. Local callbacks remain registered. */
  unsubscribeDomainEvents(): Promise<Json>;

  // 12. notify
  /** Send a notification and return the kernel's delivery result. An empty or omitted title uses
   * Notification as the message type. details defaults to an empty object.
   */
  notify(level: string, message: string, title?: string, details?: Json): Promise<Json>;

  // 13. C4 objects
  /** Install process-wide fs and VFS hooks for vfs:// paths. Writes stage files for adoption by the
   * kernel. The root defaults to ATELIER_FILES_ROOT or the current directory. Returns this client.
   */
  enableFileInterception(root?: string): this;
  /** Ask the kernel to adopt the tracked staging file and return the object metadata.
   * Without a tracked staging file, look up the existing object instead.
   */
  putObject(virtualPath: string): Promise<Json>;
  /** Return object metadata by virtual path. Omitting owner selects the caller and caches the result locally. */
  getObject(virtualPath: string, owner?: string): Promise<Json>;
  /** Delete the indexed object, with the caller as the default owner. A missing object returns
   * deleted=false. After a successful request, clear the local path mapping and attempt to remove any staging file.
   */
  deleteObject(virtualPath: string, owner?: string): Promise<Json>;
  /** Return { objects } for the selected owner. Omitting owner selects the caller and caches those entries locally. */
  listObjects(owner?: string): Promise<Json>;

  // 14/15. logger and ports
  /** The client's structured logger. It writes log frames directly. */
  readonly logger: Logger;
  /** Managed backend addresses by binding name. Returns an empty object when the binding environment is absent or invalid JSON. */
  readonly bindings: Record<string, { host: string; port: number }>;

  // 1. lifecycle
  /** Open IPC, register handlers and await onStart before reporting readiness. Supplied storage
   * associations travel in the ready frame. Waits for shutdown or transport end, then awaits onClose.
   * Missing IPC configuration, registration errors and rejected hooks reject the run.
   */
  runAsync(options?: { onStart?: () => unknown | Promise<unknown>; onClose?: () => unknown | Promise<unknown>; storageAssociations?: StorageAssociationDeclaration[] }): Promise<void>;
  /** Alias for runAsync with identical lifecycle and hook behavior. */
  run(options?: { onStart?: () => unknown | Promise<unknown>; onClose?: () => unknown | Promise<unknown>; storageAssociations?: StorageAssociationDeclaration[] }): Promise<void>;
  /** Mark the client closed, end its run wait and destroy the open IPC streams. */
  shutdown(): void;
}

export interface DescriptionEntry {
  name: string;
  kind: string;
  signature: string;
  documentation: string;
  implementation?: string;
}

/** Return the public source declarations, or the overloads for an exact name.
 * @throws {RangeError} If the name is absent.
 */
export declare function describe(symbol?: string): {
  language: "node";
  version: string;
  entries: DescriptionEntry[];
};
