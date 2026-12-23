use anyhow::Context;
use calcard::icalendar;
use clap::Parser;

mod eds;
mod ical;
mod utils;

#[derive(Debug, clap::Parser)]
#[command(about = "Retrieves upcoming events from your calendar.")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, clap::Subcommand)]
enum Command {
    /// List all the calendars available to calcal.
    Calendars,

    /// Generates a summary of all the ongoing events and upcoming events.
    Summary {
        /// The calendars to include in the results. Defaults to all calendars.
        #[arg(short, long)]
        calendars: Option<Vec<String>>,

        /// The calendars to exclude from the results.
        #[arg(short, long)]
        exclude_calendars: Option<Vec<String>>,

        /// If enabled, the summary will only contain events from today.
        #[arg(short, long, default_value_t = true)]
        limit_to_today: bool,
    },

    /// Generates a simple table of all the events today.
    Today {
        /// The calendars to include in the results. Defaults to all calendars.
        #[arg(short, long)]
        calendars: Option<Vec<String>>,

        /// The calendars to exclude from the results.
        #[arg(short, long)]
        exclude_calendars: Option<Vec<String>>,
    },

    /// Exports all the events today as an iCalendar (.ics) file.
    Export {
        /// The calendars to include in the results. Defaults to all calendars.
        #[arg(short, long)]
        calendars: Option<Vec<String>>,

        /// The calendars to exclude from the results.
        #[arg(short, long)]
        exclude_calendars: Option<Vec<String>>,

        /// The file to write to. Defaults to the standard output.
        #[arg(short, long)]
        output: Option<std::path::PathBuf>,
    },

