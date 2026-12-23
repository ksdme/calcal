use std::collections::HashSet;

use calcard::{
    common::PartialDateTime,
    icalendar::{
        ICalendar, ICalendarComponent, ICalendarComponentType, ICalendarParameter,
        ICalendarProperty, ICalendarValue, ICalendarValueType,
    },
};
use chrono::Datelike;

use crate::eds::event::Event;

// Serializes the events as an iCalendar (RFC 5545) document.
pub fn to_ical(events: &[Event]) -> String {
    let mut root = ICalendarComponent {
        component_type: ICalendarComponentType::VCalendar,
        ..Default::default()
    };
    root.add_property(
        ICalendarProperty::Version,
        ICalendarValue::Text("2.0".to_owned()),
    );
    root.add_property(
        ICalendarProperty::Prodid,
        ICalendarValue::Text("-//calcal//calcal//EN".to_owned()),
    );

    // The same event can be on multiple calendars, but, a UID can only appear once
    // in a document.
    let mut seen = HashSet::new();
    let mut components: Vec<_> = events
        .iter()
        .filter(|event| seen.insert(instance_uid(event)))
        .map(to_vevent)
        .collect();

    root.component_ids = (1..=components.len() as u16).collect();
    components.insert(0, root);

    ICalendar { components }.to_string()
}

fn to_vevent(event: &Event) -> ICalendarComponent {
    let mut vevent = ICalendarComponent {
        component_type: ICalendarComponentType::VEvent,
        ..Default::default()
    };

    if let Some(uid) = instance_uid(event) {
        vevent.add_uid(&uid);
    }
    vevent.add_dtstamp(PartialDateTime::now());

    if let Some(starts) = event.starts {
        add_date_time(
            &mut vevent,
            ICalendarProperty::Dtstart,
            starts,
            event.all_day,
        );
    }

    if let Some(ends) = event.ends {
        // Days that have a DST transition are not 24 hours long, so, the end of a
        // recurring all day event can be slightly off midnight. Round it to the
        // nearest day.
        let ends = if event.all_day {
            ends + chrono::Duration::hours(12)
        } else {
            ends
        };

        add_date_time(&mut vevent, ICalendarProperty::Dtend, ends, event.all_day);
    }

    if let Some(title) = &event.title {
        vevent.add_property(ICalendarProperty::Summary, text(title));
    }

    if let Some(description) = &event.description {
        vevent.add_property(ICalendarProperty::Description, text(description));
    }

    if let Some(status) = &event.status {
        vevent.add_property(
            ICalendarProperty::Status,
            ICalendarValue::Status(status.clone()),
        );
    }

    vevent
}

// Recurrences are exported as standalone events, but, they all share the UID of the
// event they were expanded from. So, make it unique using the start time.
fn instance_uid(event: &Event) -> Option<String> {
    let uid = event.uid.as_ref()?;

    match event.starts {
        Some(starts) if event.recurring => Some(format!(
            "{}-{}",
            uid,
            starts.to_utc().format("%Y%m%dT%H%M%SZ")
        )),
        _ => Some(uid.to_owned()),
    }
}

// All day events are written as plain dates. Everything else is written in UTC so we
// do not need to include timezone definitions.
fn add_date_time(
    component: &mut ICalendarComponent,
    property: ICalendarProperty,
    dt: chrono::DateTime<rrule::Tz>,
    all_day: bool,
) {
    if all_day {
        let date = PartialDateTime {
            year: Some(dt.year() as u16),
            month: Some(dt.month() as u8),
            day: Some(dt.day() as u8),
            ..Default::default()
        };

        component.add_property_with_params(
            property,
            [ICalendarParameter::Value(ICalendarValueType::Date)],
            ICalendarValue::PartialDateTime(Box::new(date)),
        );
    } else {
        component.add_property(
            property,
            ICalendarValue::PartialDateTime(Box::new(PartialDateTime::from_utc_timestamp(
                dt.timestamp(),
            ))),
        );
    }
}

// iCalendar has no escape sequence for carriage returns.
fn text(value: &str) -> ICalendarValue {
    ICalendarValue::Text(value.replace('\r', ""))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(lines: &str) -> Event {
        let source = format!("BEGIN:VEVENT\r\nUID:a\r\n{lines}\r\nEND:VEVENT\r\n");
        let ical = ICalendar::parse(&source).unwrap();
        Event::from(&ical.components[0])
    }

    #[test]
    fn exports_timed_events_in_utc() {
        let out = to_ical(&[event(
            "SUMMARY:Lunch\\, maybe\r\n\
             DESCRIPTION:one\\ntwo\r\n\
             STATUS:CONFIRMED\r\n\
             DTSTART;TZID=Asia/Kolkata:20261223T093000\r\n\
             DTEND;TZID=Asia/Kolkata:20261223T100000",
        )]);

        assert!(out.starts_with("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:"));
        assert!(out.ends_with("END:VEVENT\r\nEND:VCALENDAR\r\n"));
        assert!(out.contains("\r\nUID:a\r\nDTSTAMP:"));
        assert!(out.contains("\r\nDTSTART:20261223T040000Z\r\n"));
        assert!(out.contains("\r\nDTEND:20261223T043000Z\r\n"));
        assert!(out.contains("\r\nSUMMARY:Lunch\\, maybe\r\n"));
        assert!(out.contains("\r\nDESCRIPTION:one\\ntwo\r\n"));
        assert!(out.contains("\r\nSTATUS:CONFIRMED\r\n"));
    }

    #[test]
    fn exports_all_day_events_as_dates() {
        let out = to_ical(&[event(
            "DTSTART;VALUE=DATE:20261223\r\nDTEND;VALUE=DATE:20261224",
        )]);

        assert!(out.contains("\r\nDTSTART;VALUE=DATE:20261223\r\n"));
        assert!(out.contains("\r\nDTEND;VALUE=DATE:20261224\r\n"));
    }

    #[test]
    fn exports_unique_uids() {
        let single = "DTSTART;TZID=Asia/Kolkata:20261223T093000";
        let recurring = |hour: &str| Event {
            recurring: true,
            ..event(&format!("DTSTART;TZID=Asia/Kolkata:20261223T{hour}3000"))
        };

        let out = to_ical(&[
            event(single),
            event(single),
            recurring("09"),
            recurring("10"),
        ]);

        assert_eq!(out.matches("BEGIN:VEVENT").count(), 3);
        assert!(out.contains("\r\nUID:a\r\n"));
        assert!(out.contains("\r\nUID:a-20261223T040000Z\r\n"));
        assert!(out.contains("\r\nUID:a-20261223T050000Z\r\n"));
    }
}
