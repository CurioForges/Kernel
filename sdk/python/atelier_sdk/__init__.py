"""Atelier SDK (Python) — 单层 `AtelierDomain`，全异步，15 项能力。

传输：内核通过两条单向命名端点（`ATELIER_IPC_IN` / `ATELIER_IPC_OUT`）交付；
本模块只负责协议与能力，不关心 Windows 命名管道 / Unix domain socket 的差异。
"""

__version__ = "0.0.10"

from ._describe import describe

import asyncio
from contextlib import contextmanager
from contextvars import ContextVar
import re
import inspect
import io
import json
import os
import socket
import sys
import threading
import time
import uuid
from typing import Any, Dict, List, Literal, Optional, TypedDict, Union


_HANDLER_SCOPE = ContextVar("atelier_handler_scope", default=None)


class _HandlerScope:
    def __init__(self, domain, message_id):
        self.domain = domain
        self.message_id = message_id
        self.active = True
        self.next_period = 0


class _OptionalHandlerDirectoryFields(TypedDict, total=False):
    instance_id: int
    status: str
    frame_types: List[str]
    streaming_message_types: List[str]
    session_message_types: List[str]
    caller_defined_message_types: Literal[True]
    accepts_other_message_types: Literal[True]


class HandlerDirectoryEntry(_OptionalHandlerDirectoryFields):
    target: str
    domain: str
    handler: str
    description: str
    kind: Literal["business", "builtin"]
    version: int
    message_types: List[str]


class HandlerQueryResult(TypedDict):
    count: int
    routes: List[str]
    handlers: List[Union[HandlerDirectoryEntry, Dict[str, Any]]]
    description: Optional[str]


def _open_endpoint(path, mode):
    """打开一条单向内核端点。

    Windows 命名管道可直接当文件打开；Unix domain socket 不是文件，
    只能 `socket.connect()` 后用 `makefile()` 拿到同样的文件接口。
    """
    if sys.platform == "win32":
        return open(path, mode, buffering=0)
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.connect(path)
    return sock.makefile("wb" if "w" in mode else "rb", buffering=0)

TERMINAL = {"completed", "execution_failed", "target_invalid", "contract_invalid", "response_contract_invalid"}
_MAX_IPC_FRAME = 16 * 1024 * 1024
# Submitted identities survive local waiting deadlines until receipts or connection close.
_UNSET: Any = object()


class DomainRequestError(Exception):
    def __init__(self, status, data=None, message_id=None):
        super().__init__(status)
        self.status = status
        self.data = data
        self.message_id = message_id


class DomainExecutionFailed(Exception):
    def __init__(self, payload):
        super().__init__(str(payload))
        self.payload = payload


class _VfsBinaryWriter(io.BufferedWriter):
    """vfs:// 写模式的原生二进制句柄：close 时自动归档到存储枢纽。"""

    def __init__(self, raw, sdk, virtual_path, staging):
        super().__init__(raw)
        self._sdk = sdk
        self.virtual_path = virtual_path
        self.owner = sdk.domain
        self._staging = staging
        self._adopted = False

    def _adopt_once(self):
        if self._adopted:
            return
        self._adopted = True
        self._sdk._adopt(self.virtual_path, self._staging)

    def close(self):
        if self.closed:
            return
        try:
            super().close()
        finally:
            self._adopt_once()


class _VfsTextWriter(io.TextIOWrapper):
    """vfs:// 写模式的原生文本句柄：close 时自动归档到存储枢纽。"""

    def __init__(self, buffer, sdk, virtual_path, staging, **kwargs):
        super().__init__(buffer, **kwargs)
        self._sdk = sdk
        self.virtual_path = virtual_path
        self.owner = sdk.domain
        self._staging = staging
        self._adopted = False

    def _adopt_once(self):
        if self._adopted:
            return
        self._adopted = True
        self._sdk._adopt(self.virtual_path, self._staging)

    def close(self):
        if self.closed:
            return
        try:
            super().close()
        finally:
            self._adopt_once()


