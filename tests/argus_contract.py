"""Check actual stdio tool schemas, including a simulated successful answer."""
import json
import os
import subprocess
import sys
from jsonschema import Draft202012Validator as Validator

p = subprocess.Popen([sys.argv[1], "serve"], env=dict(os.environ, JOONS_CONTRACT_PROBE="1"),
                     stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, encoding="utf-8")


def call(id_, method, params):
    req = {"method": method, "jsonrpc": "2.0", "params": params}
    if id_ is not None:
        req["id"] = id_
    p.stdin.write(json.dumps(req) + "\n")
    p.stdin.flush()
    if id_ is not None:
        for raw in p.stdout:
            msg = json.loads(raw)
            if msg.get("id") == id_:
                return msg["result"]
        raise RuntimeError("unexpected EOF")


try:
    call(1, "initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                            "clientInfo": {"name": "check-test", "version": "1"}})
    call(None, "notifications/initialized", {})
    tool, = [t for t in call(2, "tools/list", {})["tools"] if t["name"] == "check.argus"]
    schema = tool["outputSchema"]
    Validator.check_schema(schema)
    validate = Validator(schema)
    answer = call(3, "tools/call", {"name": "check.argus", "arguments": {}})["structuredContent"]
    validate.validate(answer)
    assert answer["error_code"] == "ISOLATED_PROBE"
    overview = dict(sample_age_seconds=0, uptime_hours=1, cpu_percent=1.2, cpu_logical_processors=4,
                    memory_total_mib=4096, memory_used_mib=1024, memory_used_percent=25,
                    process_count=2, gpu_peak_percent=None, history_recording=False,
                    history_from_epoch_s=None, history_to_epoch_s=None)
    data = dict(schema_version=1, view="overview", state="ok", data={"overview": overview})
    validate.validate(data)
    assert not validate.is_valid({**data, "data": {"overview": {**overview, "name": "private"}}})
    history = dict(bucket_seconds=300, at_epoch_s=[1790000000], gaps=0,
                   cpu_percent={"mean": [1], "max": [2]}, gpu_percent=None,
                   memory_used_mib=None, memory_total_mib=None)
    validate.validate(dict(schema_version=1, view="history_1h", state="ok", data={"history": history}))
    print("Argus contract passed offline")
finally:
    p.stdin.close()
    assert p.wait(timeout=10) == 0
