//! Evolution Data Server (`Sources5`, `Calendar8`, `AddressBook10`) source discovery,
//! GNOME Online Accounts parent resolution, backend writability probing, and smart ranking.

use gnome_mcp_core::dbus::dict_string;
use gnome_mcp_core::{GnomeMcpError, GnomeMcpResult, PimConfig};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use zbus::{OwnedObjectPath, OwnedVariant};

/// `ECalOperationFlags::NONE` / `EBookOperationFlags::NONE` on Evolution Data Server D-Bus APIs.
pub(crate) const EDS_OPFLAGS_NONE: u32 = 0;
/// `ECalObjModType` D-Bus string nick modifying a single component instance.
pub(crate) const EDS_MOD_THIS: &str = "this";
/// `ECalObjModType` D-Bus string nick removing or modifying all instances of a component.
pub(crate) const EDS_MOD_ALL: &str = "all";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PimSourceKind {
    Calendar,
    TaskList,
    AddressBook,
}

impl PimSourceKind {
    #[must_use]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Calendar => "calendar",
            Self::TaskList => "task list",
            Self::AddressBook => "address book",
        }
    }
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ListSourcesParams {
    /// Optional filter (`"calendar"`, `"task_list"`, or `"address_book"`). Omit to list all PIM sources.
    pub kind: Option<PimSourceKind>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ListSourcesOutput {
    pub sources: Vec<PimSourceInfo>,
}

#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PimSourceInfo {
    pub source_uid: String,
    pub display_name: String,
    pub kind: PimSourceKind,
    pub backend: String,
    pub is_online_account: bool,
    pub selected: bool,
    pub writable: bool,
    pub is_default_for_writes: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EdsSource {
    pub(crate) uid: String,
    pub(crate) display_name: String,
    pub(crate) backend: String,
    pub(crate) selected: bool,
    pub(crate) is_online_account: bool,
    pub(crate) is_primary_account_source: bool,
    pub(crate) kind: PimSourceKind,
}

#[derive(Debug, Default)]
struct RawSourceMeta {
    has_goa: bool,
    auth_user: Option<String>,
}

/// Enumerates enabled Calendar, Task List, and Address Book sources from `Sources5` in one
/// `ObjectManager.GetManagedObjects` round-trip, sorted from highest to lowest write preference.
pub(crate) async fn list_eds_sources(conn: &zbus::Connection) -> GnomeMcpResult<Vec<EdsSource>> {
    type ManagedMap = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedVariant>>>;

    let om = zbus::Proxy::new(
        conn,
        "org.gnome.evolution.dataserver.Sources5",
        "/org/gnome/evolution/dataserver/SourceManager",
        "org.freedesktop.DBus.ObjectManager",
    )
    .await
    .map_err(|e| GnomeMcpError::ServiceUnavailable {
        service: "org.gnome.evolution.dataserver.Sources5",
        detail: e.to_string(),
    })?;

    let reply = om
        .call_method("GetManagedObjects", &())
        .await
        .map_err(|e| GnomeMcpError::ServiceUnavailable {
            service: "org.gnome.evolution.dataserver.Sources5",
            detail: e.to_string(),
        })?;
    let objects: ManagedMap = reply.body().deserialize()?;

    let mut raw_entries = Vec::with_capacity(objects.len());
    for ifaces in objects.into_values() {
        let Some(src_props) = ifaces.get("org.gnome.evolution.dataserver.Source") else {
            continue;
        };
        let Some(uid) = dict_string(src_props, "UID").filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(data) = dict_string(src_props, "Data").filter(|s| !s.is_empty()) else {
            continue;
        };
        raw_entries.push((uid, data));
    }

    Ok(parse_eds_sources_from_raw(&raw_entries))
}

/// Pure parser for Evolution Data Server `ESource` keyfiles with GNOME Online Accounts
/// parent-collection resolution and deterministic default-source ranking.
pub(crate) fn parse_eds_sources_from_raw(raw_entries: &[(String, String)]) -> Vec<EdsSource> {
    let mut parsed_keyfiles = Vec::with_capacity(raw_entries.len());
    let mut meta_by_uid: HashMap<&str, RawSourceMeta> = HashMap::with_capacity(raw_entries.len());

    for (uid, data) in raw_entries {
        let kf = glib::KeyFile::new();
        if kf.load_from_data(data, glib::KeyFileFlags::NONE).is_err() {
            continue;
        }
        let has_goa = kf.has_group("GNOME Online Accounts");
        let auth_user = kf
            .string("Authentication", "User")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        meta_by_uid.insert(uid.as_str(), RawSourceMeta { has_goa, auth_user });
        parsed_keyfiles.push((uid.as_str(), kf));
    }

    let mut out = Vec::new();
    for (uid, kf) in parsed_keyfiles {
        if !kf.boolean("Data Source", "Enabled").unwrap_or(false) {
            continue;
        }
        let (kind, group) = if kf.has_group("Calendar") {
            (PimSourceKind::Calendar, "Calendar")
        } else if kf.has_group("Task List") {
            (PimSourceKind::TaskList, "Task List")
        } else if kf.has_group("Address Book") {
            (PimSourceKind::AddressBook, "Address Book")
        } else {
            continue;
        };

        let display_name = kf
            .string("Data Source", "DisplayName")
            .map_or_else(|_| uid.to_owned(), |s| s.to_string());
        let parent_uid = kf
            .string("Data Source", "Parent")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let parent_meta = parent_uid
            .as_deref()
            .and_then(|parent| meta_by_uid.get(parent));

        let is_online_account =
            kf.has_group("GNOME Online Accounts") || parent_meta.is_some_and(|m| m.has_goa);
        let auth_user = kf
            .string("Authentication", "User")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .or_else(|| parent_meta.and_then(|m| m.auth_user.clone()));

        // Google/CalDAV/Nextcloud primary calendars typically carry a DisplayName matching the
        // authenticated account identifier, letting us prefer the primary calendar over secondary
        // custom calendars in the same online account.
        let is_primary_account_source = auth_user
            .as_deref()
            .is_some_and(|u| u.eq_ignore_ascii_case(&display_name));

        let backend = kf.string(group, "BackendName").map_or_else(
            |_| String::from("unknown"),
            |s| s.trim().to_ascii_lowercase(),
        );
        let selected = kf.boolean(group, "Selected").unwrap_or(true);

        out.push(EdsSource {
            uid: uid.to_owned(),
            display_name,
            backend,
            selected,
            is_online_account,
            is_primary_account_source,
            kind,
        });
    }

    out.sort_by(cmp_write_preference);
    out
}

fn cmp_write_preference(a: &EdsSource, b: &EdsSource) -> std::cmp::Ordering {
    write_candidate_tier(a)
        .cmp(&write_candidate_tier(b))
        .then_with(|| (!a.is_primary_account_source).cmp(&(!b.is_primary_account_source)))
        .then_with(|| a.display_name.cmp(&b.display_name))
        .then_with(|| a.uid.cmp(&b.uid))
}

fn write_candidate_tier(src: &EdsSource) -> u8 {
    if is_known_readonly_backend(&src.backend) {
        4
    } else if src.is_online_account && src.selected {
        0
    } else if is_remote_synced_backend(&src.backend) && src.selected {
        1
    } else if src.is_online_account || is_remote_synced_backend(&src.backend) {
        2
    } else if src.backend == "local" {
        3
    } else {
        4
    }
}

fn is_remote_synced_backend(backend: &str) -> bool {
    matches!(
        backend,
        "caldav" | "google" | "gtasks" | "carddav" | "webdav" | "ews" | "m365" | "ldap"
    )
}

fn is_known_readonly_backend(backend: &str) -> bool {
    matches!(backend, "contacts" | "weather" | "webcal")
}

/// Opens a Calendar or Task List backend on `Calendar8` and queries its live `Writable` property.
///
/// Note: `org.gnome.evolution.dataserver.Source` has no `Writable` property for calendar objects;
/// actual backend writability (e.g., rejecting `birthdays` and subscribed holiday feeds) is only
/// exposed on `org.gnome.evolution.dataserver.Calendar.Writable` after `Open()` completes.
pub(crate) async fn open_eds_cal_or_task(
    conn: &zbus::Connection,
    source_uid: &str,
    is_task_list: bool,
) -> GnomeMcpResult<(zbus::Proxy<'static>, bool)> {
    let factory = zbus::Proxy::new(
        conn,
        "org.gnome.evolution.dataserver.Calendar8",
        "/org/gnome/evolution/dataserver/CalendarFactory",
        "org.gnome.evolution.dataserver.CalendarFactory",
    )
    .await?;
    let method = if is_task_list {
        "OpenTaskList"
    } else {
        "OpenCalendar"
    };
    let reply = factory.call_method(method, &(source_uid,)).await?;
    let (obj_path, bus_name): (String, String) = reply.body().deserialize()?;
    let proxy = zbus::Proxy::new(
        conn,
        bus_name,
        obj_path,
        "org.gnome.evolution.dataserver.Calendar",
    )
    .await?;
    proxy.call_method("Open", &()).await?;
    let writable = proxy
        .get_property::<bool>("Writable")
        .await
        .unwrap_or(false);
    Ok((proxy, writable))
}

/// Opens an Address Book backend on `AddressBook10` and queries its live `Writable` property.
pub(crate) async fn open_eds_address_book(
    conn: &zbus::Connection,
    source_uid: &str,
) -> GnomeMcpResult<(zbus::Proxy<'static>, bool)> {
    let factory = zbus::Proxy::new(
        conn,
        "org.gnome.evolution.dataserver.AddressBook10",
        "/org/gnome/evolution/dataserver/AddressBookFactory",
        "org.gnome.evolution.dataserver.AddressBookFactory",
    )
    .await?;
    let reply = factory
        .call_method("OpenAddressBook", &(source_uid,))
        .await?;
    let (obj_path, bus_name): (String, String) = reply.body().deserialize()?;
    let proxy = zbus::Proxy::new(
        conn,
        bus_name,
        obj_path,
        "org.gnome.evolution.dataserver.AddressBook",
    )
    .await?;
    proxy.call_method("Open", &()).await?;
    let writable = proxy
        .get_property::<bool>("Writable")
        .await
        .unwrap_or(false);
    Ok((proxy, writable))
}

pub(crate) async fn close_eds_proxy(proxy: &zbus::Proxy<'_>) {
    let _ = proxy.call_method("Close", &()).await;
}

/// Resolves and opens a verified writable Calendar or Task List backend.
///
/// Precedence:
/// 1. Explicit tool `preferred_uid` parameter.
/// 2. Optional `[pim] default_*_source_uid` override in `config.toml`.
/// 3. Highest-ranked writable source (preferring GNOME Online Accounts / remote `CalDAV` over `local`).
pub(crate) async fn open_writable_cal_or_task(
    conn: &zbus::Connection,
    kind: PimSourceKind,
    preferred_uid: Option<&str>,
    config_default_uid: Option<&str>,
) -> GnomeMcpResult<(EdsSource, zbus::Proxy<'static>)> {
    let is_task = kind == PimSourceKind::TaskList;
    let candidates: Vec<EdsSource> = list_eds_sources(conn)
        .await?
        .into_iter()
        .filter(|s| s.kind == kind)
        .collect();

    if let Some(wanted) = preferred_uid
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| config_default_uid.map(str::trim).filter(|s| !s.is_empty()))
    {
        let target = resolve_requested_candidate(&candidates, wanted, kind)?;
        let (proxy, writable) = open_eds_cal_or_task(conn, &target.uid, is_task).await?;
        if !writable {
            close_eds_proxy(&proxy).await;
            return Err(GnomeMcpError::PolicyDenied(format!(
                "{} '{}' (source_uid '{}', backend '{}') is read-only; call `pim_list_sources` to inspect writable sources",
                kind.label(),
                target.display_name,
                target.uid,
                target.backend
            )));
        }
        return Ok((target, proxy));
    }

    for src in candidates {
        if let Ok((proxy, writable)) = open_eds_cal_or_task(conn, &src.uid, is_task).await {
            if writable {
                return Ok((src, proxy));
            }
            close_eds_proxy(&proxy).await;
        }
    }

    Err(GnomeMcpError::NotFound(format!(
        "no writable Evolution Data Server {} available",
        kind.label()
    )))
}

