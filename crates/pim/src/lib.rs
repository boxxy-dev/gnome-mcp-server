//! GNOME Personal Information Management (`gnome-mcp-pim`):
//! - Headless IMAP/SMTP Mail via GNOME Online Accounts (`org.gnome.OnlineAccounts`) & Keyring
//! - Evolution Data Server (`Sources5`, `Calendar8`, `AddressBook10`) Calendar, Tasks, and Contacts

pub mod eds;
pub mod ical_vcard;
pub mod mail;
pub mod sources;

pub use eds::{
    ContactsSearchParams, CreateContactParams, CreateEventParams, CreateTaskParams,
    CreatedObjectOutput, DeleteEdsObjectParams, ListEventsParams, ListTasksParams,
    calendar_create_event, calendar_delete_event, calendar_list_events, contacts_create,
    contacts_delete, contacts_search, pim_list_sources, tasks_complete, tasks_create, tasks_delete,
    tasks_list,
};
pub use mail::{
    MailAccountSelectParams, MailAccountSource, MailAccountStatus, MailAccountSummary,
    MailAccountsOutput, MailAddressItem, MailAttachmentMeta, MailAuthKind, MailComposeParams,
    MailDraftCreatedOutput, MailFolderInfo, MailFoldersOutput, MailListMessagesOutput,
    MailListMessagesParams, MailMessageDetail, MailMessageSummary, MailReadMessageParams,
    MailReadMessagesOutput, MailSentOutput, mail_create_draft, mail_list_accounts,
    mail_list_folders, mail_list_messages, mail_read_message, mail_send_message,
};
pub use sources::{ListSourcesOutput, ListSourcesParams, PimSourceInfo, PimSourceKind};

use chrono::{Duration as ChronoDuration, Utc};
use eds::{
    calendar_create_event_tool_attr, calendar_delete_event_tool_attr,
    calendar_list_events_tool_attr, contacts_create_tool_attr, contacts_delete_tool_attr,
    contacts_search_tool_attr, fetch_contacts, fetch_events, fetch_tasks,
    pim_list_sources_tool_attr, tasks_complete_tool_attr, tasks_create_tool_attr,
    tasks_delete_tool_attr, tasks_list_tool_attr,
};
use futures_util::future::BoxFuture;
use gnome_mcp_core::{
    DomainHealth, DomainModule, GnomeMcpError, GnomeMcpResult, GnomeMcpServer, HealthStatus,
    PolicyGuard, SharedState,
};
use mail::accounts::GOA_BUS_NAME;
use mail::{
    fetch_inbox_resource_snapshot, mail_create_draft_tool_attr, mail_list_accounts_tool_attr,
    mail_list_folders_tool_attr, mail_list_messages_tool_attr, mail_read_message_tool_attr,
    mail_send_message_tool_attr,
};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::model::{ReadResourceResult, Resource, ResourceContents};
use std::sync::Arc;

pub const CALENDAR_AGENDA_URI: &str = "gnome://calendar/agenda";
pub const TASKS_PENDING_URI: &str = "gnome://tasks/pending";
pub const CONTACTS_DIRECTORY_URI: &str = "gnome://contacts/directory";
pub const MAIL_INBOX_URI: &str = "gnome://mail/inbox";

#[derive(Debug, Default)]
pub struct PimDomain;

