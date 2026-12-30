//! Tool registry, built-in tool catalog and JSON-schema-subset validation.
//!
//! This crate owns the metadata (name, description, input schema, risk class,
//! approval hint, scope, host handler id) and the argument validation contract.
//! It intentionally contains no tool handlers: ARCH-03/04 implement the host
//! side and call [`ToolRegistry::validate_call`] before consulting the policy
//! engine. The built-in catalog matches the first-wave tool list in the
//! architecture spec.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::error::{Error, Result};
use crate::policy::RiskClass;
use crate::redact::{self, MAX_DESCRIPTION_BYTES, MAX_ID_BYTES, MAX_SUMMARY_BYTES, MAX_TEXT_BYTES};

/// Canonical tool risk alias.
pub type ToolRisk = RiskClass;

/// Maximum registered tools.
pub const MAX_TOOLS: usize = 256;
/// Maximum bytes for a tool name.
pub const MAX_TOOL_NAME_BYTES: usize = 64;
/// Maximum bytes for a tool scope label.
pub const MAX_SCOPE_BYTES: usize = 64;
/// Maximum bytes for a handler id.
pub const MAX_HANDLER_BYTES: usize = 128;
/// Maximum bytes for a serialized input schema.
pub const MAX_TOOL_SCHEMA_BYTES: usize = 16 * 1024;
/// Maximum bytes for serialized tool arguments.
pub const MAX_CALL_ARGUMENTS_BYTES: usize = 16 * 1024;
/// Maximum nesting depth for a schema definition.
pub const MAX_SCHEMA_DEPTH: usize = 16;
/// Maximum schema nodes walked during registration.
pub const MAX_SCHEMA_NODES: usize = 512;
/// Maximum nesting depth for tool arguments.
pub const MAX_ARGUMENT_DEPTH: usize = 16;
/// Maximum argument nodes walked during validation.
pub const MAX_ARGUMENT_NODES: usize = 2_048;

/// Names in the planned first-wave catalog. Handlers are host-owned.
pub const BUILTIN_TOOL_NAMES: &[&str] = &[
    "workspace.read",
    "workspace.write",
    "workspace.list",
    "plan.get",
    "plan.update",
    "task.get",
    "task.list",
    "browser.open",
    "browser.observe",
    "browser.text",
    "browser.html",
    "browser.act",
    "browser.close",
    "browser.operator.start",
    "browser.operator.send",
    "browser.operator.wait",
    "browser.operator.stop",
    "agent.spawn",
    "agent.send",
    "agent.wait",
    "agent.stop",
    "ask_user",
    "approval.request",
    "schedule.create",
    "schedule.list",
    "schedule.cancel",
    "memory.search",
    "app.read",
    "app.write",
];

/// Metadata for one registered tool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    pub risk: ToolRisk,
    #[serde(default)]
    pub requires_approval: bool,
    pub scope: String,
    pub handler: String,
}

impl ToolSpec {
    /// Build a validated spec; `requires_approval` defaults to true for write
    /// and sensitive write tools.
    pub fn new(
        name: &str,
        description: &str,
        input_schema: Value,
        risk: ToolRisk,
        scope: &str,
        handler: &str,
    ) -> Result<Self> {
        let spec = Self {
            name: name.trim().to_string(),
            description: redact::sanitize_text(description, MAX_DESCRIPTION_BYTES),
            input_schema,
            risk,
            requires_approval: risk.requires_approval(),
            scope: scope.trim().to_string(),
            handler: handler.trim().to_string(),
        };
        spec.validate()?;
        Ok(spec)
    }

    /// Override the approval hint (e.g. a host policy that allows first use).
    #[must_use]
    pub fn with_requires_approval(mut self, requires_approval: bool) -> Self {
        self.requires_approval = requires_approval;
        self
    }

    /// Validate name, bounds and schema definition.
    pub fn validate(&self) -> Result<()> {
        validate_tool_name(&self.name)?;
        if self.description.trim().is_empty() || self.description.len() > MAX_DESCRIPTION_BYTES {
            return Err(Error::Invalid(format!(
                "tool description must be 1..={MAX_DESCRIPTION_BYTES} bytes"
            )));
        }
        if redact::has_control_chars(&self.description) {
            return Err(Error::Invalid(
                "tool description must not contain control characters".to_string(),
            ));
        }
        if !self.input_schema.is_object() {
            return Err(Error::Invalid(
                "tool inputSchema must be a JSON object".to_string(),
            ));
        }
        let encoded = serde_json::to_vec(&self.input_schema)?;
        if encoded.len() > MAX_TOOL_SCHEMA_BYTES {
            return Err(Error::Bounded(format!(
                "tool inputSchema exceeds {MAX_TOOL_SCHEMA_BYTES} bytes"
            )));
        }
        validate_schema_definition(&self.input_schema)?;
        require_object_schema(&self.input_schema)?;
        validate_scope(&self.scope)?;
        validate_handler(&self.handler)?;
        Ok(())
    }
}

/// One model-issued tool call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCall {
    pub call_id: String,
    pub name: String,
    pub arguments: Value,
}

impl ToolCall {
    /// Build a call; validation happens in [`ToolRegistry::validate_call`].
    #[must_use]
    pub fn new(call_id: &str, name: &str, arguments: Value) -> Self {
        Self {
            call_id: call_id.trim().to_string(),
            name: name.trim().to_string(),
            arguments,
        }
    }

    /// Validate the envelope shape (call id, name, object arguments).
    pub fn validate_shape(&self) -> Result<()> {
        let call_id = self.call_id.trim();
        if call_id.is_empty() || call_id.len() > MAX_ID_BYTES || redact::has_control_chars(call_id)
        {
            return Err(Error::Invalid(format!(
                "callId must be 1..={MAX_ID_BYTES} bytes without control characters"
            )));
        }
        validate_tool_name(&self.name)?;
        if !self.arguments.is_object() {
            return Err(Error::Invalid(
                "tool arguments must be a JSON object".to_string(),
            ));
        }
        Ok(())
    }
}

/// Result returned to the model/timeline after a tool execution. All text
/// fields are bounded and control-free; hosts must never place credential
/// values in `output`, `summary` or `error`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolResult {
    pub call_id: String,
    pub ok: bool,
    #[serde(default)]
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub approval_required: bool,
}

impl ToolResult {
    /// Successful result with bounded summary and optional bounded output.
    #[must_use]
    pub fn success(call_id: &str, summary: &str, output: Option<&str>) -> Self {
        Self {
            call_id: redact::sanitize_inline(call_id.trim(), MAX_ID_BYTES),
            ok: true,
            summary: redact::sanitize_summary(summary, MAX_SUMMARY_BYTES),
            output: output.map(|text| redact::sanitize_text(text, MAX_TEXT_BYTES)),
            error: None,
            approval_required: false,
        }
    }

    /// Failed result with a bounded error message.
    #[must_use]
    pub fn failure(call_id: &str, error: &str) -> Self {
        Self {
            call_id: redact::sanitize_inline(call_id.trim(), MAX_ID_BYTES),
            ok: false,
            summary: String::new(),
            output: None,
            error: Some(redact::sanitize_summary(error, MAX_SUMMARY_BYTES)),
            approval_required: false,
        }
    }

    /// Pending-approval result: the call did not execute yet.
    #[must_use]
    pub fn approval_required(call_id: &str, summary: &str) -> Self {
        Self {
            call_id: redact::sanitize_inline(call_id.trim(), MAX_ID_BYTES),
            ok: false,
            summary: redact::sanitize_summary(summary, MAX_SUMMARY_BYTES),
            output: None,
            error: None,
            approval_required: true,
        }
    }
}

