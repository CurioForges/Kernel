#!/usr/bin/env node
const { handler, run } = require("./demo");

const empty = { const: {} };
const stockChange = {
  type: "object",
  required: ["sku", "qty"],
  properties: { sku: { type: "string" }, qty: { type: "integer" } },
};
function stockContract(purpose, messages) {
  return {
    purpose,
    version: 1,
    messages: messages.map(([message_type, params_schema, data_schema, data]) => ({
      message_type, params_schema, data_schema, result_schema: { const: { ok: true } },
      example: { params: {}, data, result: { ok: true } },
    })),
  };
}
handler("deduct", async () => ({ ok: true }), stockContract("确认示例库存扣减请求", [
  ["DeductStock", { type: "object" }, stockChange, { sku: "sample", qty: 1 }],
]));
handler("restock", async () => ({ ok: true }), stockContract("确认示例补货请求", [
  ["Restock", empty, stockChange, { sku: "sample", qty: 1 }],
]));
handler("stock_info", async () => ({ ok: true }), stockContract("确认示例库存查询请求", [
  ["CheckRecoveredStock", empty, empty, {}],
  ["MultiTargetInspect", { type: "object" }, { type: "object" }, { query: "status_check" }],
]));

run("inventory");
