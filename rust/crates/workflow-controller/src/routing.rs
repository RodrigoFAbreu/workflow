//! Role names, built-in routes and routing configuration validation.

use crate::errors::{ControllerError, ErrorKind};
use crate::value::{dict_from_pairs, duplicate_keys, loads_with_pairs_hook, HookError, Value};
use workflow_core::pyfmt::os::{py_normalize, read_text, ReadTextFail};
use workflow_core::pyfmt::{py_repr_list, py_repr_str};

/// The checkpoint implementation role.
pub const MILESTONE_IMPLEMENT: &str = "milestone-implement";

/// The final implementation self-review role.
pub const MILESTONE_IMPLEMENT_SELF_REVIEW: &str = "milestone-implement-self-review";

/// The plan review application role.
pub const APPLY_PLAN_REVIEW: &str = "apply-plan-review";

/// The implementation review application role.
pub const APPLY_IMPLEMENTATION_REVIEW: &str = "apply-implementation-review";

/// The plan review role.
pub const REVIEW_PLAN: &str = "review-plan";

/// The implementation review role.
pub const REVIEW_IMPLEMENTATION: &str = "review-implementation";

/// The milestone planning role.
pub const MILESTONE_PLAN: &str = "milestone-plan";

/// The manual plan review recording role.
pub const RECORD_MANUAL_PLAN_REVIEW: &str = "record-manual-plan-review";

/// The manual implementation review recording role.
pub const RECORD_MANUAL_IMPLEMENTATION_REVIEW: &str = "record-manual-implementation-review";

/// The functional review preparation role.
pub const PREPARE_FUNCTIONAL_REVIEW: &str = "prepare-functional-review";

/// The functional review application role.
pub const APPLY_FUNCTIONAL_REVIEW: &str = "apply-functional-review";

/// The pull request review application role.
pub const APPLY_PR_REVIEW: &str = "apply-pr-review";

/// The gate validation role.
pub const SATISFY_GATE: &str = "satisfy-gate";

/// The acceptance gate validation role.
pub const SATISFY_GATE_ACCEPTANCE: &str = "satisfy-gate-acceptance";

/// The independent functional testing role.
pub const FUNCTIONAL_TESTER: &str = "functional-tester";

/// The default model for named roles.
pub const DEFAULT_MODEL: &str = "claude-opus-5-5";

/// The default effort for named roles.
pub const DEFAULT_EFFORT: &str = "xhigh";

/// A role's built-in model, effort and single-agent policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Route {
    /// The model, or None to inherit.
    pub model: Option<&'static str>,
    /// The effort, or None to inherit.
    pub effort: Option<&'static str>,
    /// Whether subagent tools are disabled.
    pub single_agent: bool,
}

const OPUS: Route = Route {
    model: Some(DEFAULT_MODEL),
    effort: Some(DEFAULT_EFFORT),
    single_agent: false,
};

const SINGLE: Route = Route {
    single_agent: true,
    ..OPUS
};

const INHERIT: Route = Route {
    model: None,
    effort: None,
    single_agent: false,
};

const HAIKU: Route = Route {
    model: Some("claude-haiku-5-5"),
    effort: Some("high"),
    single_agent: true,
};

const SONNET: Route = Route {
    model: Some("claude-sonnet-5-5"),
    effort: Some("medium"),
    single_agent: true,
};

/// The built-in routes in declaration order.
pub const ROLE_ROUTES: &[(&str, Route)] = &[
    (MILESTONE_IMPLEMENT, OPUS),
    (MILESTONE_IMPLEMENT_SELF_REVIEW, SINGLE),
    (APPLY_PLAN_REVIEW, OPUS),
    (APPLY_IMPLEMENTATION_REVIEW, OPUS),
    (REVIEW_PLAN, SINGLE),
    (REVIEW_IMPLEMENTATION, SINGLE),
    (MILESTONE_PLAN, INHERIT),
    (RECORD_MANUAL_PLAN_REVIEW, INHERIT),
    (RECORD_MANUAL_IMPLEMENTATION_REVIEW, INHERIT),
    (PREPARE_FUNCTIONAL_REVIEW, INHERIT),
    (APPLY_FUNCTIONAL_REVIEW, OPUS),
    (APPLY_PR_REVIEW, OPUS),
    (SATISFY_GATE, HAIKU),
    (SATISFY_GATE_ACCEPTANCE, SONNET),
    (FUNCTIONAL_TESTER, SONNET),
];

/// Find a built-in route by role.
pub fn route_for(role: &str) -> Option<&'static Route> {
    ROLE_ROUTES
        .iter()
        .find(|(name, _)| *name == role)
        .map(|(_, route)| route)
}

/// The role names in declaration order.
pub const ROLES: &[&str] = &[
    MILESTONE_IMPLEMENT,
    MILESTONE_IMPLEMENT_SELF_REVIEW,
    APPLY_PLAN_REVIEW,
    APPLY_IMPLEMENTATION_REVIEW,
    REVIEW_PLAN,
    REVIEW_IMPLEMENTATION,
    MILESTONE_PLAN,
    RECORD_MANUAL_PLAN_REVIEW,
    RECORD_MANUAL_IMPLEMENTATION_REVIEW,
    PREPARE_FUNCTIONAL_REVIEW,
    APPLY_FUNCTIONAL_REVIEW,
    APPLY_PR_REVIEW,
    SATISFY_GATE,
    SATISFY_GATE_ACCEPTANCE,
    FUNCTIONAL_TESTER,
];

/// Tools that start subagents.
pub const SUBAGENT_TOOLS: &[&str] = &["Agent", "Workflow", "Skill"];

/// Tools blocked by a branch binding.
pub const BRANCH_GUARD_TOOLS: &[&str] = &[
    "Bash(gh:*)",
    "Bash(git push:*)",
    "Bash(git rebase:*)",
    "Bash(git switch:*)",
    "Bash(git checkout -b:*)",
    "Bash(git reset --hard:*)",
];