/// Validate a tool/action name: lowercase dotted segments with `_`/`-`.
pub fn validate_tool_name(name: &str) -> Result<()> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_TOOL_NAME_BYTES {
        return Err(Error::Invalid(format!(
            "tool name must be 1..={MAX_TOOL_NAME_BYTES} bytes"
        )));
    }
    let first = trimmed.as_bytes()[0];
    if !first.is_ascii_lowercase() {
        return Err(Error::Invalid(
            "tool name must start with a lowercase ASCII letter".to_string(),
        ));
    }
    if !trimmed.chars().all(|character| {
        character.is_ascii_lowercase()
            || character.is_ascii_digit()
            || matches!(character, '.' | '_' | '-')
    }) {
        return Err(Error::Invalid(
            "tool name may contain only lowercase ASCII letters, digits, '.', '_' and '-'"
                .to_string(),
        ));
    }
    if trimmed.starts_with('.') || trimmed.ends_with('.') || trimmed.contains("..") {
        return Err(Error::Invalid(
            "tool name must not start/end with '.' or contain '..'".to_string(),
        ));
    }
    Ok(())
}

fn validate_scope(scope: &str) -> Result<()> {
    let trimmed = scope.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_SCOPE_BYTES {
        return Err(Error::Invalid(format!(
            "tool scope must be 1..={MAX_SCOPE_BYTES} bytes"
        )));
    }
    if !trimmed
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.'))
    {
        return Err(Error::Invalid(
            "tool scope may contain only ASCII letters, digits, '-', '_' and '.'".to_string(),
        ));
    }
    Ok(())
}

fn validate_handler(handler: &str) -> Result<()> {
    let trimmed = handler.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_HANDLER_BYTES {
        return Err(Error::Invalid(format!(
            "tool handler must be 1..={MAX_HANDLER_BYTES} bytes"
        )));
    }
    if !trimmed.chars().all(|character| {
        character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.' | ':')
    }) {
        return Err(Error::Invalid(
            "tool handler may contain only ASCII letters, digits, '-', '_', '.' and ':'"
                .to_string(),
        ));
    }
    Ok(())
}

fn valid_schema_type_name(name: &str) -> bool {
    matches!(
        name,
        "object" | "array" | "string" | "number" | "integer" | "boolean" | "null"
    )
}

fn require_object_schema(schema: &Value) -> Result<()> {
    let Some(map) = schema.as_object() else {
        return Err(Error::Invalid(
            "tool inputSchema must be a JSON object".to_string(),
        ));
    };
    match map.get("type") {
        Some(Value::String(name)) if name == "object" => Ok(()),
        Some(Value::Array(names)) if names.iter().any(|value| value.as_str() == Some("object")) => {
            Ok(())
        }
        _ => Err(Error::Invalid(
            "tool inputSchema must declare type 'object'".to_string(),
        )),
    }
}

fn schema_non_negative_integer(map: &Map<String, Value>, key: &str) -> Result<()> {
    if let Some(value) = map.get(key)
        && value.as_u64().is_none()
    {
        return Err(Error::Invalid(format!(
            "schema keyword '{key}' must be a non-negative integer"
        )));
    }
    Ok(())
}

fn schema_number(map: &Map<String, Value>, key: &str) -> Result<()> {
    if let Some(value) = map.get(key)
        && value.as_f64().is_none()
    {
        return Err(Error::Invalid(format!(
            "schema keyword '{key}' must be a number"
        )));
    }
    Ok(())
}

fn validate_schema_object(schema: &Value, depth: usize, nodes: &mut usize) -> Result<()> {
    if depth > MAX_SCHEMA_DEPTH {
        return Err(Error::Bounded(format!(
            "schema exceeds nesting depth {MAX_SCHEMA_DEPTH}"
        )));
    }
    *nodes = nodes.saturating_add(1);
    if *nodes > MAX_SCHEMA_NODES {
        return Err(Error::Bounded(format!(
            "schema exceeds {MAX_SCHEMA_NODES} nodes"
        )));
    }
    let Some(map) = schema.as_object() else {
        return Err(Error::Invalid(
            "every schema node must be a JSON object".to_string(),
        ));
    };
    if let Some(type_value) = map.get("type") {
        match type_value {
            Value::String(name) => {
                if !valid_schema_type_name(name) {
                    return Err(Error::Invalid(format!("unsupported schema type '{name}'")));
                }
            }
            Value::Array(names) => {
                if names.is_empty() {
                    return Err(Error::Invalid(
                        "schema type array must not be empty".to_string(),
                    ));
                }
                for name in names {
                    let Some(name) = name.as_str() else {
                        return Err(Error::Invalid(
                            "schema type array entries must be strings".to_string(),
                        ));
                    };
                    if !valid_schema_type_name(name) {
                        return Err(Error::Invalid(format!("unsupported schema type '{name}'")));
                    }
                }
            }
            _ => {
                return Err(Error::Invalid(
                    "schema 'type' must be a string or array of strings".to_string(),
                ));
            }
        }
    }
    if let Some(enum_value) = map.get("enum")
        && !enum_value.is_array()
    {
        return Err(Error::Invalid("schema 'enum' must be an array".to_string()));
    }
    if let Some(required) = map.get("required") {
        let Some(required) = required.as_array() else {
            return Err(Error::Invalid(
                "schema 'required' must be an array".to_string(),
            ));
        };
        for entry in required {
            if entry.as_str().is_none() {
                return Err(Error::Invalid(
                    "schema 'required' entries must be strings".to_string(),
                ));
            }
        }
    }
    for key in [
        "maxLength",
        "minLength",
        "maxItems",
        "minItems",
        "maxProperties",
    ] {
        schema_non_negative_integer(map, key)?;
    }
    for key in ["maximum", "minimum"] {
        schema_number(map, key)?;
    }
    if let Some(properties) = map.get("properties") {
        let Some(properties) = properties.as_object() else {
            return Err(Error::Invalid(
                "schema 'properties' must be an object".to_string(),
            ));
        };
        for (key, value) in properties {
            if key.is_empty() {
                return Err(Error::Invalid(
                    "schema property names must not be empty".to_string(),
                ));
            }
            validate_schema_object(value, depth + 1, nodes)?;
        }
    }
    if let Some(additional) = map.get("additionalProperties") {
        match additional {
            Value::Bool(_) => {}
            Value::Object(_) => validate_schema_object(additional, depth + 1, nodes)?,
            _ => {
                return Err(Error::Invalid(
                    "schema 'additionalProperties' must be a boolean or schema object".to_string(),
                ));
            }
        }
    }
    if let Some(items) = map.get("items") {
        validate_schema_object(items, depth + 1, nodes)?;
    }
    Ok(())
}

/// Validate a JSON schema subset used by tool specs. Supported keywords:
/// `type` (including type arrays), `properties`, `required`,
/// `additionalProperties` (bool or schema), `items`, `enum`, `maxLength`,
/// `minLength`, `maximum`, `minimum`, `maxItems`, `minItems`, `maxProperties`.
/// Unknown annotation keywords are ignored.
pub fn validate_schema_definition(schema: &Value) -> Result<()> {
    let mut nodes = 0usize;
    validate_schema_object(schema, 0, &mut nodes)
}

fn type_matches(expected: &str, value: &Value) -> bool {
    match expected {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "number" => value.is_number(),
        "integer" => {
            value.is_i64()
                || value.is_u64()
                || value.as_f64().is_some_and(|number| number.fract() == 0.0)
        }
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        _ => false,
    }
}

fn value_contains(enum_values: &[Value], value: &Value) -> bool {
    enum_values.iter().any(|candidate| candidate == value)
}

