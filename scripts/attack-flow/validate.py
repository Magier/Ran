"""Validate the synthetic HTTP fixtures with pinned MITRE and OASIS schemas."""
import hashlib
import io
import json
import sys
import tarfile
from pathlib import Path

import stix2
from jsonschema import Draft202012Validator
from referencing import Registry, Resource


def checked(path, expected):
    data = Path(path).read_bytes()
    if hashlib.sha256(data).hexdigest() != expected:
        raise ValueError(f"Unexpected schema version: {path}")
    return data


def main(directory, mitre, oasis):
    flow = json.loads(checked(mitre, "fff896f5e1bdc39d9b387c0d3571307037cf9be1059de9cd94d066d1da2997cc"))
    archive = checked(oasis, "1f93b6525a7e437508a78109873290f798592f53da359a5c25304cfcdc8c52ee")
    registry = Registry()
    schemas = {}
    with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
        for member in tar:
            if "/schemas/" not in member.name or not member.name.endswith(".json"):
                continue
            schema = json.load(tar.extractfile(member))
            resource = Resource.from_contents(schema)
            schemas[Path(member.name).stem] = schema
            registry = registry.with_resource(schema["$id"], resource)
            # Attack Flow also references the timestamp via the upstream master URL.
            alias = schema["$id"].replace("http:", "https:").replace("/stix2.1/", "/master/")
            registry = registry.with_resource(alias, resource)

    # OASIS custom objects must match exactly one of core and observable-core.
    # An Attack Flow SDO matches both. Register the normative extension as a
    # separate alternative, restricted to the three supported extension types.
    registry = registry.with_resource(flow["$id"], Resource.from_contents(flow))
    schemas["bundle"]["properties"]["objects"]["items"]["anyOf"].append({
        "properties": {"type": {"enum": ["attack-flow", "attack-action", "attack-asset"]}},
        "required": ["type"],
        "$ref": flow["$id"],
    })

    files = sorted(Path(directory).glob("*.af.json"))
    if not files:
        raise ValueError("No Attack Flow fixtures found")
    for path in files:
        bundle = json.loads(path.read_text())
        Draft202012Validator(schemas["bundle"], registry=registry).validate(bundle)
        for obj in bundle["objects"]:
            schema = flow if obj["type"].startswith("attack-") else schemas[obj["type"]]
            Draft202012Validator(schema, registry=registry).validate(obj)
        stix2.parse(bundle, allow_custom=True)
        print(f"{path.name} passed")


if __name__ == "__main__":
    main(*sys.argv[1:])
