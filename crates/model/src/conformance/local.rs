//! Checks of what stays on this computer.

use std::sync::Arc;

use super::{ok, wait};
use crate::Backend;

pub fn local_values_are_kept(backend: Arc<dyn Backend>) {
    let load = |key: &str| ok(wait(backend.load_local(key.to_owned())), "load_local");
    let save = |key: &str, value: &str| {
        ok(wait(backend.save_local(key.to_owned(), value.to_owned())), "save_local");
    };
    assert_eq!(load("conformance/a"), None);
    save("conformance/a", "[1]");
    save("conformance/b", "{}");
    save("conformance/a", "[2]");
    assert_eq!(load("conformance/a").as_deref(), Some("[2]"));
    assert_eq!(load("conformance/b").as_deref(), Some("{}"));
}

pub fn synced_spaces_can_be_chosen(backend: Arc<dyn Backend>) {
    let Some(space) = backend.catalog().spaces.first().copied() else {
        panic!("the backend needs at least one space");
    };
    ok(wait(backend.set_synced(vec![space])), "set_synced");
    assert_eq!(backend.catalog().synced, [space]);
}
