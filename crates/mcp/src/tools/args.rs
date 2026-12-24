//! Reads what an agent gives a tool. Whatever is wrong is said in a way that helps it to try again.

use std::collections::{HashMap, HashSet};

use model::search::{Candidate, rank};
use serde_json::{Map, Value};

use super::Said;

/// The arguments of a tool, or an object among them. Each is taken out, so that what nobody
/// asked for is left over.
#[derive(Debug)]
pub(super) struct Args {
    /// Where this is, such as `tasks[2]`, for messages.
    at: String,
    values: Map<String, Value>,
}

impl Args {
    pub fn new(values: Map<String, Value>) -> Self {
        Self { at: String::new(), values }
    }

    /// Refuses texts with a NUL character, before anything else is read. Widgets end a text there,
    /// so the user would not see the rest of it.
    pub fn check(values: &Map<String, Value>) -> Said<()> {
        let is_plain = |text: &str| !text.contains('\0');
        let mut open: Vec<&Value> = values.values().collect();
        let mut names: Vec<&String> = values.keys().collect();
        while let Some(value) = open.pop() {
            let is_good = match value {
                Value::String(text) => is_plain(text),
                Value::Array(list) => {
                    open.extend(list);
                    true
                }
                Value::Object(map) => {
                    open.extend(map.values());
                    names.extend(map.keys());
                    true
                }
                _ => true,
            };
            if !is_good || !names.drain(..).all(|name| is_plain(name)) {
                return Err("A text has a NUL character in it. Leave it out.".to_owned());
            }
        }
        Ok(())
    }

    fn name(&self, key: &str) -> String {
        if self.at.is_empty() { key.to_owned() } else { format!("{}.{key}", self.at) }
    }

    /// Nothing and null are the same.
    pub fn take(&mut self, key: &str) -> Option<Value> {
        self.values.remove(key).filter(|value| !value.is_null())
    }

    fn typed<T>(
        &mut self,
        key: &str,
        what: &str,
        read: impl FnOnce(&Value) -> Option<T>,
    ) -> Said<Option<T>> {
        let Some(value) = self.take(key) else { return Ok(None) };
        read(&value).map(Some).ok_or_else(|| format!("{} has to be {what}.", self.name(key)))
    }

    fn needed<T>(&self, key: &str, value: Option<T>) -> Said<T> {
        value.ok_or_else(|| format!("{} is missing.", self.name(key)))
    }

    pub fn text(&mut self, key: &str) -> Said<Option<String>> {
        self.typed(key, "text", |value| value.as_str().map(str::to_owned))
    }

    pub fn needed_text(&mut self, key: &str) -> Said<String> {
        let text = self.text(key)?;
        self.needed(key, text)
    }

    pub fn flag(&mut self, key: &str) -> Said<Option<bool>> {
        self.typed(key, "true or false", Value::as_bool)
    }

    pub fn count(&mut self, key: &str, usual: usize, most: usize) -> Said<usize> {
        let count = self.typed(key, "a number", |value| {
            value.as_u64().and_then(|count| usize::try_from(count).ok())
        })?;
        Ok(count.unwrap_or(usual).min(most))
    }

    pub fn id(&mut self, key: &str) -> Said<Option<i64>> {
        self.typed(key, "an id, which is a number", read_id)
    }

    pub fn needed_id(&mut self, key: &str) -> Said<i64> {
        let id = self.id(key)?;
        self.needed(key, id)
    }

    pub fn ids(&mut self, key: &str) -> Said<Vec<i64>> {
        self.list(key)?
            .iter()
            .map(|value| read_id(value).ok_or_else(|| self.wrong(key, "a list of ids")))
            .collect()
    }

    /// Each id once.
    pub fn needed_ids(&mut self, key: &str, most: usize) -> Said<Vec<i64>> {
        let mut ids = self.ids(key)?;
        let mut seen = HashSet::new();
        ids.retain(|id| seen.insert(*id));
        self.some(key, &ids, most)?;
        Ok(ids)
    }

    fn some<T>(&self, key: &str, list: &[T], most: usize) -> Said<()> {
        if list.is_empty() {
            return Err(format!("{} is missing or empty.", self.name(key)));
        }
        if list.len() > most {
            let name = self.name(key);
            return Err(format!("{name} has {} entries. Give at most {most} at once.", list.len()));
        }
        Ok(())
    }

