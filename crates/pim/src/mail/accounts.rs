//! GNOME Online Accounts (`org.gnome.OnlineAccounts`) D-Bus mail discovery, `[[pim.mail_accounts]]`
//! configuration merging, and redacted credential resolution (`XOAUTH2` + `oo7` Secret Service).

use gnome_mcp_core::dbus::{dict_bool, dict_string};
use gnome_mcp_core::policy::{KEYRING_MANAGED_BY_ATTR, KEYRING_MANAGED_BY_VALUE};
use gnome_mcp_core::{
    DEFAULT_DBUS_TIMEOUT, DbusHub, GnomeMcpError, GnomeMcpResult, MailAccountConfig, MailTlsMode,
    PimConfig, SharedState,
};
use oo7::dbus::Service as SecretService;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::time::Duration;
use zbus::{OwnedObjectPath, OwnedVariant};

pub(crate) const GOA_BUS_NAME: &str = "org.gnome.OnlineAccounts";
const GOA_OBJECT_MANAGER_PATH: &str = "/org/gnome/OnlineAccounts";
const GOA_ACCOUNT_IFACE: &str = "org.gnome.OnlineAccounts.Account";
const GOA_MAIL_IFACE: &str = "org.gnome.OnlineAccounts.Mail";
const GOA_OAUTH2_IFACE: &str = "org.gnome.OnlineAccounts.OAuth2Based";
const GOA_PASSWORD_IFACE: &str = "org.gnome.OnlineAccounts.PasswordBased";
const KEYRING_MAIL_SERVICE: &str = "gnome-mcp-mail";

/// Bounded timeout for GOA `GetAccessToken`, which may perform an HTTPS `OAuth2` refresh round-trip.
const GOA_TOKEN_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MailAccountSource {
    GnomeOnlineAccounts,
    ConfigKeyring,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MailAccountStatus {
    Ready,
    MailDisabled,
    AttentionNeeded,
    Misconfigured,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MailAuthKind {
    Oauth2,
    Password,
}

/// Public, non-secret metadata returned by `mail_list_accounts`.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MailAccountSummary {
    pub account_id: String,
    pub email: String,
    pub display_name: Option<String>,
    pub provider: String,
    pub source: MailAccountSource,
    pub auth_kind: MailAuthKind,
    pub status: MailAccountStatus,
    pub status_detail: Option<String>,
    pub imap_host: Option<String>,
    pub imap_port: Option<u16>,
    pub smtp_supported: bool,
    pub is_default: bool,
}

#[derive(Debug, Clone)]
pub(crate) enum CredentialSource {
    GoaOauth2 {
        object_path: String,
    },
    GoaPassword {
        object_path: String,
        smtp_prefer_login: bool,
    },
    KeyringPassword {
        keyring_account_key: String,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct EndpointSpec {
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) tls: MailTlsMode,
    pub(crate) username: String,
}

#[derive(Debug, Clone)]
pub(crate) struct ResolvedMailAccount {
    pub(crate) summary: MailAccountSummary,
    pub(crate) imap: Option<EndpointSpec>,
    pub(crate) smtp: Option<EndpointSpec>,
    pub(crate) credential_source: Option<CredentialSource>,
}

/// Secret authentication material with strictly redacted `Debug` output so tokens/passwords
/// never appear in `stderr` or panic traces.
#[derive(Clone)]
pub(crate) enum SecretAuth {
    XOAuth2 {
        user: String,
        access_token: String,
    },
    Password {
        user: String,
        password: String,
        prefer_login: bool,
    },
}

impl fmt::Debug for SecretAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::XOAuth2 { user, .. } => f
                .debug_struct("SecretAuth::XOAuth2")
                .field("user", user)
                .field("access_token", &"[REDACTED]")
                .finish(),
            Self::Password {
                user, prefer_login, ..
            } => f
                .debug_struct("SecretAuth::Password")
                .field("user", user)
                .field("password", &"[REDACTED]")
                .field("prefer_login", prefer_login)
                .finish(),
        }
    }
}

type GoaManagedMap = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedVariant>>>;

