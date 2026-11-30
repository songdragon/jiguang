"""Behavior checks for the small live fixtures, with a restricted Python subset."""

import ast
import sys
from pathlib import Path


NODES = (
    ast.Module, ast.FunctionDef, ast.arguments, ast.arg, ast.Return, ast.If,
    ast.IfExp, ast.Compare, ast.Name, ast.Load, ast.Constant, ast.BinOp,
    ast.Gt, ast.GtE, ast.Lt, ast.LtE, ast.Eq, ast.NotEq, ast.Is, ast.IsNot,
    ast.FloorDiv, ast.Add, ast.Sub, ast.UnaryOp, ast.Not, ast.USub,
)


def parse(path):
    with Path(path).open("rb") as source:
        contents = source.read(4097)
    if len(contents) > 4096:
        raise ValueError(f"{path} exceeds the fixture size limit")
    return ast.parse(contents, filename=path)


def load_function(name, settings=None):
    tree = parse("app.py")
    scope = {"__builtins__": {}}
    if settings is not None:
        imports = [node for node in tree.body if isinstance(node, ast.ImportFrom)]
        if len(imports) != 1 or imports[0].level != 0 or imports[0].module != "settings":
            raise ValueError("Import DEFAULT_RETRIES from settings.py")
        if len(imports[0].names) != 1 or imports[0].names[0].name != "DEFAULT_RETRIES":
            raise ValueError("Import only DEFAULT_RETRIES from settings.py")
        scope[imports[0].names[0].asname or "DEFAULT_RETRIES"] = settings
        tree.body.remove(imports[0])
    if len(tree.body) != 1 or not isinstance(function := tree.body[0], ast.FunctionDef):
        raise ValueError("Expected a single function")
    if function.name != name or any(type(node) not in NODES for node in ast.walk(tree)):
        raise ValueError("Keep the fixture as a small function with no external calls")
    if any(isinstance(node, ast.Constant) and type(node.value) not in (int, bool, type(None))
           for node in ast.walk(tree)):
        raise ValueError("Expected integer, boolean or None constants")
    exec(compile(tree, "app.py", "exec"), scope)
    return scope[name]


def default_retries():
    body = parse("settings.py").body
    if len(body) == 1 and isinstance(item := body[0], ast.Assign) and len(item.targets) == 1:
        key = item.targets[0]
        if isinstance(key, ast.Name) and key.id == "DEFAULT_RETRIES":
            value = ast.literal_eval(item.value)
            if type(value) is int:
                return value
    raise ValueError("Define DEFAULT_RETRIES as one integer in settings.py")


def check(case, private):
    if case == "age-boundary":
        adult = load_function("adult")
        for age in ((0, 16, 18, 19, 100) if private else (17, 18)):
            if adult(age) is not (age >= 18):
                raise ValueError(f"Wrong classification for age {age}")
    elif case == "boundary-regression":
        allowed = load_function("allowed")
        for age in ((0, 6, 7, 8, 16) if private else (6, 7)):
            if allowed(age) is not (age <= 7):
                raise ValueError(f"Wrong classification for age {age}")
    elif case == "cross-file-default":
        default = default_retries()
        if default != 3:
            raise ValueError("The configured retry default must be 3")
        for value in ((default, 6) if private else (default,)):
            retries = load_function("retries", value)
            if retries() != value or retries(0) != 0 or retries(9) != 9:
                raise ValueError("Honor the module default and preserve explicit values")
    else:
        raise ValueError(f"Unknown fixture {case}")


if __name__ == "__main__":
    try:
        check(sys.argv[1], sys.argv[2] == "external")
    except (SyntaxError, TypeError, ValueError, NameError, OSError) as error:
        sys.exit(str(error))
    print("Behavior checks passed")
