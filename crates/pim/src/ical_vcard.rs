//! Pure RFC 5545 (`VEVENT` / `VTODO`) and RFC 6350 (`VCARD`) parsers and builders
//! powered by `calcard` (`stalwartlabs/stalwart`).

use calcard::common::PartialDateTime;
use calcard::common::timezone::{Tz, ZonedDateTime};
use calcard::icalendar::timezone::TzResolver;
use calcard::icalendar::{
    ICalendar, ICalendarComponent, ICalendarComponentType, ICalendarProperty, ICalendarStatus,
    ICalendarValue,
};
use calcard::vcard::{
    VCard, VCardEntry, VCardParameter, VCardParameterName, VCardProperty, VCardType, VCardValue,
    VCardVersion,
};
use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CalendarEventItem {
    pub source_uid: String,
    pub calendar_name: String,
    pub uid: String,
    pub summary: Option<String>,
    pub description: Option<String>,
    pub location: Option<String>,
    pub start_utc: Option<String>,
    pub end_utc: Option<String>,
    pub status: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TaskItem {
    pub source_uid: String,
    pub task_list_name: String,
    pub uid: String,
    pub summary: Option<String>,
    pub description: Option<String>,
    pub status: Option<String>,
    pub completed: bool,
    pub priority: Option<i64>,
    pub due_utc: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ContactItem {
    pub source_uid: String,
    pub address_book_name: String,
    pub uid: String,
    pub full_name: Option<String>,
    pub emails: Vec<String>,
    pub phones: Vec<String>,
    pub organization: Option<String>,
    pub note: Option<String>,
}

fn parse_icalendar_component_stream(raw: &str) -> Option<ICalendar> {
    if let Ok(ical) = ICalendar::parse(raw) {
        return Some(ical);
    }
    if raw.trim_start().starts_with("BEGIN:VCALENDAR") {
        None
    } else {
        let wrapped = format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Boxxy//GNOME MCP Server//EN\r\n{}\r\nEND:VCALENDAR\r\n",
            raw.trim()
        );
        ICalendar::parse(&wrapped).ok()
    }
}

fn resolve_entry_utc_rfc3339(
    comp: &ICalendarComponent,
    prop: &ICalendarProperty,
    tz_resolver: &TzResolver<&'_ str>,
) -> Option<String> {
    let entry = comp.property(prop)?;
    let partial = entry.values.first()?.as_partial_date_time()?;
    let tz = tz_resolver.resolve_or_default(entry.tz_id());
    let zdt: ZonedDateTime = partial.to_date_time_with_tz(tz)?;
    DateTime::<Utc>::from_timestamp(zdt.timestamp(), 0).map(|dt| dt.to_rfc3339())
}

fn component_text(comp: &ICalendarComponent, prop: &ICalendarProperty) -> Option<String> {
    comp.property(prop)
        .and_then(|p| p.values.first())
        .and_then(ICalendarValue::as_text)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

#[must_use]
pub fn parse_vevent(source_uid: &str, calendar_name: &str, raw: &str) -> Option<CalendarEventItem> {
    let ical = parse_icalendar_component_stream(raw)?;
    let tz_resolver = ical.build_tz_resolver().with_default(Tz::UTC);
    let comp = ical
        .components
        .iter()
        .find(|c| matches!(c.component_type, ICalendarComponentType::VEvent))?;

    Some(CalendarEventItem {
        source_uid: source_uid.to_string(),
        calendar_name: calendar_name.to_string(),
        uid: component_text(comp, &ICalendarProperty::Uid).unwrap_or_default(),
        summary: component_text(comp, &ICalendarProperty::Summary),
        description: component_text(comp, &ICalendarProperty::Description),
        location: component_text(comp, &ICalendarProperty::Location),
        start_utc: resolve_entry_utc_rfc3339(comp, &ICalendarProperty::Dtstart, &tz_resolver),
        end_utc: resolve_entry_utc_rfc3339(comp, &ICalendarProperty::Dtend, &tz_resolver),
        status: component_text(comp, &ICalendarProperty::Status),
    })
}

#[must_use]
pub fn parse_vtodo(source_uid: &str, list_name: &str, raw: &str) -> Option<TaskItem> {
    let ical = parse_icalendar_component_stream(raw)?;
    let tz_resolver = ical.build_tz_resolver().with_default(Tz::UTC);
    let comp = ical
        .components
        .iter()
        .find(|c| matches!(c.component_type, ICalendarComponentType::VTodo))?;

    let status = component_text(comp, &ICalendarProperty::Status);
    let completed = status
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("COMPLETED"))
        || comp.has_property(&ICalendarProperty::Completed);
    let priority = comp
        .property(&ICalendarProperty::Priority)
        .and_then(|p| p.values.first())
        .and_then(ICalendarValue::as_integer);
    let due_utc = resolve_entry_utc_rfc3339(comp, &ICalendarProperty::Due, &tz_resolver);

    Some(TaskItem {
        source_uid: source_uid.to_string(),
        task_list_name: list_name.to_string(),
        uid: component_text(comp, &ICalendarProperty::Uid).unwrap_or_default(),
        summary: component_text(comp, &ICalendarProperty::Summary),
        description: component_text(comp, &ICalendarProperty::Description),
        status,
        completed,
        priority,
        due_utc,
    })
}

#[must_use]
pub fn parse_vcard_item(source_uid: &str, book_name: &str, raw: &str) -> Option<ContactItem> {
    let vcard = VCard::parse(raw).ok()?;
    let get_txt = |prop: VCardProperty| -> Option<String> {
        vcard
            .property(&prop)
            .and_then(|p| p.values.first())
            .and_then(VCardValue::as_text)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    };

    let emails: Vec<String> = vcard
        .properties(&VCardProperty::Email)
        .flat_map(|p| &p.values)
        .filter_map(VCardValue::as_text)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    let phones: Vec<String> = vcard
        .properties(&VCardProperty::Tel)
        .flat_map(|p| &p.values)
        .filter_map(VCardValue::as_text)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    let org = vcard
        .property(&VCardProperty::Org)
        .map(|p| {
            p.values
                .iter()
                .flat_map(|v| match v {
                    VCardValue::Component(parts) => {
                        parts.iter().map(String::as_str).collect::<Vec<_>>()
                    }
                    other => other.as_text().into_iter().collect::<Vec<_>>(),
                })
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" / ")
        })
        .filter(|s| !s.is_empty());

    Some(ContactItem {
        source_uid: source_uid.to_string(),
        address_book_name: book_name.to_string(),
        uid: get_txt(VCardProperty::Uid).unwrap_or_default(),
        full_name: get_txt(VCardProperty::Fn),
        emails,
        phones,
        organization: org,
        note: get_txt(VCardProperty::Note),
    })
}