/// Discovers all GNOME Online Accounts + `[[pim.mail_accounts]]` entries.
pub(crate) async fn discover_mail_accounts(
    state: &SharedState,
) -> GnomeMcpResult<Vec<ResolvedMailAccount>> {
    let pim_cfg = state.policy().config().pim.clone();
    let mut accounts = Vec::new();

    if let Ok(conn) = state.dbus.session().await
        && state.dbus.bus_is_available(&conn, GOA_BUS_NAME).await
        && let Ok(goa_accounts) = query_goa_mail_accounts(&conn).await
    {
        accounts.extend(goa_accounts);
    }

    for cfg in &pim_cfg.mail_accounts {
        if let Some(resolved) = resolve_config_mail_account(cfg) {
            accounts.push(resolved);
        }
    }

    mark_default_account(&mut accounts, pim_cfg.default_mail_account_id.as_deref());
    Ok(accounts)
}

/// Selects a single `Ready` mail account matching `requested` (`account_id` or `email`),
/// or falls back to `pim.default_mail_account_id` / highest-priority `Ready` account.
pub(crate) async fn resolve_ready_mail_account(
    state: &SharedState,
    requested: Option<&str>,
) -> GnomeMcpResult<ResolvedMailAccount> {
    let accounts = discover_mail_accounts(state).await?;
    select_ready_account_from_list(accounts, requested, &state.policy().config().pim)
}

pub(crate) fn select_ready_account_from_list(
    accounts: Vec<ResolvedMailAccount>,
    requested: Option<&str>,
    pim_cfg: &PimConfig,
) -> GnomeMcpResult<ResolvedMailAccount> {
    let wanted = requested
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(pim_cfg.default_mail_account_id.as_deref());

    if let Some(target) = wanted {
        let matched = accounts.into_iter().find(|a| {
            a.summary.account_id.eq_ignore_ascii_case(target)
                || (!a.summary.email.is_empty() && a.summary.email.eq_ignore_ascii_case(target))
        });

        let Some(acct) = matched else {
            return Err(GnomeMcpError::NotFound(format!(
                "mail account '{target}' not found; call `mail_list_accounts` to inspect available accounts"
            )));
        };

        if acct.summary.status != MailAccountStatus::Ready {
            let detail = acct
                .summary
                .status_detail
                .unwrap_or_else(|| format!("account status is {:?}", acct.summary.status));
            return Err(GnomeMcpError::ServiceUnavailable {
                service: "mail-account",
                detail: format!(
                    "mail account '{}' ({}) is not ready: {detail}",
                    acct.summary.account_id, acct.summary.email
                ),
            });
        }
        return Ok(acct);
    }

    if let Some(ready) = accounts
        .iter()
        .find(|a| a.summary.status == MailAccountStatus::Ready)
        .cloned()
    {
        return Ok(ready);
    }

    // Build an actionable diagnostic listing any disabled/attention-needed GOA accounts.
    let hints: Vec<String> = accounts
        .iter()
        .filter_map(|a| {
            a.summary
                .status_detail
                .as_ref()
                .map(|d| format!("{} ({}): {d}", a.summary.account_id, a.summary.provider))
        })
        .collect();

    let detail = if hints.is_empty() {
        String::from(
            "no mail accounts configured. Connect Google, Microsoft 365, or IMAP+SMTP in GNOME Settings → Online Accounts (with 'Mail' enabled), or configure `[[pim.mail_accounts]]` in config.toml with `keyring_store_secret`.",
        )
    } else {
        format!(
            "no ready mail accounts found. Detected inactive accounts: {}",
            hints.join("; ")
        )
    };

    Err(GnomeMcpError::ServiceUnavailable {
        service: "mail",
        detail,
    })
}

/// Resolves live authentication credentials (`XOAUTH2` token or password) for IMAP or SMTP.
pub(crate) async fn resolve_account_auth(
    state: &SharedState,
    account: &ResolvedMailAccount,
    username: &str,
    for_smtp: bool,
) -> GnomeMcpResult<SecretAuth> {
    let Some(cred_src) = account.credential_source.as_ref() else {
        return Err(GnomeMcpError::ServiceUnavailable {
            service: "mail-auth",
            detail: format!(
                "account '{}' has no credential source",
                account.summary.account_id
            ),
        });
    };

    match cred_src {
        CredentialSource::GoaOauth2 { object_path } => {
            fetch_goa_oauth2_auth(state, &account.summary.email, object_path, username).await
        }
        CredentialSource::GoaPassword {
            object_path,
            smtp_prefer_login,
        } => {
            fetch_goa_password_auth(
                state,
                &account.summary.email,
                object_path,
                username,
                for_smtp,
                *smtp_prefer_login,
            )
            .await
        }
        CredentialSource::KeyringPassword {
            keyring_account_key,
        } => fetch_keyring_password_auth(keyring_account_key, username).await,
    }
}

