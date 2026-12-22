//! What it means to put a card into another column or lane.

use model::query::Key;
use model::{
    Catalog, ContactId, Edit, Field, FieldId, FieldKind, FieldValue, Property, StatusId, Task,
    WorkflowId,
};
use ui_kit::Draft;

/// The edits that give `task` the value `to`, or the reason why that is not possible, for people.
///
/// `from` is the column the card is taken from. It matters for a task with several assignees or
/// options, which has a card in each of their columns: only the one that is moved is replaced.
/// `workflow` is the one the board shows.
pub fn change(
    task: &Task,
    property: Property,
    from: &Key,
    to: &Key,
    workflow: Option<WorkflowId>,
    catalog: &Catalog,
) -> Result<Vec<Edit>, String> {
    if from == to {
        return Ok(Vec::new());
    }
    match (property, to) {
        (Property::Status, Key::Status(id)) => {
            if task.status == *id {
                return Ok(Vec::new());
            }
            let own = catalog.statuses.get(&task.status).map(|status| status.workflow);
            accepts_status(*id, own, workflow, catalog)?;
            Ok(vec![Edit::SetStatus(task.id, *id)])
        }
        (Property::Importance, Key::Importance(level)) => {
            Ok(vec![Edit::SetImportance(task.id, *level)])
        }
        (Property::Assignees, Key::Person(_) | Key::Empty) => assign(task, from, to, catalog),
        (Property::Field(id), _) => set_field(task, id, from, to, catalog),
        _ => Err("Cards cannot be moved between these columns. Group by status, assignee, \
                  importance or a dropdown field to move them."
            .to_owned()),
    }
}

/// What a new task in this column starts with. `None` if it cannot be made there directly.
pub fn draft(
    property: Property,
    key: &Key,
    workflow: Option<WorkflowId>,
    catalog: &Catalog,
) -> Option<Draft> {
    match (property, key) {
        (Property::Status, Key::Status(id)) => {
            accepts_status(*id, None, workflow, catalog).ok()?;
            Some(Draft { status: Some(*id), ..Draft::default() })
        }
        (Property::Assignees, Key::Person(id)) => {
            accepts_person(*id, catalog).ok()?;
            Some(Draft { assignees: vec![*id], ..Draft::default() })
        }
        // A new task has no value and normal importance, so it lands here by itself.
        (Property::Assignees | Property::Field(_), Key::Empty)
        | (Property::Importance, Key::Importance(model::Importance::Normal)) => {
            Some(Draft::default())
        }
        // A draft cannot carry other values yet.
        _ => None,
    }
}

/// Wrike's API does not say which steps a workflow allows, so all of them are tried and a refusal
/// is shown later. A status of an unrelated workflow is not a step at all.
fn accepts_status(
    id: StatusId,
    own: Option<WorkflowId>,
    shown: Option<WorkflowId>,
    catalog: &Catalog,
) -> Result<(), String> {
    let Some(status) = catalog.statuses.get(&id) else {
        return Err("You cannot see the workflow of this status, so it cannot be chosen.".into());
    };
    if status.hidden {
        return Err(format!("“{}” is no longer in use.", status.name));
    }
    if Some(status.workflow) != own && Some(status.workflow) != shown {
        let name = catalog.workflows.get(&status.workflow).map(|w| w.name.as_str());
        return Err(match name {
            Some(name) => format!("Only for tasks of the workflow “{name}”."),
            None => "Only for tasks of another workflow.".to_owned(),
        });
    }
    Ok(())
}

fn accepts_person(id: ContactId, catalog: &Catalog) -> Result<(), String> {
    match catalog.contacts.get(&id) {
        None => Err("This person is not known here, so nothing can be assigned to them.".into()),
        Some(person) if !person.active => {
            Err(format!("{} has left. Tasks cannot be assigned to them.", person.name))
        }
        Some(_) => Ok(()),
    }
}

