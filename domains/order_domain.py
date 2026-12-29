from demo import abi, handler, take, encode, Callback

client = take(abi.atelier_open(encode(dict(abi=1, domain="order"))))



@handler(client, "create", {
    "purpose": "接收销售订单示例并确认受理",
    "version": 1,
    "messages": [{
        "message_type": "CreateOrder",
        "params_schema": {"type": "object", "properties": {"channel": {"type": "string"}}},
        "data_schema": {"type": "object", "required": ["order_id", "sku", "qty"], "properties": {
            "order_id": {"type": "string"}, "sku": {"type": "string"}, "qty": {"type": "integer"},
        }},
        "result_schema": {"const": {"ok": True}},
        "example": {"params": {}, "data": {"order_id": "demo", "sku": "sample", "qty": 1},
                    "result": {"ok": True}},
    }],
})
def on_create(msg, scope):
    """创建销售订单并持久化到本域存储表 store_order"""
    return {"ok": True}


@handler(client, "echo", {
    "purpose": "返回路由标识以验证连通性",
    "version": 1,
    "messages": [{
        "message_type": message_type,
        "params_schema": {"type": "object"},
        "data_schema": {"type": "object"},
        "result_schema": {"const": {"echo_from": "order.echo"}},
        "example": {"params": {}, "data": {}, "result": {"echo_from": "order.echo"}},
    } for message_type in ("echo", "MultiTargetInspect", "RiskHeartbeatPing")],
})
def on_echo(msg, scope):
    """原样回显请求参数与载荷数据（连通性测试）"""
    return {"echo_from": "order.echo"}


try:
    take(abi.atelier_run(client, None, None, None))
finally:
    take(abi.atelier_close(client))