class AtelierDomain:
    """Domain client for kernel requests, storage, events and process lifecycle.

    Kernel request helpers return the completed receipt or its data. Failed
    receipts raise DomainRequestError. Local callbacks and kernel subscriptions
    are separate operations.
    """

    def __init__(self, domain):
        """Create a client and open the inherited IPC endpoints when both are configured."""
        self.domain = domain
        # 显式超时后帧已经写进管道：内核仍可能回执，归属必须保留，不能丢弃内核发出的回执。

        self._handlers = {}
        self._contracts = []
        self._pending = {}  # seq -> {"targets", "ids", "future"}
        self._results = {}  # message_id -> {"target", "future", "waiters"}
        self._stream_consumers = {}
        self._stream_producers = {}
        self._orphans = {}  # seq -> 与 _pending 同构，供已停止等待的提交继续认领回执
        self._transport_closed = False
        self._stats = {
            "dropped_orphan_receipts": 0,
            "local_backpressure": 0,
            "unmatched_receipts": 0,
            "malformed_frames": 0,
            "unknown_statuses": 0,
            "dropped_frames": 0,
        }
        self._events = {kind: [] for kind in ("receipt", "log", "notify", "observation", "telemetry", "domain_event")}
        self._logger = _Logger(self)
        self._namespace = None
        self._vfs_files = {}       # virtual_path -> file object metadata
        self._staging_files = {}   # virtual_path -> staging path (not yet adopted)
        self._sync_pending = {}    # seq -> {"event", "message_id", "frame"}
        self._sync_waiters = {}    # message_id -> {"event", "message_id", "frame"}
        self._seq = 1
        self._lock = threading.Lock()

        self._read_pipe = None
        self._write_pipe = None
        self._loop = None
        self._done = None
        self._closed = False
        self._read_thread = None

        in_path = os.environ.pop("ATELIER_IPC_IN", None)
        out_path = os.environ.pop("ATELIER_IPC_OUT", None)
        if in_path and out_path:
            # 两条单向端点：in（内核→域，只读）、out（域→内核，只写）。
            # Windows 命名管道支持文件 API；Unix domain socket 不是文件，必须 connect()。
            self._read_pipe = _open_endpoint(in_path, "rb")
            self._write_pipe = _open_endpoint(out_path, "wb")

    # ── 能力 2：注册处理器 ──────────────────────────────────────────────
    def handler(self, name, contract):
        """Return a decorator that stores a local handler and contract for submission by run_async."""
        def register(fn):
            self._handlers[name] = fn
            self._contracts.append({**contract, "name": name})
            return fn

        return register

    # ── 能力 3/4：发消息 / 请求 ────────────────────────────────────────
    async def send(self, targets, message_type, params=None, data=_UNSET, *, timeout=None):
        """Submit and wait for the initial receipts.

        A string target returns one message ID. An iterable returns unique IDs
        in target order. Omitted data and None params are sent as empty objects.
        Timeout is in seconds. None waits without a local deadline.
        Raises ValueError for no targets and DomainRequestError on transport failure.
        asyncio.TimeoutError or cancellation can leave delivery uncertain.

        Example: await domain.send("worker.ping", "ping", timeout=5)
        """
        return await self._submit(targets, message_type, params, data, timeout)

    async def _submit(self, targets, message_type, params, data, timeout, consumer=None, session=None, tracking=None):
        if self._closed or self._transport_closed:
            # 端到端已关闭：消息不可能交给内核，必须显式拒绝而不是静默丢弃后等超时。
            self._stats["local_backpressure"] += 1
            raise DomainRequestError(
                "local_backpressure",
                {"submitted": False, "reason": "sdk closed" if self._closed else "transport closed"},
            )
        names = [targets] if isinstance(targets, str) else list(targets)
        names = list(dict.fromkeys(names))
        if not names:
            raise ValueError("targets required")
        params = self._encode_files({} if params is None else params)
        data = self._encode_files({} if data is _UNSET else data)
        loop = asyncio.get_running_loop()

        seq = self._next_seq()
        future = loop.create_future()
        self._pending[seq] = {"targets": names, "ids": {}, "future": future}
        if tracking is not None:
            tracking["seq"] = seq
        if consumer is not None:
            self._stream_consumers[seq] = consumer
            consumer["seq"] = seq
        try:
            frame = {
                "frame_type": "send",
                "seq": seq, "targets": names, "message_type": message_type,
                "params": params, "data": data,
            }
            if session is not None:
                frame["session"] = session
            if consumer is not None:
                frame["accepts_stream"] = True
            written = self._write(frame)
            if written is False:
                self._stats["local_backpressure"] += 1
                raise DomainRequestError("local_backpressure", {"submitted": False, "reason": "transport closed"})
            ids = await asyncio.wait_for(asyncio.shield(future), None if timeout is None else timeout)
            return ids[0] if isinstance(targets, str) else ids
        except (asyncio.TimeoutError, asyncio.CancelledError):
            # 已提交的消息仍由内核处理，保留未取得的身份及在途结果。
            entry = self._pending.get(seq)
            if entry is not None:
                self._remember_orphan(seq, entry)
            raise
        finally:
            self._pending.pop(seq, None)

    def _remember_orphan(self, seq, entry):
        for message_id in entry["ids"].values():
            result = self._results.get(message_id)
            if result is not None:
                result["orphan"] = True
                if result["future"].done() and not result["waiters"]:
                    self._results.pop(message_id)
        if len(entry["ids"]) < len(entry["targets"]):
            entry["future"].cancel()
            self._orphans[seq] = entry

    async def request(self, target, message_type, params=None, data=_UNSET, *,
                      timeout=None, session=None, on_chunk=None):
        """Submit one message and return its completed receipt.

        The registered contract determines the result mode. An optional
        on_chunk callback releases credit after each increment is consumed.
        """
        if not isinstance(target, str):
            raise ValueError("expected one target")
        if on_chunk is not None and not callable(on_chunk):
            raise TypeError("expected a callable on_chunk")
        consumer = None if on_chunk is None else {"chunks": asyncio.Queue(maxsize=1), "seq": None}
        interaction = consumer is not None or (session is not None and session["operation"] != "close")
        tracking = {}
        message_id = terminal = read_chunk = callback = None
        try:
            message_id = await self._submit(target, message_type, params, data, timeout,
                                            consumer, session, tracking if interaction else None)
            if consumer is None:
                return await self.wait_result(message_id, timeout=timeout)
            terminal = asyncio.create_task(self.wait_result(message_id, timeout=timeout))
            while True:
                read_chunk = asyncio.create_task(consumer["chunks"].get())
                done, _ = await asyncio.wait((terminal, read_chunk), return_when=asyncio.FIRST_COMPLETED)
                if terminal in done:
                    return terminal.result()
                frame = read_chunk.result()
                value = on_chunk(frame["data"])
                if inspect.isawaitable(value):
                    callback = asyncio.ensure_future(value)
                    done, _ = await asyncio.wait((terminal, callback), return_when=asyncio.FIRST_COMPLETED)
                    if terminal in done:
                        return terminal.result()
                    callback.result()
                if terminal.done():
                    return terminal.result()
                if not self._write({
                    "frame_type": "stream_credit", "message_id": message_id, "index": frame["index"],
                }):
                    raise DomainRequestError("transport_closed", {"submitted": True}, message_id)
        except (asyncio.CancelledError, asyncio.TimeoutError):
            if consumer is None and "seq" in tracking:
                self._abandon_invocation(tracking["seq"])
            raise
        finally:
            if consumer is not None:
                self._stream_consumers.pop(consumer["seq"], None)
                if consumer["seq"] is not None and (terminal is None or not terminal.done()
                        or terminal.cancelled() or isinstance(terminal.exception(), asyncio.TimeoutError)):
                    self._abandon_invocation(consumer["seq"])
                if read_chunk is not None:
                    read_chunk.cancel()
                if callback is not None and not callback.done():
                    callback.cancel()
                if terminal is not None:
                    terminal.cancel()
                    await asyncio.gather(terminal, return_exceptions=True)
            if message_id is not None:
                self.forget_result(message_id)

    async def open_session(self, target, message_type, params=None, data=_UNSET, **options):
        return await self.request(target, message_type, params, data, session={"operation": "open"}, **options)

    async def close_session(self, target, session_id):
        return await self.request(target, "SessionClose", session={"operation": "close", "session_id": session_id})

    def _abandon_invocation(self, seq):
        try:
            self._write({"frame_type": "cancel_invocation", "seq": seq})
        except OSError:
            # Generation teardown settles transport loss.
            pass

    async def emit_stream(self, message_id, data):
        """Send one increment and await the caller's consumption before sending another."""
        producer = self._stream_producers.get(message_id)
        if producer is None:
            raise ValueError("message has no active result stream")
        async with producer["lock"]:
            if producer["cancelled"].done():
                raise DomainExecutionFailed(producer["cancelled"].result())
            index = producer["index"]
            credit = asyncio.get_running_loop().create_future()
            producer["credit"] = credit
            try:
                if not self._write({
                    "frame_type": "stream_chunk", "message_id": message_id, "index": index,
                    "data": self._encode_files(data),
                }):
                    raise DomainRequestError("transport_closed", {"submitted": True}, message_id)
                await credit
                producer["index"] += 1
            finally:
                producer["credit"] = None

    # ── 能力 5：等待 / 遗忘 ────────────────────────────────────────────
    async def wait_result(self, message_id, *, timeout=None):
        """Return the completed receipt for a locally tracked message ID.

        Raises DomainRequestError for an unknown ID or a failed terminal receipt.
        Timeout is in seconds. None sets no local deadline. A local
        asyncio.TimeoutError leaves the result available for a later wait.
        """
        entry = self._results.get(message_id)
        if entry is None:
            # 当前实例没有这个 ID 的可等待结果；本地槽已释放与从未持有无法在这里区分。
            raise DomainRequestError("unknown_message", {"message_id": message_id}, message_id)
        entry["waiters"] += 1
        observed = False
        try:
            receipt = await asyncio.wait_for(
                asyncio.shield(entry["future"]), None if timeout is None else timeout
            )
            observed = True
            if receipt["status"] != "completed":
                raise DomainRequestError(receipt["status"], receipt.get("data"), message_id)
            return receipt
        finally:
            entry["waiters"] -= 1
            if (observed or (entry["orphan"] and entry["future"].done())) and not entry["waiters"]:
                self._results.pop(message_id, None)

    async def wait_results(self, message_ids, *, timeout=None):
        """Wait concurrently and return completed receipts in input order.

        Each wait uses the same timeout in seconds, with None for no deadline.
        An individual failure raises from the combined wait.
        """
        return await asyncio.gather(*(self.wait_result(mid, timeout=timeout) for mid in message_ids))

    def forget_result(self, message_id):
        """Release a tracked result. Raises DomainRequestError while it has waiters."""
        entry = self._results.get(message_id)
        if entry and entry["waiters"]:
            raise DomainRequestError("result_in_use", message_id=message_id)
        return self._results.pop(message_id, None) is not None

    def stats(self):
        """本地队列与丢回执的计数；只描述 SDK 自己的内存，不代表内核状态。"""
        return {
            "pending": len(self._pending),
            "results": len(self._results),
            "orphans": len(self._orphans),
            "dropped_orphan_receipts": self._stats["dropped_orphan_receipts"],
            "local_backpressure": self._stats["local_backpressure"],
            "unmatched_receipts": self._stats["unmatched_receipts"],
            "malformed_frames": self._stats["malformed_frames"],
            "unknown_statuses": self._stats["unknown_statuses"],
            "dropped_frames": self._stats["dropped_frames"],
            "transport_closed": self._transport_closed,
        }

    # ── 能力 6：上报回执 ──────────────────────────────────────────────
    def report_receipt(self, message_id, target, status, data=_UNSET):
        """Write a receipt frame with empty data by default. The call returns no acknowledgement."""
        self._report_receipt(message_id, target, status, data)

    def _report_receipt(self, message_id, target, status, data, *, handler_result=False):
        self._write(
            {
                "frame_type": "receipt",
                "message_id": message_id,
                "target": target,
                "status": status,
                "data": {} if data is _UNSET else data,
            },
            handler_result=handler_result,
        )

    # ── 能力 8：本域存储（唯一实现 `_storage`，其余只转发）──────────────
    async def _storage(self, message_type, params, data=None):
        result = (await self.request("kernel.storage", message_type, params, data or {}))["data"]
        return await self._decode_files(result)

    async def storage_insert(
        self, record_id, category, data, upsert=True,
        *, expected_revision=_UNSET,
    ):
        """Insert a record in the calling domain's store.

        upsert=True allows replacing an existing ID. With upsert=False, an ID
        written by another message rejects the insert. Returns record_id and
        insertion, upsert or replay status. Association options are forwarded
        when supplied. expected_revision maps group IDs to known revision
        strings.
        """
        return await self._storage_write(
            "StorageInsert", {"record_id": record_id, "category": category, "upsert": upsert},
            data, expected_revision,
        )

    async def storage_update(
        self, record_id, data, patch=True,
        *, expected_revision=_UNSET,
    ):
        """Recursively patch stored data by default. Pass patch=False to replace it.

        Returns record_id, updated_count and the resulting data when updated.
        Supplied association options constrain the write. Association conflicts
        reject the operation as a whole.
        """
        return await self._storage_write(
            "StorageUpdate", {"record_id": record_id, "patch": patch},
            data, expected_revision,
        )

    async def _storage_write(self, kind, params, data, expected_revision):
        if expected_revision is not _UNSET:
            params["expected_revision"] = expected_revision
        return await self._storage(kind, params, data)

    async def storage_association_query(self, group_id):
        """Read state, revision and visible members of a group. Unknown groups return association_not_found in the error data."""
        return await self._storage("StorageAssociationQuery", {"group_id": group_id})

    async def storage_delete(self, record_id=None, category=None):
        """Delete matches from the calling domain and return deleted_count.

        Supply record_id or category. record_id takes precedence if both are
        given. A match protected by an association rejects the entire delete.
        """
        params = {}
        if record_id is not None:
            params["record_id"] = record_id
        if category is not None:
            params["category"] = category
        return await self._storage("StorageDelete", params)

    async def storage_query(
        self, domain=None, record_id=None, category=None, filter=None, limit=_UNSET,
        *, page=_UNSET, order_by=_UNSET, cursor=_UNSET, aggregate: Literal["count", "exists"] = _UNSET,
    ):
        """Read records, or aggregate all matches within one read.

        The domain defaults to the caller. Non-aggregate queries default to
        limit=500 and return domain, count and items. count is the number of
        returned items. With page=True, the result also contains has_more and
        next_cursor. Pass that cursor unchanged to continue the same selection and order.

        With aggregate='count' or aggregate='exists', the SDK does not add a
        default limit. Omit limit, page, order_by and cursor. The result contains
        the domain and the requested field. Conflicting options or invalid
        cursors raise DomainRequestError with invalid_storage_query in its data.

        Example: await domain.storage_query(category="jobs", aggregate="count")
        """
        params = {}
        if limit is not _UNSET or aggregate is _UNSET:
            params["limit"] = 500 if limit is _UNSET else limit
        if domain is not None:
            params["domain"] = domain
        if record_id is not None:
            params["record_id"] = record_id
        if category is not None:
            params["category"] = category
        if filter is not None:
            params["filter"] = filter
        for key, value in (("page", page), ("order_by", order_by), ("cursor", cursor), ("aggregate", aggregate)):
            if value is not _UNSET:
                params[key] = value
        return await self._storage("StorageQuery", params)

    # ── 能力 9：查询（唯一实现 `_query`，其余只转发）────────────────────
    async def _query(self, target, message_type, params):
        return (await self.request(target, message_type, params or {}))["data"]

    async def query_logs(self, **params):
        """Read persisted logs newest-first, with a kernel default limit of 200.

        Returns logs, total, has_more and next_before_id. Pass that ID as
        before_id to continue when has_more is true.
        """
        return await self._query("kernel.logger", "QueryLogs", params)

    async def query_handlers(self, **params: Union[str, bool]) -> HandlerQueryResult:
        """Discover handlers with view, scope, domain, target, handler, message_type
        or include_inactive. Defaults to full business contracts.
        Returns count, routes, handlers and description for the selected view.
        """
        return await self._query("kernel.registry", "QueryHandlers", params)

    async def query_runtime(self, **params):
        """Read topology, process state and runtime counts. Supply domain or domain_id to select a domain."""
        return await self._query("kernel.runtime", "QueryRuntime", params)

    async def query_observer(self, **params):
        """Read recent observations as count and events. The kernel defaults to 100 and caps the limit at 1000."""
        return await self._query("kernel.observer", "QueryObserver", params)

    async def query_progress(self):
        """Read active progress records as progress and count."""
        return await self._query("kernel.logger", "QueryProgress", {})

    # ── 能力 10：监督（唯一实现 `_supervisor`，其余只转发）──────────────
    async def _supervisor(self, action, params):
        return (await self.request("kernel.supervisor", action, params))["data"]

    async def supervisor_start(self, domain, spec=None):
        """Start with the supplied spec or use the saved spec when spec is None.

        Returns the PID and started status. A supplied spec in a persistent
        instance returns assembly_status pending until readiness and commit.
        Invalid specs and spawn failures
        raise DomainRequestError.
        """
        params = {"domain": domain}
        if spec is not None:
            params["spec"] = spec
        return await self._supervisor("StartDomain", params)

    async def supervisor_stop(self, domain):
        """Stop the process and keep its saved spec. Returns was_running with the stopped status."""
        return await self._supervisor("StopDomain", {"domain": domain})

    async def supervisor_restart(self, domain):
        """Respawn with the saved spec and return the PID and restarted status. Failure raises DomainRequestError."""
        return await self._supervisor("RestartDomain", {"domain": domain})

    async def supervisor_update(self, domain, spec=None, probe_handler=None):
        """Roll out a candidate under the requested domain identity.

        A supplied spec must include domain_id and command. The domain argument
        supplies the effective identity. With spec=None, the kernel uses the saved
        specification. The SDK forwards
        a supplied probe_handler for compatibility. The kernel ignores it and
        checks candidate readiness directly.

        Durable updates finish after candidate readiness and persistence, with a kernel
        deadline of 5000 ms. Changing an active public port binding rejects the
        update. Success returns status, new_pid, old_pid and instance_id, with
        association_warnings when present. A stopped domain can return started.
        A failed candidate raises DomainRequestError and preserves the active process.
        """
        params = {"domain": domain}
        if spec is not None:
            params["spec"] = spec
        if probe_handler is not None:
            params["probe_handler"] = probe_handler
        return await self._supervisor("UpdateDomain", params)

    # ── 能力 11：订阅（唯一实现 `_subscribe`，其余只转发）───────────────
    async def _subscribe(self, kind, topic, enabled):
        message_type = ("Subscribe" if enabled else "Unsubscribe") + topic
        return (await self.request(f"kernel.{kind}", message_type, {}))["data"]

    async def subscribe_logs(self):
        """Enable live logs and progress using the kernel's default filters. Returns subscribed status."""
        return await self._subscribe("logger", "Logs", True)

    async def unsubscribe_logs(self):
        """Stop live logs and progress. Local on_log callbacks remain registered."""
        return await self._subscribe("logger", "Logs", False)

    async def subscribe_telemetry(self):
        """Enable live telemetry and return subscribed status."""
        return await self._subscribe("telemetry", "Telemetry", True)

    async def unsubscribe_telemetry(self):
        """Stop live telemetry. Local on_telemetry callbacks remain registered."""
        return await self._subscribe("telemetry", "Telemetry", False)

    async def subscribe_notify(self):
        """Enable live notifications and return subscribed status."""
        return await self._subscribe("notify", "Notify", True)

    async def unsubscribe_notify(self):
        """Stop live notifications. Local on_notify callbacks remain registered."""
        return await self._subscribe("notify", "Notify", False)

    async def subscribe_observer(self):
        """Enable observations and receive the current domain-state snapshot. Register on_observation first."""
        return await self._subscribe("observer", "Observer", True)

    async def unsubscribe_observer(self):
        """Stop observations. Local on_observation callbacks remain registered."""
        return await self._subscribe("observer", "Observer", False)

    async def subscribe_domain_events(self):
        """Subscribe this generation to its object snapshot and committed changes."""
        return await self._subscribe("events", "DomainEvents", True)

    async def unsubscribe_domain_events(self):
        """Stop accepting new domain events. Local callbacks remain registered."""
        return await self._subscribe("events", "DomainEvents", False)

    # ── 能力 12：通知（唯一实现 `notify`）───────────────────────────────
    async def notify(self, level, message, title="", details=None):
        """Send a notification and return the kernel's delivery result.

        An empty title uses Notification as the message type. Omitted details
        are sent as an empty object.
        """
        return (
            await self.request(
                "kernel.notify",
                title or "Notification",
                {"severity": level, "level": level},
                {"title": title, "message": message, "details": details or {}},
            )
        )["data"]

    # ── 能力 7：事件回调（唯一实现 `_emit`）────────────────────────────
    def on_receipt(self, fn):
        """Append a local callback for incoming delivery receipts and return fn."""
        self._events["receipt"].append(fn)
        return fn

    def on_log(self, fn):
        """Append a local callback for log and progress frames and return fn. Start delivery with subscribe_logs."""
        self._events["log"].append(fn)
        return fn

    def on_notify(self, fn):
        """Append a local notification callback and return fn. Start delivery with subscribe_notify."""
        self._events["notify"].append(fn)
        return fn

    def on_observation(self, fn):
        """Append a local observation callback and return fn. Register it before subscribing to receive the initial snapshot."""
        self._events["observation"].append(fn)
        return fn

    def on_domain_event(self, fn):
        """Register the callback before subscribing. Async callbacks can overlap."""
        self._events["domain_event"].append(fn)
        return fn

    def on_ready_result(self, fn):
        """Receive this generation's Ready association result without blocking startup."""
        self._events.setdefault("ready_result", []).append(fn)
        return fn

    def on_telemetry(self, fn):
        """Append a local telemetry callback and return fn. Start delivery with subscribe_telemetry."""
        self._events["telemetry"].append(fn)
        return fn

    def _emit(self, kind, payload):
        for fn in list(self._events[kind]):
            try:
                result = fn(payload)
                if asyncio.iscoroutine(result):
                    asyncio.ensure_future(result)
            except Exception:  # noqa: BLE001
                pass

    # ── 能力 14：日志（唯一实例 `_logger`）─────────────────────────────
    @property
    def logger(self):
        """Structured logger for this client. It writes log frames without delivery receipts."""
        return self._logger

    # ── 能力 15：端口 ─────────────────────────────────────────────────
    @property
    def bindings(self):
        """Read the assigned backend addresses by name, with an empty mapping for absent or invalid JSON."""
        raw = os.environ.get("ATELIER_PORT_BINDINGS")
        if not raw:
            return {}
        try:
            return json.loads(raw)
        except Exception:  # noqa: BLE001
            return {}

    # ── 能力 13：C4 对象（唯一命名空间实例 `_namespace`）────────────────
    # ── C4 同步桥（close/open 这类同步路径需要等内核回执） ─────────────────────
    def _sync_request(self, target, message_type, params=None, data=None, timeout=15):
        if self._closed or self._transport_closed:
            raise DomainRequestError("local_backpressure", {"reason": "sdk closed"})
        params = self._encode_files(params or {})
        data = self._encode_files(data or {})
        with self._lock:
            seq = self._seq
            self._seq += 1
        waiter = {"event": threading.Event(), "message_id": None, "frame": None}
        self._sync_pending[seq] = waiter
        self._write(
            {
                "frame_type": "send",
                "seq": seq,
                "targets": [target],
                "message_type": message_type,
                "params": params or {},
                "data": data or {},
            }
        )
        if not waiter["event"].wait(timeout):
            self._sync_pending.pop(seq, None)
            raise DomainRequestError("sync_timeout", {"target": target})
        frame = waiter["frame"] or {}
        if frame.get("status") != "completed":
            raise DomainRequestError(frame.get("status"), frame.get("data"))
        return frame.get("data") or {}

    def _staging_dir(self):
        files_root = os.environ.get("ATELIER_FILES_ROOT")
        if not files_root:
            raise RuntimeError("C4: ATELIER_FILES_ROOT 未设置，无法定位暂存目录")
        files_root = os.path.abspath(files_root)
        project_root = os.path.dirname(files_root)
        owner = os.path.basename(files_root)  # 内核域 id 以文件根目录名为准
        staging = os.path.join(project_root, ".staging", owner)
        os.makedirs(staging, exist_ok=True)
        return staging

    def _new_staging(self):
        return os.path.join(self._staging_dir(), f"{uuid.uuid4().hex}.part")

    def _clean_stale_staging(self):
        """清理 24 小时前的暂存残留（崩溃/未关闭）。"""
        cutoff = time.time() - 24 * 3600
        for name in os.listdir(self._staging_dir()):
            path = os.path.join(self._staging_dir(), name)
            try:
                if os.path.getmtime(path) < cutoff:
                    os.remove(path)
            except OSError:
                continue

    def _adopt(self, virtual_path, staging, *, raise_on_error=True):
        try:
            meta = self._sync_request(
                "kernel.storage",
                "StorageObjectPut",
                {"virtual_path": virtual_path, "staging_path": staging},
            )
        except Exception:
            self._staging_files[virtual_path] = staging
            if raise_on_error:
                raise
            return None
        self._staging_files.pop(virtual_path, None)
        self._vfs_files[virtual_path] = meta
        return meta

    def _resolve_read(self, virtual_path):
        meta = self._vfs_files.get(virtual_path)
        if meta is None:
            meta = self._sync_request(
                "kernel.storage", "StorageObjectGet", {"virtual_path": virtual_path}
            )
            self._vfs_files[virtual_path] = meta
        return meta

    def enable_file_interception(self, root=None):
        """Install open and io.open hooks for vfs:// paths and return this client.

        Reads return native handles. Writes use staging files and request
        adoption on close. Mixed read/write modes raise ValueError. Staging
        uses ATELIER_FILES_ROOT. The root argument is accepted but unused.
        """
        import builtins

        self._staging_dir()
        self._clean_stale_staging()
        original = builtins.open
        sdk = self
        prefix = "vfs://"

        def patched(path, mode="r", *args, **kwargs):
            if isinstance(path, int) or not isinstance(path, str) or not path.startswith(prefix):
                return original(path, mode, *args, **kwargs)
            virtual_path = path[len(prefix):].lstrip("/")
            if any(ch in mode for ch in "wax+"):
                if "+" in mode:
                    raise ValueError(f"vfs 写模式不支持读写混合: {mode}")
                return sdk._open_vfs_write(virtual_path, mode, kwargs)
            meta = sdk._resolve_read(virtual_path)
            handle = original(meta["physical_path"], mode, *args, **kwargs)
            return sdk._attach(handle, meta)

        builtins.open = patched
        try:
            io.open = patched
        except Exception:  # noqa: BLE001
            pass
        return self

    def _open_vfs_write(self, virtual_path, mode, kwargs):
        staging = self._new_staging()
        binary = "b" in mode
        file_mode = "wb" if ("w" in mode or "x" in mode) else "ab"
        raw = io.FileIO(staging, file_mode)
        if binary:
            return _VfsBinaryWriter(raw, self, virtual_path, staging)
        text_kwargs = {k: kwargs[k] for k in ("encoding", "errors", "newline") if k in kwargs}
        return _VfsTextWriter(io.BufferedWriter(raw), self, virtual_path, staging, **text_kwargs)

    @staticmethod
    def _attach(handle, meta):
        try:
            handle.virtual_path = meta.get("virtual_path")
            handle.owner = meta.get("owner")
            handle.file_meta = meta
        except Exception:  # noqa: BLE001 - 某些句柄不允许挂属性
            pass
        return handle

    async def put_object(self, virtual_path):
        """Adopt the tracked staging file and return metadata. With no tracked staging file, look up the existing object."""
        staging = self._staging_files.pop(virtual_path, None)
        if staging is None:
            return await self.get_object(virtual_path)
        meta = (
            await self.request(
                "kernel.storage",
                "StorageObjectPut",
                {"virtual_path": virtual_path, "staging_path": staging},
            )
        )["data"]
        self._vfs_files[virtual_path] = meta
        return meta

    async def get_object(self, virtual_path, owner=None):
        """Return object metadata by virtual path. The caller is the default owner and that lookup populates the local cache."""
        params = {"virtual_path": virtual_path}
        if owner:
            params["owner"] = owner
        meta = (await self.request("kernel.storage", "StorageObjectGet", params))["data"]
        if not owner:
            self._vfs_files[virtual_path] = meta
        return meta

    async def delete_object(self, virtual_path, owner=None):
        """Delete an indexed object, with the caller as default owner.

        A missing object returns deleted=False. After a successful request,
        clear the local path mapping and attempt to remove any staging file.
        """
        params = {"virtual_path": virtual_path}
        if owner:
            params["owner"] = owner
        result = (await self.request("kernel.storage", "StorageObjectDelete", params))["data"]
        self._vfs_files.pop(virtual_path, None)
        staging = self._staging_files.pop(virtual_path, None)
        if staging:
            try:
                os.remove(staging)
            except OSError:
                pass
        return result

    async def list_objects(self, owner=None):
        """Return objects for the selected owner. Omit owner for the caller's objects and cache the returned entries."""
        params = {"owner": owner} if owner else {}
        data = (await self.request("kernel.storage", "StorageObjectList", params))["data"]
        if not owner:
            for item in data.get("objects") or []:
                path = item.get("virtual_path")
                if path:
                    self._vfs_files[path] = item
        return data

    # ── 能力 13 配套：消息里的文件句柄编解码（实例级，无全局状态） ─────────────
    def _encode_files(self, value):
        virtual_path = getattr(value, "virtual_path", None)
        owner = getattr(value, "owner", None)
        if isinstance(virtual_path, str) and isinstance(owner, str):
            return {"__atelier_file__": {"owner": owner, "virtual_path": virtual_path}}
        if isinstance(value, dict):
            return {key: self._encode_files(item) for key, item in value.items()}
        if isinstance(value, (list, tuple)):
            return [self._encode_files(item) for item in value]
        return value

    async def _decode_files(self, value):
        if isinstance(value, dict):
            ref = value.get("__atelier_file__")
            if len(value) == 1 and isinstance(ref, dict):
                meta = await self.get_object(ref["virtual_path"], ref.get("owner"))
                handle = open(meta["physical_path"], "rb+")
                return self._attach(handle, meta)
            return {key: await self._decode_files(item) for key, item in value.items()}
        if isinstance(value, list):
            return [await self._decode_files(item) for item in value]
        return value

    # ── 能力 1：生命周期 ──────────────────────────────────────────────
    async def run_async(self, *, on_start=None, on_close=None, storage_associations=None):
        """Register handlers and run until shutdown or transport end.

        Calls on_start after registration, and includes supplied associations
        in the ready frame. Calls on_close when leaving the run wait. Coroutine
        results from the hooks are awaited. Missing IPC raises RuntimeError,
        and registration or startup failures are reported and raised.
        """
        if self._read_pipe is None or self._write_pipe is None:
            raise RuntimeError("IPC endpoints are not configured (ATELIER_IPC_IN / ATELIER_IPC_OUT)")
        self._loop = asyncio.get_running_loop()
        self._done = self._loop.create_future()
        self._read_thread = threading.Thread(target=self._read_loop, daemon=True)
        self._read_thread.start()
        try:
            await self.request("kernel.registry", "RegisterHandlers", {"handlers": self._contracts})
        except DomainRequestError as error:
            self._write({"frame_type": "ready", "error": f"handler registration: {error.status} {error.data!r}"})
            raise
        if on_start is not None:
            try:
                result = on_start()
                if asyncio.iscoroutine(result):
                    await result
            except Exception as error:  # noqa: BLE001
                self._write({"frame_type": "ready", "error": str(error)})
                raise
        ready = {"frame_type": "ready"}
        if storage_associations is not None:
            ready["storage_associations"] = list(storage_associations)
        self._write(ready)
        try:
            await self._done
        finally:
            if on_close is not None:
                result = on_close()
                if asyncio.iscoroutine(result):
                    await result

    def shutdown(self):
        """Mark this client closed and schedule completion of its run wait when active."""
        self._closed = True
        if self._loop is not None and not self._loop.is_closed():
            self._loop.call_soon_threadsafe(self._fail_pending_on_transport_close, "sdk closed")
        if self._done is not None and not self._done.done() and self._loop is not None:
            self._loop.call_soon_threadsafe(self._done.set_result, True)

    def _next_seq(self):
        with self._lock:
            seq = self._seq
            self._seq += 1
        return seq

    def _causal_context(self):
        current = _HANDLER_SCOPE.get()
        if current is None or current[0].domain is not self:
            return {"root": True}
        scope, period = current
        context = {"message_id": scope.message_id}
        if not scope.active:
            context["expired"] = True
        elif period is not None and period["active"]:
            context["period_instance"] = period["id"]
        return context

    def _scope_event(self, event, scope, **fields):
        try:
            self._write({"frame_type": "log", "record": {}, "context": {
                "event": event, "message_id": scope.message_id, **fields,
            }})
        except (OSError, ValueError):
            self._stats["dropped_frames"] += 1

    def capture_context(self):
        """Capture the current handler scope for an explicitly scheduled task or thread."""
        current = _HANDLER_SCOPE.get()
        if current is None or current[0].domain is not self or not current[0].active:
            raise RuntimeError("no active handler scope")

        @contextmanager
        def inherited():
            token = _HANDLER_SCOPE.set(current)
            try:
                yield
            finally:
                _HANDLER_SCOPE.reset(token)

        return inherited()

    @contextmanager
    def period(self, name):
        """Observe one directly nested handler period."""
        current = _HANDLER_SCOPE.get()
        if current is None or current[0].domain is not self or not current[0].active or current[1] is not None:
            raise RuntimeError("period requires an active handler and cannot be nested")
        if not isinstance(name, str) or re.fullmatch(r"[A-Za-z0-9_-]+", name) is None:
            raise ValueError("invalid period name")
        scope = current[0]
        scope.next_period += 1
        instance = scope.next_period
        period = {"id": instance, "active": True}
        token = _HANDLER_SCOPE.set((scope, period))
        self._scope_event("period_start", scope, period_instance=instance, name=name)
        status = "failed"
        try:
            yield
            status = "completed"
        except asyncio.CancelledError:
            status = "cancelled"
            raise
        finally:
            period["active"] = False
            _HANDLER_SCOPE.reset(token)
            self._scope_event("period_finish", scope, period_instance=instance, status=status)

    # ── 传输 ──────────────────────────────────────────────────────────
    def _write(self, frame, *, handler_result=False):
        if self._closed or self._write_pipe is None:
            self._stats["dropped_frames"] += 1
            return False
        if frame["frame_type"] == "send":
            frame = {**frame, "context": self._causal_context()}
        try:
            encoded = json.dumps(
                frame, ensure_ascii=False,
                allow_nan=not (handler_result or frame["frame_type"] == "stream_chunk"),
            )
            line = (encoded + "\n").encode("utf-8")
            if len(line) > _MAX_IPC_FRAME and "context" in frame and frame["frame_type"] in ("send", "log"):
                frame = {key: value for key, value in frame.items() if key != "context"}
                line = (json.dumps(frame, ensure_ascii=False) + "\n").encode("utf-8")
        except (TypeError, ValueError, RecursionError) as error:
            if not handler_result:
                raise
            failure = {**frame, "status": "execution_failed", "data": _handler_exception(error)}
            line = (json.dumps(failure, ensure_ascii=False) + "\n").encode("utf-8")
        if (len(line) > _MAX_IPC_FRAME and frame["frame_type"] == "receipt"
                and frame["status"] in ("completed", "execution_failed")):
            failure = {
                **frame,
                "status": "execution_failed",
                "data": {
                    "error": "response_too_large",
                    "actual_bytes": len(line),
                    "limit_bytes": _MAX_IPC_FRAME,
                },
            }
            line = (json.dumps(failure, ensure_ascii=False) + "\n").encode("utf-8")
        if len(line) > _MAX_IPC_FRAME and frame["frame_type"] == "stream_chunk":
            raise DomainExecutionFailed({
                "error": "response_too_large", "actual_bytes": len(line), "limit_bytes": _MAX_IPC_FRAME,
            })
        with self._lock:
            self._write_pipe.write(line)
        return True

    def _deliver_sync_receipt(self, frame):
        """同步桥回执在 reader 线程直接交付，避免 close/open 阻塞事件循环。"""
        message_id = frame.get("message_id")
        seq = frame.get("seq")
        status = frame.get("status")
        if not isinstance(message_id, str) or status not in {"sent", "received", "started", *TERMINAL}:
            return False
        if seq in self._sync_pending:
            waiter = self._sync_pending.pop(seq)
            waiter["message_id"] = message_id
            if status in TERMINAL:
                waiter["frame"] = frame
                waiter["event"].set()
            else:
                self._sync_waiters[message_id] = waiter
            return True
        waiter = self._sync_waiters.get(message_id)
        if waiter is not None:
            if status in TERMINAL:
                self._sync_waiters.pop(message_id, None)
                waiter["frame"] = frame
                waiter["event"].set()
            return True
        return False

    def _read_loop(self):
        buffer = b""
        reason = "read loop ended"
        while not self._closed:
            try:
                chunk = os.read(self._read_pipe.fileno(), 8192)
            except Exception as error:  # noqa: BLE001
                reason = f"read failed: {error}"
                break
            if not chunk:
                reason = "read stream closed"
                break
            buffer += chunk
            while b"\n" in buffer:
                raw, buffer = buffer.split(b"\n", 1)
                raw = raw.strip()
                if not raw:
                    continue
                try:
                    frame = json.loads(raw.decode("utf-8"))
                except Exception:  # noqa: BLE001
                    self._stats["malformed_frames"] += 1
                    continue
                if frame.get("frame_type") == "receipt" and self._deliver_sync_receipt(frame):
                    continue
                if self._loop is not None:
                    # 不阻塞读线程：处理器里可能再发 request，需要读线程继续处理回执。
                    asyncio.run_coroutine_threadsafe(self._handle(frame), self._loop)
        self._on_transport_closed(reason)

    # transport_closed 结束本地等待，不证明内核已提交权威终态，也不证明远端没有副作用。
    # 见 SDK_CONTRACT.md 的 Local Transport Safeguards。
    def _on_transport_closed(self, reason):
        if self._transport_closed:
            return
        self._transport_closed = True
        loop = self._loop
        if loop is None or loop.is_closed():
            return
        loop.call_soon_threadsafe(self._fail_pending_on_transport_close, reason)

    def _fail_pending_on_transport_close(self, reason):
        error = DomainRequestError("transport_closed", {"submitted": True, "reason": reason})
        for entry in list(self._pending.values()):
            if not entry["future"].done():
                entry["future"].set_exception(error)
        self._pending.clear()
        self._orphans.clear()
        for producer in self._stream_producers.values():
            producer["cancelled"].cancel()
            credit = producer["credit"]
            if credit is not None and not credit.done():
                credit.cancel()
        self._stream_producers.clear()
        for message_id, result in list(self._results.items()):
            if result["waiters"] and not result["future"].done():
                result["future"].set_exception(error)
            self._results.pop(message_id, None)

    async def _handle(self, frame):
        if frame.get("frame_type") == "ready_result":
            if self._events.get("ready_result"):
                self._emit("ready_result", frame)
            elif frame.get("association_status") == "rejected":
                print(f"Storage association declaration rejected: {frame.get('association_warnings')}", file=sys.stderr)
            return
        if frame.get("frame_type") == "receipt":
            self._receive_result(frame)
            self._emit("receipt", frame)
            return
        if frame.get("frame_type") == "stream_chunk":
            consumer = self._stream_consumers.get(frame["seq"])
            if consumer is not None:
                consumer["chunks"].put_nowait(frame)
            return
        if frame.get("frame_type") == "stream_credit":
            producer = self._stream_producers.get(frame["message_id"])
            if producer is not None and producer["index"] == frame["index"]:
                credit = producer["credit"]
                if credit is not None and not credit.done():
                    credit.set_result(None)
            return
        if frame.get("frame_type") == "cancel_invocation":
            producer = self._stream_producers.get(frame["message_id"])
            if producer is not None and not producer["cancelled"].done():
                details = {"error": "stream_cancelled", "cause": frame["cause"]}
                producer["cancelled"].set_result(details)
                credit = producer["credit"]
                if credit is not None and not credit.done():
                    credit.set_exception(DomainExecutionFailed(details))
            return
        if frame.get("frame_type") != "deliver":
            return
        kind = SYSTEM_EVENTS.get((frame.get("target"), frame.get("message_type")))
        if kind is not None:
            self._emit(kind, frame.get("data") or {})
            return
        await self._dispatch(frame)

    def _receive_result(self, frame):
        message_id = frame.get("message_id")
        target = frame.get("target")
        status = frame.get("status")
        if not isinstance(message_id, str):
            return
        if status not in {"sent", "received", "started", *TERMINAL}:
            # 内核给出了 SDK 不认识的状态：计入可观测计数，绝不静默当作非终态。
            self._stats["unknown_statuses"] += 1
            return
        seq = frame.get("seq")
        # 同步桥（close/open 路径）：不经过 asyncio future，直接唤醒等待线程。
        if seq in self._sync_pending:
            waiter = self._sync_pending.pop(seq)
            waiter["message_id"] = message_id
            if status in TERMINAL:
                waiter["frame"] = frame
                waiter["event"].set()
            else:
                self._sync_waiters[message_id] = waiter
            return
        waiter = self._sync_waiters.get(message_id)
        if waiter is not None:
            if status in TERMINAL:
                self._sync_waiters.pop(message_id, None)
                waiter["frame"] = frame
                waiter["event"].set()
            return
        # 本地已停止等待的提交同样要认出归属：内核已经发出的回执不能被丢弃。
        entry = self._pending.get(seq) or self._orphans.get(seq)
        claimed = False
        if entry and target not in entry["ids"] and target in entry["targets"]:
            entry["ids"][target] = message_id
            self._results[message_id] = {
                "target": target,
                "future": self._loop.create_future(),
                "waiters": 0,
                "orphan": seq in self._orphans,
            }
            claimed = True
            if len(entry["ids"]) == len(entry["targets"]):
                if not entry["future"].done():
                    entry["future"].set_result([entry["ids"][t] for t in entry["targets"]])
                self._orphans.pop(seq, None)
        result = self._results.get(message_id)
        if result and result["target"] == target and not result["future"].done() and status in TERMINAL:
            result["future"].set_result(frame)
            if result["orphan"] and not result["waiters"]:
                self._results.pop(message_id)
        if not claimed and not result:
            # 回执找不到当前连接的待处理归属。
            self._stats["unmatched_receipts"] += 1

    async def _dispatch(self, frame):
        message_id = frame.get("message_id")
        target = frame.get("target", "")
        name = target.split(".", 1)[-1]
        fn = self._handlers.get(name)
        if fn is None:
            self.report_receipt(
                message_id, target, "target_invalid", {"error": "unknown handler"}
            )
            return
        self.report_receipt(message_id, target, "received")
        self.report_receipt(message_id, target, "started")
        cancelled = None
        if frame.get("result_mode") == "stream":
            cancelled = asyncio.get_running_loop().create_future()
            self._stream_producers[message_id] = {
                "index": 0, "credit": None, "lock": asyncio.Lock(), "cancelled": cancelled,
            }
        status = "completed"
        try:
            frame["data"] = await self._decode_files(frame.get("data"))
            scope = _HandlerScope(self, message_id)
            token = _HANDLER_SCOPE.set((scope, None))
            self._scope_event("handler_enter", scope)
            outcome = "failed"
            try:
                result = fn(_Message(frame, cancelled))
                if asyncio.iscoroutine(result):
                    result = await result
                outcome = "completed"
            except asyncio.CancelledError:
                outcome = "cancelled"
                raise
            finally:
                scope.active = False
                _HANDLER_SCOPE.reset(token)
                self._scope_event("handler_exit", scope, status=outcome)
        except DomainExecutionFailed as error:
            status, result = "execution_failed", error.payload
        except Exception as error:  # noqa: BLE001
            status, result = "execution_failed", _handler_exception(error)
        finally:
            self._stream_producers.pop(message_id, None)
        self._report_receipt(message_id, target, status, result, handler_result=True)


