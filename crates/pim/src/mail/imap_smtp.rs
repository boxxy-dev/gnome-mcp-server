//! Tokio-native IMAP (`async-imap` + `tokio-rustls`) and SMTP (`lettre`) transport engine.
//!
//! All read operations (`mail_list_messages`, `mail_read_message`) strictly use IMAP `EXAMINE`
//! and `BODY.PEEK[...]` so unread (`\Seen`) message state in the user's mailbox is never mutated.

use crate::mail::accounts::{EndpointSpec, SecretAuth};
use crate::mail::mime::{
    DEFAULT_BODY_MAX_CHARS, DEFAULT_PREVIEW_CHARS, ImapFlagState, MailMessageDetail,
    MailMessageSummary, RawMessageMeta, parse_full_message, parse_message_summary,
};
use async_imap::types::{Fetch, Flag, NameAttribute};
use async_imap::{Authenticator, Client, Session};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use futures_util::TryStreamExt;
use gnome_mcp_core::{DbusHub, GnomeMcpError, GnomeMcpResult, MailTlsMode};
use lettre::transport::smtp::authentication::{Credentials as SmtpCredentials, Mechanism};
use lettre::{AsyncSmtpTransport, AsyncTransport, Message as LettreMessage, Tokio1Executor};
use rustls::pki_types::ServerName;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

const MAIL_NETWORK_TIMEOUT: Duration = Duration::from_secs(25);
/// Maximum raw message size fetched automatically during `mail_list_messages` preview hydration.
const MAX_LIST_PREVIEW_BYTES: u32 = 262_144;
/// Maximum raw message size fetched whole in `mail_read_message`; larger messages fetch header + text parts.
const MAX_READ_WHOLE_BYTES: u32 = 2_097_152;

static TLS_CLIENT_CONFIG: OnceLock<Result<Arc<rustls::ClientConfig>, String>> = OnceLock::new();

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MailFolderInfo {
    pub name: String,
    pub delimiter: Option<String>,
    pub attributes: Vec<String>,
    pub selectable: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct ImapSearchFilter {
    pub(crate) folder: String,
    pub(crate) since: Option<DateTime<Utc>>,
    pub(crate) before: Option<DateTime<Utc>>,
    pub(crate) unread_only: bool,
    pub(crate) starred_only: bool,
    pub(crate) from_query: Option<String>,
    pub(crate) subject_query: Option<String>,
    pub(crate) text_query: Option<String>,
    pub(crate) include_preview: bool,
    pub(crate) limit: usize,
}

/// Unified Tokio stream wrapper supporting implicit `IMAPS` TLS, `STARTTLS` upgrade, and loopback plain TCP.
pub(crate) enum MailStream {
    Tls(Box<tokio_rustls::client::TlsStream<TcpStream>>),
    Plain(TcpStream),
}

impl fmt::Debug for MailStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Tls(_) => f.write_str("MailStream::Tls"),
            Self::Plain(_) => f.write_str("MailStream::Plain"),
        }
    }
}

impl AsyncRead for MailStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Tls(s) => Pin::new(&mut **s).poll_read(cx, buf),
            Self::Plain(s) => Pin::new(s).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for MailStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Tls(s) => Pin::new(&mut **s).poll_write(cx, buf),
            Self::Plain(s) => Pin::new(s).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Tls(s) => Pin::new(&mut **s).poll_flush(cx),
            Self::Plain(s) => Pin::new(s).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Tls(s) => Pin::new(&mut **s).poll_shutdown(cx),
            Self::Plain(s) => Pin::new(s).poll_shutdown(cx),
        }
    }
}

struct Xoauth2Payload {
    wire: String,
}

impl Authenticator for &Xoauth2Payload {
    type Response = String;

    fn process(&mut self, _challenge: &[u8]) -> Self::Response {
        self.wire.clone()
    }
}

/// Connects and authenticates an IMAP session within `MAIL_NETWORK_TIMEOUT`.
pub(crate) async fn imap_list_folders(
    endpoint: &EndpointSpec,
    auth: &SecretAuth,
) -> GnomeMcpResult<Vec<MailFolderInfo>> {
    DbusHub::with_timeout("imap_list_folders", MAIL_NETWORK_TIMEOUT, async {
        let mut session = connect_and_authenticate_imap(endpoint, auth).await?;
        let res = imap_list_folders_on_session(&mut session).await;
        let _ = session.logout().await;
        res
    })
    .await
}

/// Searches and fetches message summaries (and optional plain-text previews) read-only via `EXAMINE`.
pub(crate) async fn imap_list_messages(
    account_id: &str,
    endpoint: &EndpointSpec,
    auth: &SecretAuth,
    filter: &ImapSearchFilter,
) -> GnomeMcpResult<Vec<MailMessageSummary>> {
    validate_no_crlf(&filter.folder, "folder")?;
    if let Some(q) = filter.from_query.as_deref() {
        validate_no_crlf(q, "from_query")?;
    }
    if let Some(q) = filter.subject_query.as_deref() {
        validate_no_crlf(q, "subject_query")?;
    }
    if let Some(q) = filter.text_query.as_deref() {
        validate_no_crlf(q, "text_query")?;
    }

    DbusHub::with_timeout("imap_list_messages", MAIL_NETWORK_TIMEOUT, async {
        let mut session = connect_and_authenticate_imap(endpoint, auth).await?;
        let res = imap_list_messages_on_session(&mut session, account_id, filter).await;
        let _ = session.logout().await;
        res
    })
    .await
}