    /// Of any values. One that is no list counts as a list of one.
    pub fn list(&mut self, key: &str) -> Said<Vec<Value>> {
        Ok(match self.take(key) {
            None => Vec::new(),
            Some(Value::Array(values)) => values,
            Some(value) => vec![value],
        })
    }

    pub fn texts(&mut self, key: &str) -> Said<Vec<String>> {
        self.list(key)?
            .into_iter()
            .map(|value| match value {
                Value::String(text) => Ok(text),
                _ => Err(self.wrong(key, "a list of texts")),
            })
            .collect()
    }

    pub fn object(&mut self, key: &str) -> Said<Option<Self>> {
        let at = self.name(key);
        match self.take(key) {
            None => Ok(None),
            Some(Value::Object(values)) => Ok(Some(Self { at, values })),
            Some(_) => Err(self.wrong(key, "an object")),
        }
    }

    /// An object, or a text, which becomes an object where `is` has this text.
    pub fn object_or_text(&mut self, key: &str) -> Said<Option<Self>> {
        if let Some(text) = self.values.get(key).and_then(Value::as_str) {
            let is = Value::Object(Map::from_iter([("is".to_owned(), Value::from(text))]));
            self.values.insert(key.to_owned(), is);
        }
        self.object(key)
    }

    pub fn needed_objects(&mut self, key: &str, most: usize) -> Said<Vec<Self>> {
        let list = self.list(key)?;
        self.some(key, &list, most)?;
        let at = self.name(key);
        let objects = list.into_iter().enumerate().map(|(nth, value)| match value {
            Value::Object(values) => Ok(Self { at: format!("{at}[{nth}]"), values }),
            _ => Err(self.wrong(key, "a list of objects")),
        });
        objects.collect()
    }

    /// Whatever is left, with its names.
    pub fn rest(&mut self) -> Vec<(String, Value)> {
        std::mem::take(&mut self.values).into_iter().collect()
    }

    /// Whether there is something with this name.
    pub fn has(&self, key: &str) -> bool {
        self.values.get(key).is_some_and(|value| !value.is_null())
    }

    pub fn wrong(&self, key: &str, what: &str) -> String {
        format!("{} has to be {what}.", self.name(key))
    }

    /// To be called last. An argument that is ignored would be a change that did not happen.
    pub fn done(self) -> Said<()> {
        match self.values.iter().find(|(_, value)| !value.is_null()) {
            None => Ok(()),
            Some((key, _)) => Err(format!("There is no argument {}.", self.name(key))),
        }
    }
}

/// Whether a character does not show, or changes the order of others.
pub(super) fn is_invisible(c: char) -> bool {
    c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Some programs give numbers as text.
pub(super) fn read_id(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number.as_i64(),
        Value::String(text) => text.trim().trim_start_matches('#').parse().ok(),
        _ => None,
    }
}

/// Something with an id and a name that an agent can mean with either.
#[derive(Clone, Copy, Debug)]
pub(super) struct Named<'a> {
    pub id: i64,
    pub name: &'a str,
}

/// How to write each name so that it means only this one.
pub(super) fn written(all: &[Named<'_>]) -> HashMap<i64, String> {
    let mut count: HashMap<String, usize> = HashMap::new();
    for named in all {
        *count.entry(fold(named.name)).or_default() += 1;
    }
    let write = |named: &Named<'_>| match count.get(&fold(named.name)) {
        Some(2..) => format!("{} #{}", named.name, named.id),
        _ => named.name.to_owned(),
    };
    all.iter().map(|named| (named.id, write(named))).collect()
}

/// Names are the same if only the case or the spaces around them differ.
pub(super) fn fold(name: &str) -> String {
    name.trim().to_lowercase()
}

/// Every one that is meant: by its id, by its name, or by both, as [`written`] writes them.
pub(super) fn find_all(value: &Value, all: &[Named<'_>]) -> Vec<i64> {
    let has_id = |id: i64| all.iter().any(|named| named.id == id);
    let text = match value {
        Value::Number(number) => {
            return number.as_i64().filter(|id| has_id(*id)).into_iter().collect();
        }
        Value::String(text) => text.trim(),
        _ => return Vec::new(),
    };
    let name = fold(text);
    let named: Vec<i64> =
        all.iter().filter(|named| fold(named.name) == name).map(|named| named.id).collect();
    if !named.is_empty() {
        return named;
    }
    let (before, id) = text.rsplit_once('#').unwrap_or(("", text));
    let id: Option<i64> = id.trim().parse().ok();
    // "Sprint #12" is a name that nobody has, and not number 12.
    let is_meant = |named: &&Named<'_>| {
        Some(named.id) == id && (before.trim().is_empty() || fold(before) == fold(named.name))
    };
    all.iter().find(is_meant).map(|named| named.id).into_iter().collect()
}