fn assign(task: &Task, from: &Key, to: &Key, catalog: &Catalog) -> Result<Vec<Edit>, String> {
    let Key::Person(to) = to else {
        // "Nobody" is true only when all are gone.
        return Ok(task.assignees.iter().map(|id| Edit::RemoveAssignee(task.id, *id)).collect());
    };
    accepts_person(*to, catalog)?;
    let mut edits = Vec::new();
    if !task.assignees.contains(to) {
        edits.push(Edit::AddAssignee(task.id, *to));
    }
    if let Key::Person(from) = from
        && task.assignees.contains(from)
    {
        edits.push(Edit::RemoveAssignee(task.id, *from));
    }
    Ok(edits)
}

fn set_field(
    task: &Task,
    id: FieldId,
    from: &Key,
    to: &Key,
    catalog: &Catalog,
) -> Result<Vec<Edit>, String> {
    let Some(field) = catalog.fields.get(&id) else {
        return Err("This field is not known here, so it cannot be changed.".into());
    };
    if field.read_only {
        return Err(format!("“{}” can only be changed in Wrike.", field.title));
    }
    let old = task.fields.get(&id);
    if matches!(old, Some(FieldValue::Raw(_))) {
        return Err(format!(
            "“{}” holds a value that is not understood here. Change it in Wrike.",
            field.title
        ));
    }
    let new = match (&field.kind, to) {
        (_, Key::Empty) => None,
        (FieldKind::Dropdown { options, allow_other }, Key::Text(text)) => {
            if !allow_other {
                is_option(field, options.iter().any(|option| option.value == *text), text)?;
            }
            Some(FieldValue::Choice(text.clone()))
        }
        (FieldKind::MultiSelect { options }, Key::Text(text)) => {
            is_option(field, options.iter().any(|option| option.value == *text), text)?;
            let mut choices = match old {
                Some(FieldValue::Choices(choices)) => choices.clone(),
                _ => Vec::new(),
            };
            choices.retain(|choice| Key::Text(choice.trim().to_owned()) != *from);
            if !choices.contains(text) {
                choices.push(text.clone());
            }
            Some(FieldValue::Choices(choices))
        }
        (FieldKind::Checkbox, Key::Checkbox(on)) => Some(FieldValue::Checkbox(*on)),
        (FieldKind::Contacts, Key::Person(person)) => {
            accepts_person(*person, catalog)?;
            let mut people = match old {
                Some(FieldValue::Contacts(people)) => people.clone(),
                _ => Vec::new(),
            };
            people.retain(|other| Key::Person(*other) != *from);
            if !people.contains(person) {
                people.push(*person);
            }
            Some(FieldValue::Contacts(people))
        }
        _ => {
            return Err(format!(
                "Cards cannot be moved between values of “{}”. Open the task to change it.",
                field.title
            ));
        }
    };
    if old == new.as_ref() {
        return Ok(Vec::new());
    }
    Ok(vec![Edit::SetField(task.id, id, new)])
}

fn is_option(field: &Field, known: bool, text: &str) -> Result<(), String> {
    if known {
        Ok(())
    } else {
        Err(format!("“{text}” is no longer an option of “{}”.", field.title))
    }
}

/// Whether this can be offered as columns or lanes: its values are few and can be set by a drop.
pub fn suits_columns(kind: &FieldKind) -> bool {
    matches!(kind, FieldKind::Dropdown { .. } | FieldKind::MultiSelect { .. })
}

#[cfg(test)]
mod tests {
    use demo::known::{fields, people, statuses, tasks};
    use demo::{Clock, DataSet};
    use model::Importance;

    use super::*;

    struct World(DataSet);

    impl World {
        fn new() -> Self {
            Self(DataSet::new(&Clock::fixed()))
        }

        fn task(&self, id: model::TaskId) -> Task {
            self.0.record(id).map(|record| record.task.clone()).expect("a known task")
        }