/// Builds a bare `VEVENT` component string for Evolution Data Server `Calendar8`.
///
/// `org.gnome.evolution.dataserver.Calendar.CreateObjects` and `ModifyObjects` expect a
/// top-level `VEVENT` component and reject outer `VCALENDAR` wrappers with
/// `E_CAL_CLIENT_ERROR_INVALID_OBJECT`.
#[must_use]
pub fn build_vevent_ics(
    uid: &str,
    summary: &str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    location: Option<&str>,
    description: Option<&str>,
) -> String {
    let mut vevent = ICalendarComponent::new(ICalendarComponentType::VEvent);
    vevent.add_uid(uid);
    vevent.add_dtstamp(PartialDateTime::now());
    vevent.add_property(
        ICalendarProperty::Dtstart,
        PartialDateTime::from_utc_timestamp(start.timestamp()),
    );
    vevent.add_property(
        ICalendarProperty::Dtend,
        PartialDateTime::from_utc_timestamp(end.timestamp()),
    );
    vevent.add_property(ICalendarProperty::Summary, summary);
    if let Some(loc) = location.map(str::trim).filter(|s| !s.is_empty()) {
        vevent.add_property(ICalendarProperty::Location, loc);
    }
    if let Some(desc) = description.map(str::trim).filter(|s| !s.is_empty()) {
        vevent.add_property(ICalendarProperty::Description, desc);
    }
    vevent.add_property(ICalendarProperty::Status, ICalendarStatus::Confirmed);

    let ical = ICalendar {
        components: vec![vevent],
    };
    let mut out = String::with_capacity(256);
    let _ = ical.write_to(&mut out);
    out
}