def _handler_exception(error):
    try:
        reason = str(error)
    except Exception:  # noqa: BLE001
        reason = "could not format exception"
    reason = str.encode(reason, "utf-8", errors="backslashreplace").decode("utf-8")
    return {"error": "handler_exception", "reason": reason}


SYSTEM_EVENTS = {
    ("kernel.logger", "LogEvent"): "log",
    ("kernel.notify", "NotifyEvent"): "notify",
    ("kernel.observer", "ObservationEvent"): "observation",
    ("kernel.events", "DomainEvent"): "domain_event",
    ("kernel.telemetry", "TelemetryEvent"): "telemetry",
}


class _Message:
    """处理器收到的消息视图（只读）。"""

    def __init__(self, frame, cancelled=None):
        self._frame = frame
        self._cancelled = cancelled

    async def wait_cancelled(self):
        """Wait for the kernel to cancel this streaming invocation."""
        if self._cancelled is None:
            raise ValueError("message has no active result stream")
        return await asyncio.shield(self._cancelled)

    @property
    def message_id(self):
        return self._frame.get("message_id")

    @property
    def session_id(self):
        """The kernel-assigned session ID for a session operation."""
        return (self._frame.get("session") or {}).get("session_id")

    @property
    def opening(self):
        """Whether this operation is opening the session."""
        return (self._frame.get("session") or {}).get("opening", False)

    @property
    def target(self):
        return self._frame.get("target", "")

    @property
    def message_type(self):
        return self._frame.get("message_type", "")

    @property
    def source_domain(self):
        return self._frame.get("source_domain", "")

    @property
    def params(self):
        return self._frame.get("params") or {}

    @property
    def data(self):
        return self._frame.get("data", {})