/// Tools that start work the controller cannot own.
pub const ASYNC_UNOWNABLE_TOOLS: &[&str] = &["CronCreate", "CronDelete", "RemoteTrigger"];

/// Return blocked tools using a single_agent flag in place of a resolved route.
pub fn worker_disallowed_tools(route: &ResolvedRoute, branch_bound: bool) -> Vec<&'static str> {
    let mut tools = Vec::new();
    if route.single_agent {
        tools.extend_from_slice(SUBAGENT_TOOLS);
    }
    if branch_bound {
        tools.extend_from_slice(BRANCH_GUARD_TOOLS);
    }
    tools.extend_from_slice(ASYNC_UNOWNABLE_TOOLS);
    tools
}

/// Command stems and their roles in declaration order.
pub const ROLE_BY_COMMAND_STEM: &[(&str, &str)] = &[
    ("milestone-plan", MILESTONE_PLAN),
    ("review-plan", REVIEW_PLAN),
    ("record-manual-plan-review", RECORD_MANUAL_PLAN_REVIEW),
    ("apply-plan-review", APPLY_PLAN_REVIEW),
    ("milestone-implement", MILESTONE_IMPLEMENT),
    ("review-implementation", REVIEW_IMPLEMENTATION),
    ("apply-implementation-review", APPLY_IMPLEMENTATION_REVIEW),
    (
        "record-manual-implementation-review",
        RECORD_MANUAL_IMPLEMENTATION_REVIEW,
    ),
];

/// Find a role for a command stem.
pub fn role_by_command_stem(stem: &str) -> Option<&'static str> {
    ROLE_BY_COMMAND_STEM
        .iter()
        .find(|(name, _)| *name == stem)
        .map(|(_, role)| *role)
}

/// Derive a worker role from the command and durable state.
pub fn role_for(
    phase: &Value,
    command: &str,
    registry_complete: &Value,
) -> Result<&'static str, workflow_core::errors::WorkflowError> {
    let stem = crate::decision::command_token(command)?
        .strip_prefix('/')
        .unwrap_or(crate::decision::command_token(command)?);
    let role = role_by_command_stem(stem).ok_or_else(|| {
        workflow_core::errors::WorkflowError::builtin(
            "AssertionError",
            format!(
                "no routing role is declared for the selected command {}",
                py_repr_str(command)
            ),
        )
    })?;
    if role == MILESTONE_IMPLEMENT
        && (phase == &Value::Str("SELF_REVIEWING_IMPLEMENTATION".into())
            || (phase == &Value::Str("IMPLEMENTING".into())
                && matches!(registry_complete, Value::Bool(true))))
    {
        Ok(MILESTONE_IMPLEMENT_SELF_REVIEW)
    } else {
        Ok(role)
    }
}

/// Routable fields.
pub const FIELDS: &[&str] = &["model", "effort", "harness"];

/// The field holding a fallback chain.
pub const FALLBACK_KEY: &str = "fallback";

/// Fields accepted in a fallback entry.
pub const FALLBACK_ENTRY_KEYS: &[&str] = &["harness", "model", "effort"];

/// Local review roles.
pub const LOCAL_REVIEW_ROLES: &[&str] = &[REVIEW_PLAN, REVIEW_IMPLEMENTATION];

/// Local application roles.
pub const LOCAL_APPLY_ROLES: &[&str] = &[APPLY_PLAN_REVIEW, APPLY_IMPLEMENTATION_REVIEW];

/// Implementation roles.
pub const IMPLEMENT_ROLES: &[&str] = &[MILESTONE_IMPLEMENT, MILESTONE_IMPLEMENT_SELF_REVIEW];

/// Routing roles and the adapter roles they use, in declaration order.
pub const ADAPTER_ROLE: &[(&str, &str)] = &[
    (MILESTONE_IMPLEMENT, "implementer"),
    (MILESTONE_IMPLEMENT_SELF_REVIEW, "implementer"),
    (APPLY_PLAN_REVIEW, "local-applier"),
    (APPLY_IMPLEMENTATION_REVIEW, "local-applier"),
    (REVIEW_PLAN, "local-reviewer"),
    (REVIEW_IMPLEMENTATION, "local-reviewer"),
    (MILESTONE_PLAN, "worker"),
    (RECORD_MANUAL_PLAN_REVIEW, "worker"),
    (RECORD_MANUAL_IMPLEMENTATION_REVIEW, "worker"),
    (PREPARE_FUNCTIONAL_REVIEW, "worker"),
    (APPLY_FUNCTIONAL_REVIEW, "worker"),
    (APPLY_PR_REVIEW, "worker"),
    (SATISFY_GATE, "worker"),
    (SATISFY_GATE_ACCEPTANCE, "worker"),
    (FUNCTIONAL_TESTER, "functional-tester"),
];

/// The supported configuration schema version.
pub const CONFIG_SCHEMA_VERSION: i64 = 1;

/// Refuse unknown configuration keys.
pub const UNKNOWN_REFUSE: &str = "refuse";

/// Ignore unknown configuration keys.
pub const UNKNOWN_IGNORE: &str = "ignore";

/// Sections accepted in a routing configuration.
pub const SECTION_KEYS: &[&str] = &["default", "roles"];

fn repr(v: &Value) -> String {
    v.py_repr().unwrap_or_else(|e| e.message().to_owned())
}

/// Validate a model or effort value.
pub fn check_value(value: &Value) -> Result<&str, String> {
    match value {
        Value::Str(s) if !s.is_empty() && !s.starts_with('-') => Ok(s),
        Value::Str(s) if s.starts_with('-') => Err(format!(
            "{} begins with '-', so it would be read as an option",
            py_repr_str(s)
        )),
        _ => Err(format!("expected a non-empty string, got {}", repr(value))),
    }
}