/// The only one that is meant. `kind` is a word such as "person".
pub(super) fn find(kind: &str, value: &Value, all: &[Named<'_>]) -> Said<i64> {
    match find_all(value, all)[..] {
        [id] => Ok(id),
        [] => Err(unknown(kind, value, all)),
        ref several => {
            let ids: Vec<String> = several.iter().map(|id| format!("#{id}")).collect();
            Err(format!(
                "There is more than one {kind} called {value}: {}. Give the id.",
                ids.join(", ")
            ))
        }
    }
}

pub(super) fn unknown(kind: &str, value: &Value, all: &[Named<'_>]) -> String {
    let text = value.as_str().unwrap_or_default();
    let near = if text.is_empty() {
        Vec::new()
    } else {
        let names = all.iter().map(|named| Candidate { title: named.name, recent: None });
        rank(text, names, 5)
    };
    let names: Vec<String> =
        near.into_iter().map(|at| format!("“{}” #{}", all[at].name, all[at].id)).collect();
    match names.is_empty() {
        true => format!("There is no {kind} {value}."),
        false => format!("There is no {kind} {value}. Similar: {}.", names.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const PEOPLE: [Named<'static>; 3] = [
        Named { id: 1, name: "Mara Lind" },
        Named { id: 2, name: "Theo" },
        Named { id: 3, name: "theo" },
    ];

    fn args(value: Value) -> Args {
        let Value::Object(values) = value else { panic!("no object") };
        Args::new(values)
    }

    #[test]
    fn a_name_or_an_id_is_enough_if_only_one_is_meant() {
        assert_eq!(find("person", &json!("mara lind"), &PEOPLE), Ok(1));
        assert_eq!(find("person", &json!(1), &PEOPLE), Ok(1));
        assert_eq!(find("person", &json!("#3"), &PEOPLE), Ok(3));
        assert_eq!(find("person", &json!("Theo #2"), &PEOPLE), Ok(2));
        assert!(find("person", &json!("Sprint #2"), &PEOPLE).is_err());
        assert_eq!(find("person", &json!("2"), &PEOPLE), Ok(2));
        let several = find("person", &json!("Theo"), &PEOPLE).unwrap_err();
        assert_eq!(several, "There is more than one person called \"Theo\": #2, #3. Give the id.");
        let nobody = find("person", &json!("Mara"), &PEOPLE).unwrap_err();
        assert_eq!(nobody, "There is no person \"Mara\". Similar: “Mara Lind” #1.");
        assert!(find("person", &json!(9), &PEOPLE).is_err());
        assert!(find("person", &json!(true), &PEOPLE).is_err());
    }

    #[test]
    fn a_name_that_is_not_the_only_one_gets_its_id() {
        let names = written(&PEOPLE);
        assert_eq!((names[&1].as_str(), names[&2].as_str()), ("Mara Lind", "Theo #2"));
    }

    #[test]
    fn an_argument_that_nobody_reads_is_an_error() {
        let mut given = args(json!({ "tasks": [{ "id": "12", "shade": 1 }], "x": null }));
        let mut task = given.needed_objects("tasks", 5).unwrap().remove(0);
        assert_eq!(task.needed_id("id"), Ok(12));
        assert_eq!(task.done().unwrap_err(), "There is no argument tasks[0].shade.");
        assert_eq!(given.done(), Ok(()));
    }

    #[test]
    fn a_wrong_or_missing_argument_is_named() {
        let mut given = args(json!({ "ids": [1, 1, 2, 3], "limit": "many", "text": 4 }));
        assert_eq!(given.count("limit", 1, 5).unwrap_err(), "limit has to be a number.");
        assert_eq!(given.text("text").unwrap_err(), "text has to be text.");
        assert_eq!(given.needed_text("text").unwrap_err(), "text is missing.");
        assert_eq!(given.needed_ids("ids", 3), Ok(vec![1, 2, 3]));
        assert_eq!(given.needed_ids("ids", 3).unwrap_err(), "ids is missing or empty.");
    }
}
