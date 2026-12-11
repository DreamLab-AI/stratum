//! IANA time zones for calendar schedules (Step 4f, slice 4).
//!
//! The zone database is **bundled** (the `jiff-tzdb` crate, compiled into
//! the binary): a container without `/usr/share/zoneinfo` evaluates the same
//! schedule as the host, and a node and its client agree because they carry
//! the same data. The system database is never read.
//!
//! A schedule's fields are read as the wall clock of the zone. Two things
//! about wall clocks need a rule, and the rule is fixed here:
//!
//! * **A time that does not exist** (the hour skipped when clocks go
//!   forward) runs **once, at the instant the clocks change**. Every
//!   occurrence in the skipped hour collapses into that one instant.
//! * **A time that happens twice** (the hour repeated when clocks go back)
//!   runs **once, at its earlier instant**; the second pass has no
//!   occurrence.
//!
//! Under these rules the instant of a local time never decreases as the
//! local time increases, which is what lets the search in
//! [`CalendarSchedule`](crate::CalendarSchedule) find the first occurrence
//! after an instant by walking local times upwards.

use jiff::tz::{AmbiguousOffset, TimeZone};
use jiff::Timestamp;

/// The longest zone name accepted, in bytes.
pub(crate) const MAX_ZONE_NAME_BYTES: usize = 64;

/// The end of the span in which a schedule's smallest gap is checked across
/// clock changes: 2100-01-01T00:00:00Z. The span begins at the instant the
/// check is made.
///
/// Beyond the last explicit transition the database repeats a rule whose
/// dates depend only on the weekday the year starts on and on leap years,
/// and every such year type occurs well before 2100, so a later year cannot
/// bring two occurrences closer than one inside the span.
pub(crate) const GAP_SCAN_UNTIL: i64 = 4_102_444_800;

/// A time zone: UTC, or a named zone of the bundled database.
#[derive(Clone)]
pub(crate) struct Zone {
    name: String,
    /// `None` for UTC, which needs no database and no search beyond the
    /// fields themselves.
    tz: Option<TimeZone>,
}

impl Zone {
    /// UTC.
    pub(crate) fn utc() -> Self {
        Self {
            name: crate::calendar::CALENDAR_TZ_UTC.to_owned(),
            tz: None,
        }
    }

