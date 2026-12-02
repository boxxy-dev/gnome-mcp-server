//! Headless GNOME Mail tools (`org.gnome.OnlineAccounts` OAuth2/Password + `config.toml` Keyring IMAP/SMTP).

pub mod accounts;
pub mod imap_smtp;
pub mod mime;

pub use accounts::{MailAccountSource, MailAccountStatus, MailAccountSummary, MailAuthKind};
pub use imap_smtp::MailFolderInfo;
pub use mime::{MailAddressItem, MailAttachmentMeta, MailMessageDetail, MailMessageSummary};

use crate::eds::parse_rfc3339;
use accounts::{discover_mail_accounts, resolve_account_auth, resolve_ready_mail_account};
use chrono::{Duration as ChronoDuration, Utc};
use gnome_mcp_core::{AppState, GnomeMcpError, GnomeMcpResult, SharedState};
use imap_smtp::{
    ImapSearchFilter, imap_list_folders, imap_list_messages, imap_read_messages, imap_save_draft,
    smtp_send_message,
};
use mime::{DEFAULT_BODY_MAX_CHARS, OutgoingMailSpec, build_rfc5322_message};
use rmcp::handler::server::wrapper::{Json, Parameters};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct MailAccountSelectParams {
    /// Optional `account_id` (e.g., `"goa:account_..."`) or email address from `mail_list_accounts`.
    /// Defaults to `pim.default_mail_account_id` or the primary ready GNOME Online Account.
    pub account_id: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct MailAccountsOutput {
    pub count: usize,
    pub accounts: Vec<MailAccountSummary>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct MailFoldersOutput {
    pub account_id: String,
    pub email: String,
    pub count: usize,
    pub folders: Vec<MailFolderInfo>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct MailListMessagesParams {
    /// Optional `account_id` or email address from `mail_list_accounts`.
    pub account_id: Option<String>,
    /// IMAP mailbox/folder name (defaults to `"INBOX"`).
    pub folder: Option<String>,
    /// Relative lookback window in days (`1..=365`, e.g., `7` for last week's emails).
    /// Ignored when `since_rfc3339` is provided explicitly.
    pub days_back: Option<u32>,
    /// Optional exact inclusive start timestamp in RFC 3339 format (e.g., `"2026-11-23T00:00:00+02:00"`).
    pub since_rfc3339: Option<String>,
    /// Optional exact exclusive end timestamp in RFC 3339 format (e.g., `"2026-11-30T00:00:00+02:00"`).
    pub before_rfc3339: Option<String>,
    /// Filter to unread (`UNSEEN`) messages only (`false` by default).
    #[serde(default)]
    pub unread_only: bool,
    /// Filter to starred/flagged (`FLAGGED`) messages only (`false` by default).
    #[serde(default)]
    pub starred_only: bool,
    /// Case-insensitive sender name or email substring filter.
    pub from_query: Option<String>,
    /// Case-insensitive subject substring filter.
    pub subject_query: Option<String>,
    /// Full-text search string matched against message headers/bodies on the IMAP server.
    pub text_query: Option<String>,
    /// Include a clean plain-text body snippet (~280 chars, HTML stripped) for each message (`true` by default).
    pub include_preview: Option<bool>,
    /// Maximum messages returned (`1..=200`, defaults to `pim.mail_max_list_results`, typically `50`), newest first.
    pub limit: Option<usize>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct MailListMessagesOutput {
    pub account_id: String,
    pub email: String,
    pub folder: String,
    pub count: usize,
    pub unread_in_page: usize,
    pub messages: Vec<MailMessageSummary>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct MailReadMessageParams {
    /// Single message `uid` from `mail_list_messages` (provide either `uid` or `uids`).
    pub uid: Option<u32>,
    /// Batch of up to 25 message `uids` from `mail_list_messages` fetched together over a single IMAP connection.
    /// Prefer passing all target `uids` in one call instead of calling `mail_read_message` in a loop.
    pub uids: Option<Vec<u32>>,
    /// IMAP mailbox/folder containing the target UID(s) (defaults to `"INBOX"`).
    pub folder: Option<String>,
    /// Optional `account_id` or email address from `mail_list_accounts`.
    pub account_id: Option<String>,
    /// Maximum plain-text body characters returned per message (`256..=100000`, default `16000`).
    pub max_body_chars: Option<usize>,
    /// Also include raw `text/html` markup when present (`false` by default; `body_text` already converts HTML to text).
    #[serde(default)]
    pub include_html: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct MailReadMessagesOutput {
    pub account_id: String,
    pub email: String,
    pub folder: String,
    pub count: usize,
    pub messages: Vec<MailMessageDetail>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing_uids: Vec<u32>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct MailComposeParams {
    /// Optional `account_id` or sender email address from `mail_list_accounts`.
    pub account_id: Option<String>,
    /// Primary recipient email addresses (e.g., `["bob@example.org", "Alice <alice@example.com>"]`).
    pub to: Vec<String>,
    /// Optional `Cc` recipient email addresses.
    #[serde(default)]
    pub cc: Vec<String>,
    /// Optional `Bcc` recipient email addresses.
    #[serde(default)]
    pub bcc: Vec<String>,
    /// Email `Subject` line.
    pub subject: String,
    /// Plain-text UTF-8 email body.
    pub body_text: String,
    /// Optional `Message-ID` being replied to (sets `In-Reply-To` header for proper mail threading).
    pub in_reply_to: Option<String>,
    /// Optional space-separated `Message-ID` chain for `References` header.
    pub references: Option<String>,
    /// Optional explicit IMAP Drafts folder override (used only by `mail_create_draft`; auto-detected via `\Drafts` when omitted).
    pub drafts_folder: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct MailDraftCreatedOutput {
    pub account_id: String,
    pub from_email: String,
    pub drafts_folder: String,
    pub subject: String,
    pub to: Vec<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct MailSentOutput {
    pub account_id: String,
    pub from_email: String,
    pub to: Vec<String>,
    pub subject: String,
    pub server_response: String,
}

#[rmcp::tool(
    name = "mail_list_accounts",
    description = "List email accounts discovered from GNOME Online Accounts (`org.gnome.OnlineAccounts` OAuth2 and IMAP/SMTP) and `config.toml` keyring entries, including readiness status and remediation hints.",
    annotations(
        title = "List GNOME Mail Accounts",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false,
    )
)]
pub async fn mail_list_accounts(
    AppState(state): AppState,
) -> GnomeMcpResult<Json<MailAccountsOutput>> {
    let resolved = discover_mail_accounts(&state).await?;
    let summaries: Vec<MailAccountSummary> = resolved.into_iter().map(|a| a.summary).collect();
    Ok(Json(MailAccountsOutput {
        count: summaries.len(),
        accounts: summaries,
    }))
}

#[rmcp::tool(
    name = "mail_list_folders",
    description = "List IMAP folders/mailboxes (`INBOX`, `Sent`, `Drafts`, labels) and special-use attributes for a GNOME Mail account without opening a GUI client.",
    annotations(
        title = "List IMAP Mail Folders",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = true,
    )
)]
pub async fn mail_list_folders(
    AppState(state): AppState,
    Parameters(params): Parameters<MailAccountSelectParams>,
) -> GnomeMcpResult<Json<MailFoldersOutput>> {
    let acct = resolve_ready_mail_account(&state, params.account_id.as_deref()).await?;
    let imap = acct
        .imap
        .as_ref()
        .ok_or_else(|| GnomeMcpError::ServiceUnavailable {
            service: "imap",
            detail: String::from("selected mail account has no IMAP endpoint"),
        })?;
    let auth = resolve_account_auth(&state, &acct, &imap.username, false).await?;
    let folders = imap_list_folders(imap, &auth).await?;

    Ok(Json(MailFoldersOutput {
        account_id: acct.summary.account_id,
        email: acct.summary.email,
        count: folders.len(),
        folders,
    }))
}

#[rmcp::tool(
    name = "mail_list_messages",
    description = "List, filter, and search emails headlessly over IMAP (via GNOME Online Accounts OAuth2/passwords or configured keyring accounts) without launching a GUI email app or marking unread mail as read. Ideal for inbox triage and weekly email summaries (`days_back=7`).",
    annotations(
        title = "List & Search GNOME Emails (Headless IMAP)",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = true,
    )
)]
pub async fn mail_list_messages(
    AppState(state): AppState,
    Parameters(params): Parameters<MailListMessagesParams>,
) -> GnomeMcpResult<Json<MailListMessagesOutput>> {
    let pim_cfg = state.policy().config().pim.clone();
    let acct = resolve_ready_mail_account(&state, params.account_id.as_deref()).await?;
    let imap = acct
        .imap
        .as_ref()
        .ok_or_else(|| GnomeMcpError::ServiceUnavailable {
            service: "imap",
            detail: String::from("selected mail account has no IMAP endpoint"),
        })?;

    let since = if let Some(raw) = params
        .since_rfc3339
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        Some(parse_rfc3339(raw, "since_rfc3339")?)
    } else if let Some(days) = params.days_back {
        let clamped = i64::from(days.clamp(1, 365));
        Some(Utc::now() - ChronoDuration::days(clamped))
    } else {
        None
    };

    let before = params
        .before_rfc3339
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(|raw| parse_rfc3339(raw, "before_rfc3339"))
        .transpose()?;

    if let (Some(s), Some(b)) = (since, before)
        && b <= s
    {
        return Err(GnomeMcpError::InvalidParams(String::from(
            "`before_rfc3339` must be later than `since_rfc3339`",
        )));
    }

    let folder = params
        .folder
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("INBOX")
        .to_owned();
    let limit = params
        .limit
        .unwrap_or(pim_cfg.mail_max_list_results)
        .clamp(1, 200);
    let include_preview = params.include_preview.unwrap_or(true);

    let filter = ImapSearchFilter {
        folder: folder.clone(),
        since,
        before,
        unread_only: params.unread_only,
        starred_only: params.starred_only,
        from_query: params.from_query,
        subject_query: params.subject_query,
        text_query: params.text_query,
        include_preview,
        limit,
    };

    let auth = resolve_account_auth(&state, &acct, &imap.username, false).await?;
    let messages = imap_list_messages(&acct.summary.account_id, imap, &auth, &filter).await?;
    let unread_in_page = messages.iter().filter(|m| m.unread).count();

    Ok(Json(MailListMessagesOutput {
        account_id: acct.summary.account_id,
        email: acct.summary.email,
        folder,
        count: messages.len(),
        unread_in_page,
        messages,
    }))
}

#[rmcp::tool(
    name = "mail_read_message",
    description = "Read the full headers, clean plain-text body (converting HTML-only emails into readable text), and attachment metadata of one (`uid`) or up to 25 emails (`uids`) in a single IMAP connection without marking unread messages as read. Prefer passing `uids` as a single batch when inspecting multiple messages.",
    annotations(
        title = "Read Email Message(s) (Headless IMAP)",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = true,
    )
)]
pub async fn mail_read_message(
    AppState(state): AppState,
    Parameters(params): Parameters<MailReadMessageParams>,
) -> GnomeMcpResult<Json<MailReadMessagesOutput>> {
    let target_uids = collect_target_uids(params.uid, params.uids.as_deref())?;
    let acct = resolve_ready_mail_account(&state, params.account_id.as_deref()).await?;
    let imap = acct
        .imap
        .as_ref()
        .ok_or_else(|| GnomeMcpError::ServiceUnavailable {
            service: "imap",
            detail: String::from("selected mail account has no IMAP endpoint"),
        })?;
    let folder = params
        .folder
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("INBOX")
        .to_owned();
    let max_chars = params
        .max_body_chars
        .unwrap_or(DEFAULT_BODY_MAX_CHARS)
        .clamp(256, 100_000);

    let auth = resolve_account_auth(&state, &acct, &imap.username, false).await?;
    let (messages, missing_uids) = imap_read_messages(
        &acct.summary.account_id,
        imap,
        &auth,
        &folder,
        &target_uids,
        max_chars,
        params.include_html,
    )
    .await?;

    Ok(Json(MailReadMessagesOutput {
        account_id: acct.summary.account_id,
        email: acct.summary.email,
        folder,
        count: messages.len(),
        messages,
        missing_uids,
    }))
}