        fn change(
            &self,
            task: &Task,
            by: Property,
            from: Key,
            to: Key,
        ) -> Result<Vec<Edit>, String> {
            change(task, by, &from, &to, Some(statuses::ENGINEERING), &self.0.catalog)
        }
    }

    #[test]
    fn a_status_of_the_board_is_set_and_an_unrelated_one_refused() {
        let world = World::new();
        let task = world.task(tasks::SHORELINE_DRIFT);
        let from = Key::Status(task.status);
        let to = |status| world.change(&task, Property::Status, from.clone(), Key::Status(status));
        assert_eq!(to(statuses::DONE), Ok(vec![Edit::SetStatus(task.id, statuses::DONE)]));
        assert_eq!(to(task.status), Ok(Vec::new()));
        for refused in [statuses::REQUESTED, statuses::HIDDEN_TRIAGE, statuses::UNKNOWN] {
            assert!(to(refused).is_err(), "{refused:?}");
        }
        // A task that strayed can come back, and can move on in its own workflow.
        let mut stray = task.clone();
        stray.status = statuses::REQUESTED;
        for status in [statuses::BACKLOG, statuses::UNDER_WAY] {
            let from = Key::Status(stray.status);
            assert!(world.change(&stray, Property::Status, from, Key::Status(status)).is_ok());
        }
    }

    #[test]
    fn moving_between_people_replaces_only_that_person() {
        let world = World::new();
        let mut task = world.task(tasks::SHORELINE_DRIFT);
        task.assignees = vec![people::RAVI, people::INES];
        let id = task.id;
        let by = Property::Assignees;
        assert_eq!(
            world.change(&task, by, Key::Person(people::RAVI), Key::Person(people::MARA)),
            Ok(vec![Edit::AddAssignee(id, people::MARA), Edit::RemoveAssignee(id, people::RAVI)])
        );
        assert_eq!(
            world.change(&task, by, Key::Person(people::RAVI), Key::Person(people::INES)),
            Ok(vec![Edit::RemoveAssignee(id, people::RAVI)])
        );
        assert_eq!(
            world.change(&task, by, Key::Person(people::RAVI), Key::Empty).map(|e| e.len()),
            Ok(2)
        );
        let former = world.change(&task, by, Key::Empty, Key::Person(people::FORMER));
        assert!(former.is_err_and(|reason| reason.contains("has left")));
    }

    #[test]
    fn fields_take_their_options_and_nothing_else() {
        let world = World::new();
        let task = world.task(tasks::SHORELINE_DRIFT);
        let by = Property::Field(fields::SUBSYSTEM);
        let (from, text) = (Key::Text("Sensors".into()), |t: &str| Key::Text(t.into()));
        let set = |value| Ok(vec![Edit::SetField(task.id, fields::SUBSYSTEM, value)]);
        assert_eq!(
            world.change(&task, by, from.clone(), text("Hull")),
            set(Some(FieldValue::Choice("Hull".into())))
        );
        assert_eq!(world.change(&task, by, from.clone(), Key::Empty), set(None));
        assert!(world.change(&task, by, from, text("Kitchen")).is_err());
        let risk = Property::Field(fields::RISK_SCORE);
        assert!(world.change(&task, risk, Key::Empty, text("3")).is_err());
    }

    #[test]
    fn a_new_task_gets_the_value_of_its_column() {
        let world = World::new();
        let draft = |by, key: Key| draft(by, &key, Some(statuses::ENGINEERING), &world.0.catalog);
        let ready = draft(Property::Status, Key::Status(statuses::READY));
        assert_eq!(ready.and_then(|d| d.status), Some(statuses::READY));
        let mara = draft(Property::Assignees, Key::Person(people::MARA));
        assert_eq!(mara.map(|d| d.assignees), Some(vec![people::MARA]));
        assert_eq!(draft(Property::Status, Key::Status(statuses::REQUESTED)), None);
        assert_eq!(draft(Property::Importance, Key::Importance(Importance::High)), None);
        assert!(draft(Property::Importance, Key::Importance(Importance::Normal)).is_some());
    }
}