/// Validate a registered harness name.
pub fn check_harness(value: &Value) -> Result<&str, String> {
    if let Value::Str(name) = value {
        if crate::harness::ADAPTERS
            .iter()
            .any(|adapter| adapter.name == name)
        {
            return Ok(name);
        }
    }
    let mut names: Vec<String> = crate::harness::ADAPTERS
        .iter()
        .map(|a| a.name.to_owned())
        .collect();
    names.sort_unstable();
    Err(format!(
        "expected a registered harness name, got {}; registered: {}",
        repr(value),
        py_repr_list(&names)
    ))
}

/// Validate a role name.
pub fn check_role(value: &Value) -> Result<&str, String> {
    if let Value::Str(s) = value {
        if ROLES.contains(&s.as_str()) {
            return Ok(s);
        }
    }
    let mut roles = ROLES.to_vec();
    roles.sort_unstable();
    Err(format!(
        "unknown role {}; known roles: {}",
        repr(value),
        roles.join(", ")
    ))
}

/// Parse a role and model or effort assignment.
pub fn parse_role_assignment(text: &str) -> Result<(String, String), String> {
    let (role, value) = text
        .split_once('=')
        .ok_or_else(|| format!("expected ROLE=VALUE, got {}", py_repr_str(text)))?;
    Ok((
        check_role(&Value::Str(role.into()))?.into(),
        check_value(&Value::Str(value.into()))?.into(),
    ))
}

/// Return the harness role used by a routing role.
pub fn adapter_role(role: &str) -> Option<&'static str> {
    ADAPTER_ROLE
        .iter()
        .find(|(name, _)| *name == role)
        .map(|(_, adapter)| *adapter)
}

/// Check that a harness supports a routing role.
pub fn check_role_harness<'a>(role: &str, name: &'a str) -> Result<&'a str, String> {
    check_harness(&Value::Str(name.into()))?;
    let adapter = crate::harness::get(name).expect("validated harness");
    let adapter_role = adapter_role(role).ok_or_else(|| py_repr_str(role))?;
    if !adapter.roles.contains(&adapter_role) {
        let roles: Vec<String> = adapter.roles.iter().map(|s| (*s).into()).collect();
        return Err(format!(
            "role {} runs as a {} and harness {} declares only {}",
            py_repr_str(role),
            py_repr_str(adapter_role),
            py_repr_str(name),
            py_repr_list(&roles)
        ));
    }
    Ok(name)
}

/// Parse and validate a role and harness assignment.
pub fn parse_role_harness(text: &str) -> Result<(String, String), String> {
    let (role, name) = text
        .split_once('=')
        .ok_or_else(|| format!("expected ROLE=HARNESS, got {}", py_repr_str(text)))?;
    check_role(&Value::Str(role.into()))?;
    check_role_harness(role, name)?;
    Ok((role.into(), name.into()))
}

/// The validated configuration, preserving mapping insertion order.
#[derive(Clone, Debug)]
pub struct RoutingConfig {
    /// The path shown in refusals.
    pub path: String,
    /// The default route fields.
    pub default: Value,
    /// The route fields by role.
    pub roles: Value,
    /// The fallback chains by role.
    pub chains: Value,
}

impl RoutingConfig {
    /// Return the configuration as an ordered object.
    pub fn to_value(&self) -> Value {
        Value::Dict(vec![
            ("path".into(), Value::Str(self.path.clone())),
            ("default".into(), self.default.clone()),
            ("roles".into(), self.roles.clone()),
            ("chains".into(), self.chains.clone()),
        ])
    }
}

fn text(v: &str) -> Value {
    Value::Str(v.into())
}

fn texts(v: &[String]) -> Value {
    Value::List(v.iter().cloned().map(Value::Str).collect())
}

fn pairs(v: &Value) -> Option<&[(String, Value)]> {
    if let Value::Dict(p) = v {
        Some(p)
    } else {
        None
    }
}

fn unknown_keys(p: &[(String, Value)], allowed: &[&str]) -> Vec<String> {
    let mut keys: Vec<String> = p
        .iter()
        .filter(|(k, _)| !allowed.contains(&k.as_str()))
        .map(|(k, _)| k.clone())
        .collect();
    keys.sort();
    keys
}

fn refuse(path: &str, problem: String, mut evidence: Vec<(String, Value)>) -> ControllerError {
    let mut ev = vec![("path".into(), text(path))];
    ev.append(&mut evidence);
    ControllerError::new(
        ErrorKind::RoutingConfigError,
        format!("the routing config {path} cannot be used: {problem}"),
    )
    .with_evidence(ev)
}

/// Policy for unrecognized configuration keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnknownKeys {
    /// Reject unrecognized keys.
    Refuse,
    /// Record and ignore unrecognized keys.
    Ignore,
}

struct Validator<'a> {
    path: &'a str,
    where_: &'a str,
    unknown: UnknownKeys,
    ignored: Vec<String>,
}