async fn fetch_goa_oauth2_auth(
    state: &SharedState,
    email: &str,
    object_path: &str,
    username: &str,
) -> GnomeMcpResult<SecretAuth> {
    let conn = state.dbus.session().await?;
    let (token, _expires_in): (String, i32) =
        DbusHub::with_timeout("GOA.OAuth2Based.GetAccessToken", GOA_TOKEN_TIMEOUT, async {
            let proxy =
                zbus::Proxy::new(&conn, GOA_BUS_NAME, object_path, GOA_OAUTH2_IFACE).await?;
            let reply = proxy.call_method("GetAccessToken", &()).await.map_err(|e| {
                GnomeMcpError::ServiceUnavailable {
                    service: "org.gnome.OnlineAccounts.OAuth2Based",
                    detail: format!(
                        "failed to mint OAuth2 token for '{email}' ({e}); re-authenticate in GNOME Settings → Online Accounts"
                    ),
                }
            })?;
            Ok(reply.body().deserialize()?)
        })
        .await?;

    Ok(SecretAuth::XOAuth2 {
        user: username.to_owned(),
        access_token: token,
    })
}

async fn fetch_goa_password_auth(
    state: &SharedState,
    email: &str,
    object_path: &str,
    username: &str,
    for_smtp: bool,
    smtp_prefer_login: bool,
) -> GnomeMcpResult<SecretAuth> {
    let conn = state.dbus.session().await?;
    let pw_id = if for_smtp {
        "smtp-password"
    } else {
        "imap-password"
    };
    let password: String =
        DbusHub::with_timeout("GOA.PasswordBased.GetPassword", DEFAULT_DBUS_TIMEOUT, async {
            let proxy =
                zbus::Proxy::new(&conn, GOA_BUS_NAME, object_path, GOA_PASSWORD_IFACE).await?;
            let reply = proxy.call_method("GetPassword", &(pw_id,)).await.map_err(|e| {
                GnomeMcpError::ServiceUnavailable {
                    service: "org.gnome.OnlineAccounts.PasswordBased",
                    detail: format!(
                        "failed to read '{pw_id}' for '{email}' ({e}); verify credentials in GNOME Settings → Online Accounts"
                    ),
                }
            })?;
            Ok(reply.body().deserialize()?)
        })
        .await?;

    Ok(SecretAuth::Password {
        user: username.to_owned(),
        password,
        prefer_login: for_smtp && smtp_prefer_login,
    })
}

async fn fetch_keyring_password_auth(
    keyring_account_key: &str,
    username: &str,
) -> GnomeMcpResult<SecretAuth> {
    let key = keyring_account_key.to_owned();
    let password = DbusHub::with_timeout("mail_keyring_lookup", DEFAULT_DBUS_TIMEOUT, async move {
        let service = SecretService::new().await.map_err(|e| {
            GnomeMcpError::ServiceUnavailable {
                service: "org.freedesktop.secrets",
                detail: e.to_string(),
            }
        })?;
        let collection = service
            .default_collection()
            .await
            .map_err(|e| GnomeMcpError::Internal(format!("default keyring unavailable: {e}")))?;
        if collection.is_locked().await.unwrap_or(false) {
            collection
                .unlock(None)
                .await
                .map_err(|e| GnomeMcpError::PolicyDenied(format!("keyring unlock declined: {e}")))?;
        }
        let mut attrs = HashMap::new();
        attrs.insert(KEYRING_MANAGED_BY_ATTR, KEYRING_MANAGED_BY_VALUE);
        attrs.insert("service", KEYRING_MAIL_SERVICE);
        attrs.insert("account", key.as_str());

        let items = collection
            .search_items(&attrs)
            .await
            .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
        let item = items.into_iter().next().ok_or_else(|| {
            GnomeMcpError::NotFound(format!(
                "no keyring password stored for mail account '{key}'. Store it first via `keyring_store_secret` with attributes `{{\"service\": \"{KEYRING_MAIL_SERVICE}\", \"account\": \"{key}\"}}`"
            ))
        })?;
        if item.is_locked().await.unwrap_or(false) {
            item.unlock(None)
                .await
                .map_err(|e| GnomeMcpError::PolicyDenied(e.to_string()))?;
        }
        let secret = item
            .secret()
            .await
            .map_err(|e| GnomeMcpError::Internal(e.to_string()))?;
        Ok(String::from_utf8_lossy(secret.as_bytes()).into_owned())
    })
    .await?;

    Ok(SecretAuth::Password {
        user: username.to_owned(),
        password,
        prefer_login: false,
    })
}

