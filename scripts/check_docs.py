#!/usr/bin/env python3
"""文档与代码的对齐检查。

只做**可判定**的断言：文档里出现标识符、路径、常量、结构字段时，要求它在代码里真实存在。
不做语义判断——行为顺序、并发语义、性能承诺这类只能靠人工审阅。

每条规则都会统计"实际检查了多少处"，输出里一并打印：绿不等于全对，至少要知道看了什么。

环境变量：
  DOCS_CHECK_INCLUDE_ARCHIVE=1  把 docs/archive/ 也纳入（用来验证检查器是否灵敏；
                                归档里本来就允许出现已废弃的名字，正常门禁不开）
"""
import io
import os
import re
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
CURRENT_DOCS = os.path.join(ROOT, "docs", "current")
SKIP_DIRS = {"target", "node_modules", "tmp", ".git", "dist", "build"}
INCLUDE_ARCHIVE = os.environ.get("DOCS_CHECK_INCLUDE_ARCHIVE") == "1"
if not INCLUDE_ARCHIVE:
    SKIP_DIRS.add("archive")

problems = []
checked = {}


def fail(rule, where, detail):
    problems.append((rule, where, detail))


def count(rule, n=1):
    checked[rule] = checked.get(rule, 0) + n


def read(path):
    with io.open(path, "r", encoding="utf-8", errors="replace") as f:
        return f.read()


def walk_md():
    for dirpath, dirnames, filenames in os.walk(ROOT):
        if os.path.relpath(dirpath, ROOT) == os.path.join("docs", "versions"):
            dirnames[:] = []  # Check frozen history against its release, not this runtime.
        dirnames[:] = [d for d in dirnames if d not in SKIP_DIRS]
        for name in filenames:
            if name.endswith(".md"):
                yield os.path.join(dirpath, name)


def rel(path):
    return os.path.relpath(path, ROOT)


def src_text():
    out = []
    for dirpath, _dirnames, filenames in os.walk(os.path.join(ROOT, "src")):
        for name in filenames:
            if name.endswith(".rs"):
                out.append(read(os.path.join(dirpath, name)))
    return "\n".join(out)


# ── 参考集：从代码里抽出来的"真实存在的东西" ─────────────────────────────────
SRC = src_text()
CLI_SRC = "\n".join(
    read(os.path.join(ROOT, "src", file))
    for file in ("main.rs", "discovery_cli.rs")
)
ABI = read(os.path.join(ROOT, "client", "src", "abi.rs"))
DIRECT = read(os.path.join(ROOT, "client", "src", "abi", "direct.rs"))
HEADER = read(os.path.join(ROOT, "client", "include", "atelier.h"))
ABI_GUIDE = read(os.path.join(CURRENT_DOCS, "protocol", "CLIENT_ABI.md"))
sdk_members = set(re.findall(r'^\s+"([a-z_]+)" (?:=>|\|)', ABI, re.M))
sdk_members.update(re.findall(r'\| "([a-z_]+)" =>', ABI))
sdk_members |= {"mjs", "js", "py", "json", "rs", "handler"}
kernel_targets = set(re.findall(r'"(kernel\.[a-z_.]+)"', SRC))
env_names = set(re.findall(r'"(ATELIER_[A-Z0-9_]+)"', SRC + read(os.path.join(ROOT, "client", "build.rs"))))
cli_flags = set(re.findall(r'"(--[a-z][a-z-]*)"', CLI_SRC))

NEGATIVE = ("没有", "已移除", "旧版", "不再", "does not", "已删除", "不是", "无 ")

# ── 规则 1：相对链接必须能解析；并识别写坏的链接语法 ─────────────────────────
LINK = re.compile(r"\]\(([^)\s]+)(?:\s+\"[^\"]*\")?\)")
SUSPECT = re.compile(r"\]\(\(")

# ── 规则 2：文档里的 domain.<member> 必须在原生客户端 里存在 ───────────────────
MENTION = re.compile(r"\bdomain\.([A-Za-z_]\w*)")

# ── 规则 3：kernel.<target> 必须是协议里定义的内置目标 ───────────────────────
FILE_EXT = {"svg", "exe", "py", "js", "mjs", "json", "md", "db", "rs", "tgz", "whl",
            "toml", "lock", "pid", "html", "sh", "yml", "yaml"}
KTARGET = re.compile(r"\b(kernel\.[a-z_][a-z0-9_]*(?:\.[a-z_][a-z0-9_]*)*)\b")