    /// Looks `name` up in the bundled database. Only the canonical spelling
    /// of a name the database lists is accepted: no other case, and no name
    /// the database does not hold (the bundled database has no `posix/` or
    /// `right/` directories, which the name check then refuses).
    pub(crate) fn parse(name: &str) -> Option<Self> {
        if name == crate::calendar::CALENDAR_TZ_UTC {
            return Some(Self::utc());
        }
        if name.is_empty()
            || name.len() > MAX_ZONE_NAME_BYTES
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'+' | b'-'))
        {
            return None;
        }
        let tz = TimeZone::get(name).ok()?;
        (tz.iana_name() == Some(name)).then(|| Self {
            name: name.to_owned(),
            tz: Some(tz),
        })
    }

    /// The zone's name as stored and shown.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// Whether this is UTC.
    pub(crate) fn is_utc(&self) -> bool {
        self.tz.is_none()
    }

    fn offset_secs(tz: &TimeZone, utc: i64) -> Option<i64> {
        let stamp = Timestamp::from_second(utc).ok()?;
        Some(i64::from(tz.to_offset(stamp).seconds()))
    }

    /// The wall clock of the zone at the instant `utc`, as seconds since
    /// 1970-01-01T00:00 on that clock. Negative before the epoch's own
    /// local midnight.
    pub(crate) fn local_of(&self, utc: i64) -> Option<i64> {
        match &self.tz {
            None => Some(utc),
            Some(tz) => Self::offset_secs(tz, utc)?.checked_add(utc),
        }
    }

    /// The instant a local reading (seconds on the wall clock) occurs at,
    /// under the rules in the module documentation.
    pub(crate) fn utc_of(&self, local: i64) -> Option<i64> {
        let Some(tz) = &self.tz else {
            return Some(local);
        };
        let wall = Timestamp::from_second(local).ok()?;
        let datetime = TimeZone::UTC.to_datetime(wall);
        match tz.to_ambiguous_timestamp(datetime).offset() {
            AmbiguousOffset::Unambiguous { offset } => {
                local.checked_sub(i64::from(offset.seconds()))
            }
            // The earlier of the two instants.
            AmbiguousOffset::Fold { before, .. } => local.checked_sub(i64::from(before.seconds())),
            AmbiguousOffset::Gap { before, .. } => {
                // Read with the offset in force before the change, the time
                // lies at or after the change and less than one jump past it;
                // the change itself is the last transition before that.
                let shifted = local.checked_sub(i64::from(before.seconds()))?;
                let after = Timestamp::from_second(shifted.checked_add(1)?).ok()?;
                match tz.preceding(after).next() {
                    Some(transition) => Some(transition.timestamp().as_second()),
                    None => Some(shifted),
                }
            }
        }
    }

    /// An upper bound for the local readings that can map to an instant at
    /// or before `utc`: the local clock now, and the clock as it stood at the
    /// end of the last two periods, which a clock set back repeats.
    pub(crate) fn local_ceiling(&self, utc: i64) -> Option<i64> {
        let Some(tz) = &self.tz else {
            return Some(utc);
        };
        let mut ceiling = self.local_of(utc)?;
        let stamp = Timestamp::from_second(utc.checked_add(1)?).ok()?;
        for transition in tz.preceding(stamp).take(2) {
            let at = transition.timestamp().as_second();
            let before = Self::offset_secs(tz, at.checked_sub(1)?)?;
            ceiling = ceiling.max(at.checked_add(before)?);
        }
        Some(ceiling)
    }

    /// The instants of this zone's clock changes in `from..until`, oldest
    /// first. Empty for UTC and for a zone that never changes in the span.
    pub(crate) fn changes_between(&self, from: i64, until: i64) -> Vec<i64> {
        let Some(tz) = &self.tz else {
            return Vec::new();
        };
        let Some(before) = from.checked_sub(1) else {
            return Vec::new();
        };
        let Ok(start) = Timestamp::from_second(before) else {
            return Vec::new();
        };
        tz.following(start)
            .map(|transition| transition.timestamp().as_second())
            .take_while(|at| *at < until)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_canonical_spelling_of_a_listed_name_is_accepted() {
        assert!(Zone::parse("UTC").is_some_and(|z| z.is_utc()));
        let london = Zone::parse("Europe/London").expect("listed");
        assert_eq!(london.name(), "Europe/London");
        for refused in [
            "",
            "europe/london",
            "EUROPE/LONDON",
            "Europe/Nowhere",
            "posix/Europe/London",
            "right/Europe/London",
            "../etc/passwd",
            "Europe/London ",
            "localtime",
            "UTC+1",
            "Europe/Lond\u{f6}n",
        ] {
            assert!(Zone::parse(refused).is_none(), "{refused:?}");
        }
        assert!(Zone::parse(&"A".repeat(65)).is_none());
    }

    #[test]
    fn a_time_in_the_skipped_hour_runs_at_the_change_and_a_repeated_one_at_the_earlier_instant() {
        let new_york = Zone::parse("America/New_York").expect("listed");
        // 2026-03-08: 02:00 EST becomes 03:00 EDT at 07:00Z.
        let change = 1_772_953_200;
        let local = |h: i64, m: i64| 1_772_928_000 + h * 3600 + m * 60; // 2026-03-08T00:00 wall
        assert_eq!(new_york.utc_of(local(1, 59)), Some(change - 60));
        assert_eq!(new_york.utc_of(local(2, 0)), Some(change));
        assert_eq!(new_york.utc_of(local(2, 30)), Some(change));
        assert_eq!(new_york.utc_of(local(3, 0)), Some(change));
        assert_eq!(new_york.utc_of(local(3, 1)), Some(change + 60));
        // 2026-11-01: 02:00 EDT becomes 01:00 EST at 06:00Z; 01:30 is twice.
        let back = 1_793_512_800;
        let wall = |h: i64, m: i64| 1_793_491_200 + h * 3600 + m * 60; // 2026-11-01T00:00 wall
        assert_eq!(
            new_york.utc_of(wall(1, 30)),
            Some(back - 1800),
            "the earlier"
        );
        assert_eq!(new_york.utc_of(wall(2, 0)), Some(back + 3600));
    }

    #[test]
    fn the_changes_of_a_zone_are_listed_and_utc_has_none() {
        assert_eq!(
            Zone::utc().changes_between(0, GAP_SCAN_UNTIL),
            Vec::<i64>::new()
        );
        let london = Zone::parse("Europe/London").expect("listed");
        // 2000 to 2099: about two changes a year.
        let changes = london.changes_between(946_684_800, GAP_SCAN_UNTIL);
        assert!(
            changes.len() >= 190 && changes.len() <= 200,
            "{}",
            changes.len()
        );
        assert!(changes.windows(2).all(|pair| pair[0] < pair[1]));
        // The start is inclusive: a change at `from` is listed.
        let first = changes[0];
        assert_eq!(london.changes_between(first, GAP_SCAN_UNTIL)[0], first);
        assert_ne!(london.changes_between(first + 1, GAP_SCAN_UNTIL)[0], first);
    }
}
