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

/// Mention markup, as the backend expects it in comments.
///
/// Wrike wants its own contact id in `rel`. Views only know local ids, so `rel` holds the local
/// id here and the data side has to translate it when sending.
pub fn mention(who: model::ContactId, name: &str) -> String {
    format!(r#"<a class="stream-user-id avatar" rel="{}">@{name}</a>"#, who.0)
}
