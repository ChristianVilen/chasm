"""Prepare chasm checks on the client and launch them locally without rroute."""

import json
import os
import subprocess
import sys


def prepare(mode, root):
    result = {}
    if "CHASM_BLESS" in os.environ:
        result["local_only"] = "CHASM_BLESS writes fixtures in this checkout"
    if mode == "changed":
        packages = subprocess.check_output(
            ["scripts/changed-packages"], cwd=root, stdin=subprocess.DEVNULL, text=True
        )
        result["env"] = {"CHASM_CHANGED_PACKAGES": packages.rstrip("\n")}
    elif mode == "nextest":
        result["env"] = {"CHASM_CHECK_ROOT": root}
    return result


def run_local(args):
    # Use the local entry points and working directories from rroute.toml.
    if not args or args[0] not in ("check", "check-all", "app", "check-pkg", "nextest"):
        sys.exit("route-check: expected check, check-all, app, check-pkg or nextest")
    kind, *args = args
    if args and args.pop(0) != "--":
        sys.exit("route-check: separate check arguments with --")

    git_root = subprocess.check_output(["git", "rev-parse", "--show-toplevel"])
    root = os.path.realpath(os.fsdecode(git_root.removesuffix(b"\n")))
    mode = "changed" if kind == "check" else kind
    env = os.environ | prepare(mode, root).get("env", {}) | {"RROUTE_SIDE": "local"}
    if kind == "nextest":
        argv = [os.path.join(root, "scripts/nextest"), *args]
    else:
        os.chdir(root)
        argv = ["scripts/check-command", kind, *args]
    os.execve(argv[0], argv, env)


try:
    if sys.argv[1:2] == ["--local"]:
        run_local(sys.argv[2:])
    mode = sys.argv[1] if len(sys.argv) > 1 else ""
    print(json.dumps(prepare(mode, os.getcwd())))
except subprocess.CalledProcessError as error:
    sys.exit(error.returncode)
except OSError as error:
    sys.exit(f"prepare-check: {error}")
