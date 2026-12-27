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


# Settings v1 reports a built-in default with a null source. A platform contract older than that rule cannot express
# it. For such a contract only, compare the rest of the response without this one exact value. The exception ends by
# itself when compat/suite.json pins a platform that has the rule.
SHARING = "org.fuzzypeanut.contacts.organization-sharing"
DEFAULT = {"value": True, "source": None, "locked": False}
resolved = {"$ref": "#/components/schemas/ResolvedItem", "components": contract["components"]}
# Probe the rule alone, so a contract that has it but rejects Contacts' exact value still fails below.
supported = Draft202012Validator(resolved).is_valid({"value": True, "source": None})
defaults = 0

for line in open(sys.argv[2]):
    exchange = json.loads(line)
    policy = exchange["response"].get("values", {}).get(SHARING)
    if isinstance(policy, dict) and "source" in policy and policy["source"] is None:
        # Compare the JSON text, because Python treats 1 and true as equal.
        assert json.dumps(policy, sort_keys=True) == json.dumps(DEFAULT, sort_keys=True), policy
        defaults += 1
        if not supported:
            del exchange["response"]["values"][SHARING]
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
if supported:
    print(f"PASS {defaults} built-in defaults match the contract")
else:
    print(f"NOT CHECKED {defaults} built-in defaults: this platform contract predates a null source")