impl DomainModule for PimDomain {
    fn id(&self) -> &'static str {
        "pim"
    }

    fn description(&self) -> &'static str {
        "GNOME Online Accounts Mail (IMAP/SMTP) and Evolution Data Server Calendar, Tasks, and Contacts"
    }

    fn build_router(&self) -> ToolRouter<GnomeMcpServer> {
        ToolRouter::<GnomeMcpServer>::new()
            .with_route((pim_list_sources_tool_attr(), pim_list_sources))
            .with_route((calendar_list_events_tool_attr(), calendar_list_events))
            .with_route((calendar_create_event_tool_attr(), calendar_create_event))
            .with_route((calendar_delete_event_tool_attr(), calendar_delete_event))
            .with_route((tasks_list_tool_attr(), tasks_list))
            .with_route((tasks_create_tool_attr(), tasks_create))
            .with_route((tasks_complete_tool_attr(), tasks_complete))
            .with_route((tasks_delete_tool_attr(), tasks_delete))
            .with_route((contacts_search_tool_attr(), contacts_search))
            .with_route((contacts_create_tool_attr(), contacts_create))
            .with_route((contacts_delete_tool_attr(), contacts_delete))
            .with_route((mail_list_accounts_tool_attr(), mail_list_accounts))
            .with_route((mail_list_folders_tool_attr(), mail_list_folders))
            .with_route((mail_list_messages_tool_attr(), mail_list_messages))
            .with_route((mail_read_message_tool_attr(), mail_read_message))
            .with_route((mail_create_draft_tool_attr(), mail_create_draft))
            .with_route((mail_send_message_tool_attr(), mail_send_message))
    }

    fn list_resources(&self, _policy: &PolicyGuard) -> Vec<Resource> {
        vec![
            Resource::new(CALENDAR_AGENDA_URI, "gnome_calendar_agenda")
                .with_title("GNOME Upcoming Calendar Agenda")
                .with_description("Upcoming events from Evolution Data Server.")
                .with_mime_type("application/json"),
            Resource::new(TASKS_PENDING_URI, "gnome_tasks_pending")
                .with_title("GNOME Pending Tasks")
                .with_description("Open tasks/to-dos from Evolution Data Server.")
                .with_mime_type("application/json"),
            Resource::new(CONTACTS_DIRECTORY_URI, "gnome_contacts_directory")
                .with_title("GNOME Contacts Directory")
                .with_description("Contacts directory from Evolution Data Server.")
                .with_mime_type("application/json"),
            Resource::new(MAIL_INBOX_URI, "gnome_mail_inbox")
                .with_title("GNOME Mail Recent Inbox")
                .with_description(
                    "Recent INBOX messages and plain-text previews over headless IMAP.",
                )
                .with_mime_type("application/json"),
        ]
    }

    fn read_resource<'a>(
        &'a self,
        uri: &'a str,
        state: &'a Arc<SharedState>,
    ) -> Option<BoxFuture<'a, GnomeMcpResult<ReadResourceResult>>> {
        match uri {
            CALENDAR_AGENDA_URI => Some(Box::pin(async move {
                let pim = state.policy().config().pim.clone();
                let now = Utc::now();
                let items = fetch_events(
                    state,
                    now - ChronoDuration::days(i64::from(pim.calendar_days_behind)),
                    now + ChronoDuration::days(i64::from(pim.calendar_days_ahead.max(1))),
                )
                .await?;
                let body = serde_json::to_string_pretty(&items)
                    .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
                Ok(ReadResourceResult::new(vec![
                    ResourceContents::text(body, CALENDAR_AGENDA_URI)
                        .with_mime_type("application/json"),
                ]))
            })),
            TASKS_PENDING_URI => Some(Box::pin(async move {
                let inc = state.policy().config().pim.tasks_include_completed;
                let items = fetch_tasks(state, inc).await?;
                let body = serde_json::to_string_pretty(&items)
                    .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
                Ok(ReadResourceResult::new(vec![
                    ResourceContents::text(body, TASKS_PENDING_URI)
                        .with_mime_type("application/json"),
                ]))
            })),
            CONTACTS_DIRECTORY_URI => Some(Box::pin(async move {
                let items = fetch_contacts(state).await?;
                let body = serde_json::to_string_pretty(&items)
                    .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
                Ok(ReadResourceResult::new(vec![
                    ResourceContents::text(body, CONTACTS_DIRECTORY_URI)
                        .with_mime_type("application/json"),
                ]))
            })),
            MAIL_INBOX_URI => Some(Box::pin(async move {
                let snapshot = fetch_inbox_resource_snapshot(state).await?;
                let body = serde_json::to_string_pretty(&snapshot)
                    .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
                Ok(ReadResourceResult::new(vec![
                    ResourceContents::text(body, MAIL_INBOX_URI).with_mime_type("application/json"),
                ]))
            })),
            _ => None,
        }
    }

    fn check_health<'a>(&'a self, state: &'a Arc<SharedState>) -> BoxFuture<'a, DomainHealth> {
        Box::pin(async move {
            if !state.policy().is_domain_enabled(self.id()) {
                return DomainHealth {
                    domain_id: self.id(),
                    description: self.description(),
                    status: HealthStatus::Disabled,
                    detail: String::from("Disabled in config.toml"),
                    remediation: None,
                };
            }
            let Ok(conn) = state.dbus.session().await else {
                return DomainHealth {
                    domain_id: self.id(),
                    description: self.description(),
                    status: HealthStatus::Unavailable,
                    detail: String::from("Session D-Bus unavailable"),
                    remediation: None,
                };
            };
            let eds_ok = state
                .dbus
                .bus_is_available(&conn, "org.gnome.evolution.dataserver.Sources5")
                .await;
            let goa_ok = state.dbus.bus_is_available(&conn, GOA_BUS_NAME).await;
            let cfg_mail_count = state.policy().config().pim.mail_accounts.len();
            let mail_ready = goa_ok || cfg_mail_count > 0;

            DomainHealth {
                domain_id: self.id(),
                description: self.description(),
                status: if eds_ok && mail_ready {
                    HealthStatus::Ready
                } else {
                    HealthStatus::Degraded
                },
                detail: format!(
                    "EDS={}, GOA={}, config_mail_accounts={cfg_mail_count}",
                    if eds_ok { "ready" } else { "missing" },
                    if goa_ok { "ready" } else { "missing" },
                ),
                remediation: (!eds_ok || !mail_ready).then(|| {
                    String::from(
                        "Install evolution-data-server and gnome-online-accounts (or configure [[pim.mail_accounts]])",
                    )
                }),
            }
        })
    }
}