impl Validator<'_> {
    fn refuse(
        &self,
        problem: String,
        key: &str,
        mut evidence: Vec<(String, Value)>,
    ) -> ControllerError {
        if !self.where_.is_empty() {
            evidence.push(("key".into(), text(key)));
        }
        refuse(self.path, problem, evidence)
    }
    fn field_entry(&mut self, where_: &str, entry: &Value) -> Result<Value, ControllerError> {
        let Some(items) = pairs(entry) else {
            return Err(self.refuse(
                format!("{where_} must be an object, got {}", repr(entry)),
                where_,
                vec![("where".into(), text(where_))],
            ));
        };
        let unknown = unknown_keys(items, FIELDS);
        if !unknown.is_empty() && self.unknown == UnknownKeys::Refuse {
            return Err(self.refuse(
                format!(
                    "{where_} carries unknown key(s) {} (only ['model', 'effort', \
                'harness'] are routable)",
                    repr(&texts(&unknown))
                ),
                where_,
                vec![
                    ("where".into(), text(where_)),
                    ("unknown_keys".into(), texts(&unknown)),
                ],
            ));
        }
        self.ignored
            .extend(unknown.iter().map(|field| format!("{where_}.{field}")));
        let mut checked = Vec::new();
        for (field, value) in items {
            if !FIELDS.contains(&field.as_str()) {
                continue;
            }
            let key = format!("{where_}.{field}");
            let result = if field == "harness" {
                check_harness(value)
            } else {
                check_value(value)
            };
            match result {
                Ok(value) => checked.push((field.clone(), text(value))),
                Err(error) => {
                    return Err(self.refuse(
                        format!("{key}: {error}"),
                        &key,
                        vec![("where".into(), text(&key))],
                    ))
                }
            }
        }
        Ok(Value::Dict(checked))
    }
    fn pair(
        &self,
        key: &str,
        role: &str,
        name: &str,
        also: &str,
        extra: Vec<(String, Value)>,
    ) -> Result<(), ControllerError> {
        if let Err(error) = check_role_harness(role, name) {
            let adapter = crate::harness::get(name).expect("validated harness");
            let mut evidence = vec![
                ("where".into(), text(key)),
                ("role".into(), text(role)),
                (
                    "adapter_role".into(),
                    text(adapter_role(role).expect("validated role")),
                ),
                ("harness".into(), text(name)),
                (
                    "declared_roles".into(),
                    Value::List(adapter.roles.iter().map(|r| text(r)).collect()),
                ),
            ];
            evidence.extend(extra);
            return Err(self.refuse(format!("{key}: {error}{also}"), key, evidence));
        }
        Ok(())
    }
    fn chain(&self, role: &str, where_: &str, raw: &Value) -> Result<Value, ControllerError> {
        let Value::List(items) = raw else {
            return Err(self.refuse(
                format!("{where_} must be a non-empty list, got {}", repr(raw)),
                where_,
                vec![("where".into(), text(where_)), ("role".into(), text(role))],
            ));
        };
        if items.is_empty() {
            return Err(self.refuse(
                format!("{where_} must be a non-empty list, got []"),
                where_,
                vec![("where".into(), text(where_)), ("role".into(), text(role))],
            ));
        }
        let mut entries = Vec::new();
        for (index, entry) in items.iter().enumerate() {
            let pos = index + 1;
            let here = format!("{where_}[{pos}]");
            let evidence = || {
                vec![
                    ("where".into(), text(&here)),
                    ("role".into(), text(role)),
                    ("entry".into(), Value::Int(pos.to_string())),
                ]
            };
            let Some(fields) = pairs(entry) else {
                return Err(self.refuse(
                    format!("{here} must be an object, got {}", repr(entry)),
                    &here,
                    evidence(),
                ));
            };
            let unknown = unknown_keys(fields, FALLBACK_ENTRY_KEYS);
            if let Some(first) = unknown.first() {
                let key = format!("{here}.{first}");
                let mut ev = evidence();
                ev.push(("unknown_keys".into(), texts(&unknown)));
                return Err(self.refuse(
                    format!(
                        "{key} \
                is not a key of a fallback entry (only ['harness', 'model', 'effort'] are), \
                so the route it would change cannot be known"
                    ),
                    &key,
                    ev,
                ));
            }
            for needed in ["harness", "model"] {
                if entry.get(needed).is_none() {
                    return Err(self.refuse(
                        format!("{here} must name a {needed}"),
                        &format!("{here}.{needed}"),
                        evidence(),
                    ));
                }
            }
            let mut checked = Vec::new();
            for field in FALLBACK_ENTRY_KEYS {
                if let Some(value) = entry.get(field) {
                    let key = format!("{here}.{field}");
                    let result = if *field == "harness" {
                        check_harness(value)
                    } else {
                        check_value(value)
                    };
                    match result {
                        Ok(value) => checked.push(((*field).into(), text(value))),
                        Err(error) => {
                            let mut ev = evidence();
                            ev[0].1 = text(&key);
                            return Err(self.refuse(format!("{key}: {error}"), &key, ev));
                        }
                    }
                }
            }
            let frozen = Value::Dict(checked);
            if let Some(Value::Str(name)) = frozen.get("harness") {
                self.pair(
                    &format!("{here}.harness"),
                    role,
                    name,
                    "",
                    vec![("entry".into(), Value::Int(pos.to_string()))],
                )?;
            }
            if entries.contains(&frozen) {
                return Err(self.refuse(
                    format!("{here} repeats an earlier fallback entry of {where_}"),
                    &here,
                    evidence(),
                ));
            }
            entries.push(frozen);
        }
        Ok(Value::List(entries))
    }
}

