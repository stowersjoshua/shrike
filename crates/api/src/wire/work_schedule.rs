use jiff::civil::Date;

use super::WeekDay;
use crate::Id;

open_enum! {
    pub enum ScheduleType {
        /// For everyone without a schedule of their own.
        Default = "Default",
        Custom = "Custom",
    }
}

record! {
    pub struct WorkSchedule {
        id: Id,
    } optional {
        title: String,
        schedule_type: ScheduleType,
        workweek: Vec<WorkWeek>,
        user_ids: Vec<Id>,
    }
}

record! {
    pub struct WorkWeek {
    } optional {
        work_days: Vec<WeekDay>,
        #[serde(deserialize_with = "super::number::whole")]
        capacity_minutes: i64,
    }
}

open_enum! {
    pub enum ScheduleExclusionType {
        PublicHolidays = "PublicHolidays",
        OtherEvent = "OtherEvent",
        AdditionalWorkDays = "AdditionalWorkDays",
    }
}

record! {
    /// Days that differ from a schedule's normal week.
    pub struct ScheduleExclusion {
        id: Id,
    } optional {
        from_date: Date,
        /// Probably included; Wrike does not say so.
        to_date: Date,
        /// True when these days are worked although the schedule says otherwise.
        is_work_days: bool,
        exclusion_type: ScheduleExclusionType,
    }
}

open_enum! {
    pub enum UserExclusionType {
        VacationPto = "VacationPTO",
        Overtime = "Overtime",
        OtherNonWorking = "OtherNonWorking",
    }
}

record! {
    /// Days on which one person deviates from their schedule.
    pub struct UserExclusion {
        id: Id,
    } optional {
        user_id: Id,
        from_date: Date,
        /// Probably included; Wrike does not say so.
        to_date: Date,
        /// True when these days are worked although the schedule says otherwise.
        is_work_days: bool,
        exclusion_type: UserExclusionType,
    }
}
