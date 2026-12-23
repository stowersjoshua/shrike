//! What goes wrong for longer than one request, or outside of the network.

use std::cell::RefCell;
use std::rc::Rc;

use api::request::{CommentTarget, CommentText};
use api::{Id, Request};
use jiff::{SignedDuration, Timestamp};
use sim::{Fault, Quirks, Rates, Rng};
use sync::{Activity, Input};

use crate::scenario::Scenario;

/// A part of Wrike that fails until some time.
#[derive(Clone, Debug)]
pub struct Broken {
    what: Part,
    fault: Fault,
    until: Timestamp,
}

pub type AllBroken = Rc<RefCell<Vec<Broken>>>;

#[derive(Clone, Debug)]
enum Part {
    /// All requests of one kind, by the name of the variant.
    Endpoint(String),
    /// Every request that names this thing.
    Thing(Id),
}

/// Requests of the first load, each of which can fail from the start.
const EARLY: [&str; 9] = [
    "ListColors",
    "ListSpaces",
    "ListContacts",
    "ListCustomFields",
    "ListWorkflows",
    "ListItemTypes",
    "ListFolders",
    "ListRecentComments",
    "ListTasks",
];

fn endpoint(request: &Request) -> String {
    let text = format!("{request:?}");
    text.split(|c: char| !c.is_alphanumeric()).next().unwrap_or_default().to_owned()
}

impl Broken {
    fn concerns(&self, request: &Request) -> bool {
        match &self.what {
            Part::Endpoint(name) => endpoint(request) == *name,
            Part::Thing(id) => format!("{request:?}").contains(id.as_str()),
        }
    }
}

impl Scenario {
    /// A world in which everything goes wrong that can go wrong.
    pub fn harsh(seed: u64) -> Self {
        Self::new(seed, Quirks::random(seed)).with_trouble()
    }

    pub fn with_trouble(self) -> Self {
        let mut scenario = self;
        let broken = scenario.broken.clone();
        scenario.run.disturb = Some(Box::new(move |request| {
            broken.borrow().iter().find(|part| part.concerns(request)).map(|part| part.fault)
        }));
        scenario.run.is_fragile = true;
        scenario
    }

    pub fn play_harshly(&mut self, seed: u64) {
        // Its own numbers, so that the user does the same as without it.
        let mut rng = Rng::stream(seed, 2);
        if rng.chance(0.3) {
            let name = EARLY[rng.below(EARLY.len())];
            self.break_down(&mut rng, Part::Endpoint(name.to_owned()));
            self.run.crash();
        }
        let trouble = [0.0, 0.02, 0.1, 0.25][rng.below(4)];
        self.run.sim.faults().rates(Rates::evenly(trouble));
        for _ in 0..20 + rng.below(60) {
            self.heal();
            self.go_wrong(&mut rng);
            self.act();
        }
        self.run.step(Input::Activity(Activity::Active));
    }

    /// Ends what has failed for long enough.
    pub fn heal(&mut self) {
        let now = self.run.sim.now();
        self.broken.borrow_mut().retain(|part| part.until > now);
    }

    pub fn go_wrong(&mut self, rng: &mut Rng) {
        match rng.below(100) {
            0..3 => {
                let sent = rng.pick(&self.run.sent).map(|sent| endpoint(&sent.request));
                if let Some(name) = sent {
                    self.break_down(rng, Part::Endpoint(name));
                }
            }
            3..7 => {
                let world = self.run.sim.world();
                let ids: Vec<Id> = match rng.below(3) {
                    0 => world.comments().into_iter().map(|comment| comment.id).collect(),
                    1 => world.dependencies().into_iter().map(|link| link.id).collect(),
                    _ => world.tasks().into_iter().map(|task| task.id).collect(),
                };
                if let Some(id) = rng.pick(&ids) {
                    self.break_down(rng, Part::Thing(id.clone()));
                }
            }
            7..11 => {
                let minutes = [0, 1, -1, 5, -5, 90, -90, 2000, -2000][rng.below(9)];
                let ahead = SignedDuration::from_mins(minutes);
                if rng.chance(0.5) {
                    self.run.set_clock(ahead);
                } else {
                    self.run.set_clock_unnoticed(ahead);
                }
            }
            // The application ends in the middle of a step, after some of its writes.
            11..15 => self.run.store().fail_after(rng.below(6) as u32),
            15..24 => self.colleague_comments(rng),
            24..26 => self.run.pass(3600),
            _ => {}
        }
    }

    fn break_down(&mut self, rng: &mut Rng, what: Part) {
        let minutes = [5, 40, 180][rng.below(3)];
        let until = self.run.sim.now().checked_add(SignedDuration::from_mins(minutes)).unwrap();
        let fault = match rng.below(4) {
            0 => Fault::HtmlPage { code: 502, applied: false },
            1 => Fault::RequestLost,
            _ => Fault::ServerError { code: 500, applied: false },
        };
        self.broken.borrow_mut().push(Broken { what, fault, until });
    }

    /// Somebody answers a comment, changes it or deletes it. No list of changes shows the last two.
    fn colleague_comments(&mut self, rng: &mut Rng) {
        let comments = self.run.sim.world().comments();
        let Some(comment) = rng.pick(&comments) else { return };
        let id = comment.root_comment_id.clone().unwrap_or_else(|| comment.id.clone());
        let text = format!("Said {}", rng.below(10_000));
        let text = CommentText { text, plain_text: Some(true) };
        let request = match rng.below(3) {
            0 => Request::CreateComment { on: CommentTarget::Comment(id), comment: text },
            1 => Request::UpdateComment { id: comment.id.clone(), comment: text },
            _ => Request::DeleteComment { id: comment.id.clone() },
        };
        // What is refused is no change.
        let _ = self.run.sim.outside().request(&request);
    }

    pub fn stop_trouble(&mut self) {
        self.broken.borrow_mut().clear();
        self.run.store().fail_after(u32::MAX);
        self.run.is_fragile = false;
    }
}
