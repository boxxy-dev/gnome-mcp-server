//! Schema-validated `GSettings` introspection and safe mutation tools.

use gio::prelude::*;
use gnome_mcp_core::{AppState, GnomeMcpError, GnomeMcpResult};
use rmcp::handler::server::wrapper::{Json, Parameters};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ListSchemasParams {
    /// Optional case-insensitive substring filter (e.g., `"desktop"`, `"mutter"`, `"shell"`).
    pub filter: Option<String>,
    /// Include relocatable schemas (such as custom keybinding templates). Defaults to `false`.
    #[serde(default)]
    pub include_relocatable: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ListSchemasOutput {
    pub count: usize,
    pub schemas: Vec<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct InspectSchemaParams {
    /// Exact `GSettings` schema ID (e.g., `"org.gnome.desktop.interface"`).
    pub schema_id: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct SchemaKeyDetail {
    pub key: String,
    pub variant_type: String,
    pub summary: Option<String>,
    pub description: Option<String>,
    pub default_value: String,
    pub current_value: Option<String>,
    pub range: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct InspectSchemaOutput {
    pub schema_id: String,
    pub relocatable: bool,
    pub path: Option<String>,
    pub keys: Vec<SchemaKeyDetail>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct GSettingsGetParams {
    /// `GSettings` schema ID (e.g., `"org.gnome.desktop.interface"`).
    pub schema_id: String,
    /// Key name inside the schema (e.g., `"color-scheme"`).
    pub key: String,
    /// Optional dconf path required only when `schema_id` is relocatable.
    pub path: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct GSettingsValueOutput {
    pub schema_id: String,
    pub key: String,
    pub variant_type: String,
    pub value_gvariant: String,
    pub default_gvariant: String,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct GSettingsSetParams {
    /// `GSettings` schema ID.
    pub schema_id: String,
    /// Key name inside the schema.
    pub key: String,
    /// Value formatted in `GVariant` text syntax (e.g., `"'prefer-dark'"`, `"true"`, `"1.25"`, `"['<Super>e']"`).
    /// Plain unquoted strings are automatically quoted when the target key expects type `s`.
    pub value_gvariant: String,
    /// Optional dconf path required only when `schema_id` is relocatable.
    pub path: Option<String>,
}

#[rmcp::tool(
    name = "gsettings_list_schemas",
    description = "List installed GNOME GSettings schema IDs with optional substring filtering.",
    annotations(
        title = "List GSettings Schemas",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn gsettings_list_schemas(
    Parameters(params): Parameters<ListSchemasParams>,
) -> GnomeMcpResult<Json<ListSchemasOutput>> {
    let out = tokio::task::spawn_blocking(move || -> GnomeMcpResult<ListSchemasOutput> {
        let source = gio::SettingsSchemaSource::default().ok_or_else(|| {
            GnomeMcpError::ServiceUnavailable {
                service: "gsettings-schema-source",
                detail: String::from("no default GSettingsSchemaSource installed"),
            }
        })?;
        let (non_reloc, reloc) = source.list_schemas(true);
        let needle = params.filter.as_deref().map(str::to_ascii_lowercase);
        let mut schemas: Vec<String> = non_reloc
            .into_iter()
            .chain(
                params
                    .include_relocatable
                    .then_some(reloc)
                    .into_iter()
                    .flatten(),
            )
            .map(|s| s.to_string())
            .filter(|id| {
                needle
                    .as_ref()
                    .is_none_or(|n| id.to_ascii_lowercase().contains(n))
            })
            .collect();
        schemas.sort();
        schemas.dedup();
        Ok(ListSchemasOutput {
            count: schemas.len(),
            schemas,
        })
    })
    .await
    .map_err(|e| GnomeMcpError::Internal(format!("gsettings worker panicked: {e}")))??;

    Ok(Json(out))
}

#[rmcp::tool(
    name = "gsettings_inspect_schema",
    description = "Inspect all keys, GVariant types, allowed enum/range bounds, defaults, and current values of a GSettings schema.",
    annotations(
        title = "Inspect GSettings Schema",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn gsettings_inspect_schema(
    Parameters(params): Parameters<InspectSchemaParams>,
) -> GnomeMcpResult<Json<InspectSchemaOutput>> {
    let schema_id = params.schema_id.trim().to_string();
    if schema_id.is_empty() {
        return Err(GnomeMcpError::InvalidParams(String::from(
            "schema_id must not be empty",
        )));
    }

    let out = tokio::task::spawn_blocking(move || -> GnomeMcpResult<InspectSchemaOutput> {
        let schema = lookup_schema(&schema_id)?;
        let path = schema.path().map(|p| p.to_string());
        let relocatable = path.is_none();
        let live_settings = (!relocatable).then(|| gio::Settings::new(&schema_id));

        let mut key_names: Vec<String> = schema
            .list_keys()
            .into_iter()
            .map(|k| k.to_string())
            .collect();
        key_names.sort();

        let mut keys = Vec::with_capacity(key_names.len());
        for name in key_names {
            let skey = schema.key(&name);
            let current_value = live_settings
                .as_ref()
                .map(|s| s.value(&name).print(false).to_string());
            keys.push(SchemaKeyDetail {
                key: name,
                variant_type: skey.value_type().to_string(),
                summary: skey.summary().map(|s| s.to_string()),
                description: skey.description().map(|s| s.to_string()),
                default_value: skey.default_value().print(false).to_string(),
                current_value,
                range: skey.range().print(false).to_string(),
            });
        }

        Ok(InspectSchemaOutput {
            schema_id,
            relocatable,
            path,
            keys,
        })
    })
    .await
    .map_err(|e| GnomeMcpError::Internal(format!("gsettings worker panicked: {e}")))??;

    Ok(Json(out))
}

#[rmcp::tool(
    name = "gsettings_get",
    description = "Read a single GSettings key value and its schema default.",
    annotations(
        title = "Get GSettings Key",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn gsettings_get(
    Parameters(params): Parameters<GSettingsGetParams>,
) -> GnomeMcpResult<Json<GSettingsValueOutput>> {
    let out = tokio::task::spawn_blocking(move || {
        read_key(&params.schema_id, &params.key, params.path.as_deref())
    })
    .await
    .map_err(|e| GnomeMcpError::Internal(format!("gsettings worker panicked: {e}")))??;
    Ok(Json(out))
}

#[rmcp::tool(
    name = "gsettings_set",
    description = "Validate a GVariant value against its installed GSettings schema type and range, then write it.",
    annotations(
        title = "Set GSettings Key",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn gsettings_set(
    AppState(state): AppState,
    Parameters(params): Parameters<GSettingsSetParams>,
) -> GnomeMcpResult<Json<GSettingsValueOutput>> {
    state.policy().check_gsettings_write(&params.schema_id)?;

    let out = tokio::task::spawn_blocking(move || -> GnomeMcpResult<GSettingsValueOutput> {
        let (schema, settings) = open_settings(&params.schema_id, params.path.as_deref())?;
        if !schema.has_key(&params.key) {
            return Err(GnomeMcpError::NotFound(format!(
                "key '{}' does not exist in schema '{}'",
                params.key, params.schema_id
            )));
        }
        if !settings.is_writable(&params.key) {
            return Err(GnomeMcpError::PolicyDenied(format!(
                "key '{}' in '{}' is locked/non-writable",
                params.key, params.schema_id
            )));
        }

        let skey = schema.key(&params.key);
        let expected_ty = skey.value_type();
        let parsed = parse_variant_for_key(&expected_ty, &params.value_gvariant)?;

        if !skey.range_check(&parsed) {
            return Err(GnomeMcpError::InvalidParams(format!(
                "value {} is outside allowed schema range {} for {}.{}",
                parsed.print(false),
                skey.range().print(false),
                params.schema_id,
                params.key
            )));
        }

        settings.set_value(&params.key, &parsed).map_err(|e| {
            GnomeMcpError::Internal(format!(
                "failed to set {}.{}: {e}",
                params.schema_id, params.key
            ))
        })?;
        gio::Settings::sync();

        Ok(GSettingsValueOutput {
            schema_id: params.schema_id,
            key: params.key.clone(),
            variant_type: expected_ty.to_string(),
            value_gvariant: settings.value(&params.key).print(false).to_string(),
            default_gvariant: skey.default_value().print(false).to_string(),
        })
    })
    .await
    .map_err(|e| GnomeMcpError::Internal(format!("gsettings worker panicked: {e}")))??;

    Ok(Json(out))
}

#[rmcp::tool(
    name = "gsettings_reset",
    description = "Reset a GSettings key back to its schema default value.",
    annotations(
        title = "Reset GSettings Key",
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn gsettings_reset(
    AppState(state): AppState,
    Parameters(params): Parameters<GSettingsGetParams>,
) -> GnomeMcpResult<Json<GSettingsValueOutput>> {
    state.policy().check_gsettings_write(&params.schema_id)?;

    let out = tokio::task::spawn_blocking(move || -> GnomeMcpResult<GSettingsValueOutput> {
        let (schema, settings) = open_settings(&params.schema_id, params.path.as_deref())?;
        if !schema.has_key(&params.key) {
            return Err(GnomeMcpError::NotFound(format!(
                "key '{}' does not exist in schema '{}'",
                params.key, params.schema_id
            )));
        }
        settings.reset(&params.key);
        gio::Settings::sync();
        let skey = schema.key(&params.key);
        Ok(GSettingsValueOutput {
            schema_id: params.schema_id,
            key: params.key.clone(),
            variant_type: skey.value_type().to_string(),
            value_gvariant: settings.value(&params.key).print(false).to_string(),
            default_gvariant: skey.default_value().print(false).to_string(),
        })
    })
    .await
    .map_err(|e| GnomeMcpError::Internal(format!("gsettings worker panicked: {e}")))??;

    Ok(Json(out))
}

pub(crate) fn lookup_schema(schema_id: &str) -> GnomeMcpResult<gio::SettingsSchema> {
    let source =
        gio::SettingsSchemaSource::default().ok_or_else(|| GnomeMcpError::ServiceUnavailable {
            service: "gsettings-schema-source",
            detail: String::from("no default GSettingsSchemaSource installed"),
        })?;
    source
        .lookup(schema_id, true)
        .ok_or_else(|| GnomeMcpError::NotFound(format!("GSettings schema '{schema_id}' not found")))
}

fn open_settings(
    schema_id: &str,
    reloc_path: Option<&str>,
) -> GnomeMcpResult<(gio::SettingsSchema, gio::Settings)> {
    let schema = lookup_schema(schema_id)?;
    let settings = if schema.path().is_some() {
        gio::Settings::new(schema_id)
    } else {
        let p = reloc_path.ok_or_else(|| {
            GnomeMcpError::InvalidParams(format!(
                "schema '{schema_id}' is relocatable and requires a `path` (e.g., '/org/gnome/.../')"
            ))
        })?;
        if !p.starts_with('/') || !p.ends_with('/') {
            return Err(GnomeMcpError::InvalidParams(format!(
                "relocatable GSettings path '{p}' must start and end with '/'"
            )));
        }
        gio::Settings::with_path(schema_id, p)
    };
    Ok((schema, settings))
}

fn read_key(
    schema_id: &str,
    key: &str,
    reloc_path: Option<&str>,
) -> GnomeMcpResult<GSettingsValueOutput> {
    let (schema, settings) = open_settings(schema_id, reloc_path)?;
    if !schema.has_key(key) {
        return Err(GnomeMcpError::NotFound(format!(
            "key '{key}' does not exist in schema '{schema_id}'"
        )));
    }
    let skey = schema.key(key);
    Ok(GSettingsValueOutput {
        schema_id: schema_id.to_string(),
        key: key.to_string(),
        variant_type: skey.value_type().to_string(),
        value_gvariant: settings.value(key).print(false).to_string(),
        default_gvariant: skey.default_value().print(false).to_string(),
    })
}

pub(crate) fn parse_variant_for_key(
    expected_ty: &glib::VariantTy,
    raw: &str,
) -> GnomeMcpResult<glib::Variant> {
    if let Ok(v) = glib::Variant::parse(Some(expected_ty), raw) {
        return Ok(v);
    }
    // Convenience: if the key expects a string (`s`) and the caller passed an unquoted token
    // like `prefer-dark`, construct a string GVariant directly.
    if expected_ty.as_str() == "s" {
        return Ok(glib::Variant::from(raw));
    }
    Err(GnomeMcpError::InvalidParams(format!(
        "cannot parse '{raw}' as GVariant of type '{expected_ty}'"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_variant_for_key_handles_quoted_and_unquoted_strings() {
        let str_ty = glib::VariantTy::STRING;
        let v1 = parse_variant_for_key(str_ty, "'prefer-dark'").expect("quoted");
        assert_eq!(v1.str(), Some("prefer-dark"));

        let v2 = parse_variant_for_key(str_ty, "prefer-dark").expect("unquoted fallback");
        assert_eq!(v2.str(), Some("prefer-dark"));

        let bool_ty = glib::VariantTy::BOOLEAN;
        assert!(parse_variant_for_key(bool_ty, "true").is_ok());
        assert!(parse_variant_for_key(bool_ty, "not_a_bool").is_err());
    }
}