/// Reads one or more messages by `uids` in a single read-only `EXAMINE` + batched `UID FETCH` session.
pub(crate) async fn imap_read_messages(
    account_id: &str,
    endpoint: &EndpointSpec,
    auth: &SecretAuth,
    folder: &str,
    uids: &[u32],
    max_body_chars: usize,
    include_html: bool,
) -> GnomeMcpResult<(Vec<MailMessageDetail>, Vec<u32>)> {
    validate_no_crlf(folder, "folder")?;
    DbusHub::with_timeout("imap_read_messages", MAIL_NETWORK_TIMEOUT, async {
        let mut session = connect_and_authenticate_imap(endpoint, auth).await?;
        let res = imap_read_messages_on_session(
            &mut session,
            account_id,
            folder,
            uids,
            max_body_chars,
            include_html,
        )
        .await;
        let _ = session.logout().await;
        res
    })
    .await
}

/// Saves a draft RFC 5322 message into the account's Drafts mailbox with `(\Draft \Seen)`.
pub(crate) async fn imap_save_draft(
    endpoint: &EndpointSpec,
    auth: &SecretAuth,
    explicit_drafts_folder: Option<&str>,
    raw_rfc5322: &[u8],
) -> GnomeMcpResult<String> {
    if let Some(f) = explicit_drafts_folder {
        validate_no_crlf(f, "drafts_folder")?;
    }
    DbusHub::with_timeout("imap_save_draft", MAIL_NETWORK_TIMEOUT, async {
        let mut session = connect_and_authenticate_imap(endpoint, auth).await?;
        let res =
            imap_append_draft_on_session(&mut session, explicit_drafts_folder, raw_rfc5322).await;
        let _ = session.logout().await;
        res
    })
    .await
}

/// Sends a composed `lettre::Message` over authenticated SMTP (`SMTPS`, `STARTTLS`, or loopback).
pub(crate) async fn smtp_send_message(
    endpoint: &EndpointSpec,
    auth: &SecretAuth,
    message: LettreMessage,
) -> GnomeMcpResult<String> {
    if endpoint.tls == MailTlsMode::None && !MailTlsMode::is_loopback_host(&endpoint.host) {
        return Err(GnomeMcpError::PolicyDenied(format!(
            "refusing unencrypted SMTP to non-loopback host '{}'",
            endpoint.host
        )));
    }

    DbusHub::with_timeout("smtp_send_message", MAIL_NETWORK_TIMEOUT, async move {
        let builder = match endpoint.tls {
            MailTlsMode::Tls => AsyncSmtpTransport::<Tokio1Executor>::relay(&endpoint.host)
                .map_err(|e| GnomeMcpError::Internal(format!("SMTP TLS setup failed: {e}")))?,
            MailTlsMode::Starttls => AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(
                &endpoint.host,
            )
            .map_err(|e| GnomeMcpError::Internal(format!("SMTP STARTTLS setup failed: {e}")))?,
            MailTlsMode::None => {
                AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&endpoint.host)
            }
        }
        .port(endpoint.port)
        .timeout(Some(Duration::from_secs(20)));

        let builder = match auth {
            SecretAuth::XOAuth2 { user, access_token } => builder
                .credentials(SmtpCredentials::new(user.clone(), access_token.clone()))
                .authentication(vec![Mechanism::Xoauth2]),
            SecretAuth::Password {
                user,
                password,
                prefer_login,
            } => {
                let mechs = if *prefer_login {
                    vec![Mechanism::Login, Mechanism::Plain]
                } else {
                    vec![Mechanism::Plain, Mechanism::Login]
                };
                builder
                    .credentials(SmtpCredentials::new(user.clone(), password.clone()))
                    .authentication(mechs)
            }
        };

        let mailer = builder.build();
        let resp = mailer
            .send(message)
            .await
            .map_err(|e| GnomeMcpError::Internal(format!("SMTP delivery failed: {e}")))?;

        Ok(resp.message().collect::<Vec<_>>().join(" "))
    })
    .await
}

