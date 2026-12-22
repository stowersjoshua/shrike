//! The content of the plan, one file per area.

mod catalog;
mod estuary;
mod harbor;
mod operations;
mod platform;
mod texts;

use crate::builder::Builder;

pub(crate) fn fill(b: &mut Builder) {
    b.catalog = catalog::build(b);
    harbor::fill(b);
    estuary::fill(b);
    platform::fill(b);
    operations::fill(b);
}

/// What the invented Wrike calls this person in its markup.
pub(crate) fn mention_key(who: model::ContactId) -> String {
    format!("KDEMO{:03}", who.0)
}

/// Mention markup, as it is stored and sent.
pub fn mention(who: model::ContactId, name: &str) -> String {
    format!(r#"<a class="stream-user-id avatar" rel="{}">@{name}</a>"#, mention_key(who))
}