/// Resolves and opens a verified writable Address Book backend.
pub(crate) async fn open_writable_address_book(
    conn: &zbus::Connection,
    preferred_uid: Option<&str>,
    config_default_uid: Option<&str>,
) -> GnomeMcpResult<(EdsSource, zbus::Proxy<'static>)> {
    let candidates: Vec<EdsSource> = list_eds_sources(conn)
        .await?
        .into_iter()
        .filter(|s| s.kind == PimSourceKind::AddressBook)
        .collect();

    if let Some(wanted) = preferred_uid
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| config_default_uid.map(str::trim).filter(|s| !s.is_empty()))
    {
        let target = resolve_requested_candidate(&candidates, wanted, PimSourceKind::AddressBook)?;
        let (proxy, writable) = open_eds_address_book(conn, &target.uid).await?;
        if !writable {
            close_eds_proxy(&proxy).await;
            return Err(GnomeMcpError::PolicyDenied(format!(
                "address book '{}' (source_uid '{}', backend '{}') is read-only; call `pim_list_sources` to inspect writable sources",
                target.display_name, target.uid, target.backend
            )));
        }
        return Ok((target, proxy));
    }

    for src in candidates {
        if let Ok((proxy, writable)) = open_eds_address_book(conn, &src.uid).await {
            if writable {
                return Ok((src, proxy));
            }
            close_eds_proxy(&proxy).await;
        }
    }

    Err(GnomeMcpError::NotFound(String::from(
        "no writable Evolution Data Server address book available",
    )))
}