class _Logger:
    """唯一的日志实现：把记录发给 `kernel.logger`。"""

    def __init__(self, domain):
        self._domain = domain

    def _log(self, level, message, **fields):
        # 日志走**专用 log 帧**，不是 `send`：它不分配消息身份、不产生四阶段回执，
        # 由内核直接注入 hub_logs / 活动进度表 / 订阅流。
        # `phase`、`ephemeral`、`key`、`frac`、`waiting`、`done`、`state`、`console_only`
        # 都是 LogRecord 字段，直接作为关键字参数传进来即可。
        record = {
            "level": level,
            "layer": fields.pop("layer", "DOMAIN"),
            "component": fields.pop("component", self._domain.domain),
            "message": message,
            **fields,
        }
        self._domain._write({
            "frame_type": "log", "record": record, "context": self._domain._causal_context(),
        })

    def debug(self, message, **fields):
        """Write a DEBUG log frame with optional structured fields."""
        self._log("debug", message, **fields)

    def info(self, message, **fields):
        """Write an INFO log frame. Omitted layer and component default to DOMAIN and the domain ID."""
        self._log("info", message, **fields)

    def warn(self, message, **fields):
        """Write a WARN log frame with optional structured fields."""
        self._log("warn", message, **fields)

    def error(self, message, **fields):
        """Write an ERROR log frame with optional structured fields."""
        self._log("error", message, **fields)