/// Validate a routing mapping and return the ignored paths.
pub fn validate_routing_mapping(
    data: &Value,
    path: &str,
    where_: &str,
    require_schema_version: bool,
    unknown: UnknownKeys,
) -> Result<(RoutingConfig, Vec<String>), ControllerError> {
    let mut v = Validator {
        path,
        where_,
        unknown,
        ignored: Vec::new(),
    };
    let Some(items) = pairs(data) else {
        if !where_.is_empty() {
            let key = where_.trim_end_matches('.');
            return Err(v.refuse(
                format!("{key} must be an object, got {}", repr(data)),
                key,
                vec![],
            ));
        }
        return Err(refuse(
            path,
            "its top level must be a JSON object".into(),
            vec![],
        ));
    };
    let unknowns = unknown_keys(items, &["schema_version", "default", "roles"]);
    if !unknowns.is_empty() && unknown == UnknownKeys::Refuse {
        return Err(refuse(
            path,
            format!("unknown top-level key(s) {}", repr(&texts(&unknowns))),
            vec![("unknown_keys".into(), texts(&unknowns))],
        ));
    }
    v.ignored
        .extend(unknowns.iter().map(|k| format!("{where_}{k}")));
    let none = Value::None;
    let version = data.get("schema_version").unwrap_or(&none);
    if require_schema_version {
        if !matches!(version, Value::Int(n) if n == "1") {
            return Err(refuse(
                path,
                format!("schema_version must be 1, got {}", repr(version)),
                vec![("schema_version".into(), version.clone())],
            ));
        }
    } else if data.get("schema_version").is_some() {
        let key = format!("{where_}schema_version");
        return Err(v.refuse(
            format!(
                "{key} \
                is reserved: a routing section carries no schema_version (it looks like a \
                --routing-config file pasted in whole; drop the key)"
            ),
            &key,
            vec![],
        ));
    }
    let empty = Value::Dict(vec![]);
    let raw_default = data.get("default").unwrap_or(&empty);
    let default_where = format!("{where_}default");
    if raw_default.get(FALLBACK_KEY).is_some() {
        let key = format!("{default_where}.fallback");
        return Err(v.refuse(
            format!(
                "{key} \
                is not allowed: a chain in default would have to be valid for every role, \
                and the roles do not run as the same adapter role; give the role its own fallback"
            ),
            &key,
            vec![("where".into(), text(&key))],
        ));
    }
    let default = v.field_entry(&default_where, raw_default)?;
    let raw_roles = data.get("roles").unwrap_or(&empty);
    let roles_where = format!("{where_}roles");
    let Some(role_items) = pairs(raw_roles) else {
        if !where_.is_empty() {
            return Err(v.refuse(
                format!("{roles_where} must be an object, got {}", repr(raw_roles)),
                &roles_where,
                vec![],
            ));
        }
        return Err(refuse(
            path,
            format!("roles must be an object, got {}", repr(raw_roles)),
            vec![],
        ));
    };
    let unknowns = unknown_keys(role_items, ROLES);
    if !unknowns.is_empty() && unknown == UnknownKeys::Refuse {
        let mut names = ROLES.to_vec();
        names.sort_unstable();
        return Err(refuse(
            path,
            format!(
                "unknown role(s) {}; known roles: {}",
                repr(&texts(&unknowns)),
                names.join(", ")
            ),
            vec![("unknown_roles".into(), texts(&unknowns))],
        ));
    }
    v.ignored
        .extend(unknowns.iter().map(|role| format!("{roles_where}.{role}")));
    let mut roles = Vec::new();
    let mut chains = Vec::new();
    for (role, entry) in role_items {
        if !ROLES.contains(&role.as_str()) {
            continue;
        }
        let mut stripped = entry.clone();
        if let Some(raw) = entry.get(FALLBACK_KEY) {
            chains.push((
                role.clone(),
                v.chain(role, &format!("{roles_where}.{role}.fallback"), raw)?,
            ));
            if let Value::Dict(fields) = &mut stripped {
                fields.retain(|(k, _)| k != FALLBACK_KEY);
            }
        }
        roles.push((
            role.clone(),
            v.field_entry(&format!("{roles_where}.{role}"), &stripped)?,
        ));
    }
    let role_value = Value::Dict(roles);
    let mut names: Vec<&str> = pairs(&role_value)
        .unwrap_or_default()
        .iter()
        .map(|(k, _)| k.as_str())
        .collect();
    names.sort_unstable();
    for role in names {
        if let Some(Value::Str(name)) = role_value.get(role).and_then(|r| r.get("harness")) {
            v.pair(
                &format!("{roles_where}.{role}.harness"),
                role,
                name,
                "",
                vec![],
            )?;
        }
    }
    if let Some(Value::Str(name)) = default.get("harness") {
        let mut covered: Vec<&str> = ROLES
            .iter()
            .copied()
            .filter(|r| role_value.get(r).and_then(|v| v.get("harness")).is_none())
            .collect();
        covered.sort_unstable();
        for (index, role) in covered.iter().enumerate() {
            if check_role_harness(role, name).is_err() {
                let rest = covered.len() - index - 1;
                let also = if rest == 0 {
                    String::new()
                } else {
                    format!(" (and {rest} further role(s) the default would apply to)")
                };
                v.pair(
                    &format!("{default_where}.harness"),
                    role,
                    name,
                    &also,
                    vec![],
                )?;
            }
        }
    }
    Ok((
        RoutingConfig {
            path: path.into(),
            default,
            roles: role_value,
            chains: Value::Dict(chains),
        },
        v.ignored,
    ))
}

/// Parse a JSON routing configuration and reject duplicate keys at every level.
pub fn parse_routing_config(text: &str, path: &str) -> Result<RoutingConfig, ControllerError> {
    let value = loads_with_pairs_hook(text, |pairs| {
        let duplicates = duplicate_keys(&pairs);
        if duplicates.is_empty() {
            Ok(dict_from_pairs(pairs))
        } else {
            Err(refuse(
                path,
                format!("duplicate key(s) {}", repr(&texts(&duplicates))),
                vec![("duplicate_keys".into(), texts(&duplicates))],
            ))
        }
    })
    .map_err(|error| match error {
        HookError::Hook(e) => e,
        HookError::Loads(e) => refuse(path, format!("it is not JSON ({e})"), vec![]),
    })?;
    validate_routing_mapping(&value, path, "", true, UnknownKeys::Refuse).map(|(config, _)| config)
}

/// Read and validate a routing configuration file.
pub fn load_routing_config(path: &str) -> Result<RoutingConfig, ControllerError> {
    load_routing_config_file(std::path::Path::new(path), path)
}

