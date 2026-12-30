"use strict";
const crypto = require("crypto");
const fs = require("fs");
const path = require("path");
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

class Files {
  constructor({domain, request, logger} = {}) {
    if (request) Object.assign(this, {domain, request, logger});
    this._vfsFiles = new Map();
    this._stagingFiles = new Map();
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
    this._adopt(virtualPath, staging).catch(error => this.logger.error(String(error)));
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
        sdk.deleteObject(vp).catch(error => sdk.logger.error(String(error)));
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
          sdk.deleteObject(vp).catch(error => sdk.logger.error(String(error)));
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
        sdk._adopt(vp, staging).catch((error) => sdk.logger.error(`vfs 归档失败 ${vp}: ${error.message}`));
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

}
module.exports = { Files, DomainRequestError, DomainExecutionFailed, handlerException };
