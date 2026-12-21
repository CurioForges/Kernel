const fs = require("node:fs");
const path = require("node:path");
const [project, expected, mode, symbol] = process.argv.slice(1);
const location = path.join(project, "node_modules", "atelier-sdk");
const manifest = path.join(location, "package.json");
const result = { runtime_version: process.versions.node };
if (fs.existsSync(manifest)) {
  const real = fs.realpathSync(location);
  const relative = path.relative(project, real);
  if (relative === ".." || relative.startsWith(".." + path.sep) || path.isAbsolute(relative)) {
    throw new Error("Atelier SDK resolves outside the project: " + real);
  }
  const metadata = JSON.parse(fs.readFileSync(manifest, "utf8"));
  if (metadata.name !== "atelier-sdk") throw new Error("Invalid Atelier SDK package name");
  result.version = metadata.version;
  result.location = real;
  if (result.version === expected) {
    const sdk = require(real);
    result.help_available = typeof sdk.describe === "function";
    if (mode === "help" && result.help_available) {
      try {
        result.description = sdk.describe(symbol || undefined);
      } catch (err) {
        if (!(err instanceof RangeError)) throw err;
        result.unknown_symbol = true;
      }
    }
  }
}
process.stdout.write(JSON.stringify(result));
