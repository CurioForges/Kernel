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

export type HandlerDirectoryEntry = HandlerAddress & { version: number; message_types: string[] } & (
  {
    kind: "builtin";
    frame_types?: string[];
    caller_defined_message_types?: true;
    accepts_other_message_types?: true;
  } | ({ kind: "business" } & BusinessHandlerGeneration)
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
}

export type Handler = (msg: Message) => unknown | Promise<unknown>;

export interface HandlerContract {
  purpose: string;
  version: number;
  messages: {
    message_type: string;
    params_schema: Json | boolean;
    data_schema: Json | boolean;
    result_schema: Json | boolean;
    example: { params: Json; data: unknown; result: unknown };
  }[];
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
  constructor(status: string, data?: Json | null, messageId?: string | null);
  status: string;
  data: Json | null;
  message_id: string | null;
}

export declare class DomainExecutionFailed extends Error {
  constructor(payload: Json);
  payload: Json;
}

export declare class FileNamespace {
  constructor(root: string, submit: (virtualPath: string, objectId: string) => void, prefix?: string);
  root: string;
  prefix: string;
  cache: Map<string, string>;
  byPhysical: Map<string, string>;
  matches(path: string): boolean;
  normalize(path: string): string;
  resolve(path: string, forWrite: boolean): string;
  objectId(path: string): string | null;
  objectIdForPath(physical: string): string | null;
}

export interface Logger {
  debug(message: string, fields?: Json): void;
  info(message: string, fields?: Json): void;
  warn(message: string, fields?: Json): void;
  error(message: string, fields?: Json): void;
}

export interface StorageAssociationMember {
  domain: string;
  record_id: string;
  path: string;
}

export interface StorageAssociationDeclaration {
  group_id: string;
  members: StorageAssociationMember[];
}

export interface StorageAssociation {
  group_id: string;
  state: "pending" | "active" | "suspended";
  revision: string;
  members: (StorageAssociationMember & { authorized: boolean })[];
}

export interface StorageAssociationWriteOptions {
  expected_revision?: Record<string, string>;
  initialize_associations?: boolean;
}

export declare class AtelierDomain {
  constructor(domain: string);
  domain: string;

  // 2. handlers
  handler(name: string, fn: Handler, contract: HandlerContract): this;

  // 3/4/5. messages
  /** 字符串目标返回单个消息 ID，数组目标返回有序去重列表。timeout 单位为秒，省略时等待初始回执且无本地截止时间。
   * @throws {DomainRequestError} Transport rejection or local timeout. A timeout after submission leaves delivery uncertain.
   * @example const id = await domain.send("worker.ping", "ping", {}, {}, { timeout: 5 });
   */
  send(target: string, messageType: string, params?: Json, data?: JsonValue, options?: { timeout?: number }): Promise<string>;
  send(targets: string[], messageType: string, params?: Json, data?: JsonValue, options?: { timeout?: number }): Promise<string[]>;
  /** Submit and wait for the terminal receipt. Timeout is in seconds and applies separately
   * to the initial receipt and the terminal receipt. Omit it for no local deadline.
   * Once the initial receipt supplies a message ID, the request releases its result slot
   * on exit, including after a local timeout.
   * @throws {DomainRequestError} A local timeout has status "timeout". It does not cancel
   * the request or establish its remote outcome.
   */
  request(target: string, messageType: string, params?: Json, data?: JsonValue, options?: { timeout?: number }): Promise<MessageReceipt>;
  /** Wait for a local result. Timeout is in seconds. Omit it for no local deadline.
   * @throws {DomainRequestError} An unknown ID or unsuccessful terminal receipt rejects the wait.
   * A local timeout has status "timeout" and leaves the result available for a later wait.
   */
  waitResult(messageId: string, options?: { timeout?: number }): Promise<MessageReceipt>;
  /** Wait concurrently and return completed receipts in input order. Timeout is in seconds
   * for each wait. Omit it for no local deadline.
   * @throws {DomainRequestError} The aggregate rejects if any individual wait rejects.
   * A local timeout does not cancel other waits or remove the timed-out result.
   */
  waitResults(messageIds: string[], options?: { timeout?: number }): Promise<MessageReceipt[]>;
  forgetResult(messageId: string): boolean;
  /** 本地传输计数；不代表内核状态。 */
  stats(): TransportStats;

