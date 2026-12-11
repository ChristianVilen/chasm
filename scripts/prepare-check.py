"""Prepare chasm checks on the client, where the checkout has Git history."""

import json
import os
import subprocess
import sys

result = {}
if "CHASM_BLESS" in os.environ:
    result["local_only"] = "CHASM_BLESS writes fixtures in this checkout"
if sys.argv[1:2] == ["changed"]:
    try:
        packages = subprocess.check_output(["scripts/changed-packages"], text=True)
    except subprocess.CalledProcessError as error:
        sys.exit(error.returncode)
    result["env"] = {"CHASM_CHANGED_PACKAGES": packages.rstrip("\n")}
elif sys.argv[1:2] == ["nextest"]:
    result["env"] = {"CHASM_CHECK_ROOT": os.getcwd()}
print(json.dumps(result))
