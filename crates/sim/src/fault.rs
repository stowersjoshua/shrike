use std::collections::BTreeMap;
use std::ops::Range;
use std::time::Duration;

use api::Request;

use crate::Rng;
use crate::server::is_write;

/// Something that goes wrong with one request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// The request never leaves: `NotSent`, no effect.
    NotSent,
    /// The request gets lost on the way: `Ambiguous`, no effect.
    RequestLost,
    /// Wrike does what was asked, but the answer gets lost: `Ambiguous`.
    AnswerLost,
    /// `Ambiguous`, and a write takes effect only when this much time has passed.
    AppliedLate(Duration),
    /// 429 without effect.
    TooManyRequests { retry_after: Option<Duration> },
    /// 401 without effect, as after the token was revoked.
    Unauthorized,
    /// An error with Wrike's JSON body, such as 500. The write may have taken effect.
    ServerError { code: u16, applied: bool },
    /// An error with the HTML page of a proxy, such as 502. The write may have taken effect.
    HtmlPage { code: u16, applied: bool },
    /// A good answer that takes this long, see [`Answer::took`](crate::Answer::took).
    Slow(Duration),
    /// A good answer, but lists show the old state of the changed tasks and folders for this long.
    /// Reads by id are up to date.
    HiddenFromLists(Duration),
}

/// How likely each fault is, from 0 to 1. The sum must not be more than 1. [`Fault::Unauthorized`]
/// is not here because it stops a client for good; script it where it is wanted.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rates {
    pub not_sent: f64,
    pub request_lost: f64,
    pub answer_lost: f64,
    pub applied_late: f64,
    pub too_many_requests: f64,
    pub server_error: f64,
    pub html_page: f64,
    pub slow: f64,
    pub hidden_from_lists: f64,
}

impl Rates {
    /// This probability of any fault, the same for each kind.
    pub fn evenly(probability: f64) -> Self {
        let each = probability / 9.0;
        Self {
            not_sent: each,
            request_lost: each,
            answer_lost: each,
            applied_late: each,
            too_many_requests: each,
            server_error: each,
            html_page: each,
            slow: each,
            hidden_from_lists: each,
        }
    }

    fn pick(&self, rng: &mut Rng) -> Option<Fault> {
        // The same number of draws for every request, so that changing one probability does not
        // give all later requests other faults.
        let (which, detail) = (rng.fraction(), rng.next_u64());
        let applied = detail & 1 == 1;
        let seconds = |limit: u64| Duration::from_secs(1 + (detail >> 8) % limit);
        let faults = [
            (self.not_sent, Fault::NotSent),
            (self.request_lost, Fault::RequestLost),
            (self.answer_lost, Fault::AnswerLost),
            (self.applied_late, Fault::AppliedLate(seconds(20))),
            (
                self.too_many_requests,
                Fault::TooManyRequests { retry_after: applied.then(|| seconds(30)) },
            ),
            (self.server_error, Fault::ServerError { code: 500, applied }),
            (self.html_page, Fault::HtmlPage { code: 502, applied }),
            (self.slow, Fault::Slow(seconds(40))),
            (self.hidden_from_lists, Fault::HiddenFromLists(seconds(20))),
        ];
        let mut reached = 0.0;
        faults.into_iter().find_map(|(rate, fault)| {
            reached += rate;
            (which < reached).then_some(fault)
        })
    }
}

/// Decides which requests go wrong. Without orders, none does.
///
/// Requests are numbered from 1, see [`Entry::no`](crate::Entry::no). What was scripted for a
/// request goes before the probabilities.
#[derive(Clone, Debug)]
pub struct Faults {
    rng: Rng,
    rates: Rates,
    script: BTreeMap<u64, Fault>,
    next: Vec<Fault>,
    next_write: Vec<Fault>,
    next_download: Vec<Fault>,
}

impl Faults {
    pub(crate) fn new(seed: u64) -> Self {
        Self {
            rng: Rng::stream(seed, 0xFA),
            rates: Rates::default(),
            script: BTreeMap::new(),
            next: Vec::new(),
            next_write: Vec::new(),
            next_download: Vec::new(),
        }
    }

    /// For the next request. Called several times, for the following ones in that order.
    pub fn next(&mut self, fault: Fault) {
        self.next.push(fault);
    }

    /// For the next request that changes something. Reads in between are not affected.
    pub fn next_write(&mut self, fault: Fault) {
        self.next_write.push(fault);
    }

    /// For the next request for the content of a file. Others in between are not affected.
    pub fn next_download(&mut self, fault: Fault) {
        self.next_download.push(fault);
    }

    /// For the request with this number.
    pub fn at(&mut self, request: u64, fault: Fault) {
        self.script.insert(request, fault);
    }

    /// From now on, let faults happen with these probabilities.
    pub fn rates(&mut self, rates: Rates) {
        self.rates = rates;
    }

    /// A script that depends only on the seed: `count` faults of any kind spread over `requests`.
    /// Use it with [`Faults::at`]; unlike probabilities it can be printed and cut down by hand.
    pub fn script(seed: u64, requests: Range<u64>, count: usize) -> Vec<(u64, Fault)> {
        let mut rng = Rng::stream(seed, 0x5C);
        let length = requests.end.saturating_sub(requests.start);
        let mut script = BTreeMap::new();
        for _ in 0..count {
            let request = requests.start + rng.below(length as usize) as u64;
            if let Some(fault) = Rates::evenly(1.0).pick(&mut rng) {
                script.insert(request, fault);
            }
        }
        script.into_iter().collect()
    }

    /// Everything works from now on. Writes that were delayed still take effect in time.
    pub fn stop(&mut self) {
        self.rates = Rates::default();
        self.script.clear();
        self.next.clear();
        self.next_write.clear();
        self.next_download.clear();
    }

    pub(crate) fn pick(&mut self, no: u64, request: &Request) -> Option<Fault> {
        use Request::{DownloadAttachment, DownloadPreview};
        let is_download = matches!(request, DownloadAttachment { .. } | DownloadPreview { .. });
        let by_chance = self.rates.pick(&mut self.rng);
        let first = |faults: &mut Vec<Fault>| (!faults.is_empty()).then(|| faults.remove(0));
        self.script
            .remove(&no)
            .or_else(|| first(&mut self.next))
            .or_else(|| if is_write(request) { first(&mut self.next_write) } else { None })
            .or_else(|| if is_download { first(&mut self.next_download) } else { None })
            .or(by_chance)
    }
}