async fn query_goa_mail_accounts(
    conn: &zbus::Connection,
) -> GnomeMcpResult<Vec<ResolvedMailAccount>> {
    let objects: GoaManagedMap =
        DbusHub::with_timeout("GOA.GetManagedObjects", DEFAULT_DBUS_TIMEOUT, async {
            let om = zbus::Proxy::new(
                conn,
                GOA_BUS_NAME,
                GOA_OBJECT_MANAGER_PATH,
                "org.freedesktop.DBus.ObjectManager",
            )
            .await?;
            let reply = om.call_method("GetManagedObjects", &()).await?;
            Ok(reply.body().deserialize()?)
        })
        .await?;

    Ok(parse_goa_managed_objects(&objects))
}

pub(crate) fn parse_goa_managed_objects(objects: &GoaManagedMap) -> Vec<ResolvedMailAccount> {
    let mut parsed: Vec<ResolvedMailAccount> = objects
        .iter()
        .filter_map(|(path, ifaces)| parse_single_goa_object(path, ifaces))
        .collect();

    parsed.sort_by(|a, b| {
        account_rank(a)
            .cmp(&account_rank(b))
            .then_with(|| a.summary.account_id.cmp(&b.summary.account_id))
    });
    parsed
}

#[allow(clippy::too_many_lines)]
fn parse_single_goa_object(
    path: &OwnedObjectPath,
    ifaces: &HashMap<String, HashMap<String, OwnedVariant>>,
) -> Option<ResolvedMailAccount> {
    let acct_props = ifaces.get(GOA_ACCOUNT_IFACE)?;
    let goa_id = dict_string(acct_props, "Id").filter(|s| !s.is_empty())?;
    let account_id = format!("goa:{goa_id}");
    let provider_type = dict_string(acct_props, "ProviderType").unwrap_or_default();
    let provider_name = dict_string(acct_props, "ProviderName")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| provider_type.clone());
    let presentation_id = dict_string(acct_props, "PresentationIdentity").unwrap_or_default();
    let attention_needed = dict_bool(acct_props, "AttentionNeeded").unwrap_or(false);
    let mail_disabled = dict_bool(acct_props, "MailDisabled").unwrap_or(false);
    let has_oauth2 = ifaces.contains_key(GOA_OAUTH2_IFACE);
    let has_password = ifaces.contains_key(GOA_PASSWORD_IFACE);
    let auth_kind = if has_oauth2 {
        MailAuthKind::Oauth2
    } else {
        MailAuthKind::Password
    };

    let Some(mail_props) = ifaces.get(GOA_MAIL_IFACE) else {
        return (mail_disabled && provider_supports_mail(&provider_type)).then(|| {
            ResolvedMailAccount {
                summary: MailAccountSummary {
                    account_id,
                    email: presentation_id.clone(),
                    display_name: None,
                    provider: provider_name.clone(),
                    source: MailAccountSource::GnomeOnlineAccounts,
                    auth_kind,
                    status: MailAccountStatus::MailDisabled,
                    status_detail: Some(format!(
                        "Mail is turned off for GNOME Online Account '{presentation_id}' ({provider_name}); enable the 'Mail' switch in GNOME Settings → Online Accounts"
                    )),
                    imap_host: None,
                    imap_port: None,
                    smtp_supported: false,
                    is_default: false,
                },
                imap: None,
                smtp: None,
                credential_source: None,
            }
        });
    };

    if !dict_bool(mail_props, "ImapSupported").unwrap_or(false) {
        return None;
    }

    let email = dict_string(mail_props, "EmailAddress")
        .filter(|s| !s.is_empty())
        .unwrap_or(presentation_id);
    let display_name = dict_string(mail_props, "Name").filter(|s| !s.is_empty());
    let raw_imap_host = dict_string(mail_props, "ImapHost").unwrap_or_default();
    let imap_use_ssl = dict_bool(mail_props, "ImapUseSsl").unwrap_or(true);
    let imap_tls = if imap_use_ssl {
        MailTlsMode::Tls
    } else if dict_bool(mail_props, "ImapUseTls").unwrap_or(false) {
        MailTlsMode::Starttls
    } else {
        MailTlsMode::None
    };
    let (imap_host, imap_port) =
        split_host_and_port(&raw_imap_host, if imap_use_ssl { 993 } else { 143 });
    let imap_user = dict_string(mail_props, "ImapUserName")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| email.clone());
    let smtp = parse_goa_smtp_endpoint(mail_props, &imap_user);
    let smtp_prefer_login = dict_bool(mail_props, "SmtpAuthLogin").unwrap_or(false)
        && !dict_bool(mail_props, "SmtpAuthPlain").unwrap_or(false);

    let (status, status_detail, cred_src) = if attention_needed {
        (
            MailAccountStatus::AttentionNeeded,
            Some(format!(
                "GNOME Online Account '{email}' requires re-authentication in GNOME Settings → Online Accounts"
            )),
            None,
        )
    } else if imap_host.is_empty()
        || (imap_tls == MailTlsMode::None && !MailTlsMode::is_loopback_host(&imap_host))
    {
        (
            MailAccountStatus::Misconfigured,
            Some(String::from(
                "IMAP host is empty or attempts unencrypted non-loopback connection",
            )),
            None,
        )
    } else if has_oauth2 {
        (
            MailAccountStatus::Ready,
            None,
            Some(CredentialSource::GoaOauth2 {
                object_path: path.to_string(),
            }),
        )
    } else if has_password {
        (
            MailAccountStatus::Ready,
            None,
            Some(CredentialSource::GoaPassword {
                object_path: path.to_string(),
                smtp_prefer_login,
            }),
        )
    } else {
        (
            MailAccountStatus::Misconfigured,
            Some(String::from(
                "GNOME Online Account exposes neither OAuth2Based nor PasswordBased credentials",
            )),
            None,
        )
    };

    let imap_spec = (status == MailAccountStatus::Ready).then_some(EndpointSpec {
        host: imap_host.clone(),
        port: imap_port,
        tls: imap_tls,
        username: imap_user,
    });

    Some(ResolvedMailAccount {
        summary: MailAccountSummary {
            account_id,
            email,
            display_name,
            provider: provider_name,
            source: MailAccountSource::GnomeOnlineAccounts,
            auth_kind,
            status,
            status_detail,
            imap_host: (!imap_host.is_empty()).then_some(imap_host),
            imap_port: Some(imap_port),
            smtp_supported: smtp.is_some(),
            is_default: false,
        },
        imap: imap_spec,
        smtp,
        credential_source: cred_src,
    })
}

