//! Pure-Rust RFC 5322 / MIME email parsing (`mail-parser`) and message composition (`lettre`).

use chrono::{DateTime, FixedOffset, TimeZone, Utc};
use gnome_mcp_core::{GnomeMcpError, GnomeMcpResult};
use lettre::Message as LettreMessage;
use lettre::message::Mailbox as LettreMailbox;
use lettre::message::header::ContentType as LettreContentType;
use mail_parser::{AddressList, MessageParser};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub(crate) const DEFAULT_PREVIEW_CHARS: usize = 280;
pub(crate) const DEFAULT_BODY_MAX_CHARS: usize = 16_000;

#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ImapFlagState {
    pub(crate) seen: bool,
    pub(crate) flagged: bool,
    pub(crate) answered: bool,
    pub(crate) draft: bool,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct RawMessageMeta<'a> {
    pub(crate) account_id: &'a str,
    pub(crate) folder: &'a str,
    pub(crate) uid: u32,
    pub(crate) flags: ImapFlagState,
    pub(crate) internal_date: Option<DateTime<FixedOffset>>,
    pub(crate) size_bytes: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MailAddressItem {
    pub name: Option<String>,
    pub address: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MailAttachmentMeta {
    pub filename: Option<String>,
    pub mime_type: String,
    pub size_bytes: usize,
}

#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MailMessageSummary {
    pub account_id: String,
    pub folder: String,
    pub uid: u32,
    pub message_id: Option<String>,
    pub subject: String,
    pub from_name: Option<String>,
    pub from_address: String,
    pub to: Vec<String>,
    pub date_rfc3339: Option<String>,
    pub timestamp: Option<i64>,
    pub unread: bool,
    pub starred: bool,
    pub answered: bool,
    pub size_bytes: Option<u32>,
    pub preview: Option<String>,
}

#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MailMessageDetail {
    pub account_id: String,
    pub folder: String,
    pub uid: u32,
    pub message_id: Option<String>,
    pub in_reply_to: Option<String>,
    pub subject: String,
    pub from: Vec<MailAddressItem>,
    pub to: Vec<MailAddressItem>,
    pub cc: Vec<MailAddressItem>,
    pub reply_to: Vec<MailAddressItem>,
    pub date_rfc3339: Option<String>,
    pub timestamp: Option<i64>,
    pub unread: bool,
    pub starred: bool,
    pub answered: bool,
    pub draft: bool,
    pub size_bytes: Option<u32>,
    pub body_text: String,
    pub body_truncated: bool,
    pub body_html: Option<String>,
    pub attachments: Vec<MailAttachmentMeta>,
}

#[derive(Debug, Clone)]
pub(crate) struct OutgoingMailSpec<'a> {
    pub(crate) from_email: &'a str,
    pub(crate) from_name: Option<&'a str>,
    pub(crate) to: &'a [String],
    pub(crate) cc: &'a [String],
    pub(crate) bcc: &'a [String],
    pub(crate) subject: &'a str,
    pub(crate) body_text: &'a str,
    pub(crate) in_reply_to: Option<&'a str>,
    pub(crate) references: Option<&'a str>,
}

/// Parses an IMAP header (or full message) slice into a compact `MailMessageSummary`.
#[must_use]
pub(crate) fn parse_message_summary(
    meta: RawMessageMeta<'_>,
    raw_bytes: &[u8],
    preview_chars: Option<usize>,
) -> MailMessageSummary {
    let parsed = MessageParser::default().parse(raw_bytes);

    let (from_name, from_address) = parsed
        .as_ref()
        .and_then(mail_parser::Message::from)
        .and_then(|list| list.first())
        .map_or_else(
            || (None, String::new()),
            |mb| {
                (
                    mb.name()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned),
                    mb.address().unwrap_or_default().to_owned(),
                )
            },
        );

    let to = parsed
        .as_ref()
        .and_then(mail_parser::Message::to)
        .map_or_else(Vec::new, |list| {
            list.mailboxes()
                .filter_map(|mb| mb.address().map(ToOwned::to_owned))
                .collect()
        });

    let subject = parsed
        .as_ref()
        .and_then(mail_parser::Message::subject)
        .unwrap_or("(no subject)")
        .trim()
        .to_owned();

    let message_id = parsed
        .as_ref()
        .and_then(mail_parser::Message::message_id)
        .map(|id| format!("<{id}>"));

    let (date_rfc3339, timestamp) = resolve_timestamps(parsed.as_ref(), meta.internal_date);

    let preview = preview_chars.and_then(|max_chars| {
        let msg = parsed.as_ref()?;
        let body = msg.body_text(0)?;
        let collapsed = collapse_whitespace(&body);
        if collapsed.is_empty() {
            None
        } else {
            Some(truncate_chars(&collapsed, max_chars).0)
        }
    });

    MailMessageSummary {
        account_id: meta.account_id.to_owned(),
        folder: meta.folder.to_owned(),
        uid: meta.uid,
        message_id,
        subject,
        from_name,
        from_address,
        to,
        date_rfc3339,
        timestamp,
        unread: !meta.flags.seen,
        starred: meta.flags.flagged,
        answered: meta.flags.answered,
        size_bytes: meta.size_bytes,
        preview,
    }
}