async fn connect_and_authenticate_imap(
    endpoint: &EndpointSpec,
    auth: &SecretAuth,
) -> GnomeMcpResult<Session<MailStream>> {
    if endpoint.tls == MailTlsMode::None && !MailTlsMode::is_loopback_host(&endpoint.host) {
        return Err(GnomeMcpError::PolicyDenied(format!(
            "refusing unencrypted IMAP connection to non-loopback host '{}'",
            endpoint.host
        )));
    }

    let tcp = TcpStream::connect((endpoint.host.as_str(), endpoint.port))
        .await
        .map_err(|e| GnomeMcpError::ServiceUnavailable {
            service: "imap",
            detail: format!(
                "failed to connect to IMAP server {}:{} ({e})",
                endpoint.host, endpoint.port
            ),
        })?;

    let client = match endpoint.tls {
        MailTlsMode::Tls => {
            let tls_stream = wrap_tls(tcp, &endpoint.host).await?;
            let mut c = Client::new(MailStream::Tls(Box::new(tls_stream)));
            read_imap_greeting(&mut c).await?;
            c
        }
        MailTlsMode::Starttls => {
            let mut plain_client = Client::new(tcp);
            read_imap_greeting(&mut plain_client).await?;
            plain_client
                .run_command_and_check_ok("STARTTLS", None)
                .await
                .map_err(|e| {
                    GnomeMcpError::Internal(format!(
                        "IMAP STARTTLS failed on {}:{} ({e})",
                        endpoint.host, endpoint.port
                    ))
                })?;
            let upgraded = wrap_tls(plain_client.into_inner(), &endpoint.host).await?;
            Client::new(MailStream::Tls(Box::new(upgraded)))
        }
        MailTlsMode::None => {
            let mut c = Client::new(MailStream::Plain(tcp));
            read_imap_greeting(&mut c).await?;
            c
        }
    };

    authenticate_imap_client(client, auth).await
}

pub(crate) async fn read_imap_greeting<S>(client: &mut Client<S>) -> GnomeMcpResult<()>
where
    S: AsyncRead + AsyncWrite + Unpin + fmt::Debug + Send,
{
    let greeting = client
        .read_response()
        .await
        .map_err(|e| GnomeMcpError::Internal(format!("IMAP greeting read error: {e}")))?;
    if greeting.is_none() {
        return Err(GnomeMcpError::Internal(String::from(
            "IMAP server closed connection before greeting",
        )));
    }
    Ok(())
}

pub(crate) async fn authenticate_imap_client<S>(
    client: Client<S>,
    auth: &SecretAuth,
) -> GnomeMcpResult<Session<S>>
where
    S: AsyncRead + AsyncWrite + Unpin + fmt::Debug + Send,
{
    match auth {
        SecretAuth::XOAuth2 { user, access_token } => {
            let payload = Xoauth2Payload {
                wire: format!("user={user}\x01auth=Bearer {access_token}\x01\x01"),
            };
            client
                .authenticate("XOAUTH2", &payload)
                .await
                .map_err(|(e, _)| {
                    GnomeMcpError::Internal(format!(
                        "IMAP XOAUTH2 authentication failed for '{user}': {e} (ensure IMAP is enabled for the account and Mail permission is active in GNOME Online Accounts)"
                    ))
                })
        }
        SecretAuth::Password { user, password, .. } => {
            client.login(user, password).await.map_err(|(e, _)| {
                GnomeMcpError::Internal(format!("IMAP LOGIN failed for '{user}': {e}"))
            })
        }
    }
}

pub(crate) async fn imap_list_folders_on_session<S>(
    session: &mut Session<S>,
) -> GnomeMcpResult<Vec<MailFolderInfo>>
where
    S: AsyncRead + AsyncWrite + Unpin + fmt::Debug + Send,
{
    let names_stream = session
        .list(Some(""), Some("*"))
        .await
        .map_err(|e| GnomeMcpError::Internal(format!("IMAP LIST failed: {e}")))?;
    let names: Vec<_> = names_stream
        .try_collect()
        .await
        .map_err(|e| GnomeMcpError::Internal(format!("IMAP LIST stream error: {e}")))?;

    let mut folders = Vec::with_capacity(names.len());
    for entry in names {
        let mut selectable = true;
        let mut attrs = Vec::with_capacity(entry.attributes().len());
        for attr in entry.attributes() {
            if matches!(attr, NameAttribute::NoSelect) {
                selectable = false;
            }
            attrs.push(format_name_attribute(attr));
        }
        folders.push(MailFolderInfo {
            name: entry.name().to_owned(),
            delimiter: entry.delimiter().map(ToOwned::to_owned),
            attributes: attrs,
            selectable,
        });
    }
    folders.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(folders)
}

pub(crate) async fn imap_list_messages_on_session<S>(
    session: &mut Session<S>,
    account_id: &str,
    filter: &ImapSearchFilter,
) -> GnomeMcpResult<Vec<MailMessageSummary>>
where
    S: AsyncRead + AsyncWrite + Unpin + fmt::Debug + Send,
{
    session.examine(&filter.folder).await.map_err(|e| {
        GnomeMcpError::NotFound(format!(
            "cannot open IMAP mailbox '{}' read-only: {e}",
            filter.folder
        ))
    })?;

    let search_query = build_imap_search_query(filter);
    let uid_set = session
        .uid_search(&search_query)
        .await
        .map_err(|e| GnomeMcpError::Internal(format!("IMAP UID SEARCH failed: {e}")))?;

    if uid_set.is_empty() {
        return Ok(Vec::new());
    }

    let mut sorted_uids: Vec<u32> = uid_set.into_iter().collect();
    sorted_uids.sort_unstable();

    // IMAP UIDs are strictly ascending per mailbox. Over-fetch a modest window when client-side
    // sub-day timestamp or UTF-8 header filters are active, then trim to `filter.limit`.
    let has_post_filter = filter.since.is_some()
        || filter.before.is_some()
        || filter.from_query.is_some()
        || filter.subject_query.is_some();
    let candidate_cap = if has_post_filter {
        (filter.limit.saturating_mul(3)).clamp(filter.limit, 300)
    } else {
        filter.limit
    };
    if sorted_uids.len() > candidate_cap {
        sorted_uids = sorted_uids.split_off(sorted_uids.len() - candidate_cap);
    }

    let seq_str = format_uid_sequence(&sorted_uids);
    let fetches: Vec<Fetch> = session
        .uid_fetch(
            &seq_str,
            "(UID FLAGS INTERNALDATE RFC822.SIZE BODY.PEEK[HEADER])",
        )
        .await
        .map_err(|e| GnomeMcpError::Internal(format!("IMAP UID FETCH headers failed: {e}")))?
        .try_collect()
        .await
        .map_err(|e| GnomeMcpError::Internal(format!("IMAP UID FETCH stream error: {e}")))?;

    let mut summaries = filter_and_sort_fetched_headers(&fetches, account_id, filter);

    if filter.include_preview && !summaries.is_empty() {
        hydrate_message_previews(session, &mut summaries).await;
    }

    Ok(summaries)
}