fn parse_goa_smtp_endpoint(
    mail_props: &HashMap<String, OwnedVariant>,
    fallback_user: &str,
) -> Option<EndpointSpec> {
    if !dict_bool(mail_props, "SmtpSupported").unwrap_or(false) {
        return None;
    }
    let raw_smtp_host = dict_string(mail_props, "SmtpHost").unwrap_or_default();
    if raw_smtp_host.trim().is_empty() {
        return None;
    }
    let smtp_use_ssl = dict_bool(mail_props, "SmtpUseSsl").unwrap_or(false);
    let smtp_use_tls = dict_bool(mail_props, "SmtpUseTls").unwrap_or(true);
    let (smtp_tls, default_port) = if smtp_use_ssl {
        (MailTlsMode::Tls, 465)
    } else if smtp_use_tls {
        (MailTlsMode::Starttls, 587)
    } else {
        (MailTlsMode::None, 25)
    };
    let (host, port) = split_host_and_port(&raw_smtp_host, default_port);
    let username = dict_string(mail_props, "SmtpUserName")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback_user.to_owned());
    Some(EndpointSpec {
        host,
        port,
        tls: smtp_tls,
        username,
    })
}

fn misconfigured_config_account(
    id: String,
    cfg: &MailAccountConfig,
    imap_host: Option<String>,
    imap_port: u16,
    reason: String,
) -> ResolvedMailAccount {
    ResolvedMailAccount {
        summary: MailAccountSummary {
            account_id: id,
            email: cfg.email.clone(),
            display_name: cfg.display_name.clone(),
            provider: String::from("config.toml"),
            source: MailAccountSource::ConfigKeyring,
            auth_kind: MailAuthKind::Password,
            status: MailAccountStatus::Misconfigured,
            status_detail: Some(reason),
            imap_host,
            imap_port: Some(imap_port),
            smtp_supported: false,
            is_default: false,
        },
        imap: None,
        smtp: None,
        credential_source: None,
    }
}

