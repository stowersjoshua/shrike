//! Wrike's three kinds of time, and the ranges used in filters.
//!
//! Instants are UTC (`2026-02-01T09:12:44Z`). Task dates are wall-clock values without a zone and
//! must never be converted between zones. Project and time entry dates are plain days.

use std::fmt;
use std::str::FromStr;

use jiff::civil::{Date, DateTime};
use jiff::{RoundMode, Timestamp, TimestampRound, Unit};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

/// A wall-clock value whose time may be left out. For a task start or due date without a time,
/// Wrike fills in the time itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DateOrTime {
    Date(Date),
    Time(DateTime),
}

impl DateOrTime {
    pub fn date(self) -> Date {
        match self {
            Self::Date(date) => date,
            Self::Time(time) => time.date(),
        }
    }
}

impl From<Date> for DateOrTime {
    fn from(date: Date) -> Self {
        Self::Date(date)
    }
}

impl From<DateTime> for DateOrTime {
    fn from(time: DateTime) -> Self {
        Self::Time(time)
    }
}

impl fmt::Display for DateOrTime {
    /// Always whole seconds, the only precision Wrike documents.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Date(date) => write!(f, "{date}"),
            Self::Time(time) => write!(f, "{}", time.strftime("%Y-%m-%dT%H:%M:%S")),
        }
    }
}

impl FromStr for DateOrTime {
    type Err = jiff::Error;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        if text.contains('T') { text.parse().map(Self::Time) } else { text.parse().map(Self::Date) }
    }
}

impl Serialize for DateOrTime {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for DateOrTime {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?.parse().map_err(de::Error::custom)
    }
}

/// `start` is included, `end` is not. Wrike stores whole seconds, so fractions are widened to the
/// next second on either side and never hide a match.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct InstantRange {
    #[serde(default, skip_serializing_if = "Option::is_none", serialize_with = "round_down")]
    pub start: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none", serialize_with = "round_up")]
    pub end: Option<Timestamp>,
}

impl InstantRange {
    pub fn since(start: Timestamp) -> Self {
        Self { start: Some(start), end: None }
    }

    pub fn between(start: Timestamp, end: Timestamp) -> Self {
        Self { start: Some(start), end: Some(end) }
    }
}

/// Whole days. Use either `equal` or the two ends.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DateRange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<Date>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<Date>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equal: Option<Date>,
}

/// Wall-clock values. Use either `equal` or the two ends.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct LocalRange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<DateOrTime>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<DateOrTime>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equal: Option<DateOrTime>,
}

fn round_down<S: Serializer>(at: &Option<Timestamp>, serializer: S) -> Result<S::Ok, S::Error> {
    whole_seconds(*at, RoundMode::Floor, serializer)
}

fn round_up<S: Serializer>(at: &Option<Timestamp>, serializer: S) -> Result<S::Ok, S::Error> {
    whole_seconds(*at, RoundMode::Ceil, serializer)
}

fn whole_seconds<S: Serializer>(
    at: Option<Timestamp>,
    mode: RoundMode,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let Some(at) = at else { return serializer.serialize_none() };
    let options = TimestampRound::new().smallest(Unit::Second).mode(mode);
    serializer.collect_str(&at.round(options).map_err(serde::ser::Error::custom)?)
}