fn collect_target_uids(single: Option<u32>, batch: Option<&[u32]>) -> GnomeMcpResult<Vec<u32>> {
    let mut uids = Vec::new();
    if let Some(u) = single {
        uids.push(u);
    }
    if let Some(list) = batch {
        for &u in list {
            if !uids.contains(&u) {
                uids.push(u);
            }
        }
    }
    if uids.is_empty() {
        return Err(GnomeMcpError::InvalidParams(String::from(
            "provide `uid` or a non-empty `uids` array (`1..=25` non-zero IMAP UIDs)",
        )));
    }
    if uids.contains(&0) {
        return Err(GnomeMcpError::InvalidParams(String::from(
            "all requested message UIDs must be non-zero",
        )));
    }
    if uids.len() > 25 {
        return Err(GnomeMcpError::InvalidParams(format!(
            "`uids` supports at most 25 messages per batch (got {})",
            uids.len()
        )));
    }
    Ok(uids)
}

#[rmcp::tool(
    name = "mail_create_draft",
    description = "Create and save an email draft (new message or threaded reply) directly into the account's IMAP Drafts folder (`\\Draft` flag) without sending it.",
    annotations(
        title = "Save Email Draft",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = false,
        open_world_hint = true,
    )
)]
pub async fn mail_create_draft(
    AppState(state): AppState,
    Parameters(params): Parameters<MailComposeParams>,
) -> GnomeMcpResult<Json<MailDraftCreatedOutput>> {
    state
        .policy()
        .require_mutation_allowed("mail_create_draft")?;
    let acct = resolve_ready_mail_account(&state, params.account_id.as_deref()).await?;
    let imap = acct
        .imap
        .as_ref()
        .ok_or_else(|| GnomeMcpError::ServiceUnavailable {
            service: "imap",
            detail: String::from("selected mail account has no IMAP endpoint"),
        })?;

    let msg = build_rfc5322_message(&OutgoingMailSpec {
        from_email: &acct.summary.email,
        from_name: acct.summary.display_name.as_deref(),
        to: &params.to,
        cc: &params.cc,
        bcc: &params.bcc,
        subject: &params.subject,
        body_text: &params.body_text,
        in_reply_to: params.in_reply_to.as_deref(),
        references: params.references.as_deref(),
    })?;
    let raw = msg.formatted();

    let auth = resolve_account_auth(&state, &acct, &imap.username, false).await?;
    let drafts_folder = imap_save_draft(imap, &auth, params.drafts_folder.as_deref(), &raw).await?;

    Ok(Json(MailDraftCreatedOutput {
        account_id: acct.summary.account_id,
        from_email: acct.summary.email,
        drafts_folder,
        subject: params.subject,
        to: params.to,
    }))
}