class _FileNamespace:
    """Local mapping from virtual paths to flat files under a root directory."""

    def __init__(self, root, submit, prefix="vfs://"):
        """Initialize a local path mapping with an absolute root and the selected prefix."""
        self.root = os.path.abspath(root)
        self._submit = submit
        self.prefix = prefix
        self._cache = {}
        self._by_physical = {}

    def matches(self, path):
        """Check whether a string starts with this namespace's prefix."""
        return isinstance(path, str) and path.startswith(self.prefix)

    def normalize(self, path):
        """Normalize separators and strip empty, dot and parent components. An empty name becomes unnamed."""
        raw = str(path)[len(self.prefix) :].replace("\\", "/").lstrip("/")
        parts = [part for part in raw.split("/") if part not in ("", ".", "..")]
        return "/".join(parts) or "unnamed"

    def resolve(self, path, for_write):
        """Resolve a cached path. A missing read raises FileNotFoundError. A missing write allocates an ID and calls submit."""
        virtual = self.normalize(path)
        physical = self._cache.get(virtual)
        if physical is None:
            if not for_write:
                raise FileNotFoundError("virtual file not found: " + str(path))
            object_id = uuid.uuid4().hex
            physical = os.path.join(self.root, object_id)
            os.makedirs(self.root, exist_ok=True)
            self._cache[virtual] = physical
            self._by_physical[os.path.abspath(physical)] = object_id
            self._submit(virtual, object_id)
        return physical

    def object_id(self, path):
        """Look up a cached object ID by virtual path, or return None."""
        physical = self._cache.get(self.normalize(path))
        return self._by_physical.get(os.path.abspath(physical)) if physical else None

    def object_id_for_physical(self, physical):
        """Look up a cached object ID by physical path, or return None."""
        try:
            return self._by_physical.get(os.path.abspath(physical))
        except Exception:  # noqa: BLE001
            return None