/// [`load_routing_config`] of a path that need not be UTF-8; the refusals name it as `path`.
pub fn load_routing_config_file(
    file: &std::path::Path,
    path: &str,
) -> Result<RoutingConfig, ControllerError> {
    let p = &py_normalize(file);
    let text = read_text(p).map_err(|e| {
        let message = match e {
            ReadTextFail::Os(e) => e.text(p),
            ReadTextFail::Decode(e) => e.to_string(),
        };
        refuse(path, format!("it cannot be read ({message})"), vec![])
    })?;
    parse_routing_config(&text, path)
}

/// These labels identify where a resolved route field came from.
pub const SOURCE_ROLE_CLI: &str = "role-cli";
pub const SOURCE_CLI: &str = "cli";
pub const SOURCE_CONFIG_ROLE: &str = "config-role";
pub const SOURCE_CONFIG_DEFAULT: &str = "config-default";
pub const SOURCE_CONFIG_CHAIN: &str = "config-chain";
pub const SOURCE_DEFAULT: &str = "default";
pub const SOURCE_INHERIT: &str = "inherit";

/// This harness is used when no override supplies one.
pub const DEFAULT_HARNESS: &str = "claude-code";

/// These are the possible sources of a resolved route field.
pub const SOURCES: &[&str] = &[
    SOURCE_ROLE_CLI,
    SOURCE_CLI,
    SOURCE_CONFIG_ROLE,
    SOURCE_CONFIG_DEFAULT,
    SOURCE_CONFIG_CHAIN,
    SOURCE_DEFAULT,
    SOURCE_INHERIT,
];

/// These labels identify where the routing configuration came from.
pub const CONFIG_SOURCE_SETTINGS: &str = "settings";
pub const CONFIG_SOURCE_ROUTING_CONFIG: &str = "routing-config";
pub const CONFIG_SOURCE_NONE: &str = "none";
pub const CONFIG_SOURCES: &[&str] = &[
    CONFIG_SOURCE_SETTINGS,
    CONFIG_SOURCE_ROUTING_CONFIG,
    CONFIG_SOURCE_NONE,
];

/// These labels describe how model discovery obtained its result.
pub const SOURCE_CACHE: &str = "cache";
pub const SOURCE_DISCOVERED: &str = "discovered";
pub const SOURCE_STALE: &str = "stale";
pub const SOURCE_NOT_LOOKED_UP: &str = "not_looked_up";
pub const SOURCE_UNAVAILABLE: &str = "unavailable";
pub const SOURCE_UNSUPPORTED: &str = "unsupported";
pub const DISCOVERY_SOURCES: &[&str] = &[
    SOURCE_CACHE,
    SOURCE_DISCOVERED,
    SOURCE_STALE,
    SOURCE_NOT_LOOKED_UP,
    SOURCE_UNAVAILABLE,
    SOURCE_UNSUPPORTED,
];

/// The route a role can use after its overrides are applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedRoute {
    /// The role that uses this route.
    pub role: String,
    /// The selected model, or None to inherit the harness default.
    pub model: Option<String>,
    /// The selected effort, or None to inherit the harness default.
    pub effort: Option<String>,
    /// Whether subagent tools are disabled.
    pub single_agent: bool,
    /// Where the model came from.
    pub model_source: String,
    /// Where the effort came from.
    pub effort_source: String,
    /// The harness that runs this route.
    pub harness: String,
    /// Where the harness came from.
    pub harness_source: String,
}

impl ResolvedRoute {
    /// Return the subagent tools blocked by this route.
    pub fn disallowed_tools(&self) -> &'static [&'static str] {
        if self.single_agent {
            SUBAGENT_TOOLS
        } else {
            &[]
        }
    }

    /// Convert this route to a record with its field sources.
    pub fn to_record(&self) -> Value {
        Value::Dict(vec![
            ("role".into(), text(&self.role)),
            (
                "model".into(),
                self.model.as_deref().map_or(Value::None, text),
            ),
            (
                "effort".into(),
                self.effort.as_deref().map_or(Value::None, text),
            ),
            ("harness".into(), text(&self.harness)),
            ("single_agent".into(), Value::Bool(self.single_agent)),
            ("fresh_session".into(), Value::Bool(true)),
            (
                "sources".into(),
                Value::Dict(vec![
                    ("model".into(), text(&self.model_source)),
                    ("effort".into(), text(&self.effort_source)),
                    ("harness".into(), text(&self.harness_source)),
                ]),
            ),
        ])
    }
}

/// The command-line and configuration overrides for routing.
#[derive(Clone, Debug, Default)]
pub struct RouteOverrides {
    /// The command-line model for all roles.
    pub cli_model: Option<String>,
    /// The command-line effort for all roles.
    pub cli_effort: Option<String>,
    /// The command-line model assignments by role.
    pub cli_role_models: Vec<(String, String)>,
    /// The command-line effort assignments by role.
    pub cli_role_efforts: Vec<(String, String)>,
    /// The command-line harness assignments by role.
    pub cli_role_harnesses: Vec<(String, String)>,
    /// The routing configuration, if one was supplied.
    pub config: Option<RoutingConfig>,
}

fn resolve_field(
    role: &str,
    field: &str,
    assignments: &[(String, String)],
    cli: Option<&str>,
    config: Option<&RoutingConfig>,
    builtin: Option<&str>,
) -> (Option<String>, String) {
    if let Some((_, value)) = assignments.iter().find(|(key, _)| key == role) {
        return (Some(value.clone()), SOURCE_ROLE_CLI.into());
    }
    if let Some(value) = cli {
        return (Some(value.into()), SOURCE_CLI.into());
    }
    if let Some(config) = config {
        if let Some(Value::Str(value)) = config.roles.get(role).and_then(|v| v.get(field)) {
            return (Some(value.clone()), SOURCE_CONFIG_ROLE.into());
        }
        if let Some(Value::Str(value)) = config.default.get(field) {
            return (Some(value.clone()), SOURCE_CONFIG_DEFAULT.into());
        }
    }
    match builtin {
        Some(value) => (Some(value.into()), SOURCE_DEFAULT.into()),
        None => (None, SOURCE_INHERIT.into()),
    }
}

