#!/usr/bin/env node
const { open, handler, run, take, close, storage, fanout } = require("./demo");
const client = take(open(JSON.stringify({abi:1, domain:"inventory"})));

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
handler(client, "deduct", () => ({ ok: true }), stockContract("确认示例库存扣减请求", [
  ["DeductStock", { type: "object" }, stockChange, { sku: "sample", qty: 1 }],
]));
handler(client, "restock", () => ({ ok: true }), stockContract("确认示例补货请求", [
  ["Restock", empty, stockChange, { sku: "sample", qty: 1 }],
]));
handler(client, "stock_info", () => ({ ok: true }), stockContract("确认示例库存查询请求", [
  ["CheckRecoveredStock", empty, empty, {}],
  ["MultiTargetInspect", { type: "object" }, { type: "object" }, { query: "status_check" }],
]));

run.async(client, null, null, null, (error, result) => {
  close.async(client, (closeError, released) => {
    if (closeError) throw closeError;
    take(released);
    if (error) throw error;
    take(result);
  });
});