/// Builds a bare `VTODO` component string for Evolution Data Server's `OpenTaskList`
/// `Calendar.CreateObjects` / `ModifyObjects` D-Bus methods.
#[must_use]
pub fn build_vtodo_ics(
    uid: &str,
    summary: &str,
    due: Option<DateTime<Utc>>,
    description: Option<&str>,
    completed: bool,
) -> String {
    let now = PartialDateTime::now();
    let mut vtodo = ICalendarComponent::new(ICalendarComponentType::VTodo);
    vtodo.add_uid(uid);
    vtodo.add_dtstamp(now.clone());
    vtodo.add_property(ICalendarProperty::Summary, summary);
    vtodo.add_property(
        ICalendarProperty::Status,
        if completed {
            ICalendarStatus::Completed
        } else {
            ICalendarStatus::NeedsAction
        },
    );
    if completed {
        vtodo.add_property(ICalendarProperty::Completed, now);
        vtodo.add_property(ICalendarProperty::PercentComplete, 100_i64);
    }
    if let Some(d) = due {
        vtodo.add_property(
            ICalendarProperty::Due,
            PartialDateTime::from_utc_timestamp(d.timestamp()),
        );
    }
    if let Some(desc) = description.map(str::trim).filter(|s| !s.is_empty()) {
        vtodo.add_property(ICalendarProperty::Description, desc);
    }

    let ical = ICalendar {
        components: vec![vtodo],
    };
    let mut out = String::with_capacity(256);
    let _ = ical.write_to(&mut out);
    out
}