/// Resolve the first route for a role using its overrides and built-in defaults.
pub fn resolve_route(role: &str, overrides: &RouteOverrides) -> Result<ResolvedRoute, String> {
    check_role(&text(role))?;
    let builtin = route_for(role).ok_or_else(|| format!("unknown role {}", py_repr_str(role)))?;
    let config = overrides.config.as_ref();
    let (model, model_source) = resolve_field(
        role,
        "model",
        &overrides.cli_role_models,
        overrides.cli_model.as_deref(),
        config,
        builtin.model,
    );
    let (effort, effort_source) = resolve_field(
        role,
        "effort",
        &overrides.cli_role_efforts,
        overrides.cli_effort.as_deref(),
        config,
        builtin.effort,
    );
    let (harness, harness_source) = resolve_field(
        role,
        "harness",
        &overrides.cli_role_harnesses,
        None,
        config,
        Some(DEFAULT_HARNESS),
    );
    Ok(ResolvedRoute {
        role: role.into(),
        model,
        effort,
        single_agent: builtin.single_agent,
        model_source,
        effort_source,
        harness: harness
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_HARNESS.into()),
        harness_source,
    })
}

/// The result of looking up a harness's supported models.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelDiscovery {
    /// The model names returned by the lookup.
    pub models: Vec<String>,
    /// How the lookup obtained its result.
    pub source: String,
    /// When the model list was fetched, if known.
    pub fetched_at: Option<String>,
    /// The explanation for an unavailable or unsupported lookup, if supplied.
    pub reason: Option<String>,
}

impl ModelDiscovery {
    /// Create a discovery record with a recognized source.
    pub fn new(
        models: Vec<String>,
        source: &str,
        fetched_at: Option<String>,
        reason: Option<String>,
    ) -> Result<Self, String> {
        if !DISCOVERY_SOURCES.contains(&source) {
            let values = DISCOVERY_SOURCES
                .iter()
                .map(|s| py_repr_str(s))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(format!(
                "source {} is not one of ({values})",
                py_repr_str(source)
            ));
        }
        Ok(Self {
            models,
            source: source.into(),
            fetched_at,
            reason,
        })
    }
}

/// Check that a harness accepts the model and effort selected for a role.
pub fn check_route_values(
    role: &str,
    harness_name: &str,
    model: Option<&str>,
    effort: Option<&str>,
    extra_models: &[(String, Vec<String>)],
) -> Result<(), String> {
    let adapter = crate::harness::get(harness_name).map_err(|e| e.message.clone())?;
    let mut allowed: Vec<String> = adapter.models.iter().map(|s| (*s).into()).collect();
    if let Some((_, extra)) = extra_models.iter().find(|(name, _)| name == harness_name) {
        allowed.extend(extra.iter().cloned());
    }
    if let Some(model) = model {
        if !allowed.iter().any(|s| s == model) {
            return Err(format!(
                "role {} routes the model {} to the harness {}, which declares {}",
                py_repr_str(role),
                py_repr_str(model),
                py_repr_str(harness_name),
                py_repr_list(&allowed)
            ));
        }
    }
    if let Some(effort) = effort {
        if !adapter.efforts.contains(&effort) {
            return Err(format!(
                "role {} routes the effort {} to the harness {}, which declares {}",
                py_repr_str(role),
                py_repr_str(effort),
                py_repr_str(harness_name),
                py_repr_list(
                    &adapter
                        .efforts
                        .iter()
                        .map(|s| (*s).into())
                        .collect::<Vec<String>>()
                )
            ));
        }
    }
    Ok(())
}

/// An error found while validating routing options.
#[derive(Debug)]
pub enum RoutingOptionsError {
    /// An invalid option value.
    Value(String),
    /// A route cannot use the chosen model or effort.
    Config(ControllerError),
}

/// The inputs used to resolve and validate routes.
#[derive(Clone, Debug, Default)]
pub struct RoutingOptions {
    /// The command-line and configuration overrides.
    pub overrides: RouteOverrides,
    /// Where the routing configuration came from.
    pub config_source: Option<String>,
    /// The additional model names configured for each harness.
    pub harness_models: Vec<(String, Vec<String>)>,
    /// The model lookup results for each harness.
    pub discovery: Vec<(String, ModelDiscovery)>,
}