fn resolve_requested_candidate(
    candidates: &[EdsSource],
    wanted: &str,
    kind: PimSourceKind,
) -> GnomeMcpResult<EdsSource> {
    if let Some(exact) = candidates.iter().find(|s| s.uid == wanted) {
        return Ok(exact.clone());
    }
    let name_matches: Vec<&EdsSource> = candidates
        .iter()
        .filter(|s| s.display_name.eq_ignore_ascii_case(wanted))
        .collect();
    if let [single] = name_matches.as_slice() {
        return Ok((*single).clone());
    }
    let available = if candidates.is_empty() {
        String::from("none")
    } else {
        candidates
            .iter()
            .map(|s| format!("'{}' (source_uid '{}')", s.display_name, s.uid))
            .collect::<Vec<_>>()
            .join(", ")
    };
    Err(GnomeMcpError::NotFound(format!(
        "{} '{}' not found; available sources: {available}",
        kind.label(),
        wanted
    )))
}

/// Inspects all enabled PIM sources (optionally filtered by `kind`), probing live backend
/// writability and marking which source would be chosen by default for write operations.
pub(crate) async fn inspect_pim_sources(
    conn: &zbus::Connection,
    pim_cfg: &PimConfig,
    filter_kind: Option<PimSourceKind>,
) -> GnomeMcpResult<Vec<PimSourceInfo>> {
    let sources = list_eds_sources(conn).await?;
    let mut probed = Vec::new();

    for src in sources {
        if filter_kind.is_some_and(|k| k != src.kind) {
            continue;
        }
        let writable = match src.kind {
            PimSourceKind::Calendar => match open_eds_cal_or_task(conn, &src.uid, false).await {
                Ok((proxy, w)) => {
                    close_eds_proxy(&proxy).await;
                    w
                }
                Err(_) => false,
            },
            PimSourceKind::TaskList => match open_eds_cal_or_task(conn, &src.uid, true).await {
                Ok((proxy, w)) => {
                    close_eds_proxy(&proxy).await;
                    w
                }
                Err(_) => false,
            },
            PimSourceKind::AddressBook => match open_eds_address_book(conn, &src.uid).await {
                Ok((proxy, w)) => {
                    close_eds_proxy(&proxy).await;
                    w
                }
                Err(_) => false,
            },
        };
        probed.push(PimSourceInfo {
            source_uid: src.uid,
            display_name: src.display_name,
            kind: src.kind,
            backend: src.backend,
            is_online_account: src.is_online_account,
            selected: src.selected,
            writable,
            is_default_for_writes: false,
        });
    }

    for kind in [
        PimSourceKind::Calendar,
        PimSourceKind::TaskList,
        PimSourceKind::AddressBook,
    ] {
        let cfg_default = match kind {
            PimSourceKind::Calendar => pim_cfg.default_calendar_source_uid.as_deref(),
            PimSourceKind::TaskList => pim_cfg.default_task_list_source_uid.as_deref(),
            PimSourceKind::AddressBook => pim_cfg.default_address_book_source_uid.as_deref(),
        };
        let chosen_idx = cfg_default
            .and_then(|wanted| {
                probed.iter().position(|s| {
                    s.kind == kind
                        && s.writable
                        && (s.source_uid == wanted || s.display_name.eq_ignore_ascii_case(wanted))
                })
            })
            .or_else(|| probed.iter().position(|s| s.kind == kind && s.writable));

        if let Some(idx) = chosen_idx {
            probed[idx].is_default_for_writes = true;
        }
    }

    Ok(probed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_and_rank_goa_ahead_of_local_and_birthdays() {
        let raw = vec![
            (
                String::from("birthdays"),
                String::from(
                    "[Data Source]\nDisplayName=Birthdays & Anniversaries\nEnabled=true\nParent=contacts-stub\n\n[Calendar]\nBackendName=contacts\n",
                ),
            ),
            (
                String::from("system-calendar"),
                String::from(
                    "[Data Source]\nDisplayName=Personal\nEnabled=true\nParent=local-stub\n\n[Calendar]\nBackendName=local\nSelected=true\n",
                ),
            ),
            (
                String::from("goa-collection-1"),
                String::from(
                    "[Data Source]\nDisplayName=alex@example.com\nEnabled=true\n\n[Authentication]\nUser=alex@example.com\n\n[Collection]\n\n[GNOME Online Accounts]\nAccountId=account_synthetic_1\n",
                ),
            ),
            (
                String::from("caldav-secondary-1"),
                String::from(
                    "[Data Source]\nDisplayName=Team Schedule\nEnabled=true\nParent=goa-collection-1\n\n[Calendar]\nBackendName=caldav\nSelected=true\n",
                ),
            ),
            (
                String::from("caldav-primary-1"),
                String::from(
                    "[Data Source]\nDisplayName=alex@example.com\nEnabled=true\nParent=goa-collection-1\n\n[Authentication]\nUser=alex@example.com\n\n[Calendar]\nBackendName=caldav\nSelected=true\n",
                ),
            ),
            (
                String::from("disabled-cal"),
                String::from(
                    "[Data Source]\nDisplayName=Archived\nEnabled=false\n\n[Calendar]\nBackendName=local\n",
                ),
            ),
        ];

        let parsed = parse_eds_sources_from_raw(&raw);
        let uids: Vec<&str> = parsed.iter().map(|s| s.uid.as_str()).collect();
        assert_eq!(
            uids,
            vec![
                "caldav-primary-1",
                "caldav-secondary-1",
                "system-calendar",
                "birthdays",
            ]
        );
        assert!(parsed[0].is_online_account);
        assert!(parsed[0].is_primary_account_source);
        assert!(parsed[1].is_online_account);
        assert!(!parsed[1].is_primary_account_source);
        assert!(!parsed[2].is_online_account);
    }

    #[test]
    fn test_resolve_requested_candidate_by_uid_or_unique_name() {
        let raw = vec![
            (
                String::from("system-calendar"),
                String::from(
                    "[Data Source]\nDisplayName=Personal\nEnabled=true\n\n[Calendar]\nBackendName=local\n",
                ),
            ),
            (
                String::from("cal-work"),
                String::from(
                    "[Data Source]\nDisplayName=Work\nEnabled=true\n\n[Calendar]\nBackendName=caldav\n",
                ),
            ),
        ];
        let parsed = parse_eds_sources_from_raw(&raw);

        let by_uid =
            resolve_requested_candidate(&parsed, "system-calendar", PimSourceKind::Calendar)
                .expect("exact uid");
        assert_eq!(by_uid.uid, "system-calendar");

        let by_name = resolve_requested_candidate(&parsed, "work", PimSourceKind::Calendar)
            .expect("case-insensitive unique display name");
        assert_eq!(by_name.uid, "cal-work");

        let err = resolve_requested_candidate(&parsed, "missing-id", PimSourceKind::Calendar)
            .expect_err("unknown calendar must fail");
        assert!(err.to_string().contains("available sources"));
    }
}
