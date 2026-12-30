const fs = require("node:fs");
const net = require("node:net");
const { setTimeout: delay } = require("node:timers/promises");
const [sdk, prefix, domain, mode] = process.argv.slice(2);
const { AtelierDomain } = require(sdk);
const app = new AtelierDomain(domain);

async function gate(suffix) {
  while (!fs.existsSync(prefix + suffix)) await delay(10);
}

function record(suffix, data) {
  fs.appendFileSync(prefix + suffix, JSON.stringify(data) + "\n");
}

app.onDomainEvent(async (event) => {
  record(".events", event);
  if (mode === "initial" && event.kind === "snapshot_complete") await gate(".release");
  if (event.kind === "change") await app.request("kernel.runtime", "QueryRuntime", { domain }, {});
  record(".done", event.sequence);
});

app.handler("fixture", async ({ data }) => {
  if (data.op === "subscribe") return app.subscribeDomainEvents();
  if (data.op === "unsubscribe") return app.unsubscribeDomainEvents();
  // Simulate a crash without waiting for the running native call to drain.
  if (data.op === "fault") process.kill(process.pid, "SIGKILL");
  return { mode };
}, {
  purpose: "Exercise the SDK in an isolated managed process",
  version: 1,
  messages: [{
    message_type: "Fixture",
    params_schema: { const: {} },
    data_schema: { type: "object" },
    result_schema: { type: "object" },
    example: { params: {}, data: { op: "ping" }, result: { mode } },
  }],
});

app.runAsync({
  onStart: async () => {
    for (const address of Object.values(app.bindings)) {
      await new Promise((resolve, reject) => {
        const server = net.createServer((socket) => {
          socket.on("data", (request) => {
            if (request.toString() === "close\n") socket.end();
            else socket.write(mode + "\n");
          });
          socket.on("error", () => socket.destroy());
        });
        server.once("error", reject);
        server.listen(address.port, address.host, resolve);
      });
    }
    const one = await app.subscribeDomainEvents();
    const two = await app.subscribeDomainEvents();
    if (mode === "unsubscribe") await app.unsubscribeDomainEvents();
    fs.writeFileSync(prefix + ".ready", JSON.stringify([one, two]));
    await gate(".go");
    if (mode === "reject") throw new Error("fixture rejected readiness");
  },
}).catch((error) => {
  console.error(error);
  process.exit(23);
});