fn validate_node(
    schema: &Value,
    value: &Value,
    path: &str,
    depth: usize,
    nodes: &mut usize,
) -> Result<()> {
    if depth > MAX_ARGUMENT_DEPTH {
        return Err(Error::Bounded(format!(
            "tool arguments exceed nesting depth {MAX_ARGUMENT_DEPTH}"
        )));
    }
    *nodes = nodes.saturating_add(1);
    if *nodes > MAX_ARGUMENT_NODES {
        return Err(Error::Bounded(format!(
            "tool arguments exceed {MAX_ARGUMENT_NODES} nodes"
        )));
    }
    let Some(map) = schema.as_object() else {
        return Err(Error::Invalid(format!(
            "schema node at {path} is not an object"
        )));
    };
    if let Some(type_value) = map.get("type") {
        match type_value {
            Value::String(expected) => {
                if !type_matches(expected, value) {
                    return Err(Error::Rejected(format!(
                        "{path}: expected type '{expected}'"
                    )));
                }
            }
            Value::Array(expected) => {
                let matched = expected
                    .iter()
                    .filter_map(Value::as_str)
                    .any(|expected| type_matches(expected, value));
                if !matched {
                    return Err(Error::Rejected(format!(
                        "{path}: value does not match any allowed type"
                    )));
                }
            }
            _ => {
                return Err(Error::Invalid(format!(
                    "schema node at {path} has an invalid 'type'"
                )));
            }
        }
    }
    if let Some(Value::Array(enum_values)) = map.get("enum")
        && !value_contains(enum_values, value)
    {
        return Err(Error::Rejected(format!(
            "{path}: value is not one of the allowed enum values"
        )));
    }
    match value {
        Value::String(text) => {
            let length = text.chars().count() as u64;
            if let Some(max) = map.get("maxLength").and_then(Value::as_u64)
                && length > max
            {
                return Err(Error::Rejected(format!(
                    "{path}: string is longer than maxLength {max}"
                )));
            }
            if let Some(min) = map.get("minLength").and_then(Value::as_u64)
                && length < min
            {
                return Err(Error::Rejected(format!(
                    "{path}: string is shorter than minLength {min}"
                )));
            }
        }
        Value::Number(number) => {
            if let Some(actual) = number.as_f64() {
                if let Some(max) = map.get("maximum").and_then(Value::as_f64)
                    && actual > max
                {
                    return Err(Error::Rejected(format!(
                        "{path}: number exceeds maximum {max}"
                    )));
                }
                if let Some(min) = map.get("minimum").and_then(Value::as_f64)
                    && actual < min
                {
                    return Err(Error::Rejected(format!(
                        "{path}: number is below minimum {min}"
                    )));
                }
            }
        }
        Value::Object(entries) => {
            if let Some(required) = map.get("required").and_then(Value::as_array) {
                for entry in required {
                    let Some(key) = entry.as_str() else {
                        return Err(Error::Invalid(format!(
                            "schema node at {path} has a non-string 'required' entry"
                        )));
                    };
                    if !entries.contains_key(key) {
                        return Err(Error::Rejected(format!(
                            "{path}: missing required property '{key}'"
                        )));
                    }
                }
            }
            if let Some(max) = map.get("maxProperties").and_then(Value::as_u64)
                && entries.len() as u64 > max
            {
                return Err(Error::Rejected(format!(
                    "{path}: object has more than maxProperties {max}"
                )));
            }
            let properties = map.get("properties").and_then(Value::as_object);
            let additional = map.get("additionalProperties");
            for (key, entry_value) in entries {
                let child_path = format!("{path}.{key}");
                if let Some(property_schema) = properties.and_then(|map| map.get(key)) {
                    validate_node(property_schema, entry_value, &child_path, depth + 1, nodes)?;
                } else {
                    match additional {
                        Some(Value::Bool(false)) => {
                            return Err(Error::Rejected(format!(
                                "{path}: unexpected property '{key}'"
                            )));
                        }
                        Some(Value::Object(_)) => {
                            if let Some(additional_schema) = additional {
                                validate_node(
                                    additional_schema,
                                    entry_value,
                                    &child_path,
                                    depth + 1,
                                    nodes,
                                )?;
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        Value::Array(items) => {
            if let Some(max) = map.get("maxItems").and_then(Value::as_u64)
                && items.len() as u64 > max
            {
                return Err(Error::Rejected(format!(
                    "{path}: array has more than maxItems {max}"
                )));
            }
            if let Some(min) = map.get("minItems").and_then(Value::as_u64)
                && (items.len() as u64) < min
            {
                return Err(Error::Rejected(format!(
                    "{path}: array has fewer than minItems {min}"
                )));
            }
            if let Some(item_schema) = map.get("items") {
                for (index, item) in items.iter().enumerate() {
                    validate_node(
                        item_schema,
                        item,
                        &format!("{path}[{index}]"),
                        depth + 1,
                        nodes,
                    )?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// Validate tool arguments against the supported JSON schema subset. The top
/// level must be an object; the call is bounded by
/// [`MAX_CALL_ARGUMENTS_BYTES`], [`MAX_ARGUMENT_DEPTH`] and
/// [`MAX_ARGUMENT_NODES`].
pub fn validate_arguments(schema: &Value, arguments: &Value) -> Result<()> {
    if !arguments.is_object() {
        return Err(Error::Invalid(
            "tool arguments must be a JSON object".to_string(),
        ));
    }
    let encoded = serde_json::to_vec(arguments)?;
    if encoded.len() > MAX_CALL_ARGUMENTS_BYTES {
        return Err(Error::Bounded(format!(
            "tool arguments exceed {MAX_CALL_ARGUMENTS_BYTES} bytes"
        )));
    }
    let mut tree_nodes = 0usize;
    check_argument_tree(arguments, 0, &mut tree_nodes)?;
    let mut nodes = 0usize;
    validate_node(schema, arguments, "$", 0, &mut nodes)
}

fn check_argument_tree(value: &Value, depth: usize, nodes: &mut usize) -> Result<()> {
    if depth > MAX_ARGUMENT_DEPTH {
        return Err(Error::Bounded(format!(
            "tool arguments exceed nesting depth {MAX_ARGUMENT_DEPTH}"
        )));
    }
    *nodes = nodes.saturating_add(1);
    if *nodes > MAX_ARGUMENT_NODES {
        return Err(Error::Bounded(format!(
            "tool arguments exceed {MAX_ARGUMENT_NODES} nodes"
        )));
    }
    match value {
        Value::Array(items) => {
            for item in items {
                check_argument_tree(item, depth + 1, nodes)?;
            }
        }
        Value::Object(entries) => {
            for item in entries.values() {
                check_argument_tree(item, depth + 1, nodes)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Bounded registry of tool specs keyed by unique name.
#[derive(Debug, Default)]
pub struct ToolRegistry {
    tools: BTreeMap<String, ToolSpec>,
}

impl ToolRegistry {
    /// Empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registry preloaded with the built-in catalog.
    pub fn with_builtin_catalog() -> Result<Self> {
        let mut registry = Self::new();
        registry.register_builtin_catalog()?;
        Ok(registry)
    }

    /// Register the built-in catalog into this registry. Fails if any name is
    /// already registered or limits are exceeded.
    pub fn register_builtin_catalog(&mut self) -> Result<()> {
        for spec in builtin_specs() {
            self.register(spec)?;
        }
        Ok(())
    }

    /// Validate and register a tool spec. Descriptions are truncated to
    /// [`MAX_DESCRIPTION_BYTES`]; schemas over budget are rejected; duplicate
    /// names are rejected (unregister first to replace).
    pub fn register(&mut self, spec: ToolSpec) -> Result<()> {
        validate_tool_name(&spec.name)?;
        if !spec.input_schema.is_object() {
            return Err(Error::Invalid(
                "tool inputSchema must be a JSON object".to_string(),
            ));
        }
        let encoded = serde_json::to_vec(&spec.input_schema)?;
        if encoded.len() > MAX_TOOL_SCHEMA_BYTES {
            return Err(Error::Bounded(format!(
                "tool inputSchema exceeds {MAX_TOOL_SCHEMA_BYTES} bytes"
            )));
        }
        validate_schema_definition(&spec.input_schema)?;
        require_object_schema(&spec.input_schema)?;
        validate_scope(&spec.scope)?;
        validate_handler(&spec.handler)?;
        let mut spec = spec;
        spec.name = spec.name.trim().to_string();
        spec.description = redact::sanitize_text(spec.description.trim(), MAX_DESCRIPTION_BYTES);
        spec.scope = spec.scope.trim().to_string();
        spec.handler = spec.handler.trim().to_string();
        if spec.description.trim().is_empty() {
            return Err(Error::Invalid(
                "tool description must not be empty".to_string(),
            ));
        }
        if self.tools.contains_key(&spec.name) {
            return Err(Error::Rejected(format!(
                "tool '{}' is already registered",
                spec.name
            )));
        }
        if self.tools.len() >= MAX_TOOLS {
            return Err(Error::Bounded(format!(
                "tool registry is limited to {MAX_TOOLS} tools"
            )));
        }
        self.tools.insert(spec.name.clone(), spec);
        Ok(())
    }

    /// Remove a tool by name.
    pub fn unregister(&mut self, name: &str) -> Option<ToolSpec> {
        self.tools.remove(name.trim())
    }

    /// Look up a tool by name.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&ToolSpec> {
        self.tools.get(name.trim())
    }

    /// All registered specs, sorted by name.
    #[must_use]
    pub fn catalog(&self) -> Vec<ToolSpec> {
        self.tools.values().cloned().collect()
    }

    /// All registered names, sorted.
    #[must_use]
    pub fn names(&self) -> Vec<String> {
        self.tools.keys().cloned().collect()
    }

    /// Number of registered tools.
    #[must_use]
    pub fn len(&self) -> usize {
        self.tools.len()
    }

    /// True when no tool is registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }

    /// Validate a model-issued call against the envelope shape, size bounds,
    /// registered name and the tool's input schema. Returns the resolved spec
    /// so the host can consult policy with its risk metadata.
    pub fn validate_call(&self, call: &ToolCall) -> Result<&ToolSpec> {
        call.validate_shape()?;
        let spec = self
            .tools
            .get(&call.name)
            .ok_or_else(|| Error::NotFound(format!("unknown tool '{}'", call.name)))?;
        validate_arguments(&spec.input_schema, &call.arguments)?;
        Ok(spec)
    }
}

fn string_prop(max_length: usize) -> Value {
    json!({ "type": "string", "maxLength": max_length })
}

fn optional_string_prop(max_length: usize) -> Value {
    json!({ "type": ["string", "null"], "maxLength": max_length })
}

fn integer_prop(minimum: i64, maximum: i64) -> Value {
    json!({ "type": "integer", "minimum": minimum, "maximum": maximum })
}

fn optional_integer_prop(minimum: i64, maximum: i64) -> Value {
    json!({ "type": ["integer", "null"], "minimum": minimum, "maximum": maximum })
}

fn enum_prop(values: &[&str]) -> Value {
    json!({ "type": "string", "enum": values })
}

fn string_array(max_items: usize, max_length: usize) -> Value {
    json!({
        "type": "array",
        "maxItems": max_items,
        "items": { "type": "string", "maxLength": max_length }
    })
}

fn object_schema(properties: Value, required: &[&str]) -> Value {
    let mut map = Map::new();
    map.insert("type".to_string(), json!("object"));
    map.insert("properties".to_string(), properties);
    if !required.is_empty() {
        map.insert("required".to_string(), json!(required));
    }
    map.insert("additionalProperties".to_string(), Value::Bool(false));
    Value::Object(map)
}

fn spec(name: &str, description: &str, schema: Value, risk: ToolRisk, scope: &str) -> ToolSpec {
    // All catalog entries are compile-time constants and known valid.
    ToolSpec::new(name, description, schema.clone(), risk, scope, "host").unwrap_or_else(|_| {
        ToolSpec {
            name: name.to_string(),
            description: description.to_string(),
            input_schema: schema,
            risk,
            requires_approval: risk.requires_approval(),
            scope: scope.to_string(),
            handler: "host".to_string(),
        }
    })
}

/// Build the built-in first-wave tool catalog. Handlers are host-owned and
/// implemented by ARCH-03/04; this crate only carries metadata and schemas.
#[must_use]
pub fn builtin_specs() -> Vec<ToolSpec> {
    let empty = object_schema(json!({}), &[]);
    // Model-friendly plan step shape: `id` may be omitted (the host assigns
    // stable `sN` ids) and the title may be given as `title` or `text`. Status
    // aliases are accepted here and normalized strictly by the host handler
    // (unknown values still fail closed).
    let plan_step_schema = json!({
        "type": "object",
        "properties": {
            "id": optional_string_prop(128),
            "title": optional_string_prop(512),
            "text": optional_string_prop(512),
            "status": optional_string_prop(40),
            "note": optional_string_prop(2_048)
        },
        "additionalProperties": false
    });
    vec![
        spec(
            "workspace.read",
            "Read UTF-8 workspace file; external absolute path needs host approval card (read-only).",
            object_schema(json!({ "path": string_prop(1_024) }), &["path"]),
            ToolRisk::Read,
            "workspace",
        ),
        spec(
            "workspace.write",
            "Atomically write a workspace file (bounded, path-confined).",
            object_schema(
                json!({
                    "path": string_prop(200),
                    "content": string_prop(MAX_TEXT_BYTES)
                }),
                &["path", "content"],
            ),
            ToolRisk::Write,
            "workspace",
        ),
        spec(
            "workspace.list",
            "List/search workspace files; external absolute path needs host approval card (read-only).",
            object_schema(
                json!({
                    "path": optional_string_prop(1_024),
                    "query": optional_string_prop(256),
                    "depth": optional_integer_prop(1, 8),
                    "limit": optional_integer_prop(1, 200)
                }),
                &[],
            ),
            ToolRisk::Read,
            "workspace",
        ),
        spec(
            "plan.get",
            "Read the persistent workspace plan and progress summary.",
            empty.clone(),
            ToolRisk::Read,
            "plan",
        ),
        spec(
            "plan.update",
            "Replace the persistent plan goal, status and steps.",
            object_schema(
                json!({
                    "goal": optional_string_prop(4_096),
                    "status": optional_string_prop(40),
                    "steps": {
                        "type": ["array", "null"],
                        "maxItems": 50,
                        "items": plan_step_schema
                    }
                }),
                &[],
            ),
            ToolRisk::Write,
            "plan",
        ),
        spec(
            "task.get",
            "Read one task record by id.",
            object_schema(json!({ "taskId": string_prop(128) }), &["taskId"]),
            ToolRisk::Read,
            "task",
        ),
        spec(
            "task.list",
            "List task records, optionally filtered by status.",
            object_schema(
                json!({
                    "status": enum_prop(&[
                        "queued",
                        "running",
                        "waiting_user",
                        "waiting_agent",
                        "handoff",
                        "completed",
                        "failed",
                        "stopped"
                    ])
                }),
                &[],
            ),
            ToolRisk::Read,
            "task",
        ),
        spec(
            "browser.open",
            "Open https/http URL in Anvi's persistent owned isolated page (reuses same tab; never shared tabs).",
            object_schema(
                json!({
                    "sessionId": string_prop(128),
                    "url": string_prop(2_048)
                }),
                &["url"],
            ),
            ToolRisk::Write,
            "browser",
        ),
        spec(
            "browser.observe",
            "Observe the owned page: structured value-free refs plus bounded summary (never input values/secrets).",
            object_schema(
                json!({
                    "sessionId": string_prop(128),
                    "includeRefs": { "type": "boolean" },
                    "maxElements": integer_prop(1, 200)
                }),
                &[],
            ),
            ToolRisk::Read,
            "browser",
        ),
        spec(
            "browser.text",
            "Read bounded visible page text from the owned page (untrusted; for logs/tables/results).",
            object_schema(
                json!({
                    "sessionId": string_prop(128),
                    "selector": string_prop(512),
                    "maxChars": integer_prop(200, 12_000)
                }),
                &[],
            ),
            ToolRisk::Read,
            "browser",
        ),
        spec(
            "browser.html",
            "Read bounded redacted HTML from the owned page/selector (untrusted; form value attributes redacted).",
            object_schema(
                json!({
                    "sessionId": string_prop(128),
                    "selector": string_prop(512),
                    "maxChars": integer_prop(200, 8_000)
                }),
                &[],
            ),
            ToolRisk::Read,
            "browser",
        ),
        spec(
            "browser.act",
            "Act directly on the owned page: click/fill/press/hover/dblclick/scroll/waitFor/navigate/back/forward/reload/close (never credential values).",
            object_schema(
                json!({
                    "sessionId": string_prop(128),
                    "action": enum_prop(&[
                        "click",
                        "dblclick",
                        "fill",
                        "select",
                        "press",
                        "hover",
                        "scroll",
                        "waitFor",
                        "navigate",
                        "back",
                        "forward",
                        "reload",
                        "close"
                    ]),
                    "ref": string_prop(128),
                    "selector": string_prop(512),
                    "text": string_prop(4_096),
                    "url": string_prop(2_048),
                    "key": string_prop(64),
                    "option": string_prop(256),
                    "checked": { "type": "boolean" },
                    "condition": string_prop(512),
                    "direction": enum_prop(&["up", "down", "left", "right"]),
                    "amount": integer_prop(1, 10_000_000),
                    "x": integer_prop(0, 1_000_000),
                    "y": integer_prop(0, 1_000_000),
                    "timeoutMs": integer_prop(0, 60_000)
                }),
                &["action"],
            ),
            ToolRisk::Write,
            "browser",
        ),
        spec(
            "browser.close",
            "Close Anvi's owned page binding; the next browser.open creates a fresh isolated page.",
            object_schema(
                json!({
                    "sessionId": string_prop(128)
                }),
                &[],
            ),
            ToolRisk::Write,
            "browser",
        ),
        spec(
            "browser.operator.start",
            "Deprecated/disabled for the main Anvi agent: use browser.open/observe/text/html/act/close directly.",
            object_schema(
                json!({
                    "sessionId": string_prop(128),
                    "goal": string_prop(4_096),
                    "url": string_prop(2_048)
                }),
                &["goal"],
            ),
            ToolRisk::Write,
            "browser",
        ),
        spec(
            "browser.operator.send",
            "Deprecated/disabled for the main Anvi agent: use browser.open/observe/text/html/act/close directly.",
            object_schema(
                json!({
                    "sessionId": string_prop(128),
                    "messageId": string_prop(128),
                    "requestId": string_prop(128),
                    "authDecision": enum_prop(&["use_vault", "ask_user", "take_over", "cancel"]),
                    "instruction": string_prop(4_096)
                }),
                &[],
            ),
            ToolRisk::Write,
            "browser",
        ),
        spec(
            "browser.operator.wait",
            "Deprecated/disabled for the main Anvi agent: use browser.observe/text/act directly.",
            object_schema(
                json!({
                    "sessionId": string_prop(128),
                    "afterSeq": integer_prop(0, 1_000_000_000),
                    "timeoutMs": integer_prop(0, 60_000)
                }),
                &[],
            ),
            ToolRisk::Read,
            "browser",
        ),
        spec(
            "browser.operator.stop",
            "Deprecated/disabled for the main Anvi agent: browser.close closes the owned page explicitly.",
            object_schema(
                json!({
                    "sessionId": string_prop(128),
                    "reason": string_prop(2_048)
                }),
                &[],
            ),
            ToolRisk::Write,
            "browser",
        ),
        spec(
            "agent.spawn",
            "Start an async subagent in one of the bounded read-only roles (researcher, worker; browser is refused). The call returns immediately with state=running while the subagent works in the background, and the user watches its live progress in the right sidebar Subagents tab; always tell the user in natural language right after dispatching (in the same JSON reply or a immediately reply), never end the turn with tool_calls and an empty reply, do not block the same turn with a long agent.wait, do not wait for the subagent to finish, and report back after host events or real results arrive.",
            object_schema(
                json!({
                    "role": enum_prop(&["browser", "researcher", "worker"]),
                    "goal": string_prop(4_096),
                    "tools": string_array(32, 64),
                    "timeoutMs": integer_prop(0, 600_000),
                    "idempotencyKey": string_prop(128)
                }),
                &["role", "goal"],
            ),
            ToolRisk::Write,
            "agent",
        ),
        spec(
            "agent.send",
            "Send a message to a subagent or operator.",
            object_schema(
                json!({
                    "agentId": string_prop(128),
                    "message": string_prop(4_096),
                    "taskId": string_prop(128),
                    "kind": enum_prop(&["request", "reply", "notify", "steer", "stop", "handoff"])
                }),
                &["agentId", "message"],
            ),
            ToolRisk::Write,
            "agent",
        ),
        spec(
            "agent.wait",
            "Poll messages from subagents by cursor (the host owns timeouts).",
            object_schema(
                json!({
                    "agentId": string_prop(128),
                    "afterSeq": integer_prop(0, 1_000_000_000),
                    "timeoutMs": integer_prop(0, 60_000)
                }),
                &[],
            ),
            ToolRisk::Read,
            "agent",
        ),
        spec(
            "agent.stop",
            "Stop a subagent.",
            object_schema(
                json!({
                    "agentId": string_prop(128),
                    "reason": string_prop(2_048)
                }),
                &["agentId"],
            ),
            ToolRisk::Write,
            "agent",
        ),
        spec(
            "ask_user",
            "Create a pending question/card for the user; the trusted UI answers it.",
            object_schema(
                json!({
                    "question": string_prop(2_048),
                    "messageId": string_prop(128),
                    "choices": string_array(12, 256)
                }),
                &["question"],
            ),
            ToolRisk::Read,
            "user",
        ),
        spec(
            "approval.request",
            "Request a capability approval through the policy engine; models cannot self-approve.",
            object_schema(
                json!({
                    "tool": string_prop(128),
                    "scopeKey": string_prop(256),
                    "risk": enum_prop(&["read", "write", "sensitive_write"]),
                    "summary": string_prop(2_048)
                }),
                &["tool", "scopeKey", "risk"],
            ),
            ToolRisk::Read,
            "approval",
        ),
        spec(
            "schedule.create",
            "Create a scheduled trigger that emits a workspace event.",
            object_schema(
                json!({
                    "title": string_prop(256),
                    "cron": string_prop(128),
                    "at": integer_prop(0, i64::MAX),
                    "prompt": string_prop(4_096)
                }),
                &["title"],
            ),
            ToolRisk::Write,
            "schedule",
        ),
        spec(
            "schedule.list",
            "List scheduled triggers.",
            empty.clone(),
            ToolRisk::Read,
            "schedule",
        ),
        spec(
            "schedule.cancel",
            "Cancel a scheduled trigger.",
            object_schema(json!({ "scheduleId": string_prop(128) }), &["scheduleId"]),
            ToolRisk::Write,
            "schedule",
        ),
        spec(
            "memory.search",
            "Search workspace memory and files.",
            object_schema(
                json!({
                    "query": string_prop(512),
                    "limit": integer_prop(1, 50)
                }),
                &["query"],
            ),
            ToolRisk::Read,
            "memory",
        ),
        spec(
            "app.read",
            "Run one read-only Anvil app action (mcp.list/connector.list/bot.list/schedule.list/session.list/app.capabilities...).",
            object_schema(
                json!({
                    "action": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 64,
                        "description": "Whitelisted application action name from app.capabilities"
                    },
                    "params": {
                        "type": ["object", "null"],
                        "additionalProperties": true,
                        "description": "Action arguments object"
                    }
                }),
                &["action"],
            ),
            ToolRisk::Read,
            "app",
        ),
        spec(
            "app.write",
            "Run one write/sensitive Anvil app action (mcp.add/test/probe/remove, connector.save/toggle/probe/delete/call, schedule.save, channel.send, ...); requires one-shot host approval.",
            object_schema(
                json!({
                    "action": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 64,
                        "description": "Whitelisted application action name from app.capabilities"
                    },
                    "params": {
                        "type": ["object", "null"],
                        "additionalProperties": true,
                        "description": "Action arguments object"
                    }
                }),
                &["action"],
            ),
            ToolRisk::SensitiveWrite,
            "app",
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn builtin_catalog_has_exact_expected_names_and_metadata() {
        let registry = ToolRegistry::with_builtin_catalog().expect("catalog");
        assert_eq!(registry.len(), BUILTIN_TOOL_NAMES.len());
        let names = registry.names();
        let expected: BTreeSet<&str> = BUILTIN_TOOL_NAMES.iter().copied().collect();
        let actual: BTreeSet<&str> = names.iter().map(String::as_str).collect();
        assert_eq!(actual, expected);
        let catalog = registry.catalog();
        let mut sorted = catalog.clone();
        sorted.sort_by(|left, right| left.name.cmp(&right.name));
        assert_eq!(catalog, sorted);
        for spec in catalog {
            spec.validate().expect("builtin spec valid");
            assert_eq!(spec.handler, "host");
            assert_eq!(spec.requires_approval, spec.risk.requires_approval());
            assert_eq!(spec.input_schema["type"], "object");
        }
        let sensitive: Vec<String> = registry
            .catalog()
            .into_iter()
            .filter(|spec| spec.risk == ToolRisk::SensitiveWrite)
            .map(|spec| spec.name)
            .collect();
        // Ordinary browser interaction is a write action allowed under the
        // host-issued browser workspace session grant. `app.write` is the one
        // built-in SensitiveWrite tool: every app mutation requires an explicit
        // one-shot host approval, and it can never run under a standing grant.
        assert_eq!(sensitive, vec!["app.write".to_string()]);
        let read = registry.get("workspace.read").expect("read");
        assert!(!read.requires_approval);
        let write = registry.get("workspace.write").expect("write");
        assert!(write.requires_approval);
        let browser_act = registry.get("browser.act").expect("browser.act");
        assert_eq!(browser_act.risk, ToolRisk::Write);
        assert!(browser_act.requires_approval);
    }

    #[test]
    fn agent_spawn_spec_describes_async_dispatch_and_sidebar_progress() {
        let registry = ToolRegistry::with_builtin_catalog().expect("catalog");
        let spawn = registry.get("agent.spawn").expect("agent.spawn");
        for expected in [
            "Start an async subagent",
            "state=running",
            "right sidebar Subagents tab",
            "do not block the same turn with a long agent.wait",
            "always tell the user in natural language right after dispatching",
            "never end the turn with tool_calls and an empty reply",
        ] {
            assert!(spawn.description.contains(expected), "missing: {expected}");
        }
        assert!(!spawn.description.contains("bounded roles (browser"));
    }

    #[test]
    fn direct_browser_tools_schema_and_risk_metadata() {
        let registry = ToolRegistry::with_builtin_catalog().expect("catalog");
        let text = registry.get("browser.text").expect("browser.text");
        assert_eq!(text.risk, ToolRisk::Read);
        assert!(!text.requires_approval);
        let html = registry.get("browser.html").expect("browser.html");
        assert_eq!(html.risk, ToolRisk::Read);
        let close = registry.get("browser.close").expect("browser.close");
        assert_eq!(close.risk, ToolRisk::Write);
        let act = registry.get("browser.act").expect("browser.act");
        assert_eq!(act.risk, ToolRisk::Write);
        let actions = act.input_schema["properties"]["action"]["enum"]
            .as_array()
            .expect("actions");
        for action in [
            "click",
            "dblclick",
            "fill",
            "select",
            "press",
            "hover",
            "scroll",
            "waitFor",
            "navigate",
            "back",
            "forward",
            "reload",
            "close",
        ] {
            assert!(
                actions.iter().any(|value| value == &json!(action)),
                "missing browser.act action {action}"
            );
        }
        for tool in [
            "browser.operator.start",
            "browser.operator.send",
            "browser.operator.wait",
            "browser.operator.stop",
        ] {
            let spec = registry.get(tool).expect("deprecated operator spec");
            assert!(spec.description.contains("Deprecated/disabled"), "{tool}");
        }
        for (name, arguments) in [
            ("browser.text", json!({ "selector": "#log", "maxChars": 12_000 })),
            ("browser.html", json!({ "selector": "main", "maxChars": 8_000 })),
            (
                "browser.act",
                json!({ "action": "click", "selector": "#go", "x": 10, "y": 20 }),
            ),
            (
                "browser.act",
                json!({ "action": "fill", "ref": "@1", "checked": true }),
            ),
            ("browser.act", json!({ "action": "waitFor", "selector": ".done" })),
            ("browser.close", json!({})),
        ] {
            let call = ToolCall::new("call-direct", name, arguments);
            registry
                .validate_call(&call)
                .unwrap_or_else(|error| panic!("{name} rejected: {error}"));
        }
        let bad_max = ToolCall::new(
            "call-text-max",
            "browser.text",
            json!({ "maxChars": 99_999 }),
        );
        assert!(registry.validate_call(&bad_max).is_err());
    }

    #[test]
    fn register_validates_metadata_and_rejects_duplicates() {
        let mut registry = ToolRegistry::new();
        let schema = object_schema(json!({}), &[]);
        for bad_name in [
            "",
            "Upper",
            "a..b",
            ".a",
            "a.",
            "a b",
            &"a".repeat(MAX_TOOL_NAME_BYTES + 1),
        ] {
            assert!(
                ToolSpec::new(
                    bad_name,
                    "d",
                    schema.clone(),
                    ToolRisk::Read,
                    "workspace",
                    "host"
                )
                .is_err(),
                "name {bad_name:?}"
            );
        }
        assert!(
            ToolSpec::new("a", "", schema.clone(), ToolRisk::Read, "workspace", "host").is_err()
        );
        assert!(
            ToolSpec::new(
                "a",
                "d",
                json!("not object"),
                ToolRisk::Read,
                "workspace",
                "host"
            )
            .is_err()
        );
        assert!(
            ToolSpec::new(
                "a",
                "d",
                json!({ "type": "string" }),
                ToolRisk::Read,
                "workspace",
                "host"
            )
            .is_err()
        );
        assert!(
            ToolSpec::new(
                "a",
                "d",
                schema.clone(),
                ToolRisk::Read,
                "bad scope",
                "host"
            )
            .is_err()
        );
        assert!(
            ToolSpec::new(
                "a",
                "d",
                schema.clone(),
                ToolRisk::Read,
                "workspace",
                "bad handler"
            )
            .is_err()
        );
        let oversized_schema = object_schema(
            json!({ "value": { "type": "string", "description": "x".repeat(MAX_TOOL_SCHEMA_BYTES) } }),
            &[],
        );
        assert_eq!(
            ToolSpec::new(
                "big",
                "d",
                oversized_schema,
                ToolRisk::Read,
                "workspace",
                "host"
            )
            .err()
            .expect("bounded")
            .code(),
            "bounded"
        );
        let mut deep_schema = json!({ "type": "object" });
        for _ in 0..(MAX_SCHEMA_DEPTH + 2) {
            deep_schema = json!({ "type": "object", "additionalProperties": deep_schema });
        }
        assert!(
            ToolSpec::new(
                "deep",
                "d",
                deep_schema,
                ToolRisk::Read,
                "workspace",
                "host"
            )
            .is_err()
        );

        let good = ToolSpec::new(
            "custom.tool",
            "Custom",
            schema.clone(),
            ToolRisk::Read,
            "workspace",
            "host",
        )
        .expect("good");
        registry.register(good.clone()).expect("register");
        assert!(registry.get("custom.tool").is_some());
        assert_eq!(
            registry.register(good).err().expect("duplicate").code(),
            "rejected"
        );
        let long_description = "d".repeat(MAX_DESCRIPTION_BYTES + 100);
        let truncated = ToolSpec::new(
            "custom.two",
            &long_description,
            schema.clone(),
            ToolRisk::Read,
            "workspace",
            "host",
        )
        .expect("truncated by constructor");
        registry.register(truncated).expect("register");
        assert_eq!(
            registry
                .get("custom.two")
                .map(|spec| spec.description.len()),
            Some(MAX_DESCRIPTION_BYTES)
        );
        assert!(registry.unregister("custom.tool").is_some());
        assert!(registry.unregister("custom.tool").is_none());
        assert_eq!(registry.len(), 1);
        // Raw structs bypass constructors: validate rejects over-budget
        // descriptions, while register sanitizes/truncates before storing.
        let raw = ToolSpec {
            name: "raw.tool".into(),
            description: format!("line\u{7}{}", "x".repeat(MAX_DESCRIPTION_BYTES + 5)),
            input_schema: schema.clone(),
            risk: ToolRisk::Read,
            requires_approval: false,
            scope: "workspace".into(),
            handler: "host".into(),
        };
        assert!(raw.validate().is_err());
        registry
            .register(raw)
            .expect("register sanitizes description");
        let stored = registry.get("raw.tool").expect("stored");
        assert_eq!(stored.description.len(), MAX_DESCRIPTION_BYTES);
        assert!(!stored.description.contains('\u{7}'));
    }

    #[test]
    fn validate_call_checks_envelope_name_and_schema() {
        let registry = ToolRegistry::with_builtin_catalog().expect("catalog");
        let call = ToolCall::new("call-1", "workspace.read", json!({ "path": "notes.md" }));
        let spec = registry.validate_call(&call).expect("valid call");
        assert_eq!(spec.name, "workspace.read");
        assert_eq!(spec.risk, ToolRisk::Read);

        let write = ToolCall::new(
            "call-2",
            "workspace.write",
            json!({ "path": "notes.md", "content": "hello" }),
        );
        assert_eq!(
            registry.validate_call(&write).expect("valid write").risk,
            ToolRisk::Write
        );

        let unknown = ToolCall::new("call-3", "nope.tool", json!({}));
        assert_eq!(
            registry
                .validate_call(&unknown)
                .err()
                .expect("unknown")
                .code(),
            "not_found"
        );

        let non_object = ToolCall::new("call-4", "workspace.read", json!(["notes.md"]));
        assert_eq!(
            registry
                .validate_call(&non_object)
                .err()
                .expect("shape")
                .code(),
            "invalid"
        );

        let missing = ToolCall::new("call-5", "workspace.read", json!({}));
        assert_eq!(
            registry
                .validate_call(&missing)
                .err()
                .expect("required")
                .code(),
            "rejected"
        );

        let extra = ToolCall::new(
            "call-6",
            "workspace.read",
            json!({ "path": "notes.md", "extra": true }),
        );
        assert_eq!(
            registry.validate_call(&extra).err().expect("extra").code(),
            "rejected"
        );

        let wrong_type = ToolCall::new("call-7", "workspace.read", json!({ "path": 7 }));
        assert_eq!(
            registry
                .validate_call(&wrong_type)
                .err()
                .expect("type")
                .code(),
            "rejected"
        );

        let too_long = ToolCall::new(
            "call-8",
            "workspace.read",
            json!({ "path": "p".repeat(1_025) }),
        );
        assert_eq!(
            registry
                .validate_call(&too_long)
                .err()
                .expect("maxLength")
                .code(),
            "rejected"
        );

        let bad_enum = ToolCall::new(
            "call-9",
            "browser.act",
            json!({ "action": "delete-database" }),
        );
        assert_eq!(
            registry
                .validate_call(&bad_enum)
                .err()
                .expect("enum")
                .code(),
            "rejected"
        );

        let bad_integer =
            ToolCall::new("call-10", "browser.observe", json!({ "maxElements": 1.5 }));
        assert_eq!(
            registry
                .validate_call(&bad_integer)
                .err()
                .expect("integer")
                .code(),
            "rejected"
        );
        let too_many = ToolCall::new("call-11", "browser.observe", json!({ "maxElements": 201 }));
        assert_eq!(
            registry
                .validate_call(&too_many)
                .err()
                .expect("maximum")
                .code(),
            "rejected"
        );

        let bad_call_id = ToolCall::new("bad\nid", "workspace.read", json!({ "path": "a" }));
        assert!(registry.validate_call(&bad_call_id).is_err());
    }

    #[test]
    fn workspace_external_path_schema_accepts_absolute_paths_and_list_options() {
        let registry = ToolRegistry::with_builtin_catalog().expect("catalog");
        let long_external = format!("/{}", "a".repeat(1_023));
        assert_eq!(long_external.chars().count(), 1_024);
        let read = ToolCall::new("call-read", "workspace.read", json!({ "path": long_external }));
        assert_eq!(
            registry.validate_call(&read).expect("absolute path up to 1024 chars").risk,
            ToolRisk::Read
        );
        let too_long = format!("/{}", "a".repeat(1_024));
        assert!(
            registry
                .validate_call(&ToolCall::new(
                    "call-read-long",
                    "workspace.read",
                    json!({ "path": too_long })
                ))
                .is_err()
        );
        for arguments in [
            json!({}),
            json!({ "path": "/Volumes/work/projects" }),
            json!({ "path": "/Volumes/work/projects", "query": "psd2svg", "depth": 4, "limit": 50 }),
            json!({ "path": null, "query": null, "depth": null, "limit": null }),
            json!({ "depth": 1, "limit": 1 }),
            json!({ "depth": 8, "limit": 200 }),
        ] {
            registry
                .validate_call(&ToolCall::new("call-list", "workspace.list", arguments.clone()))
                .unwrap_or_else(|error| panic!("{arguments} must pass schema: {error:?}"));
        }
        for arguments in [
            json!({ "path": 7 }),
            json!({ "path": "/x", "extra": true }),
            json!({ "path": "/x", "query": "q".repeat(257) }),
            json!({ "path": "/x", "query": 7 }),
            json!({ "depth": 0 }),
            json!({ "depth": 9 }),
            json!({ "depth": 1.5 }),
            json!({ "limit": 0 }),
            json!({ "limit": 201 }),
        ] {
            assert!(
                registry
                    .validate_call(&ToolCall::new("call-list-bad", "workspace.list", arguments.clone()))
                    .is_err(),
                "invalid workspace.list schema shape must be rejected: {arguments}"
            );
        }
    }

    #[test]
    fn plan_update_schema_accepts_aliases_and_optional_fields() {
        let registry = ToolRegistry::with_builtin_catalog().expect("catalog");
        for arguments in [
            json!({ "status": "complete" }),
            json!({ "status": "in_progress" }),
            json!({
                "status": "completed",
                "steps": [
                    { "status": "completed", "text": "made a plan" },
                    { "id": "s2", "title": "step two", "status": "in_progress" },
                    { "title": "step three", "status": "pending", "note": "later" }
                ]
            }),
            json!({ "steps": null }),
            json!({ "goal": "g", "steps": [{ "id": "step-1", "title": "t", "status": "done" }] }),
        ] {
            let call = ToolCall::new("call-plan", "plan.update", arguments.clone());
            registry
                .validate_call(&call)
                .unwrap_or_else(|error| panic!("{arguments} must pass schema: {error:?}"));
        }

        let too_many: Vec<Value> = (0..51)
            .map(|index| json!({ "title": format!("step {index}") }))
            .collect();
        for arguments in [
            json!({ "steps": [{ "title": "t", "unknown": true }] }),
            json!({ "steps": [{ "title": "t", "status": 5 }] }),
            json!({ "steps": [{ "title": "t", "id": 5 }] }),
            json!({ "steps": "not-an-array" }),
            json!({ "status": 5 }),
            json!({ "goal": 5 }),
            json!({ "steps": too_many }),
        ] {
            let call = ToolCall::new("call-bad-plan", "plan.update", arguments.clone());
            assert!(
                registry.validate_call(&call).is_err(),
                "invalid plan.update schema shape must be rejected: {arguments}"
            );
        }
    }

    #[test]
    fn arguments_size_and_depth_are_bounded() {
        let registry = ToolRegistry::with_builtin_catalog().expect("catalog");
        let huge = ToolCall::new(
            "call-1",
            "workspace.write",
            json!({ "path": "a.txt", "content": "x".repeat(MAX_CALL_ARGUMENTS_BYTES + 10) }),
        );
        // Content also exceeds maxLength, but the size bound fires first.
        assert_eq!(
            registry.validate_call(&huge).err().expect("bounded").code(),
            "bounded"
        );

        let mut open = ToolRegistry::new();
        let schema = json!({
            "type": "object",
            "additionalProperties": true
        });
        open.register(
            ToolSpec::new(
                "nested",
                "Accepts nested input",
                schema,
                ToolRisk::Read,
                "test",
                "host",
            )
            .expect("spec"),
        )
        .expect("register");
        let mut deep = json!({ "leaf": true });
        for _ in 0..(MAX_ARGUMENT_DEPTH + 2) {
            deep = json!({ "child": deep });
        }
        let call = ToolCall::new("call-2", "nested", deep);
        assert_eq!(
            open.validate_call(&call).err().expect("depth").code(),
            "bounded"
        );
    }

    #[test]
    fn validate_arguments_supports_subset_keywords() {
        let schema = json!({
            "type": "object",
            "properties": {
                "name": { "type": "string", "minLength": 2, "maxLength": 4 },
                "count": { "type": "integer", "minimum": 1, "maximum": 5 },
                "ratio": { "type": "number" },
                "flag": { "type": "boolean" },
                "tags": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 2,
                    "items": { "type": "string", "enum": ["a", "b"] }
                },
                "maybe": { "type": ["string", "null"] }
            },
            "required": ["name"],
            "additionalProperties": false
        });
        assert!(
            validate_arguments(
                &schema,
                &json!({ "name": "abc", "count": 3, "tags": ["a"] })
            )
            .is_ok()
        );
        assert!(validate_arguments(&schema, &json!({ "name": "a" })).is_err());
        assert!(validate_arguments(&schema, &json!({ "name": "abcde" })).is_err());
        assert!(validate_arguments(&schema, &json!({ "name": "abc", "count": 0 })).is_err());
        assert!(validate_arguments(&schema, &json!({ "name": "abc", "count": 6 })).is_err());
        assert!(validate_arguments(&schema, &json!({ "name": "abc", "count": 2.5 })).is_err());
        assert!(validate_arguments(&schema, &json!({ "name": "abc", "tags": [] })).is_err());
        assert!(
            validate_arguments(&schema, &json!({ "name": "abc", "tags": ["a", "b", "a"] }))
                .is_err()
        );
        assert!(validate_arguments(&schema, &json!({ "name": "abc", "tags": ["c"] })).is_err());
        assert!(validate_arguments(&schema, &json!({ "name": "abc", "maybe": null })).is_ok());
        assert!(validate_arguments(&schema, &json!({ "name": "abc", "maybe": 5 })).is_err());
        assert!(validate_arguments(&schema, &json!({ "name": "abc", "other": 1 })).is_err());
        assert!(validate_arguments(&schema, &json!("not-object")).is_err());

        // additionalProperties as a schema.
        let map_schema = json!({
            "type": "object",
            "properties": {},
            "additionalProperties": { "type": "integer" }
        });
        assert!(validate_arguments(&map_schema, &json!({ "a": 1, "b": 2 })).is_ok());
        assert!(validate_arguments(&map_schema, &json!({ "a": "x" })).is_err());
        // maxProperties.
        let bounded_schema = json!({
            "type": "object",
            "maxProperties": 1,
            "additionalProperties": true
        });
        assert!(validate_arguments(&bounded_schema, &json!({ "a": 1 })).is_ok());
        assert!(validate_arguments(&bounded_schema, &json!({ "a": 1, "b": 2 })).is_err());
    }

    #[test]
    fn tool_result_constructors_bound_and_redact_shapes() {
        let success = ToolResult::success(
            "call-1",
            &format!("done\u{7}{} ", "s".repeat(MAX_SUMMARY_BYTES + 10)),
            Some(&format!("out\u{0}{}", "o".repeat(MAX_TEXT_BYTES + 10))),
        );
        assert!(success.ok);
        assert!(!success.approval_required);
        assert!(success.summary.len() <= MAX_SUMMARY_BYTES);
        assert!(!success.summary.contains('\u{7}'));
        let output = success.output.as_ref().expect("output");
        assert!(output.len() <= MAX_TEXT_BYTES);
        assert!(!output.contains('\u{0}'));
        let wire = serde_json::to_value(&success).expect("wire");
        assert_eq!(wire["callId"], "call-1");
        assert!(wire.get("approvalRequired").is_none());

        let failure = ToolResult::failure("call-2", &format!("boom\n{}", "e".repeat(4000)));
        assert!(!failure.ok);
        assert!(failure.output.is_none());
        let error = failure.error.as_ref().expect("error");
        assert!(error.len() <= MAX_SUMMARY_BYTES);
        assert!(!error.contains('\n'));

        let pending = ToolResult::approval_required("call-3", "awaiting approval-1");
        assert!(!pending.ok);
        assert!(pending.approval_required);
        let wire = serde_json::to_value(&pending).expect("wire");
        assert_eq!(wire["approvalRequired"], true);
        assert_eq!(wire["summary"], "awaiting approval-1");
    }

    #[test]
    fn registry_tool_count_is_bounded() {
        let mut registry = ToolRegistry::new();
        let schema = object_schema(json!({}), &[]);
        for index in 0..MAX_TOOLS {
            let spec = ToolSpec::new(
                &format!("tool-{index}"),
                "filler",
                schema.clone(),
                ToolRisk::Read,
                "test",
                "host",
            )
            .expect("spec");
            registry.register(spec).expect("under limit");
        }
        let overflow = ToolSpec::new(
            "tool-overflow",
            "filler",
            schema,
            ToolRisk::Read,
            "test",
            "host",
        )
        .expect("spec");
        assert_eq!(
            registry.register(overflow).err().expect("bounded").code(),
            "bounded"
        );
    }

    #[test]
    fn tool_spec_serde_is_camel_case() {
        let spec = ToolRegistry::with_builtin_catalog()
            .expect("catalog")
            .get("browser.observe")
            .cloned()
            .expect("spec");
        let wire = serde_json::to_value(&spec).expect("wire");
        assert_eq!(wire["inputSchema"]["type"], "object");
        assert_eq!(wire["risk"], "read");
        assert_eq!(wire["requiresApproval"], false);
        assert_eq!(wire["handler"], "host");
        assert_eq!(wire["scope"], "browser");
    }
    #[test]
    fn app_action_tools_accept_action_with_object_or_null_params() {
        let registry = ToolRegistry::with_builtin_catalog().expect("catalog");
        let read = registry.get("app.read").expect("app.read");
        assert_eq!(read.risk, ToolRisk::Read);
        assert!(!read.requires_approval);
        let write = registry.get("app.write").expect("app.write");
        assert_eq!(write.risk, ToolRisk::SensitiveWrite);
        assert!(write.requires_approval);
        for (name, arguments) in [
            ("app.read", json!({ "action": "mcp.list" })),
            ("app.read", json!({ "action": "mcp.list", "params": {} })),
            ("app.read", json!({ "action": "mcp.list", "params": null })),
            (
                "app.write",
                json!({ "action": "mcp.add", "params": { "runtimeId": "pi", "name": "demo" } }),
            ),
        ] {
            registry
                .validate_call(&ToolCall::new("call-app", name, arguments))
                .unwrap_or_else(|error| panic!("{name} rejected: {error:?}"));
        }
        for (name, arguments) in [
            ("app.read", json!({})),
            ("app.read", json!({ "action": "" })),
            ("app.read", json!({ "action": 7 })),
            ("app.read", json!({ "action": "mcp.list", "params": [] })),
            ("app.write", json!({ "action": "mcp.list", "approved": true })),
        ] {
            assert!(
                registry
                    .validate_call(&ToolCall::new("call-app-bad", name, arguments))
                    .is_err(),
                "{name} should reject invalid arguments"
            );
        }
    }

}