fn resolve_config_mail_account(cfg: &MailAccountConfig) -> Option<ResolvedMailAccount> {
    if cfg.id.is_empty() && cfg.email.is_empty() {
        return None;
    }
    let id = if cfg.id.is_empty() {
        cfg.email.clone()
    } else {
        cfg.id.clone()
    };
    let imap_default_port = match cfg.imap_tls {
        MailTlsMode::Tls => 993,
        MailTlsMode::Starttls | MailTlsMode::None => 143,
    };
    let (imap_host, parsed_port) = split_host_and_port(&cfg.imap_host, imap_default_port);
    let imap_port = cfg.imap_port.unwrap_or(parsed_port);
    let imap_user = cfg
        .imap_username
        .clone()
        .unwrap_or_else(|| cfg.email.clone());

    if cfg.email.is_empty() || imap_host.is_empty() {
        return Some(misconfigured_config_account(
            id,
            cfg,
            (!imap_host.is_empty()).then_some(imap_host),
            imap_port,
            String::from("`email` and `imap_host` are required in `[[pim.mail_accounts]]`"),
        ));
    }

    if cfg.imap_tls == MailTlsMode::None && !MailTlsMode::is_loopback_host(&imap_host) {
        let err_msg = format!(
            "`imap_tls = \"none\"` is refused for non-loopback host '{imap_host}'; use \"tls\" or \"starttls\""
        );
        return Some(misconfigured_config_account(
            id,
            cfg,
            Some(imap_host),
            imap_port,
            err_msg,
        ));
    }

    let smtp = cfg.smtp_host.as_deref().and_then(|raw_smtp| {
        let smtp_default_port = match cfg.smtp_tls {
            MailTlsMode::Tls => 465,
            MailTlsMode::Starttls => 587,
            MailTlsMode::None => 1025,
        };
        let (smtp_host, parsed_smtp_port) = split_host_and_port(raw_smtp, smtp_default_port);
        if smtp_host.is_empty()
            || (cfg.smtp_tls == MailTlsMode::None && !MailTlsMode::is_loopback_host(&smtp_host))
        {
            return None;
        }
        Some(EndpointSpec {
            host: smtp_host,
            port: cfg.smtp_port.unwrap_or(parsed_smtp_port),
            tls: cfg.smtp_tls,
            username: cfg
                .smtp_username
                .clone()
                .unwrap_or_else(|| imap_user.clone()),
        })
    });

    Some(ResolvedMailAccount {
        summary: MailAccountSummary {
            account_id: id.clone(),
            email: cfg.email.clone(),
            display_name: cfg.display_name.clone(),
            provider: String::from("config.toml"),
            source: MailAccountSource::ConfigKeyring,
            auth_kind: MailAuthKind::Password,
            status: MailAccountStatus::Ready,
            status_detail: None,
            imap_host: Some(imap_host.clone()),
            imap_port: Some(imap_port),
            smtp_supported: smtp.is_some(),
            is_default: false,
        },
        imap: Some(EndpointSpec {
            host: imap_host,
            port: imap_port,
            tls: cfg.imap_tls,
            username: imap_user,
        }),
        smtp,
        credential_source: Some(CredentialSource::KeyringPassword {
            keyring_account_key: id,
        }),
    })
}