/// Parses a full RFC 5322 MIME payload into `MailMessageDetail`, converting HTML-only bodies
/// into readable plain text automatically via `mail-parser`.
#[must_use]
pub(crate) fn parse_full_message(
    meta: RawMessageMeta<'_>,
    raw_bytes: &[u8],
    max_body_chars: usize,
    include_html: bool,
) -> MailMessageDetail {
    let parsed = MessageParser::default().parse(raw_bytes);

    let subject = parsed
        .as_ref()
        .and_then(mail_parser::Message::subject)
        .unwrap_or("(no subject)")
        .trim()
        .to_owned();
    let message_id = parsed
        .as_ref()
        .and_then(mail_parser::Message::message_id)
        .map(|id| format!("<{id}>"));
    let in_reply_to = parsed
        .as_ref()
        .and_then(mail_parser::Message::in_reply_to)
        .and_then(|v| v.first())
        .map(|id| format!("<{id}>"));

    let from = parsed
        .as_ref()
        .and_then(mail_parser::Message::from)
        .map_or_else(Vec::new, extract_addresses);
    let to = parsed
        .as_ref()
        .and_then(mail_parser::Message::to)
        .map_or_else(Vec::new, extract_addresses);
    let cc = parsed
        .as_ref()
        .and_then(mail_parser::Message::cc)
        .map_or_else(Vec::new, extract_addresses);
    let reply_to = parsed
        .as_ref()
        .and_then(mail_parser::Message::reply_to)
        .map_or_else(Vec::new, extract_addresses);

    let (date_rfc3339, timestamp) = resolve_timestamps(parsed.as_ref(), meta.internal_date);

    let raw_text = parsed
        .as_ref()
        .and_then(|m| m.body_text(0))
        .map_or_else(String::new, std::borrow::Cow::into_owned);
    let cleaned_body = clean_body_text(&raw_text);
    let (body_text, body_truncated) = truncate_chars(cleaned_body.trim(), max_body_chars.max(256));

    let body_html = if include_html {
        parsed
            .as_ref()
            .and_then(|m| m.body_html(0))
            .map(|h| truncate_chars(h.as_ref(), max_body_chars.max(256)).0)
    } else {
        None
    };

    let attachments = parsed.as_ref().map_or_else(Vec::new, |m| {
        m.attachments()
            .map(|part| {
                let mime_type = part.content_type().map_or_else(
                    || String::from("application/octet-stream"),
                    |ct| {
                        ct.subtype().map_or_else(
                            || ct.ctype().to_owned(),
                            |sub| format!("{}/{sub}", ct.ctype()),
                        )
                    },
                );
                MailAttachmentMeta {
                    filename: part.attachment_name().map(ToOwned::to_owned),
                    mime_type,
                    size_bytes: part.decoded_len(),
                }
            })
            .collect()
    });

    MailMessageDetail {
        account_id: meta.account_id.to_owned(),
        folder: meta.folder.to_owned(),
        uid: meta.uid,
        message_id,
        in_reply_to,
        subject,
        from,
        to,
        cc,
        reply_to,
        date_rfc3339,
        timestamp,
        unread: !meta.flags.seen,
        starred: meta.flags.flagged,
        answered: meta.flags.answered,
        draft: meta.flags.draft,
        size_bytes: meta.size_bytes,
        body_text,
        body_truncated,
        body_html,
        attachments,
    }
}

