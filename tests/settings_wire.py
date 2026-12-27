"""Validate the recorded Contacts settings exchanges against the platform's settings v1 contract."""
import json
import re
import sys

from jsonschema import Draft202012Validator

contract = json.load(open(sys.argv[1]))
seen = set()
count = 0


def check(schema, value):
    # Keep the components beside the reference so nested references resolve.
    Draft202012Validator({**schema, "components": contract["components"]},
                         format_checker=Draft202012Validator.FORMAT_CHECKER).validate(value)


for line in open(sys.argv[2]):
    exchange = json.loads(line)
    route = "/" + re.sub(r"(?<=diagnosis/).+", "{member}", exchange["path"])
    operation = contract["paths"][route][exchange["method"]]
    if exchange["request"] is not None:
        check(operation["requestBody"]["content"]["application/json"]["schema"], exchange["request"])
    answer = operation["responses"][str(exchange["status"])]
    check(answer["content"]["application/json"]["schema"], exchange["response"])
    seen.add((exchange["method"], route))
    count += 1

expected = {(method, route) for route, operations in contract["paths"].items() for method in operations}
assert seen == expected, sorted(expected - seen)
print(f"PASS {count} recorded settings exchanges on all {len(expected)} operations match the settings v1 contract")
