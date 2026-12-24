# SPDX-License-Identifier: AGPL-3.0-only
# Copyright (C) Ember contributors. See LICENSE.
"""Runs the Python library for the tests: one JSON line for each link."""

import dataclasses
import json
import os
import re
import sys
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "python"))
from accept_ember import Ember, EmberError, status_text  # noqa: E402


def camel(v):
    """The same shape the JavaScript library has."""
    if isinstance(v, dict):
        return {re.sub(r"_(.)", lambda m: m[1].upper(), k): camel(x) for k, x in v.items()}
    if hasattr(v, "isoformat"):
        return v.strftime("%Y-%m-%dT%H:%M:%S.000Z")
    return v


for link in sys.argv[1:]:
    try:
        ember = Ember(
            os.environ["EMBER_SERVER"],
            os.environ.get("EMBER_PROGRAM"),
            os.environ.get("EMBER_PROGRAM_KEY"),
            timeout_secs=float(os.environ.get("EMBER_TIMEOUT", "20")),
        )
        receipt = ember.check(link)
        out = {f.name: getattr(receipt, f.name) for f in dataclasses.fields(receipt)}
        window = out.pop("window")
        out = camel({**out, "time": vars(receipt.time), "program": receipt.program and vars(receipt.program)})
        out["window"] = camel(dict(zip(("from", "to"), window))) if window else None
        print(json.dumps({"receipt": out, "text": status_text(receipt), "repr": repr(ember)}))
    except EmberError as e:
        cause = repr(e.__cause__)
        print(json.dumps({"code": e.code, "message": str(e), "cause": cause, "retry": e.retry_after_secs}))