/// Builds a standards-compliant RFC 5322 `lettre::Message` for IMAP Draft `APPEND` or SMTP delivery.
pub(crate) fn build_rfc5322_message(spec: &OutgoingMailSpec<'_>) -> GnomeMcpResult<LettreMessage> {
    if spec.to.is_empty() {
        return Err(GnomeMcpError::InvalidParams(String::from(
            "at least one recipient in `to` is required",
        )));
    }
    if spec.subject.trim().is_empty() {
        return Err(GnomeMcpError::InvalidParams(String::from(
            "`subject` must not be empty",
        )));
    }

    let from_addr = spec.from_email.trim().parse().map_err(|e| {
        GnomeMcpError::InvalidParams(format!("invalid sender email '{}': {e}", spec.from_email))
    })?;
    let from_mb = LettreMailbox::new(
        spec.from_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        from_addr,
    );

    let mut builder = LettreMessage::builder()
        .from(from_mb)
        .subject(spec.subject.trim())
        .header(LettreContentType::TEXT_PLAIN);

    for rcpt in spec.to {
        let mb = parse_recipient_mailbox(rcpt, "to")?;
        builder = builder.to(mb);
    }
    for rcpt in spec.cc {
        let mb = parse_recipient_mailbox(rcpt, "cc")?;
        builder = builder.cc(mb);
    }
    for rcpt in spec.bcc {
        let mb = parse_recipient_mailbox(rcpt, "bcc")?;
        builder = builder.bcc(mb);
    }
    if let Some(irt) = spec.in_reply_to.map(str::trim).filter(|s| !s.is_empty()) {
        builder = builder.in_reply_to(irt.to_owned());
    }
    if let Some(refs) = spec.references.map(str::trim).filter(|s| !s.is_empty()) {
        builder = builder.references(refs.to_owned());
    }

    builder
        .body(spec.body_text.to_owned())
        .map_err(|e| GnomeMcpError::InvalidParams(format!("failed to build RFC 5322 message: {e}")))
}

fn parse_recipient_mailbox(raw: &str, field: &str) -> GnomeMcpResult<LettreMailbox> {
    let trimmed = raw.trim();
    trimmed.parse::<LettreMailbox>().map_err(|e| {
        GnomeMcpError::InvalidParams(format!("invalid `{field}` recipient '{trimmed}': {e}"))
    })
}

fn extract_addresses(list: AddressList<'_>) -> Vec<MailAddressItem> {
    list.mailboxes()
        .filter_map(|mb| {
            let addr = mb.address()?;
            Some(MailAddressItem {
                name: mb
                    .name()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned),
                address: addr.to_owned(),
            })
        })
        .collect()
}

fn resolve_timestamps(
    msg: Option<&mail_parser::Message<'_>>,
    internal_date: Option<DateTime<FixedOffset>>,
) -> (Option<String>, Option<i64>) {
    if let Some(dt) = internal_date {
        return (Some(dt.to_rfc3339()), Some(dt.timestamp()));
    }
    if let Some(d) = msg.and_then(mail_parser::Message::date) {
        let ts = d.to_timestamp();
        let rfc = Utc
            .timestamp_opt(ts, 0)
            .single()
            .map_or_else(|| d.to_rfc3339(), |u| u.to_rfc3339());
        return (Some(rfc), Some(ts));
    }
    (None, None)
}

const fn is_invisible_email_spacer(ch: char) -> bool {
    matches!(
        ch,
        '\u{00ad}'
            | '\u{034f}'
            | '\u{061c}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{2064}'
            | '\u{feff}'
    )
}

/// Strips residual HTML/Outlook conditional comment fragments (`<!--[if !mso]><!-->`,
/// `<!-- ... -->`, `<![if ...]>`, `<![endif]>`) and invisible preheader padding characters
/// left behind by quirky transactional HTML templates.
fn strip_mso_and_html_comment_artifacts(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;

    while !rest.is_empty() {
        if let Some(after_open) = rest.strip_prefix("<!--") {
            if let Some(close_idx) = after_open.find("-->") {
                rest = &after_open[close_idx + 3..];
            } else {
                break;
            }
            continue;
        }
        if let Some(after_bang) = rest.strip_prefix("<![")
            && let Some(end_bracket) = after_bang.find('>')
        {
            rest = &after_bang[end_bracket + 1..];
            continue;
        }

        let mut chars = rest.chars();
        if let Some(ch) = chars.next() {
            if !is_invisible_email_spacer(ch) {
                out.push(ch);
            }
            rest = chars.as_str();
        }
    }
    out
}

fn clean_body_text(input: &str) -> String {
    strip_mso_and_html_comment_artifacts(input)
}

fn collapse_whitespace(input: &str) -> String {
    let cleaned = strip_mso_and_html_comment_artifacts(input);
    let mut out = String::with_capacity(cleaned.len().min(512));
    for word in cleaned.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
        if out.len() >= 1024 {
            break;
        }
    }
    out
}