fn mark_default_account(accounts: &mut [ResolvedMailAccount], explicit_default: Option<&str>) {
    if let Some(def) = explicit_default
        && let Some(found) = accounts.iter_mut().find(|a| {
            a.summary.status == MailAccountStatus::Ready
                && (a.summary.account_id.eq_ignore_ascii_case(def)
                    || a.summary.email.eq_ignore_ascii_case(def))
        })
    {
        found.summary.is_default = true;
        return;
    }
    if let Some(first_ready) = accounts
        .iter_mut()
        .find(|a| a.summary.status == MailAccountStatus::Ready)
    {
        first_ready.summary.is_default = true;
    }
}

const fn account_rank(acct: &ResolvedMailAccount) -> u8 {
    match (
        acct.summary.status,
        acct.summary.source,
        acct.summary.auth_kind,
    ) {
        (
            MailAccountStatus::Ready,
            MailAccountSource::GnomeOnlineAccounts,
            MailAuthKind::Oauth2,
        ) => 0,
        (
            MailAccountStatus::Ready,
            MailAccountSource::GnomeOnlineAccounts,
            MailAuthKind::Password,
        ) => 1,
        (MailAccountStatus::Ready, MailAccountSource::ConfigKeyring, _) => 2,
        (MailAccountStatus::AttentionNeeded, _, _) => 3,
        (MailAccountStatus::MailDisabled, _, _) => 4,
        (MailAccountStatus::Misconfigured, _, _) => 5,
    }
}

fn provider_supports_mail(provider_type: &str) -> bool {
    matches!(
        provider_type,
        "google" | "ms_graph" | "imap_smtp" | "exchange"
    )
}

