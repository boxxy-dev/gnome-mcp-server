//! Evolution Data Server (`Sources5`, `Calendar8`, `AddressBook10`) full R/W Calendar, Tasks, and Contacts tools.

use crate::ical_vcard::{
    CalendarEventItem, ContactItem, TaskItem, build_vcard, build_vevent_ics, build_vtodo_ics,
    parse_vcard_item, parse_vevent, parse_vtodo,
};
use crate::sources::{
    EDS_MOD_ALL, EDS_MOD_THIS, EDS_OPFLAGS_NONE, ListSourcesOutput, ListSourcesParams,
    PimSourceKind, close_eds_proxy, inspect_pim_sources, list_eds_sources, open_eds_address_book,
    open_eds_cal_or_task, open_writable_address_book, open_writable_cal_or_task,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use gnome_mcp_core::{AppState, GnomeMcpError, GnomeMcpResult, SharedState};
use rmcp::handler::server::wrapper::{Json, Parameters};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ListEventsParams {
    /// Lookahead window in days (`1..=365`, default `30`).
    pub days_ahead: Option<u32>,
    /// Lookbehind window in days (`0..=365`, default `0`).
    pub days_behind: Option<u32>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct CreateEventParams {
    /// Event title/summary.
    pub summary: String,
    /// Start timestamp in RFC 3339 format (e.g., `"2026-12-10T14:00:00Z"`).
    pub start_rfc3339: String,
    /// End timestamp in RFC 3339 format (e.g., `"2026-12-10T15:00:00Z"`).
    pub end_rfc3339: String,
    pub location: Option<String>,
    pub description: Option<String>,
    /// Optional target calendar `source_uid` or unique display name (from `pim_list_sources`).
    /// When omitted, prefers writable GNOME Online Accounts / `CalDAV` calendars over offline local calendars.
    pub calendar_source_uid: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct DeleteEdsObjectParams {
    /// Event, Task, or Contact `uid`.
    pub uid: String,
    /// Optional `source_uid` from list output.
    pub source_uid: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ListTasksParams {
    #[serde(default)]
    pub include_completed: bool,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct CreateTaskParams {
    pub summary: String,
    /// Optional due timestamp in RFC 3339 format.
    pub due_rfc3339: Option<String>,
    pub description: Option<String>,
    /// Optional target task list `source_uid` or unique display name (from `pim_list_sources`).
    pub task_list_source_uid: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ContactsSearchParams {
    /// Optional case-insensitive query matched against full name, email, phone, or organization.
    pub query: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct CreateContactParams {
    pub full_name: String,
    pub email: Option<String>,
    pub phone: Option<String>,
    pub organization: Option<String>,
    pub note: Option<String>,
    /// Optional target address book `source_uid` or unique display name (from `pim_list_sources`).
    pub address_book_source_uid: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct CreatedObjectOutput {
    pub uid: String,
    pub source_uid: String,
    pub source_name: String,
}

#[rmcp::tool(
    name = "pim_list_sources",
    description = "List configured GNOME Calendar, Task List, and Contacts Address Book sources from Evolution Data Server, including `source_uid`, backend type, GNOME Online Accounts status, and live backend writability.",
    annotations(
        title = "List GNOME PIM Sources",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn pim_list_sources(
    AppState(state): AppState,
    Parameters(params): Parameters<ListSourcesParams>,
) -> GnomeMcpResult<Json<ListSourcesOutput>> {
    let conn = state.dbus.session().await?;
    let pim_cfg = state.policy().config().pim.clone();
    let sources = inspect_pim_sources(&conn, &pim_cfg, params.kind).await?;
    Ok(Json(ListSourcesOutput { sources }))
}

#[rmcp::tool(
    name = "calendar_list_events",
    description = "List GNOME Calendar events from Evolution Data Server within a configurable day window.",
    annotations(
        title = "List GNOME Calendar Events",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn calendar_list_events(
    AppState(state): AppState,
    Parameters(params): Parameters<ListEventsParams>,
) -> GnomeMcpResult<Json<Vec<CalendarEventItem>>> {
    let policy = state.policy();
    let cfg = &policy.config().pim;
    let ahead = i64::from(
        params
            .days_ahead
            .unwrap_or(cfg.calendar_days_ahead)
            .min(365),
    );
    let behind = i64::from(
        params
            .days_behind
            .unwrap_or(cfg.calendar_days_behind)
            .min(365),
    );
    let now = Utc::now();
    let start = now - ChronoDuration::days(behind);
    let end = now + ChronoDuration::days(ahead.max(1));

    Ok(Json(fetch_events(&state, start, end).await?))
}

#[rmcp::tool(
    name = "calendar_create_event",
    description = "Create a new event in GNOME Calendar via Evolution Data Server (preferring writable GNOME Online Accounts / CalDAV calendars unless `calendar_source_uid` is specified).",
    annotations(
        title = "Create GNOME Calendar Event",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = false,
        open_world_hint = false,
    )
)]
pub async fn calendar_create_event(
    AppState(state): AppState,
    Parameters(params): Parameters<CreateEventParams>,
) -> GnomeMcpResult<Json<CreatedObjectOutput>> {
    state
        .policy()
        .require_mutation_allowed("calendar_create_event")?;
    if params.summary.trim().is_empty() {
        return Err(GnomeMcpError::InvalidParams(String::from(
            "`summary` must not be empty",
        )));
    }
    let start = parse_rfc3339(&params.start_rfc3339, "start_rfc3339")?;
    let end = parse_rfc3339(&params.end_rfc3339, "end_rfc3339")?;
    if end < start {
        return Err(GnomeMcpError::InvalidParams(String::from(
            "`end_rfc3339` must not precede `start_rfc3339`",
        )));
    }

    let default_uid = state
        .policy()
        .config()
        .pim
        .default_calendar_source_uid
        .clone();
    let conn = state.dbus.session().await?;
    let (src, proxy) = open_writable_cal_or_task(
        &conn,
        PimSourceKind::Calendar,
        params.calendar_source_uid.as_deref(),
        default_uid.as_deref(),
    )
    .await?;

    let uid = Uuid::new_v4().to_string();
    let ics = build_vevent_ics(
        &uid,
        params.summary.trim(),
        start,
        end,
        params.location.as_deref(),
        params.description.as_deref(),
    );
    let call_res = proxy
        .call_method("CreateObjects", &(vec![ics.as_str()], EDS_OPFLAGS_NONE))
        .await;
    close_eds_proxy(&proxy).await;
    let reply = call_res?;
    let created_uids: Vec<String> = reply.body().deserialize().unwrap_or_default();

    Ok(Json(CreatedObjectOutput {
        uid: created_uids.into_iter().next().unwrap_or(uid),
        source_uid: src.uid,
        source_name: src.display_name,
    }))
}

#[rmcp::tool(
    name = "calendar_delete_event",
    description = "Delete an event from GNOME Calendar by its `uid`.",
    annotations(
        title = "Delete GNOME Calendar Event",
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn calendar_delete_event(
    AppState(state): AppState,
    Parameters(params): Parameters<DeleteEdsObjectParams>,
) -> GnomeMcpResult<Json<serde_json::Value>> {
    state
        .policy()
        .require_mutation_allowed("calendar_delete_event")?;
    remove_cal_or_task_object(
        &state,
        PimSourceKind::Calendar,
        &params.uid,
        params.source_uid.as_deref(),
    )
    .await?;
    Ok(Json(serde_json::json!({
        "deleted_uid": params.uid,
    })))
}

#[rmcp::tool(
    name = "tasks_list",
    description = "List GNOME Tasks / To-Do items from Evolution Data Server.",
    annotations(
        title = "List GNOME Tasks",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn tasks_list(
    AppState(state): AppState,
    Parameters(params): Parameters<ListTasksParams>,
) -> GnomeMcpResult<Json<Vec<TaskItem>>> {
    Ok(Json(fetch_tasks(&state, params.include_completed).await?))
}

#[rmcp::tool(
    name = "tasks_create",
    description = "Create a new task/to-do item in Evolution Data Server.",
    annotations(
        title = "Create GNOME Task",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = false,
        open_world_hint = false,
    )
)]
pub async fn tasks_create(
    AppState(state): AppState,
    Parameters(params): Parameters<CreateTaskParams>,
) -> GnomeMcpResult<Json<CreatedObjectOutput>> {
    state.policy().require_mutation_allowed("tasks_create")?;
    if params.summary.trim().is_empty() {
        return Err(GnomeMcpError::InvalidParams(String::from(
            "`summary` must not be empty",
        )));
    }
    let due = params
        .due_rfc3339
        .as_deref()
        .map(|s| parse_rfc3339(s, "due_rfc3339"))
        .transpose()?;

    let default_uid = state
        .policy()
        .config()
        .pim
        .default_task_list_source_uid
        .clone();
    let conn = state.dbus.session().await?;
    let (src, proxy) = open_writable_cal_or_task(
        &conn,
        PimSourceKind::TaskList,
        params.task_list_source_uid.as_deref(),
        default_uid.as_deref(),
    )
    .await?;

    let uid = Uuid::new_v4().to_string();
    let ics = build_vtodo_ics(
        &uid,
        params.summary.trim(),
        due,
        params.description.as_deref(),
        false,
    );
    let call_res = proxy
        .call_method("CreateObjects", &(vec![ics.as_str()], EDS_OPFLAGS_NONE))
        .await;
    close_eds_proxy(&proxy).await;
    let reply = call_res?;
    let created_uids: Vec<String> = reply.body().deserialize().unwrap_or_default();

    Ok(Json(CreatedObjectOutput {
        uid: created_uids.into_iter().next().unwrap_or(uid),
        source_uid: src.uid,
        source_name: src.display_name,
    }))
}

#[rmcp::tool(
    name = "tasks_complete",
    description = "Mark a GNOME Task (`VTODO`) as COMPLETED by its `uid`.",
    annotations(
        title = "Complete GNOME Task",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn tasks_complete(
    AppState(state): AppState,
    Parameters(params): Parameters<DeleteEdsObjectParams>,
) -> GnomeMcpResult<Json<serde_json::Value>> {
    state.policy().require_mutation_allowed("tasks_complete")?;
    let conn = state.dbus.session().await?;
    let all = fetch_tasks(&state, true).await?;
    let found = all
        .into_iter()
        .find(|t| {
            t.uid == params.uid
                && params
                    .source_uid
                    .as_deref()
                    .is_none_or(|s| s == t.source_uid)
        })
        .ok_or_else(|| GnomeMcpError::NotFound(format!("task '{}' not found", params.uid)))?;

    let due = found
        .due_utc
        .as_deref()
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.with_timezone(&Utc));
    let updated_ics = build_vtodo_ics(
        &found.uid,
        found.summary.as_deref().unwrap_or("Task"),
        due,
        found.description.as_deref(),
        true,
    );
    let (proxy, writable) = open_eds_cal_or_task(&conn, &found.source_uid, true).await?;
    if !writable {
        close_eds_proxy(&proxy).await;
        return Err(GnomeMcpError::PolicyDenied(format!(
            "task list '{}' (source_uid '{}') is read-only",
            found.task_list_name, found.source_uid
        )));
    }
    let call_res = proxy
        .call_method(
            "ModifyObjects",
            &(vec![updated_ics.as_str()], EDS_MOD_THIS, EDS_OPFLAGS_NONE),
        )
        .await;
    close_eds_proxy(&proxy).await;
    call_res?;

    Ok(Json(serde_json::json!({
        "completed_uid": found.uid,
        "source_uid": found.source_uid,
    })))
}

#[rmcp::tool(
    name = "tasks_delete",
    description = "Delete a GNOME Task (`VTODO`) by its `uid`.",
    annotations(
        title = "Delete GNOME Task",
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn tasks_delete(
    AppState(state): AppState,
    Parameters(params): Parameters<DeleteEdsObjectParams>,
) -> GnomeMcpResult<Json<serde_json::Value>> {
    state.policy().require_mutation_allowed("tasks_delete")?;
    remove_cal_or_task_object(
        &state,
        PimSourceKind::TaskList,
        &params.uid,
        params.source_uid.as_deref(),
    )
    .await?;
    Ok(Json(serde_json::json!({
        "deleted_uid": params.uid,
    })))
}

#[rmcp::tool(
    name = "contacts_search",
    description = "Search GNOME Contacts from Evolution Data Server by name, email, phone, or organization.",
    annotations(
        title = "Search GNOME Contacts",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn contacts_search(
    AppState(state): AppState,
    Parameters(params): Parameters<ContactsSearchParams>,
) -> GnomeMcpResult<Json<Vec<ContactItem>>> {
    let mut contacts = fetch_contacts(&state).await?;
    if let Some(q) = params
        .query
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
    {
        contacts.retain(|c| {
            c.full_name
                .as_deref()
                .is_some_and(|n| n.to_ascii_lowercase().contains(&q))
                || c.organization
                    .as_deref()
                    .is_some_and(|o| o.to_ascii_lowercase().contains(&q))
                || c.emails.iter().any(|e| e.to_ascii_lowercase().contains(&q))
                || c.phones.iter().any(|p| p.to_ascii_lowercase().contains(&q))
        });
    }
    Ok(Json(contacts))
}

#[rmcp::tool(
    name = "contacts_create",
    description = "Create a new contact in GNOME Contacts (Evolution Data Server AddressBook).",
    annotations(
        title = "Create GNOME Contact",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = false,
        open_world_hint = false,
    )
)]
pub async fn contacts_create(
    AppState(state): AppState,
    Parameters(params): Parameters<CreateContactParams>,
) -> GnomeMcpResult<Json<CreatedObjectOutput>> {
    state.policy().require_mutation_allowed("contacts_create")?;
    if params.full_name.trim().is_empty() {
        return Err(GnomeMcpError::InvalidParams(String::from(
            "`full_name` must not be empty",
        )));
    }
    let default_uid = state
        .policy()
        .config()
        .pim
        .default_address_book_source_uid
        .clone();
    let conn = state.dbus.session().await?;
    let (src, proxy) = open_writable_address_book(
        &conn,
        params.address_book_source_uid.as_deref(),
        default_uid.as_deref(),
    )
    .await?;

    let uid = Uuid::new_v4().to_string();
    let vcard = build_vcard(
        &uid,
        params.full_name.trim(),
        params.email.as_deref(),
        params.phone.as_deref(),
        params.organization.as_deref(),
        params.note.as_deref(),
    );
    let call_res = proxy
        .call_method("CreateContacts", &(vec![vcard.as_str()], EDS_OPFLAGS_NONE))
        .await;
    close_eds_proxy(&proxy).await;
    let reply = call_res?;
    let created: Vec<String> = reply.body().deserialize().unwrap_or_default();

    Ok(Json(CreatedObjectOutput {
        uid: created.into_iter().next().unwrap_or(uid),
        source_uid: src.uid,
        source_name: src.display_name,
    }))
}

#[rmcp::tool(
    name = "contacts_delete",
    description = "Delete a contact from GNOME Contacts by its `uid`.",
    annotations(
        title = "Delete GNOME Contact",
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn contacts_delete(
    AppState(state): AppState,
    Parameters(params): Parameters<DeleteEdsObjectParams>,
) -> GnomeMcpResult<Json<serde_json::Value>> {
    state.policy().require_mutation_allowed("contacts_delete")?;
    let conn = state.dbus.session().await?;
    let sources = list_eds_sources(&conn).await?;

    let mut removed = false;
    for src in sources
        .into_iter()
        .filter(|s| s.kind == PimSourceKind::AddressBook)
    {
        if params
            .source_uid
            .as_deref()
            .is_some_and(|wanted| wanted != src.uid)
        {
            continue;
        }
        if let Ok((proxy, writable)) = open_eds_address_book(&conn, &src.uid).await {
            if writable
                && proxy
                    .call_method(
                        "RemoveContacts",
                        &(vec![params.uid.as_str()], EDS_OPFLAGS_NONE),
                    )
                    .await
                    .is_ok()
            {
                removed = true;
            }
            close_eds_proxy(&proxy).await;
            if removed {
                break;
            }
        }
    }

    if !removed {
        return Err(GnomeMcpError::NotFound(format!(
            "contact '{}' not found",
            params.uid
        )));
    }
    Ok(Json(serde_json::json!({
        "deleted_uid": params.uid,
    })))
}

pub(crate) fn parse_rfc3339(raw: &str, field: &str) -> GnomeMcpResult<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw.trim())
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| {
            GnomeMcpError::InvalidParams(format!(
                "invalid RFC 3339 timestamp for `{field}` ('{raw}'): {e}"
            ))
        })
}

async fn remove_cal_or_task_object(
    state: &SharedState,
    kind: PimSourceKind,
    uid: &str,
    source_uid: Option<&str>,
) -> GnomeMcpResult<()> {
    let conn = state.dbus.session().await?;
    let sources = list_eds_sources(&conn).await?;
    let is_task = kind == PimSourceKind::TaskList;

    for src in sources.into_iter().filter(|s| s.kind == kind) {
        if source_uid.is_some_and(|wanted| wanted != src.uid) {
            continue;
        }
        if let Ok((proxy, writable)) = open_eds_cal_or_task(&conn, &src.uid, is_task).await {
            let targets = vec![(uid, "")];
            let deleted = writable
                && proxy
                    .call_method("RemoveObjects", &(targets, EDS_MOD_ALL, EDS_OPFLAGS_NONE))
                    .await
                    .is_ok();
            close_eds_proxy(&proxy).await;
            if deleted {
                return Ok(());
            }
        }
    }
    Err(GnomeMcpError::NotFound(format!(
        "EDS {} object '{uid}' not found in any writable source",
        kind.label()
    )))
}

pub(crate) async fn fetch_events(
    state: &SharedState,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> GnomeMcpResult<Vec<CalendarEventItem>> {
    let conn = state.dbus.session().await?;
    let sources = list_eds_sources(&conn).await?;
    let sexp = format!(
        "(occur-in-time-range? (make-time \"{}\") (make-time \"{}\"))",
        start.format("%Y%m%dT%H%M%SZ"),
        end.format("%Y%m%dT%H%M%SZ")
    );

    let mut events = Vec::new();
    for src in sources
        .into_iter()
        .filter(|s| s.kind == PimSourceKind::Calendar)
    {
        if let Ok((proxy, _)) = open_eds_cal_or_task(&conn, &src.uid, false).await {
            if let Ok(reply) = proxy.call_method("GetObjectList", &(sexp.as_str(),)).await
                && let Ok(raw_list) = reply.body().deserialize::<Vec<String>>()
            {
                for raw in raw_list {
                    if let Some(ev) = parse_vevent(&src.uid, &src.display_name, &raw) {
                        events.push(ev);
                    }
                }
            }
            close_eds_proxy(&proxy).await;
        }
    }
    events.sort_by(|a, b| a.start_utc.cmp(&b.start_utc));
    Ok(events)
}

pub(crate) async fn fetch_tasks(
    state: &SharedState,
    include_completed: bool,
) -> GnomeMcpResult<Vec<TaskItem>> {
    let conn = state.dbus.session().await?;
    let sources = list_eds_sources(&conn).await?;
    let mut tasks = Vec::new();

    for src in sources
        .into_iter()
        .filter(|s| s.kind == PimSourceKind::TaskList)
    {
        if let Ok((proxy, _)) = open_eds_cal_or_task(&conn, &src.uid, true).await {
            if let Ok(reply) = proxy.call_method("GetObjectList", &("#t",)).await
                && let Ok(raw_list) = reply.body().deserialize::<Vec<String>>()
            {
                for raw in raw_list {
                    if let Some(task) = parse_vtodo(&src.uid, &src.display_name, &raw)
                        && (include_completed || !task.completed)
                    {
                        tasks.push(task);
                    }
                }
            }
            close_eds_proxy(&proxy).await;
        }
    }
    tasks.sort_by(|a, b| {
        a.due_utc
            .cmp(&b.due_utc)
            .then_with(|| a.summary.cmp(&b.summary))
    });
    Ok(tasks)
}

pub(crate) async fn fetch_contacts(state: &SharedState) -> GnomeMcpResult<Vec<ContactItem>> {
    let conn = state.dbus.session().await?;
    let sources = list_eds_sources(&conn).await?;
    let mut contacts = Vec::new();

    for src in sources
        .into_iter()
        .filter(|s| s.kind == PimSourceKind::AddressBook)
    {
        if let Ok((proxy, _)) = open_eds_address_book(&conn, &src.uid).await {
            if let Ok(reply) = proxy.call_method("GetContactList", &("",)).await
                && let Ok(raw_list) = reply.body().deserialize::<Vec<String>>()
            {
                for raw in raw_list {
                    if let Some(c) = parse_vcard_item(&src.uid, &src.display_name, &raw) {
                        contacts.push(c);
                    }
                }
            }
            close_eds_proxy(&proxy).await;
        }
    }
    contacts.sort_by(|a, b| a.full_name.cmp(&b.full_name));
    Ok(contacts)
}
