"""Temporary C4 file hooks. The host supplies request and synchronous call functions."""
import io
import os
import time
import uuid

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


class Files:
    def __init__(self, *, call=None, request=None):
        if call is not None:
            self._call = call
        if request is not None:
            self.request = request
        self._vfs_files = {}
        self._staging_files = {}

    def _sync_request(self, target, message_type, params):
        return self._call("request", target=target, message_type=message_type,
                          params=params, timeout_ms=15000)["data"]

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
                try:
                    meta = await self.get_object(ref["virtual_path"], ref.get("owner"))
                except DomainRequestError as error:
                    raise DomainExecutionFailed({"error": "handler_exception", "reason": error.status,
                                                 "cause": error.data}) from error
                try:
                    handle = open(meta["physical_path"], "rb+")
                except OSError as error:
                    error.strerror = (
                        f"open object owner={meta['owner']!r}, virtual_path={meta['virtual_path']!r}, "
                        f"physical_path={meta['physical_path']!r} in mode 'rb+': "
                        f"{type(error).__name__}: {error.strerror}"
                    )
                    raise
                return self._attach(handle, meta)
            return {key: await self._decode_files(item) for key, item in value.items()}
        if isinstance(value, list):
            return [await self._decode_files(item) for item in value]
        return value
