//! The pieces that paths and parameters are made of.

use serde::Serialize;
use serde::de::DeserializeOwned;

use super::{
    Body, DecodeError, DependencyForm, Fields, HttpRequest, InvalidRequest, Method, Nothing,
};
use crate::params::{self, Pairs};
use crate::request::{Item, MAX_IDS_PER_READ, NewDependency, OtherEnd};
use crate::{Id, Request};

// Encoding.

pub(super) fn with<F: Clone>(fields: &[F]) -> Fields<F> {
    Fields { fields: fields.to_vec() }
}

pub(super) fn pairs<P: Serialize>(params: &P) -> Result<Pairs, InvalidRequest> {
    params::to_pairs(params).map_err(|_| InvalidRequest("a parameter cannot be written".into()))
}

pub(super) fn call<P: Serialize>(
    method: Method,
    path: String,
    params: &P,
) -> Result<HttpRequest, InvalidRequest> {
    Ok(from_parts(method, path, &pairs(params)?))
}

/// Parameters of a write go in the body: it has no length limit and does not end up in logs.
pub(super) fn from_parts(method: Method, path: String, pairs: &Pairs) -> HttpRequest {
    let encoded = params::encode(pairs);
    let (query, body) = match method {
        Method::Get | Method::Delete => (encoded, Body::Empty),
        Method::Post | Method::Put => (String::new(), Body::Form(encoded)),
    };
    HttpRequest { method, path, query, body, save_to: None }
}

fn segment(id: &Id) -> Result<String, InvalidRequest> {
    match id.as_str() {
        "" => Err(InvalidRequest("an id is empty".into())),
        // These change the path even when percent-encoded.
        "." | ".." => Err(InvalidRequest("an id is not usable in an address".into())),
        id => Ok(params::percent_encode(id)),
    }
}

pub(super) fn one(entity: &str, id: &Id) -> Result<String, InvalidRequest> {
    Ok(format!("/{entity}/{}", segment(id)?))
}

pub(super) fn below(entity: &str, id: &Id, list: &str) -> Result<String, InvalidRequest> {
    Ok(format!("/{entity}/{}/{list}", segment(id)?))
}

pub(super) fn in_space(space: &Option<Id>, list: &str) -> Result<String, InvalidRequest> {
    match space {
        Some(id) => below("spaces", id, list),
        None => Ok(format!("/{list}")),
    }
}

pub(super) fn of_item(item: &Item, list: &str) -> Result<String, InvalidRequest> {
    match item {
        Item::Task(id) => below("tasks", id, list),
        Item::Folder(id) => below("folders", id, list),
    }
}

pub(super) fn many(entity: &str, ids: &[Id]) -> Result<String, InvalidRequest> {
    at_most(MAX_IDS_PER_READ, entity, ids)
}

pub(super) fn at_most(limit: usize, entity: &str, ids: &[Id]) -> Result<String, InvalidRequest> {
    if ids.is_empty() {
        return Err(InvalidRequest("no ids were given".into()));
    }
    if ids.len() > limit {
        return Err(InvalidRequest(format!("{} ids were given, at most {limit} fit", ids.len())));
    }
    let ids: Vec<_> = ids.iter().map(segment).collect::<Result<_, _>>()?;
    Ok(format!("/{entity}/{}", ids.join(",")))
}

/// JSON has no way to write the others, so they would be dropped silently.
pub(super) fn finite(hours: Option<f64>) -> Result<(), InvalidRequest> {
    match hours {
        Some(hours) if !hours.is_finite() => {
            Err(InvalidRequest("the number of hours is not a number".into()))
        }
        _ => Ok(()),
    }
}

// Decoding.

pub(super) fn read<P: DeserializeOwned>(pairs: Pairs) -> Result<P, DecodeError> {
    params::from_pairs(pairs).map_err(DecodeError::InvalidParameter)
}

pub(super) fn fields<F: DeserializeOwned>(pairs: Pairs) -> Result<Vec<F>, DecodeError> {
    read::<Fields<F>>(pairs).map(|params| params.fields)
}

pub(super) fn nothing(pairs: Pairs, request: Request) -> Result<Request, DecodeError> {
    read::<Nothing>(pairs).map(|Nothing {}| request)
}

pub(super) fn read_id(segment: &str) -> Result<Id, DecodeError> {
    match params::percent_decode(segment) {
        Some(id) if !id.is_empty() => Ok(Id::new(id)),
        _ => Err(DecodeError::InvalidParameter("malformed id".into())),
    }
}

pub(super) fn read_ids(segment: &str) -> Result<Vec<Id>, DecodeError> {
    segment.split(',').map(read_id).collect()
}

pub(super) fn take_descendants(pairs: &mut Pairs) -> Result<bool, DecodeError> {
    let place = pairs.iter().position(|(name, _)| name == "descendants");
    let value = place.map(|place| pairs.remove(place).1);
    value.and_then(|value| value.parse().ok()).ok_or_else(|| {
        DecodeError::InvalidParameter("`descendants` must be `true` or `false`".into())
    })
}

pub(super) fn read_dependency(pairs: Pairs) -> Result<NewDependency, DecodeError> {
    let form: DependencyForm = read(pairs)?;
    let other = match (form.predecessor_id, form.successor_id) {
        (Some(id), None) => OtherEnd::Predecessor(id),
        (None, Some(id)) => OtherEnd::Successor(id),
        _ => {
            let message = "give either `predecessorId` or `successorId`";
            return Err(DecodeError::InvalidParameter(message.into()));
        }
    };
    Ok(NewDependency { other, relation_type: form.relation_type, lag_time: form.lag_time })
}