fn filter_and_sort_fetched_headers(
    fetches: &[Fetch],
    account_id: &str,
    filter: &ImapSearchFilter,
) -> Vec<MailMessageSummary> {
    let from_q = filter
        .from_query
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let subj_q = filter
        .subject_query
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let since_ts = filter.since.map(|dt| dt.timestamp());
    let before_ts = filter.before.map(|dt| dt.timestamp());

    let mut summaries = Vec::with_capacity(fetches.len());
    for item in fetches {
        let Some(uid) = item.uid else {
            continue;
        };
        let hdr_bytes = item.header().or_else(|| item.body()).unwrap_or_default();
        let summary = parse_message_summary(
            RawMessageMeta {
                account_id,
                folder: &filter.folder,
                uid,
                flags: extract_flags(item),
                internal_date: item.internal_date(),
                size_bytes: item.size,
            },
            hdr_bytes,
            None,
        );

        if let Some(min_ts) = since_ts
            && summary.timestamp.is_some_and(|ts| ts < min_ts)
        {
            continue;
        }
        if let Some(max_ts) = before_ts
            && summary.timestamp.is_some_and(|ts| ts >= max_ts)
        {
            continue;
        }
        if let Some(fq) = from_q.as_deref() {
            let matches_addr = summary.from_address.to_ascii_lowercase().contains(fq);
            let matches_name = summary
                .from_name
                .as_deref()
                .is_some_and(|n| n.to_ascii_lowercase().contains(fq));
            if !matches_addr && !matches_name {
                continue;
            }
        }
        if let Some(sq) = subj_q.as_deref()
            && !summary.subject.to_ascii_lowercase().contains(sq)
        {
            continue;
        }
        summaries.push(summary);
    }

    summaries.sort_by(|a, b| {
        b.timestamp
            .cmp(&a.timestamp)
            .then_with(|| b.uid.cmp(&a.uid))
    });
    summaries.truncate(filter.limit);
    summaries
}

async fn hydrate_message_previews<S>(session: &mut Session<S>, summaries: &mut [MailMessageSummary])
where
    S: AsyncRead + AsyncWrite + Unpin + fmt::Debug + Send,
{
    let preview_uids: Vec<u32> = summaries
        .iter()
        .filter(|s| s.size_bytes.unwrap_or(0) <= MAX_LIST_PREVIEW_BYTES)
        .map(|s| s.uid)
        .collect();
    if preview_uids.is_empty() {
        return;
    }

    let preview_seq = format_uid_sequence(&preview_uids);
    let Ok(stream) = session.uid_fetch(&preview_seq, "(UID BODY.PEEK[])").await else {
        return;
    };
    let Ok(body_fetches) = stream.try_collect::<Vec<Fetch>>().await else {
        return;
    };

    let raw_pairs: Vec<(u32, Vec<u8>)> = body_fetches
        .into_iter()
        .filter_map(|f| Some((f.uid?, f.body()?.to_vec())))
        .collect();

    let preview_map: HashMap<u32, String> = tokio::task::spawn_blocking(move || {
        let mut map = HashMap::with_capacity(raw_pairs.len());
        for (uid, bytes) in raw_pairs {
            let tmp = parse_message_summary(
                RawMessageMeta {
                    account_id: "",
                    folder: "",
                    uid,
                    flags: ImapFlagState::default(),
                    internal_date: None,
                    size_bytes: None,
                },
                &bytes,
                Some(DEFAULT_PREVIEW_CHARS),
            );
            if let Some(prev) = tmp.preview {
                map.insert(uid, prev);
            }
        }
        map
    })
    .await
    .unwrap_or_default();

    for s in summaries {
        if let Some(prev) = preview_map.get(&s.uid) {
            s.preview = Some(prev.clone());
        }
    }
}

struct PendingReadMeta {
    flags: ImapFlagState,
    internal_date: Option<chrono::DateTime<chrono::FixedOffset>>,
    size: Option<u32>,
    header_fallback: Vec<u8>,
}

