#!/usr/bin/env node
/**
 * Node.js Domain (`risk`) for Atelier Kernel.
 */
const { handler, run } = require("./demo");
let autoTrafficEnabled = true;
let evaluatedCount = 0;

const empty = { const: {} };
const object = (properties) => ({ type: "object", required: Object.keys(properties), properties });
function contract(purpose, message_type, params_schema, data_schema, result_schema, example) {
  return { purpose, version: 1, messages: [{ message_type, params_schema, data_schema, result_schema, example }] };
}

// 评估订单或传感器遥测数据的安全风险等级与得分
handler("evaluate", () => {
  const score = Math.floor(Math.random() * 35) + 65;
  return {
    ok: true,
    runtime: "Node.js (atelier_sdk)",
    risk_level: score > 85 ? "LOW" : "NORMAL",
    safety_score: score,
  };
}, contract("评估遥测样本的风险等级与得分", "SensorTelemetry",
  object({ zone: { type: "string" }, tick: { type: "integer" } }),
  object({ temperature_c: { type: "number" }, cpu_load: { type: "number" } }),
  object({ ok: { const: true }, runtime: { type: "string" }, risk_level: { enum: ["LOW", "NORMAL"] }, safety_score: { type: "integer" } }),
  {
    params: { zone: "ZONE-1", tick: 1 },
    data: { temperature_c: 42, cpu_load: 0.25 },
    result: { ok: true, runtime: "Node.js (atelier_sdk)", risk_level: "NORMAL", safety_score: 80 },
  },
));

/**
 * 查询风控域累计审计次数与合规状态
 */
handler("audit", () => ({
  audited: true,
  total_evaluated: evaluatedCount,
}), contract("查询风控域累计审计次数与合规状态", "audit", empty, empty,
  object({ audited: { const: true }, total_evaluated: { type: "integer" } }),
  { params: {}, data: {}, result: { audited: true, total_evaluated: 0 } },
));

handler("set_auto_traffic", async (msg) => {
  // 动态开启或关闭风控域自动心跳与审计任务
  if (typeof msg.data.enabled === "boolean") {
    autoTrafficEnabled = msg.data.enabled;
  }
  return {
    domain: "risk",
    auto_traffic_enabled: autoTrafficEnabled,
  };
}, contract("设置风控域自动心跳与审计任务开关", "set_auto_traffic", empty,
  object({ enabled: { type: "boolean" } }),
  object({ domain: { const: "risk" }, auto_traffic_enabled: { type: "boolean" } }),
  { params: {}, data: { enabled: true }, result: { domain: "risk", auto_traffic_enabled: true } },
));

async function tick(call) {
  if (!autoTrafficEnabled) return;
  evaluatedCount++;
  if (Math.random() < 0.6) {
    const ids = call({op:"send", targets:["order.echo"], message_type:"RiskHeartbeatPing",
      params:{audit_round:evaluatedCount}, data:{auditor:"risk (Node.js)",check:"ok"}});
    call({op:"wait_results", message_ids:ids});
  } else {
    call({op:"storage_insert", record_id:"audit_"+(evaluatedCount % 8), category:"risk_audit",
      data:{audit_round:evaluatedCount,status:"clean",ts:Date.now()}});
  }
}

run("risk",tick);
