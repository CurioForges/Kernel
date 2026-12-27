"use strict";

const fs = require("node:fs");
const path = require("node:path");

// Split the SDK declaration file at top-level statement boundaries. Quoted
// strings and comments never affect nesting. Class/interface members are read
// separately so overloads and object-valued parameters stay intact.
function declarations(source) {
  const tokens = /\/\*[\s\S]*?\*\/|\/\/[^\n]*|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|[(){}\[\];]/g;
  const parts = [];
  let start = 0;
  let depth = 0;
  for (const { 0: token, index } of source.matchAll(tokens)) {
    if (token.length !== 1) continue;
    if ("({[".includes(token)) depth++;
    if (")}]".includes(token)) depth--;
    const header = source.slice(start, index).trimStart();
    if (depth === 0 && (token === ";" ||
        (token === "}" && /^(?:(?:\/\*[\s\S]*?\*\/|\/\/[^\n]*|\s)+)?export (?:declare )?(?:class|interface)\b/.test(header)))) {
      parts.push(source.slice(start, index + 1));
      start = index + 1;
    }
  }
  return parts;
}

function splitDocumentation(part) {
  const docs = [];
  const signature = part.trim().replace(/^(?:(?:\/\*([\s\S]*?)\*\/|\/\/([^\n]*))\s*)+/, (comments) => {
    for (const comment of comments.matchAll(/\/\*([\s\S]*?)\*\/|\/\/([^\n]*)/g)) {
      if (comment[1]?.startsWith("*")) {
        docs.push(comment[1].replace(/^\s*\* ?/gm, "").trim());
      }
    }
    return "";
  });
  return { signature, documentation: docs.join("\n") };
}

function describe(symbol) {
  const api = require("./index.js");
  const source = fs.readFileSync(path.join(__dirname, "index.d.ts"), "utf8").replace(/\r\n/g, "\n");
  const entries = [];
  for (const declaration of declarations(source)) {
    const entry = splitDocumentation(declaration);
    const match = /^export (?:declare )?(class|interface|type|function) (\w+)/.exec(entry.signature);
    if (!match) throw new Error(`Unsupported SDK declaration: ${entry.signature}`);
    const [, kind, name] = match;
    entries.push({ name, kind, ...entry });
    if (kind !== "class" && kind !== "interface") continue;
    const klass = api[name];
    const body = entry.signature.slice(entry.signature.indexOf("{") + 1, -1);
    for (const declaration of declarations(body)) {
      const member = splitDocumentation(declaration);
      const match = /^(?:readonly )?(\w+)\s*[?<(\[:]/.exec(member.signature);
      if (!match) continue; // Index signature.
      const key = match[1];
      const method = key === "constructor" ? klass
        : klass && Object.getOwnPropertyDescriptor(klass.prototype, key)?.value;
      if (typeof method === "function") {
        const source = Function.prototype.toString.call(method);
        const match = /^(?:class[^\n]*\{\s*)?((?:async )?\w+\([^\n]*?\))\s*\{/.exec(source);
        if (match) member.implementation = match[1];
      }
      entries.push({ name: `${name}.${key}`, kind: (member.signature.startsWith(key + "(") || member.signature.startsWith(key + "<")) ? "method" : "field", ...member });
    }
  }

  const selected = symbol === undefined ? entries : entries.filter((entry) => entry.name === symbol);
  if (selected.length === 0) throw new RangeError(`Unknown SDK symbol: ${symbol}`);
  return { language: "node", version: require("./package.json").version, entries: selected };
}

module.exports = describe;