  // 6. receipts
  reportReceipt(messageId: string, target: string, status: string, data?: JsonValue): void;

  // 7. events
  /** 通用事件登记；`onLog` / `onNotify` / `onObservation` / `onTelemetry` 都是它的特化。 */
  on(kind: "log" | "notify" | "observation" | "telemetry" | "receipt", fn: (payload: Json) => void): this;
  onReceipt(fn: (frame: MessageReceipt) => void): this;
  onLog(fn: (payload: Json) => void): this;
  onNotify(fn: (payload: Json) => void): this;
  onObservation(fn: (payload: Json) => void): this;
  onTelemetry(fn: (payload: Json) => void): this;

  // 8. storage
  storageInsert(recordId: string, category: string, data: Json, upsert?: boolean, options?: StorageAssociationWriteOptions): Promise<Json>;
  storageUpdate(recordId: string, data: Json, patch?: boolean, options?: StorageAssociationWriteOptions): Promise<Json>;
  storageAssociationQuery(groupId: string): Promise<StorageAssociation>;
  storageDelete(recordId?: string, category?: string): Promise<Json>;
  storageQuery(options: StorageSelectors & { aggregate: "count" }): Promise<{ domain: string; count: number }>;
  storageQuery(options: StorageSelectors & { aggregate: "exists" }): Promise<{ domain: string; exists: boolean }>;
  storageQuery(options?: StorageSelectors & {
    limit?: number;
    page?: boolean; order_by?: StorageOrder; cursor?: string | null;
  }): Promise<Json>;

  // 9. queries
  queryLogs(params?: Json): Promise<Json>;
  queryHandlers(params?: HandlerQuery & { view?: "full"; scope?: "business" }): Promise<HandlerQueryResult<BusinessHandlerDetails>>;
  queryHandlers(params: HandlerQuery & { view: "directory" }): Promise<HandlerQueryResult<HandlerDirectoryEntry>>;
  queryHandlers(params: HandlerQuery & { view?: "full"; scope: "builtin" }): Promise<HandlerQueryResult<BuiltinHandlerDetails>>;
  queryHandlers(params: HandlerQuery): Promise<HandlerQueryResult>;
  queryRuntime(params?: Json): Promise<Json>;
  queryObserver(params?: Json): Promise<Json>;
  queryProgress(): Promise<Json>;

  // 10. supervisor
  supervisorStart(domain: string, spec?: Json): Promise<Json>;
  supervisorStop(domain: string): Promise<Json>;
  supervisorRestart(domain: string): Promise<Json>;
  supervisorUpdate(domain: string, spec?: Json, probeHandler?: string): Promise<Json>;

  // 11. subscribe
  subscribeLogs(): Promise<Json>;
  unsubscribeLogs(): Promise<Json>;
  subscribeTelemetry(): Promise<Json>;
  unsubscribeTelemetry(): Promise<Json>;
  subscribeNotify(): Promise<Json>;
  unsubscribeNotify(): Promise<Json>;
  subscribeObserver(): Promise<Json>;
  unsubscribeObserver(): Promise<Json>;

  // 12. notify
  notify(level: string, message: string, title?: string, details?: Json): Promise<Json>;

  // 13. C4 objects
  enableFileInterception(root?: string): FileNamespace;
  putObject(virtualPath: string): Promise<Json>;
  getObject(virtualPath: string, owner?: string): Promise<Json>;
  deleteObject(virtualPath: string, owner?: string): Promise<Json>;
  listObjects(owner?: string): Promise<Json>;

  // 14/15. logger and ports
  readonly logger: Logger;
  readonly bindings: Record<string, { host: string; port: number }>;

  // 1. lifecycle
  runAsync(options?: { onStart?: () => unknown | Promise<unknown>; onClose?: () => unknown | Promise<unknown>; storageAssociations?: StorageAssociationDeclaration[] }): Promise<void>;
  run(options?: { onStart?: () => unknown | Promise<unknown>; onClose?: () => unknown | Promise<unknown>; storageAssociations?: StorageAssociationDeclaration[] }): Promise<void>;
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