# ── 规则 4 / 5 / 6 的正则 ────────────────────────────────────────────────────
ENVREF = re.compile(r"\b(ATELIER_[A-Z0-9_]+)\b")
SRCPATH = re.compile(r"`(src/[A-Za-z0-9_/]+\.rs)`")
FLAGREF = re.compile(r"`(--[a-z][a-z-]*)")

for path in walk_md():
    for lineno, line in enumerate(read(path).splitlines(), 1):
        where = "%s:%d" % (rel(path), lineno)

        for target in LINK.findall(line):
            count("link")
            if target.startswith(("http://", "https://", "mailto:", "#")):
                continue
            target = target.split("#", 1)[0]
            if not target:
                continue
            resolved = os.path.normpath(os.path.join(os.path.dirname(path), target))
            if not os.path.exists(resolved):
                fail("link", where, target)

        if SUSPECT.search(line):
            count("link-syntax")
            fail("link-syntax", where, line.strip()[:80])

        if os.path.relpath(path, ROOT).split(os.sep)[:2] in (["docs", "plans"], ["docs", "archive"]):
            continue  # Plans and completed engineering records are not current API assertions.

        for target in SRCPATH.findall(line):
            count("src-path")
            if not os.path.exists(os.path.join(ROOT, target)):
                fail("src-path", where, target)

        if any(word in line for word in ("已移除", "不再有任何作用")):
            flags = []
        else:
            flags = FLAGREF.findall(line)
        for flag in flags:
            count("cli-flag")
            if flag not in cli_flags and flag != "--help":
                fail("cli-flag", where, flag)

        # 否定句跳过：这些行是在说"没有 X / 已移除 X"，不该判成漂移
        if any(k in line for k in NEGATIVE):
            count("skipped-negative-lines")
            continue

        for name in MENTION.findall(line):
            count("sdk-member")
            if name not in sdk_members:
                fail("sdk-member", where, "domain." + name)

        for name in KTARGET.findall(line):
            if name.rsplit(".", 1)[-1] in FILE_EXT:
                continue
            count("kernel-target")
            if name not in kernel_targets:
                fail("kernel-target", where, name)

        for name in ENVREF.findall(line):
            count("env-var")
            if name not in env_names:
                fail("env-var", where, name)

# Check all exported entry points and commands against the public reference.
exports = set(re.findall(r"fn (atelier_\w+)\(", ABI + DIRECT))
declared = set(re.findall(r"(atelier_\w+)\(", HEADER))
if not exports or exports != declared:
    fail("abi", "client/include/atelier.h", str(exports ^ declared))
for name in sorted(exports | (sdk_members - {"mjs", "js", "py", "json", "rs", "handler"})):
    count("abi")
    if "`" + name + "`" not in ABI_GUIDE and "`" + name + "(" not in ABI_GUIDE:
        fail("abi", "protocol/CLIENT_ABI.md", name)

# The archive builder is shared by local, GitHub and Gitea builds.
builder = read(os.path.join(ROOT, "ci", "github_distribution.py"))
layout = read(os.path.join(CURRENT_DOCS, "operations", "VARIANT_GUIDE.md")).split("```text", 1)[-1].split("```", 1)[0]
for entry in ("atelier-kernel", "include", "domains", "c4", "docs", "atelier_client.dll",
              "libatelier_client.dylib", "libatelier_client.so"):
    count("release-layout")
    if '"' + entry + '"' not in builder:
        fail("release-layout", "ci/github_distribution.py", entry)
    if entry not in layout:
        fail("release-layout", "operations/VARIANT_GUIDE.md", entry)

# ── 输出 ────────────────────────────────────────────────────────────────────
ORDER = ("link", "link-syntax", "sdk-member", "kernel-target", "env-var", "src-path",
         "cli-flag", "abi", "release-layout", "skipped-negative-lines")

if problems:
    print("文档漂移 %d 处：" % len(problems))
    for rule, where, detail in problems[:80]:
        print("  [%s] %s  ->  %s" % (rule, where, detail))
    if len(problems) > 80:
        print("  ... 还有 %d 处" % (len(problems) - 80))
else:
    print("文档与代码对齐：以下断言全部通过。")

print("")
print("扫描 %d 个 markdown 文件；各类断言检查次数：" % len(list(walk_md())))
for rule in ORDER:
    print("  %-24s %d" % (rule, checked.get(rule, 0)))

sys.exit(1 if problems else 0)
