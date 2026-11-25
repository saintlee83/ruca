#!/usr/bin/env python3
"""Validate the complete request documents that ruca submits to the Linear API."""
import argparse
from pathlib import Path

from graphql import GraphQLError, OperationDefinitionNode, build_schema, parse, validate

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("schema", type=Path, help="Linear public SDK schema.graphql")
schema = build_schema(parser.parse_args().schema.read_text(), assume_valid=True)
source = Path(__file__).resolve().parents[1] / "crates/orca-workspace/src"
errors = []
for path in (source / "linear.graphql", source / "linear/shared_views.graphql"):
    try:
        doc = parse(path.read_text(), no_location=False)
        errors.extend(f"{path.name}: {error}" for error in validate(schema, doc))
        count = sum(isinstance(node, OperationDefinitionNode) for node in doc.definitions)
        print(f"{path.name} contains {count} operations")
    except GraphQLError as error:
        errors.append(f"{path.name}: {error}")
if errors:
    raise SystemExit("\n".join(errors))
