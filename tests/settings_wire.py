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


# While no level sets sharing, Contacts reports its built-in default with a null source.
SHARING = "org.fuzzypeanut.contacts.organization-sharing"
DEFAULT = {"value": True, "source": None, "locked": False}
defaults = 0

for line in open(sys.argv[2]):
    exchange = json.loads(line)
    policy = exchange["response"].get("values", {}).get(SHARING)
    if isinstance(policy, dict) and "source" in policy and policy["source"] is None:
        # Compare the JSON text, because Python treats 1 and true as equal.
        assert json.dumps(policy, sort_keys=True) == json.dumps(DEFAULT, sort_keys=True), policy
        defaults += 1
    route = "/" + re.sub(r"(?<=diagnosis/).+", "{member}", exchange["path"])
    operation = contract["paths"][route][exchange["method"]]
    if exchange["request"] is not None:
        check(operation["requestBody"]["content"]["application/json"]["schema"], exchange["request"])
    answer = operation["responses"][str(exchange["status"])]
    check(answer["content"]["application/json"]["schema"], exchange["response"])
    seen.add((exchange["method"], route))
    count += 1

# A diagnostic test exists only for a setting that declares one, and Contacts declares none.
expected = {(method, route) for route, operations in contract["paths"].items() for method in operations
            if not route.startswith("/settings/diagnosis/{member}/test/")}
assert defaults, "no built-in default was recorded"
assert seen == expected, sorted(expected - seen)
print(f"PASS {count} recorded settings exchanges on all {len(expected)} operations match the settings v1 contract")
print(f"PASS {defaults} built-in defaults match the contract")
