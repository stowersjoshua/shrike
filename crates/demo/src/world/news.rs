//! What colleagues did that the user has to hear about.

use model::{ContactId, Edit, News, NewsKind};

use super::World;
use crate::plan::Op;

impl World {
    /// Whether something that is about to happen to Wrike's state is news for the user.
    pub(super) fn notice(&mut self, who: ContactId, op: &Op) {
        let Some(me) = self.base.catalog.me.filter(|me| *me != who) else { return };
        let news = match op {
            Op::Task(Edit::AddAssignee(task, person)) if *person == me => {
                let old = self.base.task(*task);
                old.filter(|old| !old.assignees.contains(&me)).map(|old| (old.id, None))
            }
            Op::Create(record) if record.task.assignees.contains(&me) => {
                Some((record.task.id, None))
            }
            Op::PutComment { task, comment } if !comment.edited => {
                let key = self.base.catalog.contacts.get(&me).map(|contact| &contact.mention_key);
                let is_named =
                    key.is_some_and(|key| comment.markup.contains(&format!("rel=\"{key}\"")));
                is_named.then_some((*task, Some(comment.id)))
            }
            _ => None,
        };
        self.news.extend(news);
    }

    /// See [`model::Backend::take_news`].
    pub(crate) fn take_news(&mut self) -> Vec<News> {
        let exists = self.view.reachable();
        let me = self.base.catalog.me;
        let told = std::mem::take(&mut self.news).into_iter().filter_map(|(id, comment)| {
            let record = self.view.records.get(&id).filter(|_| exists.contains(&id))?;
            let what = match comment {
                Some(comment) => {
                    let comment = record.comments.iter().find(|c| c.id == comment)?;
                    let text = crate::search::plain(&comment.markup);
                    NewsKind::Mentioned { by: comment.author, text }
                }
                None if me.is_some_and(|me| record.task.assignees.contains(&me)) => {
                    NewsKind::Assigned
                }
                None => return None,
            };
            Some(News { task: id, task_title: record.task.title.clone(), what })
        });
        told.collect()
    }
}
