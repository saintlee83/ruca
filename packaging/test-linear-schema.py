#!/usr/bin/env python3
"""Validate the complete request documents that ruca submits to the Linear API."""
import argparse
from pathlib import Path
import re

from graphql import GraphQLError, OperationDefinitionNode, build_schema, parse, validate

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("schema", type=Path, help="Linear public SDK schema.graphql")
schema = build_schema(parser.parse_args().schema.read_text(), assume_valid=True)
source = Path(__file__).resolve().parents[1] / "crates/orca-workspace/src"
errors = []
documents = (
    (source / "linear.graphql", r'\.query\(\s*"([^"]+)"'),
    (source / "linear/shared_views.graphql", r'\.request\(\s*DOCUMENT\s*,\s*"([^"]+)"'),
)
rust_sources = [source / "linear.rs", *sorted((source / "linear").rglob("*.rs"))]
for path, literal_call in documents:
    try:
        doc = parse(path.read_text(), no_location=False)
        errors.extend(f"{path.name}: {error}" for error in validate(schema, doc))
        names = {node.name.value for node in doc.definitions if isinstance(node, OperationDefinitionNode)}
        for rust in rust_sources:
            for name in re.findall(literal_call, rust.read_text()):
                if name not in names:
                    errors.append(f"{rust.relative_to(source)} selects undefined {path.name} operation {name}")
        print(f"{path.name} contains {len(names)} operations")
    except GraphQLError as error:
        errors.append(f"{path.name}: {error}")
if errors:
    raise SystemExit("\n".join(errors))