#[must_use]
pub fn build_vcard(
    uid: &str,
    full_name: &str,
    email: Option<&str>,
    phone: Option<&str>,
    organization: Option<&str>,
    note: Option<&str>,
) -> String {
    let mut entries = vec![
        VCardEntry::new(VCardProperty::Uid).with_value(uid.to_string()),
        VCardEntry::new(VCardProperty::Fn).with_value(full_name.to_string()),
    ];
    if let Some(em) = email.map(str::trim).filter(|s| !s.is_empty()) {
        entries.push(
            VCardEntry::new(VCardProperty::Email)
                .with_param(VCardParameter::new(
                    VCardParameterName::Type,
                    String::from("INTERNET"),
                ))
                .with_value(em.to_string()),
        );
    }
    if let Some(ph) = phone.map(str::trim).filter(|s| !s.is_empty()) {
        entries.push(
            VCardEntry::new(VCardProperty::Tel)
                .with_param(VCardParameter::typ(VCardType::Cell))
                .with_value(ph.to_string()),
        );
    }
    if let Some(org) = organization.map(str::trim).filter(|s| !s.is_empty()) {
        entries.push(VCardEntry::new(VCardProperty::Org).with_value(org.to_string()));
    }
    if let Some(n) = note.map(str::trim).filter(|s| !s.is_empty()) {
        entries.push(VCardEntry::new(VCardProperty::Note).with_value(n.to_string()));
    }

    let vcard = VCard { entries };
    let mut out = String::with_capacity(256);
    let _ = vcard.write_to(&mut out, VCardVersion::V3_0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn test_roundtrip_vevent_builder_and_parser() {
        let start = Utc.with_ymd_and_hms(2026, 12, 5, 14, 0, 0).unwrap();
        let end = Utc.with_ymd_and_hms(2026, 12, 5, 15, 0, 0).unwrap();
        let long_desc = "Line 1; with, special\\chars\nLine 2 ".repeat(4);
        let ics = build_vevent_ics(
            "evt-synthetic-1",
            "Architecture Sync, Q4",
            start,
            end,
            Some("Room 42"),
            Some(&long_desc),
        );
        assert!(ics.starts_with("BEGIN:VEVENT\r\n"));
        assert!(!ics.contains("BEGIN:VCALENDAR"));
        let parsed = parse_vevent("src-1", "Personal", &ics).expect("valid bare vevent");
        assert_eq!(parsed.uid, "evt-synthetic-1");
        assert_eq!(parsed.summary.as_deref(), Some("Architecture Sync, Q4"));
        assert_eq!(parsed.location.as_deref(), Some("Room 42"));
        assert_eq!(parsed.description.as_deref(), Some(long_desc.trim()));
        assert_eq!(parsed.status.as_deref(), Some("CONFIRMED"));
        assert_eq!(
            parsed.start_utc.as_deref(),
            Some("2026-12-05T14:00:00+00:00")
        );
        assert_eq!(parsed.end_utc.as_deref(), Some("2026-12-05T15:00:00+00:00"));

        let wrapped = format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n{ics}END:VCALENDAR\r\n");
        let parsed_wrapped =
            parse_vevent("src-1", "Personal", &wrapped).expect("valid wrapped vcalendar");
        assert_eq!(parsed_wrapped.uid, "evt-synthetic-1");
    }

    #[test]
    fn test_vevent_tzid_resolution_to_utc() {
        let raw = concat!(
            "BEGIN:VCALENDAR\r\n",
            "VERSION:2.0\r\n",
            "BEGIN:VEVENT\r\n",
            "UID:evt-tz-1\r\n",
            "SUMMARY:Morning Standup\r\n",
            "DTSTART;TZID=America/New_York:20261205T090000\r\n",
            "DTEND;TZID=America/New_York:20261205T093000\r\n",
            "END:VEVENT\r\n",
            "END:VCALENDAR\r\n",
        );
        let parsed = parse_vevent("src-tz", "Work", raw).expect("tzid vevent");
        // America/New_York in December is EST (UTC-5): 09:00 EST -> 14:00 UTC.
        assert_eq!(
            parsed.start_utc.as_deref(),
            Some("2026-12-05T14:00:00+00:00")
        );
        assert_eq!(parsed.end_utc.as_deref(), Some("2026-12-05T14:30:00+00:00"));
    }

    #[test]
    fn test_roundtrip_vtodo_and_vcard() {
        let due = Utc.with_ymd_and_hms(2026, 12, 10, 18, 0, 0).unwrap();
        let vtodo = build_vtodo_ics("todo-1", "Ship crate", Some(due), Some("Notes"), true);
        assert!(vtodo.starts_with("BEGIN:VTODO\r\n"));
        assert!(!vtodo.contains("BEGIN:VCALENDAR"));
        let task = parse_vtodo("src-t", "Tasks", &vtodo).expect("valid vtodo");
        assert!(task.completed);
        assert_eq!(task.summary.as_deref(), Some("Ship crate"));
        assert_eq!(task.description.as_deref(), Some("Notes"));
        assert_eq!(task.due_utc.as_deref(), Some("2026-12-10T18:00:00+00:00"));

        let vcard = build_vcard(
            "cnt-1",
            "Ada Lovelace",
            Some("ada@example.com"),
            Some("+1-555-0100"),
            Some("Analytical Engine"),
            Some("First programmer, notes"),
        );
        assert!(vcard.starts_with("BEGIN:VCARD\r\nVERSION:3.0\r\n"));
        let contact = parse_vcard_item("src-c", "Personal", &vcard).expect("valid vcard");
        assert_eq!(contact.full_name.as_deref(), Some("Ada Lovelace"));
        assert_eq!(contact.emails, vec!["ada@example.com"]);
        assert_eq!(contact.phones, vec!["+1-555-0100"]);
        assert_eq!(contact.organization.as_deref(), Some("Analytical Engine"));
        assert_eq!(contact.note.as_deref(), Some("First programmer, notes"));

        let multipart_org_vcard = concat!(
            "BEGIN:VCARD\r\n",
            "VERSION:4.0\r\n",
            "UID:cnt-2\r\n",
            "FN:Grace Hopper\r\n",
            "ORG:Compiler Lab;Systems Division\r\n",
            "END:VCARD\r\n",
        );
        let contact2 =
            parse_vcard_item("src-c", "Personal", multipart_org_vcard).expect("v4 vcard");
        assert_eq!(
            contact2.organization.as_deref(),
            Some("Compiler Lab / Systems Division")
        );
    }
}