pub(crate) async fn imap_read_messages_on_session<S>(
    session: &mut Session<S>,
    account_id: &str,
    folder: &str,
    requested_uids: &[u32],
    max_body_chars: usize,
    include_html: bool,
) -> GnomeMcpResult<(Vec<MailMessageDetail>, Vec<u32>)>
where
    S: AsyncRead + AsyncWrite + Unpin + fmt::Debug + Send,
{
    session.examine(folder).await.map_err(|e| {
        GnomeMcpError::NotFound(format!(
            "cannot open IMAP mailbox '{folder}' read-only: {e}"
        ))
    })?;

    let seq_str = format_uid_sequence(requested_uids);
    let meta_fetches: Vec<Fetch> = session
        .uid_fetch(
            &seq_str,
            "(UID FLAGS INTERNALDATE RFC822.SIZE BODY.PEEK[HEADER])",
        )
        .await
        .map_err(|e| GnomeMcpError::Internal(format!("IMAP UID FETCH metadata failed: {e}")))?
        .try_collect()
        .await
        .map_err(|e| GnomeMcpError::Internal(format!("IMAP UID FETCH stream error: {e}")))?;

    let mut meta_by_uid: HashMap<u32, PendingReadMeta> = HashMap::with_capacity(meta_fetches.len());
    let mut whole_uids = Vec::new();
    let mut large_uids = Vec::new();

    for item in meta_fetches {
        let Some(uid) = item.uid else {
            continue;
        };
        let size = item.size;
        if size.unwrap_or(0) <= MAX_READ_WHOLE_BYTES {
            whole_uids.push(uid);
        } else {
            large_uids.push(uid);
        }
        meta_by_uid.insert(
            uid,
            PendingReadMeta {
                flags: extract_flags(&item),
                internal_date: item.internal_date(),
                size,
                header_fallback: item.header().unwrap_or_default().to_vec(),
            },
        );
    }

    if meta_by_uid.is_empty() {
        return Err(GnomeMcpError::NotFound(format!(
            "none of the requested message UIDs ({seq_str}) exist in folder '{folder}'"
        )));
    }

    let mut raw_by_uid =
        fetch_batch_bodies(session, &whole_uids, &large_uids, &meta_by_uid).await?;
    let missing_uids: Vec<u32> = requested_uids
        .iter()
        .copied()
        .filter(|u| !meta_by_uid.contains_key(u))
        .collect();

    let ordered_inputs: Vec<(u32, PendingReadMeta, Vec<u8>)> = requested_uids
        .iter()
        .filter_map(|uid| {
            let meta = meta_by_uid.remove(uid)?;
            let raw = raw_by_uid
                .remove(uid)
                .unwrap_or_else(|| meta.header_fallback.clone());
            Some((*uid, meta, raw))
        })
        .collect();

    let acct_owned = account_id.to_owned();
    let folder_owned = folder.to_owned();
    let cap = if max_body_chars == 0 {
        DEFAULT_BODY_MAX_CHARS
    } else {
        max_body_chars
    };

    let parsed = tokio::task::spawn_blocking(move || {
        ordered_inputs
            .into_iter()
            .map(|(uid, meta, raw_bytes)| {
                parse_full_message(
                    RawMessageMeta {
                        account_id: &acct_owned,
                        folder: &folder_owned,
                        uid,
                        flags: meta.flags,
                        internal_date: meta.internal_date,
                        size_bytes: meta.size,
                    },
                    &raw_bytes,
                    cap,
                    include_html,
                )
            })
            .collect::<Vec<_>>()
    })
    .await
    .map_err(|e| GnomeMcpError::Internal(format!("MIME parser worker panicked: {e}")))?;

    Ok((parsed, missing_uids))
}

async fn fetch_batch_bodies<S>(
    session: &mut Session<S>,
    whole_uids: &[u32],
    large_uids: &[u32],
    meta_by_uid: &HashMap<u32, PendingReadMeta>,
) -> GnomeMcpResult<HashMap<u32, Vec<u8>>>
where
    S: AsyncRead + AsyncWrite + Unpin + fmt::Debug + Send,
{
    let mut raw_by_uid = HashMap::with_capacity(whole_uids.len() + large_uids.len());

    if !whole_uids.is_empty() {
        let whole_seq = format_uid_sequence(whole_uids);
        let body_fetches: Vec<Fetch> = session
            .uid_fetch(&whole_seq, "(UID BODY.PEEK[])")
            .await
            .map_err(|e| GnomeMcpError::Internal(format!("IMAP UID FETCH body failed: {e}")))?
            .try_collect()
            .await
            .map_err(|e| GnomeMcpError::Internal(format!("IMAP body stream error: {e}")))?;

        for item in body_fetches {
            if let (Some(uid), Some(body)) = (item.uid, item.body()) {
                raw_by_uid.insert(uid, body.to_vec());
            }
        }
    }

    for &uid in large_uids {
        let Some(meta) = meta_by_uid.get(&uid) else {
            continue;
        };
        let mut combined = meta.header_fallback.clone();
        let uid_str = uid.to_string();
        if let Ok(part_stream) = session.uid_fetch(&uid_str, "(UID BODY.PEEK[1])").await
            && let Ok(part_fetches) = part_stream.try_collect::<Vec<Fetch>>().await
            && let Some(first_part) = part_fetches.into_iter().find(|f| f.uid == Some(uid))
        {
            let path = async_imap::imap_proto::SectionPath::Part(vec![1], None);
            if let Some(bytes) = first_part.section(&path) {
                if !combined.ends_with(b"\r\n\r\n") {
                    combined.extend_from_slice(b"\r\n");
                }
                combined.extend_from_slice(bytes);
            }
        }
        raw_by_uid.insert(uid, combined);
    }

    Ok(raw_by_uid)
}

