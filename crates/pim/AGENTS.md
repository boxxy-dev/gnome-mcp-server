# gnome-mcp-pim

Full read + write Personal Information Management (PIM) integration across **GNOME Online Accounts (`org.gnome.OnlineAccounts`)**, **GNOME Keyring (`oo7`)**, and **GNOME Evolution Data Server (EDS)**:
- **Headless Mail (`mail/` — `async-imap` + `tokio-rustls` + `mail-parser` + `lettre`):**
  - `mail_list_accounts` — Discovers OAuth2 (`XOAUTH2`) and password-based accounts from `org.gnome.OnlineAccounts` (surfacing `MailDisabled` and `AttentionNeeded` remediation hints) alongside `[[pim.mail_accounts]]` keyring entries (`service = "gnome-mcp-mail"`, `managed_by = "gnome-mcp-server"`).
  - `mail_list_folders` — Lists IMAP mailboxes and RFC 6154 special-use attributes (`\Drafts`, `\Sent`, `\Trash`, `\Junk`, `\All`).
  - `mail_list_messages` — Read-only `EXAMINE` + `UID SEARCH` + `BODY.PEEK` inbox/folder search (`days_back`, RFC 3339 timestamps, unread/starred, sender/subject/text) with clean plain-text body previews without mutating `\Seen` flags + `gnome://mail/inbox` resource.
  - `mail_read_message` — Single (`uid`) or batched (`uids`, up to 25 messages in one IMAP session) full header, attachment metadata, and HTML-to-plain-text body extraction (`mail-parser`) with Outlook/MSO comment stripping and size-bounded part fetching for multi-megabyte attachments.
  - `mail_create_draft` — Saves new or threaded reply drafts (`In-Reply-To` / `References`) to the account's `\Drafts` folder via IMAP `APPEND (\Draft \Seen)`.
  - `mail_send_message` — Confirmation-gated (`destructive_hint = true`, `open_world_hint = true`) authenticated SMTP submission (`XOAUTH2`, `PLAIN`, `LOGIN`).
- **Source Discovery & Ranking (`sources.rs` + `org.gnome.evolution.dataserver.Sources5`):** `pim_list_sources` enumerating enabled Calendar, Task List, and Address Book sources, resolving GNOME Online Accounts parent collections, probing live `Calendar.Writable` / `AddressBook.Writable` flags after `Open()`, and preferring writable GNOME Online Accounts / remote synced sources over offline local sources.
- **Calendar (`eds.rs` + `org.gnome.evolution.dataserver.Calendar8`):** `calendar_list_events`, `calendar_create_event`, `calendar_delete_event` + `gnome://calendar/agenda` resource.
- **Tasks (`eds.rs` + `OpenTaskList`):** `tasks_list`, `tasks_create`, `tasks_complete`, `tasks_delete` + `gnome://tasks/pending` resource.
- **Contacts (`eds.rs` + `org.gnome.evolution.dataserver.AddressBook10`):** `contacts_search`, `contacts_create`, `contacts_delete` + `gnome://contacts/directory` resource.
- **`ical_vcard.rs`:** RFC 5545 (`VEVENT` / `VTODO`) and RFC 6350 (`VCARD`) parsing, IANA/`VTIMEZONE` resolution, and folded serialization via `stalwartlabs/stalwart` `calcard` (`v1.2+`).