impl RoutingOptions {
    /// Validate the options and every role's route chain.
    pub fn new(mut options: Self) -> Result<Self, RoutingOptionsError> {
        let source = options.config_source.get_or_insert_with(|| {
            if options.overrides.config.is_some() {
                CONFIG_SOURCE_ROUTING_CONFIG.into()
            } else {
                CONFIG_SOURCE_NONE.into()
            }
        });
        if !CONFIG_SOURCES.contains(&source.as_str()) {
            return Err(RoutingOptionsError::Value(format!(
                "config_source {} is not one of ({})",
                py_repr_str(source),
                CONFIG_SOURCES
                    .iter()
                    .map(|s| py_repr_str(s))
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
        for value in [&options.overrides.cli_model, &options.overrides.cli_effort]
            .into_iter()
            .flatten()
        {
            check_value(&text(value)).map_err(RoutingOptionsError::Value)?;
        }
        for entries in [
            &options.overrides.cli_role_models,
            &options.overrides.cli_role_efforts,
        ] {
            for (role, value) in entries {
                check_role(&text(role)).map_err(RoutingOptionsError::Value)?;
                check_value(&text(value)).map_err(RoutingOptionsError::Value)?;
            }
        }
        for (role, name) in &options.overrides.cli_role_harnesses {
            check_role(&text(role)).map_err(RoutingOptionsError::Value)?;
            check_role_harness(role, name).map_err(RoutingOptionsError::Value)?;
        }
        let mut extra = Vec::new();
        for (name, found) in &options.discovery {
            extra.push((name.clone(), found.models.clone()));
        }
        for (name, models) in &options.harness_models {
            if let Some((_, values)) = extra.iter_mut().find(|(key, _)| key == name) {
                values.extend(models.iter().cloned());
            } else {
                extra.push((name.clone(), models.clone()));
            }
        }
        let mut roles = ROLES.to_vec();
        roles.sort_unstable();
        for role in roles {
            let chain = options.chain(role).map_err(RoutingOptionsError::Value)?;
            for (position, route) in chain.iter().enumerate() {
                if let Err(message) = check_route_values(
                    role,
                    &route.harness,
                    route.model.as_deref(),
                    route.effort.as_deref(),
                    &extra,
                ) {
                    return Err(RoutingOptionsError::Config(
                        options.refusal(route, position, &message),
                    ));
                }
            }
        }
        Ok(options)
    }

    /// Return the first route for a role.
    pub fn resolve(&self, role: &str) -> Result<ResolvedRoute, String> {
        resolve_route(role, &self.overrides)
    }

    /// Return the first route and its configured fallbacks in order.
    pub fn chain(&self, role: &str) -> Result<Vec<ResolvedRoute>, String> {
        let first = self.resolve(role)?;
        let mut routes = vec![first.clone()];
        if let Some(Value::List(entries)) = self
            .overrides
            .config
            .as_ref()
            .and_then(|c| c.chains.get(role))
        {
            for entry in entries {
                if let (Some(Value::Str(model)), Some(Value::Str(harness))) =
                    (entry.get("model"), entry.get("harness"))
                {
                    let effort = match entry.get("effort") {
                        Some(Value::Str(s)) => Some(s.clone()),
                        _ => None,
                    };
                    routes.push(ResolvedRoute {
                        role: role.into(),
                        model: Some(model.clone()),
                        effort_source: if effort.is_some() {
                            SOURCE_CONFIG_CHAIN
                        } else {
                            SOURCE_INHERIT
                        }
                        .into(),
                        effort,
                        single_agent: first.single_agent,
                        model_source: SOURCE_CONFIG_CHAIN.into(),
                        harness: harness.clone(),
                        harness_source: SOURCE_CONFIG_CHAIN.into(),
                    });
                }
            }
        }
        Ok(routes)
    }

    fn refusal(&self, route: &ResolvedRoute, position: usize, message: &str) -> ControllerError {
        let is_model = message.contains("routes the model");
        let found = self
            .discovery
            .iter()
            .find(|(name, _)| name == &route.harness)
            .map(|(_, v)| v);
        let declared: Vec<String> = crate::harness::get(&route.harness)
            .map(|a| a.models.iter().map(|s| (*s).into()).collect())
            .unwrap_or_default();
        let discovered = found.map_or_else(Vec::new, |v| v.models.clone());
        let added = self
            .harness_models
            .iter()
            .find(|(name, _)| name == &route.harness)
            .map_or_else(Vec::new, |(_, v)| v.clone());
        let mut evidence = vec![("role".into(), text(&route.role))];
        if position > 0 {
            evidence.push(("entry".into(), Value::int(position as i64)));
        }
        evidence.extend(vec![
            ("harness".into(), text(&route.harness)),
            (
                "model".into(),
                route.model.as_deref().map_or(Value::None, text),
            ),
            (
                "effort".into(),
                route.effort.as_deref().map_or(Value::None, text),
            ),
            (
                "field".into(),
                text(if is_model { "model" } else { "effort" }),
            ),
        ]);
        if is_model {
            evidence.push((
                "accepted".into(),
                Value::Dict(vec![
                    ("declared".into(), texts(&declared)),
                    ("discovered".into(), texts(&discovered)),
                    ("added".into(), texts(&added)),
                ]),
            ));
        }
        evidence.push((
            "sources".into(),
            Value::Dict(vec![
                ("model".into(), text(&route.model_source)),
                ("effort".into(), text(&route.effort_source)),
                ("harness".into(), text(&route.harness_source)),
            ]),
        ));
        let words = |s: &str| {
            if s == SOURCE_DEFAULT {
                "the built-in default".to_owned()
            } else {
                format!("the {s} value")
            }
        };
        let mut full = if position == 0 {
            format!(
                "{message} (model from {}, effort from {}, harness from {})",
                words(&route.model_source),
                words(&route.effort_source),
                words(&route.harness_source)
            )
        } else {
            format!("{message} (fallback entry {position} of the role's chain)")
        };
        if is_model {
            let mut parts = vec![format!("declared {}", py_repr_list(&declared))];
            if let Some(found) = found {
                match found.source.as_str() {
                    SOURCE_UNSUPPORTED => (),
                    SOURCE_CACHE | SOURCE_DISCOVERED => {
                        parts.push(format!("discovered {}", py_repr_list(&discovered)))
                    }
                    SOURCE_STALE => parts.push(format!(
                        "stale cache from {} {}",
                        found.fetched_at.as_deref().unwrap_or("None"),
                        py_repr_list(&discovered)
                    )),
                    SOURCE_UNAVAILABLE => parts.push(format!(
                        "unavailable: {}",
                        found.reason.as_deref().unwrap_or("None")
                    )),
                    _ => parts.push("not looked up".into()),
                }
            }
            parts.push(format!("added by harness.models {}", py_repr_list(&added)));
            full.push_str(&format!(" (accepted for {}: {}); add a model the harness accepts with the harness.models setting", route.harness, parts.join("; ")));
        }
        ControllerError::new(ErrorKind::RoutingConfigError, full).with_evidence(evidence)
    }
}

/// Use the built-in routes without overrides.
pub fn no_overrides() -> RoutingOptions {
    RoutingOptions {
        config_source: Some(CONFIG_SOURCE_NONE.into()),
        ..RoutingOptions::default()
    }
}
