//! Spaces, people, workflows and fields.

use super::mention_key;
use std::collections::HashMap;

use model::{
    Catalog, Color, Contact, ContactId, Field, FieldId, FieldKind, FieldOption, Folder, FolderId,
    FolderKind, ItemType, ItemTypeId, Status, StatusGroup, StatusId, WorkCalendar, Workflow,
    WorkflowId,
};

use crate::builder::{Builder, permalink};
use crate::known::{fields, folders, item_types, people, statuses};

pub(super) fn build(b: &Builder) -> Catalog {
    let (statuses, workflows) = workflows();
    Catalog {
        spaces: vec![
            folders::FIELD_ROBOTICS,
            folders::PLATFORM,
            folders::OPERATIONS,
            folders::PERSONAL,
        ],
        folders: folders(b),
        contacts: contacts(),
        statuses,
        workflows,
        fields: fields(),
        item_types: item_types(),
        calendar: WorkCalendar {
            // New Year, a company day inside the visible plan, and the Easter weekend.
            holidays: vec![b.day(-17), b.day(46), b.day(67), b.day(70)],
            ..WorkCalendar::default()
        },
        me: Some(people::RAVI),
        synced: vec![
            folders::FIELD_ROBOTICS,
            folders::PLATFORM,
            folders::OPERATIONS,
            folders::PERSONAL,
        ],
    }
}

