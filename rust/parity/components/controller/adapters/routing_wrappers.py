"""Convert routing configuration calls and tables into JSON values."""

from types import SimpleNamespace

from controller import routing, route_select


def _config(config):
    """Return the configuration fields in their declaration order."""
    return {
        "path": config.path,
        "default": dict(config.default),
        "roles": {role: dict(entry) for role, entry in config.roles.items()},
        "chains": {role: [dict(entry) for entry in chain] for role, chain in config.chains.items()},
    }


def validate_routing_mapping(data, **kwargs):
    """Expose the validated configuration and ignored paths."""
    config, ignored = routing.validate_routing_mapping(data, **kwargs)
    return [_config(config), ignored]


def parse_routing_config(text, *, path):
    """Expose the parsed configuration fields."""
    return _config(routing.parse_routing_config(text, path=path))


def load_routing_config(path):
    """Expose the loaded configuration fields."""
    return _config(routing.load_routing_config(path))


def worker_disallowed_tools(single_agent, *, branch_bound):
    """Use a single-agent flag to construct the route argument."""
    tools = routing.SUBAGENT_TOOLS if single_agent else ()
    return list(routing.worker_disallowed_tools(SimpleNamespace(disallowed_tools=tools), branch_bound=branch_bound))


def tables():
    """Expose the routing tables in source order."""
    names = ("SUBAGENT_TOOLS", "BRANCH_GUARD_TOOLS", "ASYNC_UNOWNABLE_TOOLS", "ROLE_BY_COMMAND_STEM", "FIELDS", "FALLBACK_KEY", "FALLBACK_ENTRY_KEYS", "LOCAL_REVIEW_ROLES", "LOCAL_APPLY_ROLES", "IMPLEMENT_ROLES", "ADAPTER_ROLE", "CONFIG_SCHEMA_VERSION", "UNKNOWN_REFUSE", "UNKNOWN_IGNORE", "SECTION_KEYS", "DEFAULT_MODEL", "DEFAULT_EFFORT")
    result = {"ROLE_ROUTES": {role: {"model": route.model, "effort": route.effort, "single_agent": route.single_agent} for role, route in routing.ROLE_ROUTES.items()}, "ROLES": sorted(routing.ROLES)}
    for name in names:
        value = getattr(routing, name)
        result[name] = dict(value) if name in ("ROLE_BY_COMMAND_STEM", "ADAPTER_ROLE") else value
    return result


def role_for(phase, command, registry_complete):
    """Derive the role for a command."""
    return routing.role_for(phase, command, registry_complete)


def check_value(value):
    """Check a model or effort."""
    return routing.check_value(value)


def check_harness(value):
    """Check a harness name."""
    return routing.check_harness(value)


def check_role(role):
    """Check a role name."""
    return routing.check_role(role)


def parse_role_assignment(text):
    """Parse a role and value assignment."""
    return routing.parse_role_assignment(text)


def check_role_harness(role, name):
    """Check a role and harness pair."""
    return routing.check_role_harness(role, name)


def parse_role_harness(text):
    """Parse a role and harness assignment."""
    return routing.parse_role_harness(text)


def usage_provider(harness_name):
    """Return the provider for a registered harness."""
    return route_select.usage_provider(harness_name)


def model_discovery(models=(), source=routing.SOURCE_NOT_LOOKED_UP, fetched_at=None, reason=None):
    """Expose the model discovery record."""
    found = routing.ModelDiscovery(models, source, fetched_at, reason)
    return {"models": found.models, "source": found.source, "fetched_at": found.fetched_at, "reason": found.reason}


def check_route_values(role, harness_name, model, effort, extra_models):
    """Check the model and effort against a harness."""
    return routing.check_route_values(role, harness_name, model, effort, extra_models)


def resolve_route(role, cli_model=None, cli_effort=None, cli_role_models=None, cli_role_efforts=None, cli_role_harnesses=None, config=None):
    """Resolve a route and expose its record and tool restrictions."""
    if config is not None:
        config, _ = routing.validate_routing_mapping(config, path="routing.json", require_schema_version=False)
    route = routing.resolve_route(role, cli_model=cli_model, cli_effort=cli_effort,
                                  cli_role_models=cli_role_models, cli_role_efforts=cli_role_efforts,
                                  cli_role_harnesses=cli_role_harnesses, config=config)
    return {"record": route.to_record(), "disallowed_tools": route.disallowed_tools}


def select(chain, unavailable, answers):
    """Select a route with scripted launcher and provider answers."""
    calls = []
    routes = [routing.ResolvedRoute(role="review-plan", model=None, effort=None, single_agent=True,
                                    model_source="inherit", effort_source="inherit", harness=name)
              for name in chain]

    def probe(route):
        calls.append(["unavailable", route.harness])
        return ValueError(unavailable[route.harness]) if route.harness in unavailable else None

    def admit(route, provider):
        calls.append(["admit", route.harness, provider])
        answer = answers[provider]
        return SimpleNamespace(**answer) if isinstance(answer, dict) else answer

    result = route_select.select(routes, probe, admit)
    hold = vars(result.hold) if result.hold is not None else None
    return {"outcome": result.outcome, "skipped": result.skipped, "position": result.position,
            "route": result.route.to_record() if result.route else None, "token": result.token,
            "hold": hold, "error": str(result.error) if result.error else None, "calls": calls}


def options(role, values):
    """Build routing options and expose the resolved chain."""
    values = dict(values)
    if values.get("config") is not None:
        values["config"], _ = routing.validate_routing_mapping(values["config"], path="routing.json", require_schema_version=False)
    values["discovery"] = {name: routing.ModelDiscovery(**found) for name, found in values.get("discovery", {}).items()}
    result = routing.RoutingOptions(**values)
    return {"config_source": result.config_source, "resolve": result.resolve(role).to_record(),
            "chain": [route.to_record() for route in result.chain(role)]}
