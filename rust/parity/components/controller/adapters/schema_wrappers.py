"""Adapt protocol schema objects to parity calls."""

from controller import protocol_schema


def _schema(document):
    return protocol_schema.SCHEMA if document is None else protocol_schema.Schema(document)


def enum_at(schema, pointer):
    """Return the enum at a schema pointer."""
    return list(_schema(schema).enum_at(pointer))


def validate_envelope(schema, document):
    """Validate an envelope against a schema."""
    return _schema(schema).validate_envelope(document)


def validate_result(schema, operation, result):
    """Validate an operation result against a schema."""
    return _schema(schema).validate_result(operation, result)


def enum_rules():
    """Return the enum policies and sorted open locations."""
    return [dict(protocol_schema.ENUM_RULES), sorted(protocol_schema.OPEN_ENUMS), sorted(protocol_schema.PREVIOUSLY_OPEN_ENUMS)]
