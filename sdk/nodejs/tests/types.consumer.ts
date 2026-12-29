// TypeScript 消费方：把 index.d.ts 当真实包来用，验证声明面可用且类型正确。
// 只做类型检查（--noEmit），不执行。
import { AtelierDomain, DomainRequestError, StorageAssociationDeclaration } from "../index";

async function main(): Promise<void> {
  // SDK 没有策略开关：构造只接收域名。
  const domain = new AtelierDomain("order");
  const transport = domain.stats();
  const pending: number = transport.pending;
  const closed: boolean = transport.transport_closed;
  void pending;
  void closed;
  const storageAssociations: StorageAssociationDeclaration[] = [{
    group_id: "order-status",
    record_id: "order1",
    path: "/status",
  }];
  const association = await domain.storageAssociationQuery("order-status");
  const discovered = await domain.storageAssociationQuery();
  const discoveredId: string | undefined = discovered.groups[0]?.group_id;
  void discoveredId;
  await domain.storageUpdate("order1", { status: "paid" }, true, {
    expected_revision: { "order-status": association.revision },
  });
  domain.onReadyResult(result => { const status: "applied" | "rejected" = result.association_status; void status; });
  void (() => domain.runAsync({ storageAssociations }));

  // 2. 注册处理器
  domain.handler("create", async (msg) => ({ ok: true, got: msg.data }), {
    purpose: "创建订单", version: 1, messages: [{
      message_type: "CreateOrder", params_schema: { const: {} }, data_schema: { type: "object" },
      result_schema: { type: "object" }, example: { params: {}, data: {}, result: { ok: true, got: {} } },
    }, {
      message_type_mode: "caller_defined", params_schema: { const: {} }, data_schema: true,
      result_schema: { type: "object" }, example: { params: {}, data: false, result: { ok: true, got: false } },
    }],
  });

  // 3. 发消息：字符串 → 单 id；数组 → id 列表
  const one: string = await domain.send("billing.charge", "Charge", { a: 1 }, { b: 2 });
  const many: string[] = await domain.send(["billing.charge", "billing.refund"], "Charge");

  // 4. 请求-响应：返回整条回执
  const receipt = await domain.request("billing.charge", "Charge", {}, {});
  const payload = receipt.data;

  // 5. 等待 / 遗忘
  const waited = await domain.waitResult(one);
  const batch = await domain.waitResults(many);
  for (const outcome of batch) {
    if (outcome.status === "fulfilled") void outcome.value.message_id;
    else void outcome.reason;
  }
  domain.forgetResult(one);
  const total: number = batch.length;

  // 6. 上报回执
  domain.reportReceipt(one, "order.create", "completed", { ok: true });

  // 7. 事件：通用 on + 各特化
  domain
    .on("log", (p) => void p)
    .on("notify", (p) => void p)
    .on("observation", (p) => void p)
    .on("telemetry", (p) => void p)
    .on("receipt", (p) => void p);
  domain.onReceipt((frame) => void frame.message_id);
  domain.onLog((p) => void p);
  domain.onNotify((p) => void p);
  domain.onObservation((p) => void p);
  domain.onTelemetry((p) => void p);

  // 8. 本域存储
  await domain.storageInsert("r1", "sales_order", { v: 1 });
  await domain.storageUpdate("r1", { v: 2 });
  await domain.storageQuery({ record_id: "r1", limit: 10 });
  const jobCount: number = (await domain.storageQuery({ aggregate: "count", category: "jobs" })).count;
  const exists: boolean = (await domain.storageQuery({ aggregate: "exists", record_id: "r1" })).exists;
  void jobCount;
  void exists;
  await domain.storageQuery({
    page: true, cursor: null, order_by: { column: "data", key: "rank", type: "integer", direction: "desc" },
  });
  await domain.storageDelete("r1");

  // 9. 查询（参数用内核字段名 snake_case）
  const business = await domain.queryHandlers();
  const version: number = business.handlers[0].contract.version;
  const directory = await domain.queryHandlers({ view: "directory", scope: "all", message_type: "CreateOrder" });
  const entry = directory.handlers[0];
  const types: string[] = entry.message_types;
  if (entry.kind === "builtin") {
    const frames: string[] = entry.frame_types ?? [];
    const dynamic: true | undefined = entry.caller_defined_message_types;
    const fallback: true | undefined = entry.accepts_other_message_types;
    void [frames, dynamic, fallback];
  }
  const builtin = await domain.queryHandlers({ scope: "builtin", target: "kernel.storage" });
  const kind: "builtin" = builtin.handlers[0].kind;
  void [version, types, kind];
  await domain.queryRuntime();
  await domain.queryLogs({ before_id: 12345, limit: 200 });
  await domain.queryObserver({ message_id: one, source_domain: "order" });
  await domain.queryProgress();

  // 10. 监督
  await domain.supervisorStart("web", { command: "node", args: ["web.js"] });
  await domain.supervisorStop("web");
  await domain.supervisorRestart("web");
  await domain.supervisorUpdate("web");

  // 11. 订阅
  await domain.subscribeLogs();
  await domain.unsubscribeLogs();
  await domain.subscribeTelemetry();
  await domain.unsubscribeTelemetry();
  await domain.subscribeNotify();
  await domain.unsubscribeNotify();
  await domain.subscribeObserver();
  await domain.unsubscribeObserver();

  // 12. 通知
  await domain.notify("info", "hello", "title", { k: 1 });

  // 13. C4
  const configured: AtelierDomain = domain.enableFileInterception();
  await configured.putObject("out/a.bin");
  await configured.getObject("out/a.bin");
  await configured.deleteObject("out/a.bin");
  await configured.listObjects();

  // 14. 日志（多状态走 options）
  domain.logger.info("plain");
  domain.logger.warn("careful", { phase: "start" });
  domain.logger.error("bad", { ephemeral: true, key: "k", frac: 0.5, state: "failed" });
  domain.logger.debug("noise", { console_only: true });

  // 15. 端口
  const bindings = domain.bindings;

  // 生命周期
  await domain.runAsync({ onStart: async () => undefined, onClose: async () => undefined });
  domain.run();
  domain.shutdown();

  // 错误类型
  try {
    await domain.request("x.y", "T");
  } catch (error) {
    if (error instanceof DomainRequestError) {
      const status: string = error.status;
      void status;
      void error.data;
      void error.message_id;
    }
  }

  void payload;
  void waited;
  void total;
  void bindings;
}

void main();