#[rmcp::tool(
    name = "mail_send_message",
    description = "Send an email over authenticated SMTP (GNOME Online Accounts OAuth2 or configured keyring account). Irreversible external action; prefer `mail_create_draft` unless the user explicitly asked to send.",
    annotations(
        title = "Send Email via SMTP",
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = false,
        open_world_hint = true,
    )
)]
pub async fn mail_send_message(
    AppState(state): AppState,
    Parameters(params): Parameters<MailComposeParams>,
) -> GnomeMcpResult<Json<MailSentOutput>> {
    state
        .policy()
        .require_mutation_allowed("mail_send_message")?;
    let acct = resolve_ready_mail_account(&state, params.account_id.as_deref()).await?;
    let smtp = acct
        .smtp
        .as_ref()
        .ok_or_else(|| GnomeMcpError::ServiceUnavailable {
            service: "smtp",
            detail: format!(
                "mail account '{}' has no SMTP submission server configured",
                acct.summary.account_id
            ),
        })?;

    let msg = build_rfc5322_message(&OutgoingMailSpec {
        from_email: &acct.summary.email,
        from_name: acct.summary.display_name.as_deref(),
        to: &params.to,
        cc: &params.cc,
        bcc: &params.bcc,
        subject: &params.subject,
        body_text: &params.body_text,
        in_reply_to: params.in_reply_to.as_deref(),
        references: params.references.as_deref(),
    })?;

    let auth = resolve_account_auth(&state, &acct, &smtp.username, true).await?;
    let server_response = smtp_send_message(smtp, &auth, msg).await?;

    Ok(Json(MailSentOutput {
        account_id: acct.summary.account_id,
        from_email: acct.summary.email,
        to: params.to,
        subject: params.subject,
        server_response,
    }))
}