    /// Emits calendar information in a Waybar compatible JSON schema.
    Waybar {
        /// The calendars to include in the results. Defaults to all calendars.
        #[arg(short, long)]
        calendars: Option<Vec<String>>,

        /// The calendars to exclude from the results.
        #[arg(short, long)]
        exclude_calendars: Option<Vec<String>>,

        /// If enabled, the summary will only contain events from today.
        #[arg(short, long, default_value_t = true)]
        limit_to_today: bool,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    let conn = zbus::connection::Builder::session()
        .context("Could not build dbus session")?
        .build()
        .await
        .context("Could not connect to session dbus")?;

    match cli.command {
        Command::Calendars => {
            calendars(&conn).await.context("Could not list calendars")?;
        }

        Command::Summary {
            calendars,
            exclude_calendars,
            limit_to_today,
        } => {
            println!(
                "{}",
                summary(&conn, calendars, exclude_calendars, limit_to_today)
                    .await
                    .context("Could not generate summary")?,
            );
        }

        Command::Today {
            calendars,
            exclude_calendars,
        } => {
            println!(
                "{}",
                today(&conn, calendars, exclude_calendars)
                    .await
                    .context("Could not generate full calendar")?,
            )
        }

        Command::Export {
            calendars,
            exclude_calendars,
            output,
        } => {
            let events = today_events(&conn, calendars, exclude_calendars)
                .await
                .context("Could not fetch events to export")?;
            let content = ical::to_ical(&events);

            match output {
                Some(path) => std::fs::write(&path, content)
                    .with_context(|| format!("Could not write to {}", path.display()))?,
                None => print!("{content}"),
            }
        }

        Command::Waybar {
            calendars,
            exclude_calendars,
            limit_to_today,
        } => {
            // https://man.archlinux.org/man/extra/waybar/waybar-custom.5.en#RETURN-TYPE
            // Waybar renders both fields as Pango markup, so event titles
            // containing characters like `&` or `<` must be escaped.
            let text = summary(
                &conn,
                calendars.clone(),
                exclude_calendars.clone(),
                limit_to_today,
            )
            .await
            .context("Could not generate summary")?;

            let tooltip = today(&conn, calendars, exclude_calendars)
                .await
                .context("Could not generate full calendar")?;

            let value = serde_json::json!({
                "text": utils::escape_markup(&text),
                "tooltip": utils::escape_markup(&tooltip),
            });

            println!("{}", value.to_string());
        }
    }

    Ok(())
}

// Print a list of all the known calendars.
async fn calendars(conn: &zbus::Connection) -> anyhow::Result<()> {
    let calendars = fetch_calendars(conn).await?;

    for cal in calendars.iter() {
        println!(
            "{}",
            match &cal.display_name {
                Some(name) => name,
                None => "Unknown",
            }
        );
    }

    Ok(())
}

// Returns the status of the current or upcoming events.
async fn summary(
    conn: &zbus::Connection,
    include_calendars: Option<Vec<String>>,
    exclude_calendars: Option<Vec<String>>,
    limit_to_today: bool,
) -> anyhow::Result<String> {
    let near_events = near_events(conn, include_calendars, exclude_calendars).await?;

    // Filter out events that do not have a start and an end date.
    // Filter out events that were completed in the past.
    let now = chrono::Local::now().with_timezone(&rrule::Tz::Local(chrono::Local));
    let active_events: Vec<_> = near_events
        .iter()
        .filter_map(|event| match (event.starts, event.ends) {
            (Some(starts), Some(ends)) if ends > now => Some((starts, ends, event)),
            _ => None,
        })
        .collect();

    // Check if there are any in progress events.
    let ongoing: Vec<_> = active_events
        .iter()
        .filter(|(starts, ends, _)| starts <= &now && ends > &now)
        .collect();

    if ongoing.len() > 0 {
        let current = ongoing
            .iter()
            .map(|(_, ends, event)| {
                format!(
                    "{} ends in {}",
                    event.title.as_deref().unwrap_or("Unknown Event"),
                    utils::human_short_duration(ends.to_utc() - now.to_utc()),
                )
            })
            .collect::<Vec<String>>()
            .join(", ");

        let next = active_events.iter().find(|(starts, _, _)| {
            starts > &&now
                && (!limit_to_today
                    || starts.with_timezone(&chrono::Local).date_naive() == now.date_naive())
        });

        if let Some((starts, _, event)) = next {
            return Ok(format!(
                "{}, {} in {}",
                current,
                event.title.as_deref().unwrap_or("Unknown Event"),
                utils::human_short_duration(starts.to_utc() - now.to_utc()),
            ));
        }

        return Ok(current);
    }

    // If we are here, it means all events are upcoming.
    let upcoming_events: Option<Vec<_>> = active_events.first().and_then(|(upcoming, _, _)| {
        Some(
            // Find a list of all the events that start at the same time as the
            // next event.
            active_events
                .iter()
                .filter(|(starts, _, _)| {
                    upcoming.with_timezone(&chrono::Local) == starts.with_timezone(&chrono::Local)
                })
                .collect(),
        )
    });

    if let Some(events) = upcoming_events
        && events.len() > 0
    {
        let filtered: Vec<_> = if limit_to_today {
            events
                .iter()
                .filter(|(starts, _, _)| {
                    starts.with_timezone(&chrono::Local).date_naive() == now.date_naive()
                })
                .collect()
        } else {
            events.iter().collect()
        };

        if let Some((starts, _, _)) = filtered.first() {
            let names = filtered
                .iter()
                .map(|(_, _, event)| event.title.as_deref().unwrap_or("Unknown Event"))
                .collect::<Vec<&str>>()
                .join(", ");

            return Ok(format!(
                "{} in {}",
                names,
                utils::human_short_duration(starts.to_utc() - now.to_utc()),
            ));
        } else {
            return Ok("No Upcoming Event Today".to_owned());
        }
    } else {
        return Ok("No Upcoming Events".to_owned());
    }
}

// Prints a list of all the events today.
async fn today(
    conn: &zbus::Connection,
    include_calendars: Option<Vec<String>>,
    exclude_calendars: Option<Vec<String>>,
) -> anyhow::Result<String> {
    let today_events = today_events(conn, include_calendars, exclude_calendars).await?;

    if today_events.len() == 0 {
        return Ok("No Events Today".to_owned());
    }

    // Put them in a table.
    let lines = today_events
        .iter()
        .map(|item| {
            let starts = item
                .starts
                .map(|dt| utils::human_short_time(dt))
                .unwrap_or("?".to_owned());

            let ends = item
                .ends
                .map(|dt| utils::human_short_time(dt))
                .unwrap_or("?".to_owned());

            format!(
                "• {} @ {}-{}",
                item.title.as_deref().unwrap_or("Unknown Event"),
                starts,
                ends,
            )
        })
        .collect::<Vec<_>>()
        .join("\n");

    Ok(format!("Today\n{}", lines))
}

// Returns a list of all the events that start today.
async fn today_events(
    conn: &zbus::Connection,
    include_calendars: Option<Vec<String>>,
    exclude_calendars: Option<Vec<String>>,
) -> anyhow::Result<Vec<eds::event::Event>> {
    let near_events = near_events(conn, include_calendars, exclude_calendars).await?;

    let today = chrono::Local::now().date_naive();
    Ok(near_events
        .into_iter()
        .filter(|e| {
            if let Some(starts) = e.starts {
                starts.with_timezone(&chrono::Local).date_naive() == today
            } else {
                false
            }
        })
        .collect())
}

// Returns a list of near events.
async fn near_events(
    conn: &zbus::Connection,
    include_calendars: Option<Vec<String>>,
    exclude_calendars: Option<Vec<String>>,
) -> anyhow::Result<Vec<eds::event::Event>> {
    let mut calendars = fetch_calendars(conn).await?;

    // Apply the calendar inclusion filter if necessary.
    if let Some(include_calendars) = include_calendars {
        calendars = calendars
            .into_iter()
            .filter(|c| match &c.display_name {
                Some(name) => include_calendars.contains(name),
                _ => false,
            })
            .collect();
    }

    if let Some(exclude_calendars) = exclude_calendars {
        calendars.retain(|calendar| {
            calendar
                .display_name
                .as_ref()
                .map(|name| !exclude_calendars.contains(name))
                .unwrap_or(true)
        });
    }

    let mut near_events = Vec::new();
    for calendar in calendars.iter() {
        let mut events = calendar
            .fetch_near_events()
            .await
            .context("Could not fetch today events")?;
        near_events.append(&mut events);
    }

    // Remove all events that are not happening.
    // TODO: Ideally, we should check attendees and remove events that you declined.
    near_events = near_events
        .into_iter()
        .filter(|e| match e.status {
            Some(icalendar::ICalendarStatus::Tentative) => true,
            Some(icalendar::ICalendarStatus::Confirmed) => true,
            Some(icalendar::ICalendarStatus::Completed) => true,
            Some(icalendar::ICalendarStatus::Final) => true,
            Some(icalendar::ICalendarStatus::InProcess) => true,
            _ => true,
        })
        .collect();

    // Sort all events by start time.
    near_events.sort_by(|a, b| a.starts.cmp(&b.starts));

    Ok(near_events)
}

// Return a list of calendars from the connection.
async fn fetch_calendars(conn: &zbus::Connection) -> anyhow::Result<Vec<eds::calendar::Calendar>> {
    let mut calendars = eds::calendar::Calendar::fetch_all(&conn)
        .await
        .context("Could not list all calendars")?;

    // Sort them so you have a stable order.
    calendars.sort_by(|a, b| a.display_name.cmp(&b.display_name));

    Ok(calendars)
}