/// Parses `"imap.example.com"`, `"imap.example.com:993"`, or `"[::1]:1143"`.
pub(crate) fn split_host_and_port(raw: &str, default_port: u16) -> (String, u16) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (String::new(), default_port);
    }
    if let Some(rest) = trimmed.strip_prefix('[')
        && let Some((ipv6, tail)) = rest.split_once(']')
    {
        let port = tail
            .strip_prefix(':')
            .and_then(|p| p.parse::<u16>().ok())
            .unwrap_or(default_port);
        return (ipv6.to_owned(), port);
    }
    if let Some((host, port_str)) = trimmed.rsplit_once(':')
        && !host.contains(':')
        && let Ok(port) = port_str.parse::<u16>()
    {
        return (host.to_owned(), port);
    }
    (trimmed.to_owned(), default_port)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::Variant;

    fn str_var(s: &str) -> OwnedVariant {
        Variant::from(s)
            .try_to_owned()
            .expect("owned string variant")
    }

    fn bool_var(b: bool) -> OwnedVariant {
        Variant::from(b).try_to_owned().expect("owned bool variant")
    }

    #[test]
    fn test_split_host_and_port_variants() {
        assert_eq!(
            split_host_and_port("imap.example.com", 993),
            (String::from("imap.example.com"), 993)
        );
        assert_eq!(
            split_host_and_port("imap.example.com:1993", 993),
            (String::from("imap.example.com"), 1993)
        );
        assert_eq!(
            split_host_and_port("[::1]:1143", 143),
            (String::from("::1"), 1143)
        );
    }

    #[test]
    fn test_parse_goa_oauth2_and_disabled_accounts() {
        let mut objects: GoaManagedMap = HashMap::new();

        // 1. Active OAuth2 Google-style account
        let mut acct1 = HashMap::new();
        acct1.insert(String::from("Id"), str_var("account_1001"));
        acct1.insert(String::from("ProviderType"), str_var("google"));
        acct1.insert(String::from("ProviderName"), str_var("Google"));
        acct1.insert(
            String::from("PresentationIdentity"),
            str_var("alice@example.com"),
        );
        acct1.insert(String::from("AttentionNeeded"), bool_var(false));
        acct1.insert(String::from("MailDisabled"), bool_var(false));

        let mut mail1 = HashMap::new();
        mail1.insert(String::from("EmailAddress"), str_var("alice@example.com"));
        mail1.insert(String::from("Name"), str_var("Alice Example"));
        mail1.insert(String::from("ImapSupported"), bool_var(true));
        mail1.insert(String::from("ImapHost"), str_var("imap.example.com"));
        mail1.insert(String::from("ImapUseSsl"), bool_var(true));
        mail1.insert(String::from("SmtpSupported"), bool_var(true));
        mail1.insert(String::from("SmtpHost"), str_var("smtp.example.com:587"));
        mail1.insert(String::from("SmtpUseTls"), bool_var(true));

        let mut ifaces1 = HashMap::new();
        ifaces1.insert(String::from(GOA_ACCOUNT_IFACE), acct1);
        ifaces1.insert(String::from(GOA_MAIL_IFACE), mail1);
        ifaces1.insert(String::from(GOA_OAUTH2_IFACE), HashMap::new());
        objects.insert(
            OwnedObjectPath::try_from("/org/gnome/OnlineAccounts/Accounts/account_1001")
                .expect("valid path"),
            ifaces1,
        );

        // 2. Account where Mail switch is turned OFF in GNOME Settings
        let mut acct2 = HashMap::new();
        acct2.insert(String::from("Id"), str_var("account_2002"));
        acct2.insert(String::from("ProviderType"), str_var("google"));
        acct2.insert(String::from("ProviderName"), str_var("Google"));
        acct2.insert(
            String::from("PresentationIdentity"),
            str_var("bob@example.org"),
        );
        acct2.insert(String::from("MailDisabled"), bool_var(true));

        let mut ifaces2 = HashMap::new();
        ifaces2.insert(String::from(GOA_ACCOUNT_IFACE), acct2);
        ifaces2.insert(String::from(GOA_OAUTH2_IFACE), HashMap::new());
        objects.insert(
            OwnedObjectPath::try_from("/org/gnome/OnlineAccounts/Accounts/account_2002")
                .expect("valid path"),
            ifaces2,
        );

        let resolved = parse_goa_managed_objects(&objects);
        assert_eq!(resolved.len(), 2);
        assert_eq!(resolved[0].summary.account_id, "goa:account_1001");
        assert_eq!(resolved[0].summary.status, MailAccountStatus::Ready);
        assert_eq!(resolved[0].summary.auth_kind, MailAuthKind::Oauth2);
        assert_eq!(resolved[0].imap.as_ref().map(|i| i.port), Some(993));
        assert_eq!(resolved[0].smtp.as_ref().map(|s| s.port), Some(587));

        assert_eq!(resolved[1].summary.account_id, "goa:account_2002");
        assert_eq!(resolved[1].summary.status, MailAccountStatus::MailDisabled);
    }

    #[test]
    fn test_non_loopback_plaintext_config_rejected() {
        let bad = MailAccountConfig {
            id: String::from("bad-cleartext"),
            email: String::from("alice@example.com"),
            imap_host: String::from("imap.example.com"),
            imap_tls: MailTlsMode::None,
            ..MailAccountConfig::default()
        };
        let resolved = resolve_config_mail_account(&bad).expect("resolved entry");
        assert_eq!(resolved.summary.status, MailAccountStatus::Misconfigured);
        assert!(resolved.imap.is_none());

        let loopback = MailAccountConfig {
            id: String::from("local-bridge"),
            email: String::from("alice@example.com"),
            imap_host: String::from("127.0.0.1"),
            imap_port: Some(1143),
            imap_tls: MailTlsMode::None,
            ..MailAccountConfig::default()
        };
        let ok = resolve_config_mail_account(&loopback).expect("resolved bridge");
        assert_eq!(ok.summary.status, MailAccountStatus::Ready);
        assert_eq!(ok.imap.as_ref().map(|i| i.port), Some(1143));
    }

    #[test]
    fn test_secret_auth_debug_is_redacted() {
        let auth = SecretAuth::XOAuth2 {
            user: String::from("alice@example.com"),
            access_token: String::from("ya29.super-secret-token-value"),
        };
        let dbg = format!("{auth:?}");
        assert!(!dbg.contains("super-secret-token-value"));
        assert!(dbg.contains("[REDACTED]"));
    }
}
