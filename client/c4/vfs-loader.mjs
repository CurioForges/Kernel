// Optional C4 loader: node --import ./c4/vfs-loader.mjs domain.mjs
import { register } from "node:module";

if (!globalThis.__atelierVfsLoaded) {
  globalThis.__atelierVfsLoaded = true;
  register("./vfs-hooks.mjs", import.meta.url);
}