pub(crate) async fn imap_append_draft_on_session<S>(
    session: &mut Session<S>,
    explicit_drafts_folder: Option<&str>,
    raw_rfc5322: &[u8],
) -> GnomeMcpResult<String>
where
    S: AsyncRead + AsyncWrite + Unpin + fmt::Debug + Send,
{
    let target_folder = if let Some(explicit) = explicit_drafts_folder
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        explicit.to_owned()
    } else {
        let folders = imap_list_folders_on_session(session).await?;
        select_drafts_folder_name(&folders)
    };

    session
        .append(&target_folder, Some(r"(\Draft \Seen)"), None, raw_rfc5322)
        .await
        .map_err(|e| {
            GnomeMcpError::Internal(format!(
                "IMAP APPEND to Drafts mailbox '{target_folder}' failed: {e}"
            ))
        })?;

    Ok(target_folder)
}

pub(crate) fn select_drafts_folder_name(folders: &[MailFolderInfo]) -> String {
    // 1. Prefer RFC 6154 SPECIAL-USE `\Drafts` attribute (works across Gmail, Outlook, Fastmail, Dovecot).
    if let Some(special) = folders.iter().find(|f| {
        f.selectable
            && f.attributes
                .iter()
                .any(|a| a.eq_ignore_ascii_case(r"\Drafts"))
    }) {
        return special.name.clone();
    }
    // 2. Fallback to common folder names.
    for candidate in ["Drafts", "[Gmail]/Drafts", "INBOX.Drafts"] {
        if let Some(found) = folders
            .iter()
            .find(|f| f.selectable && f.name.eq_ignore_ascii_case(candidate))
        {
            return found.name.clone();
        }
    }
    String::from("Drafts")
}

pub(crate) fn build_imap_search_query(filter: &ImapSearchFilter) -> String {
    let mut parts = Vec::new();

    if filter.unread_only {
        parts.push(String::from("UNSEEN"));
    }
    if filter.starred_only {
        parts.push(String::from("FLAGGED"));
    }
    if let Some(since) = filter.since {
        // Subtract 1 day in IMAP date-only `SINCE` to account for local timezone offsets;
        // exact RFC 3339 timestamp bounds are enforced after header parsing.
        let padded = since - ChronoDuration::days(1);
        parts.push(format!("SINCE {}", padded.format("%d-%b-%Y")));
    }
    if let Some(before) = filter.before {
        let padded = before + ChronoDuration::days(1);
        parts.push(format!("BEFORE {}", padded.format("%d-%b-%Y")));
    }
    if let Some(fq) = filter.from_query.as_deref().map(str::trim)
        && !fq.is_empty()
        && fq.is_ascii()
    {
        parts.push(format!("FROM {}", quote_imap_string(fq)));
    }
    if let Some(tq) = filter.text_query.as_deref().map(str::trim)
        && !tq.is_empty()
        && tq.is_ascii()
    {
        parts.push(format!("TEXT {}", quote_imap_string(tq)));
    }

    if parts.is_empty() {
        String::from("ALL")
    } else {
        parts.join(" ")
    }
}

fn quote_imap_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        if ch == '\\' || ch == '"' {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('"');
    out
}

fn format_uid_sequence(uids: &[u32]) -> String {
    let mut sorted = uids.to_vec();
    sorted.sort_unstable();
    sorted.dedup();

    let mut ranges = Vec::new();
    let mut idx = 0;
    while idx < sorted.len() {
        let start = sorted[idx];
        let mut end = start;
        while idx + 1 < sorted.len() && sorted[idx + 1] == end + 1 {
            idx += 1;
            end = sorted[idx];
        }
        if start == end {
            ranges.push(start.to_string());
        } else {
            ranges.push(format!("{start}:{end}"));
        }
        idx += 1;
    }
    ranges.join(",")
}

fn extract_flags(fetch: &Fetch) -> ImapFlagState {
    let mut state = ImapFlagState::default();
    for flag in fetch.flags() {
        match flag {
            Flag::Seen => state.seen = true,
            Flag::Flagged => state.flagged = true,
            Flag::Answered => state.answered = true,
            Flag::Draft => state.draft = true,
            _ => {}
        }
    }
    state
}

fn format_name_attribute(attr: &NameAttribute<'_>) -> String {
    match attr {
        NameAttribute::NoInferiors => String::from(r"\Noinferiors"),
        NameAttribute::NoSelect => String::from(r"\Noselect"),
        NameAttribute::Marked => String::from(r"\Marked"),
        NameAttribute::Unmarked => String::from(r"\Unmarked"),
        NameAttribute::All => String::from(r"\All"),
        NameAttribute::Archive => String::from(r"\Archive"),
        NameAttribute::Drafts => String::from(r"\Drafts"),
        NameAttribute::Flagged => String::from(r"\Flagged"),
        NameAttribute::Junk => String::from(r"\Junk"),
        NameAttribute::Sent => String::from(r"\Sent"),
        NameAttribute::Trash => String::from(r"\Trash"),
        NameAttribute::Extension(ext) => ext.to_string(),
        _ => format!("{attr:?}"),
    }
}

