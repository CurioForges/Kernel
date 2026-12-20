"""Offline descriptions of the Python SDK's public source declarations."""

import ast
import inspect
import sys
import tokenize
from io import StringIO
from pathlib import Path


def _signature(source, node):
    text = ast.get_source_segment(source, node)
    if isinstance(node, ast.ClassDef):
        return text.splitlines()[0].rstrip(":")
    if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
        lines = text.splitlines(keepends=True)
        depth = 0
        for token in tokenize.generate_tokens(StringIO(text).readline):
            if token.type != tokenize.OP:
                continue
            if token.string == ":" and depth == 0:
                line, column = token.start
                return ("".join(lines[:line - 1]) + lines[line - 1][:column]).strip()
            depth += (token.string in "([{") - (token.string in ")]}")
    return text


def describe(symbol=None):
    """Return public declarations, or one exact name such as AtelierDomain.send.

    Raises KeyError when the name is absent. This does not create a domain.
    """
    module = sys.modules[__package__]
    entries = []

    def add(name, source, node, kind):
        entries.append({
            "name": name, "kind": kind, "signature": _signature(source, node),
            "documentation": ast.get_docstring(node) or "" if isinstance(
                node, (ast.ClassDef, ast.FunctionDef, ast.AsyncFunctionDef)
            ) else "",
        })

    source = Path(module.__file__).read_text(encoding="utf-8")
    for node in ast.parse(source).body:
        if not isinstance(node, ast.ClassDef):
            continue
        if node.name.startswith("_") and node.name not in (
            "_Message", "_Logger", "_FileNamespace", "_OptionalHandlerDirectoryFields"
        ):
            continue
        add(node.name, source, node, "class")
        for member in node.body:
            if isinstance(member, ast.AnnAssign) and isinstance(member.target, ast.Name):
                add(node.name + "." + member.target.id, source, member, "field")
            if isinstance(member, (ast.FunctionDef, ast.AsyncFunctionDef)) and (
                not member.name.startswith("_") or member.name == "__init__"
            ):
                kind = "property" if any(
                    isinstance(d, ast.Name) and d.id == "property" for d in member.decorator_list
                ) else "method"
                add(node.name + "." + member.name, source, member, kind)
                if member.name == "__init__":
                    for statement in member.body:
                        if isinstance(statement, (ast.Assign, ast.AnnAssign)):
                            targets = statement.targets if isinstance(statement, ast.Assign) else [statement.target]
                            for target in targets:
                                if (isinstance(target, ast.Attribute) and isinstance(target.value, ast.Name)
                                        and target.value.id == "self" and not target.attr.startswith("_")):
                                    add(node.name + "." + target.attr, source, statement, "field")

    own_source = inspect.getsource(sys.modules[__name__])
    own_api = next(n for n in ast.parse(own_source).body if getattr(n, "name", None) == describe.__name__)
    add(describe.__name__, own_source, own_api, "function")
    if symbol is not None:
        entries = [entry for entry in entries if entry["name"] == symbol]
        if not entries:
            raise KeyError(symbol)
    return {"language": "python", "version": module.__version__, "entries": entries}