/// Fetches a bounded recent-inbox snapshot for the `gnome://mail/inbox` MCP Resource.
pub(crate) async fn fetch_inbox_resource_snapshot(
    state: &SharedState,
) -> GnomeMcpResult<MailListMessagesOutput> {
    let pim_cfg = state.policy().config().pim.clone();
    let acct = resolve_ready_mail_account(state, None).await?;
    let imap = acct
        .imap
        .as_ref()
        .ok_or_else(|| GnomeMcpError::ServiceUnavailable {
            service: "imap",
            detail: String::from("default mail account has no IMAP endpoint"),
        })?;
    let filter = ImapSearchFilter {
        folder: String::from("INBOX"),
        since: Some(Utc::now() - ChronoDuration::days(i64::from(pim_cfg.mail_days_back.max(1)))),
        before: None,
        unread_only: false,
        starred_only: false,
        from_query: None,
        subject_query: None,
        text_query: None,
        include_preview: true,
        limit: pim_cfg.mail_max_list_results.min(50),
    };
    let auth = resolve_account_auth(state, &acct, &imap.username, false).await?;
    let messages = imap_list_messages(&acct.summary.account_id, imap, &auth, &filter).await?;
    let unread_in_page = messages.iter().filter(|m| m.unread).count();

    Ok(MailListMessagesOutput {
        account_id: acct.summary.account_id,
        email: acct.summary.email,
        folder: String::from("INBOX"),
        count: messages.len(),
        unread_in_page,
        messages,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_collect_target_uids_deduplicates_and_validates_bounds() {
        assert_eq!(
            collect_target_uids(Some(10), Some(&[20, 10, 30])).expect("merged"),
            vec![10, 20, 30]
        );
        assert!(collect_target_uids(None, None).is_err());
        assert!(collect_target_uids(Some(0), None).is_err());
        let too_many: Vec<u32> = (1..=26).collect();
        assert!(collect_target_uids(None, Some(&too_many)).is_err());
    }
}