fn folders(b: &Builder) -> HashMap<FolderId, Folder> {
    use FolderKind::{Folder as Plain, Space};
    use fields as f;
    use folders as id;
    use people as p;
    use statuses as s;

    let project = |status, start, end, owners: &[ContactId]| FolderKind::Project {
        status,
        start: Option::map(start, |day| b.day(day)),
        end: Option::map(end, |day| b.day(day)),
        owners: owners.to_vec(),
    };
    // Id, title, kind, places, workflow, columns.
    type Line =
        (FolderId, &'static str, FolderKind, &'static [FolderId], WorkflowId, &'static [FieldId]);
    let lines: Vec<Line> = vec![
        (id::FIELD_ROBOTICS, "Field Robotics", Space, &[], s::ENGINEERING, &[f::SUBSYSTEM]),
        (id::PLATFORM, "Platform", Space, &[], s::ENGINEERING, &[f::PLATFORMS]),
        (id::OPERATIONS, "Operations", Space, &[], s::OPERATIONS, &[f::BUDGET]),
        (id::PERSONAL, "Personal", Space, &[], s::PERSONAL, &[]),
        (id::PROGRAMS, "Programs", Plain, &[id::FIELD_ROBOTICS], s::ENGINEERING, &[f::SUBSYSTEM]),
        (
            id::HARBOR_DRONE,
            "Harbor Drone",
            project(Some(s::IN_PROGRESS), Some(-14), Some(32), &[p::MARA]),
            &[id::PROGRAMS],
            s::ENGINEERING,
            &[f::SUBSYSTEM],
        ),
        (
            id::ESTUARY_MAPPER,
            "Estuary Mapper",
            project(Some(s::IN_PROGRESS), Some(-49), Some(116), &[p::INES, p::THEO]),
            &[id::PROGRAMS],
            s::ENGINEERING,
            &[
                f::SUBSYSTEM,
                f::TEST_SITE,
                f::BUDGET,
                f::CONFIDENCE,
                f::MASS,
                f::BENCH_TIME,
                f::PERMIT_EXPIRES,
                f::SAFETY_CRITICAL,
                f::PLATFORMS,
                f::REVIEWERS,
                f::RISK_SCORE,
                f::SUPPLIER_REF,
                f::COST_CENTRE,
                f::HOURLY_RATE,
            ],
        ),
        (id::ARCHIVE, "Archive", Plain, &[id::FIELD_ROBOTICS], s::ENGINEERING, &[]),
        (
            id::SENSORS_BACKLOG,
            "Sensors backlog",
            Plain,
            &[id::FIELD_ROBOTICS, id::PLATFORM],
            s::ENGINEERING,
            &[f::SUBSYSTEM],
        ),
        (
            id::TIDEPOOL_ROVER,
            "Tidepool Rover",
            project(Some(s::HIDDEN_SHIPPED), Some(-300), Some(-95), &[p::FORMER]),
            &[id::ARCHIVE],
            s::ENGINEERING,
            &[f::SUBSYSTEM],
        ),
        (id::EMPTY, "Autumn surveys", Plain, &[id::ARCHIVE], s::ENGINEERING, &[]),
        (
            id::TELEMETRY,
            "Telemetry pipeline",
            project(Some(s::IN_PROGRESS), None, None, &[p::RAVI]),
            &[id::PLATFORM],
            s::ENGINEERING,
            &[f::PLATFORMS],
        ),
        (
            id::SHARED_TOOLING,
            "Shared tooling",
            Plain,
            &[id::PLATFORM, id::RELEASE_ENGINEERING],
            s::ENGINEERING,
            &[f::PLATFORMS],
        ),
        (
            id::RELEASE_ENGINEERING,
            "Release engineering",
            Plain,
            &[id::SHARED_TOOLING],
            s::ENGINEERING,
            &[],
        ),
        (
            id::Q1_HIRING,
            "Q1 Hiring",
            project(Some(s::UNDER_WAY), Some(-14), Some(75), &[p::NOOR]),
            &[id::OPERATIONS],
            s::HIRING,
            &[],
        ),
        (
            id::WORKSHOP_MOVE,
            "Workshop move",
            // Starts, but nobody has said when it ends.
            project(None, Some(-7), None, &[]),
            &[id::OPERATIONS],
            s::OPERATIONS,
            &[f::BUDGET, f::SUPPLIER_REF],
        ),
        (
            id::LONG_TITLE,
            "Insurance, permits, harbour authority correspondence and everything else that needs a signature",
            Plain,
            &[id::OPERATIONS],
            s::OPERATIONS,
            &[f::PERMIT_EXPIRES],
        ),
        (id::SITE_DAYS, "Site days 🌊", Plain, &[id::OPERATIONS], s::OPERATIONS, &[]),
        (id::ERRANDS, "Errands", Plain, &[id::PERSONAL], s::PERSONAL, &[]),
    ];

    let mut children: HashMap<FolderId, Vec<FolderId>> = HashMap::new();
    for (id, _, _, parents, _, _) in &lines {
        for parent in *parents {
            children.entry(*parent).or_default().push(*id);
        }
    }
    let folder = |(id, title, kind, parents, workflow, columns): Line| {
        let folder = Folder {
            id,
            title: title.to_owned(),
            kind,
            parents: parents.to_vec(),
            children: children.get(&id).cloned().unwrap_or_default(),
            workflow: Some(workflow),
            columns: columns.to_vec(),
            permalink: Some(permalink(9000 + id.0)),
        };
        (id, folder)
    };
    lines.into_iter().map(folder).collect()
}

fn contacts() -> HashMap<ContactId, Contact> {
    use people as p;
    // Thirty people with ids 1 to 30, all invented.
    const PEOPLE: [(&str, &str); 30] = [
        ("Mara Okafor", "MO"),
        ("Theo Brandt", "TB"),
        ("Ines Sato", "IS"),
        ("Ravi Venn", "RV"),
        ("Odalys Fenn", "OF"),
        ("Bram Quist", "BQ"),
        ("Yuna Halloran", "YH"),
        ("Pell Adeyinka", "PA"),
        ("Noor Castellane", "NC"),
        ("Wilhelmina-Josephine van der Oosterlaken-Montgomery", "WO"),
        ("ليلى المرساوي", "لم"),
        ("林小舟", "林"),
        ("Zephyrine", "Z"),
        ("Lotte Weir", "LW"),
        ("Cosmo Janda", "CJ"),
        ("Tamsin Groth", "TG"),
        ("Idris Malvern", "IM"),
        ("Åse Fjordholm", "ÅF"),
        ("Dario Pellucci", "DP"),
        ("Hanne Overbeck", "HO"),
        ("Kofi Trelawny", "KT"),
        ("Saoirse Dunmore", "SD"),
        ("Milo Varga-Reyes", "MV"),
        ("Priya Lindgren", "PL"),
        ("Jonas Achterberg", "JA"),
        ("Efua Winterbourne", "EW"),
        ("Rafael Osei", "RO"),
        ("Greta Nakamura", "GN"),
        ("Tobiah Lune", "TL"),
        ("Çağla Örs", "ÇÖ"),
    ];
    let person = |(id, (name, initials)): (i64, &(&str, &str))| Contact {
        id: ContactId(id),
        name: (*name).to_owned(),
        initials: (*initials).to_owned(),
        mention_key: mention_key(ContactId(id)),
        is_group: false,
        active: true,
    };
    let group = |id, name: &str, initials: &str| Contact {
        id,
        name: name.to_owned(),
        initials: initials.to_owned(),
        mention_key: mention_key(id),
        is_group: true,
        active: true,
    };
    let former = Contact {
        id: p::FORMER,
        name: "Gideon Sparrow".to_owned(),
        initials: "GS".to_owned(),
        mention_key: mention_key(p::FORMER),
        is_group: false,
        active: false,
    };
    (1..)
        .zip(&PEOPLE)
        .map(person)
        .chain([
            former,
            group(p::CREW_GROUP, "Boat crew", "BC"),
            group(p::PILOTS_GROUP, "Drone pilots", "DP"),
        ])
        .map(|contact| (contact.id, contact))
        .collect()
}

fn workflows() -> (HashMap<StatusId, Status>, HashMap<WorkflowId, Workflow>) {
    use StatusGroup::{Active, Cancelled, Completed, Deferred};
    use statuses as s;
    type Line = (StatusId, &'static str, StatusGroup, u32, bool);
    let all: [(WorkflowId, &str, &[Line]); 4] = [
        (
            s::ENGINEERING,
            "Engineering",
            &[
                (s::HIDDEN_TRIAGE, "Triage (old)", Active, 0x986a44, true),
                (s::BACKLOG, "Backlog", Active, 0x9a9996, false),
                (s::READY, "Ready", Active, 0x62a0ea, false),
                (s::IN_PROGRESS, "In Progress", Active, 0x2ec27e, false),
                (s::IN_REVIEW, "In Review", Active, 0xc061cb, false),
                (s::BLOCKED, "Blocked", Active, 0xe01b24, false),
                (s::DONE, "Done", Completed, 0x5e5c64, false),
                (s::HIDDEN_SHIPPED, "Shipped (old)", Completed, 0x26a269, true),
                (s::ON_HOLD, "On Hold", Deferred, 0xe5a50a, false),
                (s::CANCELLED, "Cancelled", Cancelled, 0x3d3846, false),
            ],
        ),
        (
            s::OPERATIONS,
            "Operations",
            &[
                (s::REQUESTED, "Requested", Active, 0x99c1f1, false),
                (s::SCHEDULED, "Scheduled", Active, 0x3584e4, false),
                (s::UNDER_WAY, "Under Way", Active, 0x33d17a, false),
                (s::WAITING, "Waiting on Somebody Outside the Company", Active, 0xff7800, false),
                (s::CLOSED, "Closed", Completed, 0x5e5c64, false),
                (s::DROPPED, "Dropped", Cancelled, 0x77767b, false),
            ],
        ),
        (
            s::HIRING,
            "Hiring",
            &[
                (s::SOURCING, "Sourcing", Active, 0x9a9996, false),
                (s::PHONE_CALL, "Phone Call", Active, 0x62a0ea, false),
                (s::ON_SITE, "On Site", Active, 0xc061cb, false),
                // Nearly white and nearly black must both stay visible in either style.
                (s::OFFER, "Offer", Active, 0xfdfdf6, false),
                (s::HIRED, "Hired", Completed, 0x2ec27e, false),
                (s::DECLINED, "Declined", Cancelled, 0x0a0a0c, false),
            ],
        ),
        (
            s::PERSONAL,
            "Personal",
            &[
                (s::TO_DO, "To Do", Active, 0x62a0ea, false),
                (s::FINISHED, "Finished", Completed, 0x5e5c64, false),
            ],
        ),
    ];
    let mut statuses = HashMap::new();
    let mut workflows = HashMap::new();
    for (workflow, name, lines) in all {
        let order = lines.iter().map(|line| line.0).collect();
        workflows
            .insert(workflow, Workflow { id: workflow, name: name.to_owned(), statuses: order });
        for &(id, name, group, color, hidden) in lines {
            let status =
                Status { id, workflow, name: name.to_owned(), group, color: Color(color), hidden };
            statuses.insert(id, status);
        }
    }
    (statuses, workflows)
}

fn fields() -> HashMap<FieldId, Field> {
    use fields as f;
    let options = |values: &[(&str, Option<u32>)]| -> Vec<FieldOption> {
        let option = |(value, color): &(&str, Option<u32>)| FieldOption {
            value: (*value).to_owned(),
            color: color.map(Color),
        };
        values.iter().map(option).collect()
    };
    let subsystems = options(&[
        ("Hull", Some(0x99c1f1)),
        ("Sensors", Some(0xdc8add)),
        ("Console", Some(0x8ff0a4)),
        ("Propulsion", Some(0xffbe6f)),
        ("Power", None),
    ]);
    let sites = options(&[
        ("Test tank", Some(0x99c1f1)),
        ("Inner harbour", Some(0x8ff0a4)),
        ("River mouth", Some(0xffbe6f)),
        ("Open water", Some(0xf66151)),
    ]);
    let platforms = options(&[
        ("Harbor Drone", Some(0x99c1f1)),
        ("Estuary Mapper", Some(0x8ff0a4)),
        ("Tidepool Rover", Some(0xcdab8f)),
        ("Shore station", None),
        ("Bench rig", None),
    ]);
    let lines = [
        (
            f::SUBSYSTEM,
            "Subsystem",
            FieldKind::Dropdown { options: subsystems, allow_other: false },
            false,
        ),
        (f::SUPPLIER_REF, "Supplier reference", FieldKind::Text, false),
        (f::MASS, "Mass, g", FieldKind::Number { decimals: 0, thousands: true }, false),
        (f::CONFIDENCE, "Confidence", FieldKind::Percentage { decimals: 0 }, false),
        (f::BUDGET, "Budget", FieldKind::Currency { code: "EUR".to_owned(), decimals: 2 }, false),
        (f::PERMIT_EXPIRES, "Permit expires", FieldKind::Date, false),
        (f::BENCH_TIME, "Bench time", FieldKind::Duration, false),
        (f::SAFETY_CRITICAL, "Safety critical", FieldKind::Checkbox, false),
        (
            f::TEST_SITE,
            "Test site",
            FieldKind::Dropdown { options: sites, allow_other: true },
            false,
        ),
        (f::PLATFORMS, "Platforms", FieldKind::MultiSelect { options: platforms }, false),
        (f::REVIEWERS, "Reviewers", FieldKind::Contacts, false),
        (f::RISK_SCORE, "Risk score", FieldKind::Other, true),
        (f::COST_CENTRE, "Cost centre", FieldKind::Text, true),
        (
            f::HOURLY_RATE,
            "Hourly rate",
            FieldKind::Currency { code: "JPY".to_owned(), decimals: 0 },
            false,
        ),
    ];
    lines
        .into_iter()
        .map(|(id, title, kind, read_only)| {
            (id, Field { id, title: title.to_owned(), kind, read_only })
        })
        .collect()
}

fn item_types() -> HashMap<ItemTypeId, ItemType> {
    use item_types as t;
    [
        (t::TEST_RUN, "Test run", false),
        (t::PURCHASE, "Purchase", false),
        (t::CANDIDATE, "Candidate", false),
        (t::PROGRAM, "Program", true),
    ]
    .into_iter()
    .map(|(id, title, for_projects)| (id, ItemType { id, title: title.to_owned(), for_projects }))
    .collect()
}