fn validate_no_crlf(value: &str, field: &str) -> GnomeMcpResult<()> {
    if value.chars().any(|c| c == '\r' || c == '\n' || c == '\0') {
        return Err(GnomeMcpError::InvalidParams(format!(
            "`{field}` must not contain control or newline characters"
        )));
    }
    Ok(())
}

async fn wrap_tls(
    tcp: TcpStream,
    host: &str,
) -> GnomeMcpResult<tokio_rustls::client::TlsStream<TcpStream>> {
    let tls_cfg = get_tls_client_config().await?;
    let server_name = ServerName::try_from(host.to_owned()).map_err(|e| {
        GnomeMcpError::InvalidParams(format!("invalid TLS server name '{host}': {e}"))
    })?;
    TlsConnector::from(tls_cfg)
        .connect(server_name, tcp)
        .await
        .map_err(|e| GnomeMcpError::Internal(format!("TLS handshake failed with '{host}': {e}")))
}

async fn get_tls_client_config() -> GnomeMcpResult<Arc<rustls::ClientConfig>> {
    if let Some(cached) = TLS_CLIENT_CONFIG.get() {
        return cached.clone().map_err(GnomeMcpError::Internal);
    }

    let built = tokio::task::spawn_blocking(|| {
        let mut roots = rustls::RootCertStore::empty();
        let cert_result = rustls_native_certs::load_native_certs();
        for cert in cert_result.certs {
            let _ = roots.add(cert);
        }
        if roots.is_empty() {
            return Err(String::from(
                "no trusted root TLS certificates found in system certificate store",
            ));
        }
        let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
        Ok(Arc::new(cfg))
    })
    .await
    .map_err(|e| GnomeMcpError::Internal(format!("TLS cert loader task panicked: {e}")))?;

    let stored = TLS_CLIENT_CONFIG.get_or_init(|| built);
    stored.clone().map_err(GnomeMcpError::Internal)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    #[test]
    fn test_uid_sequence_compression_and_search_query() {
        assert_eq!(
            format_uid_sequence(&[10, 11, 12, 15, 20, 21]),
            "10:12,15,20:21"
        );

        let filter = ImapSearchFilter {
            folder: String::from("INBOX"),
            since: Some(
                DateTime::parse_from_rfc3339("2026-11-24T00:00:00Z")
                    .expect("dt")
                    .with_timezone(&Utc),
            ),
            before: None,
            unread_only: true,
            starred_only: false,
            from_query: Some(String::from("billing@example.com")),
            subject_query: None,
            text_query: None,
            include_preview: true,
            limit: 25,
        };
        let q = build_imap_search_query(&filter);
        assert_eq!(q, "UNSEEN SINCE 23-Nov-2026 FROM \"billing@example.com\"");
    }

    #[test]
    fn test_crlf_injection_rejected() {
        assert!(validate_no_crlf("INBOX\r\nA002 LOGOUT", "folder").is_err());
        assert!(validate_no_crlf("INBOX", "folder").is_ok());
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn test_mock_imap_xoauth2_examine_list_read_and_draft_append() {
        let (client_io, server_io) = tokio::io::duplex(65_536);

        let server_task = tokio::spawn(async move {
            let (read_half, mut write_half) = tokio::io::split(server_io);
            let mut reader = BufReader::new(read_half);
            write_half
                .write_all(b"* OK [CAPABILITY IMAP4rev1 SASL-IR AUTH=XOAUTH2] MockReady\r\n")
                .await
                .expect("greeting");

            let raw_msg = concat!(
                "From: Alice <alice@example.com>\r\n",
                "To: Bob <bob@example.org>\r\n",
                "Subject: Weekly Build Report\r\n",
                "Date: Fri, 27 Nov 2026 09:30:00 +0000\r\n",
                "Message-ID: <msg-55@example.com>\r\n",
                "Content-Type: text/plain; charset=utf-8\r\n\r\n",
                "All nightly checks passed cleanly.\r\n",
            );
            let hdr_end = raw_msg.find("\r\n\r\n").expect("hdr end") + 4;
            let raw_hdr = &raw_msg[..hdr_end];

            let mut line = String::new();
            loop {
                line.clear();
                let n = reader.read_line(&mut line).await.expect("read line");
                if n == 0 {
                    break;
                }
                let trimmed = line.trim_end();
                let (tag, rest) = trimmed.split_once(' ').expect("tagged cmd");
                let upper = rest.to_ascii_uppercase();

                if upper.starts_with("AUTHENTICATE XOAUTH2") {
                    if rest.split_whitespace().count() == 2 {
                        write_half.write_all(b"+ \r\n").await.expect("cont");
                        let mut tok_line = String::new();
                        reader.read_line(&mut tok_line).await.expect("tok");
                    }
                    write_half
                        .write_all(format!("{tag} OK Authenticated\r\n").as_bytes())
                        .await
                        .expect("ok");
                } else if upper.starts_with("EXAMINE") {
                    write_half
                        .write_all(
                            format!(
                                "* 1 EXISTS\r\n* OK [UIDVALIDITY 1]\r\n{tag} OK [READ-ONLY] EXAMINE completed\r\n"
                            )
                            .as_bytes(),
                        )
                        .await
                        .expect("examine");
                } else if upper.starts_with("UID SEARCH") {
                    write_half
                        .write_all(
                            format!("* SEARCH 55\r\n{tag} OK SEARCH completed\r\n").as_bytes(),
                        )
                        .await
                        .expect("search");
                } else if upper.contains("BODY.PEEK[HEADER]") {
                    let wire_reply = format!(
                        "* 1 FETCH (UID 55 FLAGS (\\Flagged) INTERNALDATE \"27-Nov-2026 09:30:00 +0000\" RFC822.SIZE {} BODY[HEADER] {{{}}}\r\n{})\r\n{tag} OK FETCH completed\r\n",
                        raw_msg.len(),
                        raw_hdr.len(),
                        raw_hdr
                    );
                    write_half
                        .write_all(wire_reply.as_bytes())
                        .await
                        .expect("hdr");
                } else if upper.contains("BODY.PEEK[]") {
                    let wire_reply = format!(
                        "* 1 FETCH (UID 55 BODY[] {{{}}}\r\n{})\r\n{tag} OK FETCH completed\r\n",
                        raw_msg.len(),
                        raw_msg
                    );
                    write_half
                        .write_all(wire_reply.as_bytes())
                        .await
                        .expect("body");
                } else if upper.starts_with("LIST") {
                    let wire_reply = format!(
                        "* LIST (\\HasNoChildren) \"/\" \"INBOX\"\r\n* LIST (\\HasNoChildren \\Drafts) \"/\" \"[Mail]/Drafts\"\r\n{tag} OK LIST completed\r\n"
                    );
                    write_half
                        .write_all(wire_reply.as_bytes())
                        .await
                        .expect("list");
                } else if upper.starts_with("APPEND") {
                    let open_brace = trimmed.rfind('{').expect("literal brace");
                    let close_brace = trimmed.rfind('}').expect("close brace");
                    let len_str = trimmed[open_brace + 1..close_brace].trim_end_matches('+');
                    let lit_len: usize = len_str.parse().expect("len");
                    write_half
                        .write_all(b"+ Ready for literal\r\n")
                        .await
                        .expect("plus");
                    let mut buf = vec![0_u8; lit_len + 2];
                    reader.read_exact(&mut buf).await.expect("literal bytes");
                    let literal_text = String::from_utf8_lossy(&buf);
                    assert!(literal_text.contains("Draft body check"));
                    write_half
                        .write_all(format!("{tag} OK APPEND completed\r\n").as_bytes())
                        .await
                        .expect("append ok");
                } else if upper.starts_with("LOGOUT") {
                    write_half
                        .write_all(format!("* BYE Logging out\r\n{tag} OK LOGOUT\r\n").as_bytes())
                        .await
                        .expect("bye");
                    break;
                }
            }
        });

        let mut client = Client::new(client_io);
        read_imap_greeting(&mut client).await.expect("greeting");
        let auth = SecretAuth::XOAuth2 {
            user: String::from("bob@example.org"),
            access_token: String::from("synthetic-oauth-token"),
        };
        let mut session = authenticate_imap_client(client, &auth)
            .await
            .expect("xoauth2 auth");

        // 1. List messages with preview
        let summaries = imap_list_messages_on_session(
            &mut session,
            "goa:acct1",
            &ImapSearchFilter {
                folder: String::from("INBOX"),
                since: None,
                before: None,
                unread_only: false,
                starred_only: false,
                from_query: None,
                subject_query: None,
                text_query: None,
                include_preview: true,
                limit: 10,
            },
        )
        .await
        .expect("list messages");

        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].uid, 55);
        assert!(summaries[0].unread);
        assert!(summaries[0].starred);
        assert_eq!(summaries[0].subject, "Weekly Build Report");
        assert_eq!(
            summaries[0].preview.as_deref(),
            Some("All nightly checks passed cleanly.")
        );

        // 2. Read batch of UIDs (55 exists, 99 missing) in a single pipelined session call
        let (details, missing) = imap_read_messages_on_session(
            &mut session,
            "goa:acct1",
            "INBOX",
            &[55, 99],
            4000,
            false,
        )
        .await
        .expect("read messages batch");
        assert_eq!(details.len(), 1);
        assert!(details[0].body_text.contains("nightly checks passed"));
        assert_eq!(missing, vec![99]);

        // 3. Auto-discover `\Drafts` special-use folder and append draft
        let draft_folder = imap_append_draft_on_session(
            &mut session,
            None,
            b"Subject: Test\r\n\r\nDraft body check\r\n",
        )
        .await
        .expect("append draft");
        assert_eq!(draft_folder, "[Mail]/Drafts");

        session.logout().await.expect("logout");
        server_task.await.expect("mock server joined");
    }
}