fn truncate_chars(input: &str, max_chars: usize) -> (String, bool) {
    let mut char_indices = input.char_indices();
    if let Some((byte_idx, _)) = char_indices.nth(max_chars) {
        let mut s = input[..byte_idx].trim_end().to_owned();
        s.push('…');
        (s, true)
    } else {
        (input.to_owned(), false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_html_only_email_converts_to_clean_text_and_preview() {
        let raw = concat!(
            "From: \"Billing Bot\" <billing@example.com>\r\n",
            "To: <alice@example.org>\r\n",
            "Subject: Action required: invoice past due\r\n",
            "Message-ID: <inv-42@example.com>\r\n",
            "Date: Thu, 26 Nov 2026 10:15:00 +0000\r\n",
            "MIME-Version: 1.0\r\n",
            "Content-Type: text/html; charset=\"utf-8\"\r\n\r\n",
            "<!DOCTYPE html><html><body><table><tr><td>",
            "<h1>Invoice #42</h1><p>Your project <b>demo-app</b> needs attention.</p>",
            "</td></tr></table></body></html>\r\n",
        );

        let summary = parse_message_summary(
            RawMessageMeta {
                account_id: "goa:acct1",
                folder: "INBOX",
                uid: 101,
                flags: ImapFlagState {
                    seen: false,
                    flagged: true,
                    answered: false,
                    draft: false,
                },
                internal_date: None,
                size_bytes: u32::try_from(raw.len()).ok(),
            },
            raw.as_bytes(),
            Some(120),
        );

        assert_eq!(summary.from_name.as_deref(), Some("Billing Bot"));
        assert_eq!(summary.from_address, "billing@example.com");
        assert_eq!(summary.subject, "Action required: invoice past due");
        assert!(summary.unread);
        assert!(summary.starred);
        let prev = summary.preview.expect("preview generated from HTML");
        assert!(prev.contains("Invoice #42"));
        assert!(prev.contains("demo-app"));
        assert!(!prev.contains("<table>"));

        let detail = parse_full_message(
            RawMessageMeta {
                account_id: "goa:acct1",
                folder: "INBOX",
                uid: 101,
                flags: ImapFlagState::default(),
                internal_date: None,
                size_bytes: None,
            },
            raw.as_bytes(),
            4000,
            false,
        );
        assert!(detail.body_text.contains("demo-app"));
        assert!(detail.body_html.is_none());
        assert_eq!(detail.message_id.as_deref(), Some("<inv-42@example.com>"));
    }

    #[test]
    fn test_build_and_reparse_rfc5322_reply_message() {
        let to = vec![String::from("Bob Example <bob@example.org>")];
        let cc = vec![String::from("team@example.org")];
        let msg = build_rfc5322_message(&OutgoingMailSpec {
            from_email: "alice@example.com",
            from_name: Some("Alice Example"),
            to: &to,
            cc: &cc,
            bcc: &[],
            subject: "Re: Weekly status",
            body_text: "Here is the summary for last week.",
            in_reply_to: Some("<orig-99@example.org>"),
            references: Some("<orig-99@example.org>"),
        })
        .expect("valid outgoing message");

        let formatted = msg.formatted();
        let detail = parse_full_message(
            RawMessageMeta {
                account_id: "work-imap",
                folder: "Drafts",
                uid: 7,
                flags: ImapFlagState {
                    seen: true,
                    draft: true,
                    ..ImapFlagState::default()
                },
                internal_date: None,
                size_bytes: None,
            },
            &formatted,
            4000,
            false,
        );
        assert_eq!(detail.subject, "Re: Weekly status");
        assert_eq!(detail.in_reply_to.as_deref(), Some("<orig-99@example.org>"));
        assert_eq!(detail.to.len(), 1);
        assert_eq!(detail.to[0].address, "bob@example.org");
        assert!(detail.body_text.contains("summary for last week"));
        assert!(detail.draft);
    }

    #[test]
    fn test_invisible_newsletter_preheader_spacers_and_mso_comments_are_stripped() {
        let noisy = "Intro line\u{034f}\u{200c} \u{034f}\u{200c} \u{200b}\u{feff}Actual content";
        assert_eq!(collapse_whitespace(noisy), "Intro line Actual content");

        let mso_alert = "Keep track of your account alice@example.com <!--[if !mso]><!--> <!--[if false]><!--> You're receiving this email because you signed in.<!--<![endif]--> <![endif]>";
        assert_eq!(
            collapse_whitespace(mso_alert),
            "Keep track of your account alice@example.com You're receiving this email because you signed in."
        );
    }
}
