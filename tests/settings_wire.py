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
supported = Draft202012Validator(resolved).is_valid(DEFAULT)
defaults = 0

for line in open(sys.argv[2]):
    exchange = json.loads(line)
    if exchange["path"].startswith(("settings/effective", "settings/diagnosis/")) \
            and exchange["response"]["values"].get(SHARING) == DEFAULT:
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

expected = {(method, route) for route, operations in contract["paths"].items() for method in operations}
assert defaults, "no built-in default was recorded"
assert seen == expected, sorted(expected - seen)
print(f"PASS {count} recorded settings exchanges on all {len(expected)} operations match the settings v1 contract")
if supported:
    print(f"PASS {defaults} built-in defaults match the contract")
else:
    print(f"NOT CHECKED {defaults} built-in defaults: this platform contract predates a null source")
