#!/usr/bin/env python3
"""发版一致性检查：版本号单一来源、发版说明存在且不是归档件。

在打 tag 之前就应该绿，否则发出去的包版本号与说明会对不上。
"""
import io
import os
import re
import sys

# The hosted Windows console may default to CP1252; version diagnostics are UTF-8.
for stream in (sys.stdout, sys.stderr):
    stream.reconfigure(encoding="utf-8", errors="backslashreplace")

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
problems = []


def read(path):
    with io.open(os.path.join(ROOT, path), "r", encoding="utf-8") as f:
        return f.read()


def check(condition, message):
    if not condition:
        problems.append(message)


cargo = re.search(r'^version = "([^"]+)"', read("Cargo.toml"), re.M).group(1)
lock = re.search(r'name = "atelier_kernel"\nversion = "([^"]+)"', read("Cargo.lock")).group(1)
client = re.search(r'^version = "([^"]+)"', read("client/Cargo.toml"), re.M).group(1)
for name, value in (("Cargo.lock", lock), ("client/Cargo.toml", client)):
    check(value == cargo, f"{name} version {value} differs from kernel {cargo}")

notes = "docs/releases/RELEASE_%s.md" % cargo
if not os.path.exists(os.path.join(ROOT, notes)):
    problems.append("缺少当前版本的发布说明：%s" % notes)
else:
    head = read(notes).lstrip().splitlines()[0]
    check("归档" not in head and "不代表当前契约" not in head,
          "%s 首行带归档横幅，会让 GitHub Release 正文以「不代表当前契约」开头" % notes)

if problems:
    print("发版检查未通过 %d 项：" % len(problems))
    for p in problems:
        print("  - " + p)
    sys.exit(1)

print("发版检查通过：版本号 %s 在内核、客户端及锁文件中一致，发版说明就位。" % cargo)
