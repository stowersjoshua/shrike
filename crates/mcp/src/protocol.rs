//! The messages of MCP, as far as a server needs them that only has tools.
//!
//! There are two generations. In the one of July 2026 each request says which version it speaks,
//! and there is no greeting. The older ones begin with `initialize`. Programs use either, so both
//! are answered, also in turns.

use serde_json::{Map, Value, json};

use crate::tools;
use crate::wire::Answer;

/// The version in which each request stands for itself.
const MODERN: &str = "2026-07-28";
/// Those that begin with a greeting, latest first.
const OLDER: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
const ABILITIES_KEY: &str = "io.modelcontextprotocol/clientCapabilities";
const SERVER_KEY: &str = "io.modelcontextprotocol/serverInfo";
const SUBSCRIPTION_KEY: &str = "io.modelcontextprotocol/subscriptionId";

const TOOLS_CHANGED: &str = "toolsListChanged";

const NOT_JSON: i64 = -32700;
const NO_REQUEST: i64 = -32600;
const NO_METHOD: i64 = -32601;
const BAD_PARAMETERS: i64 = -32602;
const OTHER_VERSION: i64 = -32022;

/// Which generation a request belongs to. The answer has to look alike.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Era {
    Modern,
    Older,
}

/// What an agent's program wants.
#[derive(Clone, Debug, PartialEq)]
pub enum Wish {
    /// The answer is ready.
    Say(Value),
    /// Say this, and from now on this is somebody who has greeted.
    Greeted(Value),
    Tools {
        id: Value,
        era: Era,
    },
    Call {
        id: Value,
        era: Era,
        tool: String,
        arguments: Map<String, Value>,
    },
    /// Wants to hear when something changes, for as long as this request is open.
    Listen {
        id: Value,
        /// Whether this is about the tools. There is nothing else that changes.
        to_tools: bool,
    },
    /// Does not wait for this request any more.
    Cancel {
        id: Value,
    },
    Nothing,
}

/// Understands one line. `has_greeted` is whether `initialize` came before.
pub fn read(line: &[u8], has_greeted: bool) -> Wish {
    let Ok(message) = serde_json::from_slice::<Value>(line) else {
        return Wish::Say(error(&Value::Null, NOT_JSON, "This is not JSON."));
    };
    let Value::Object(mut message) = message else {
        // Only one old version had lists of messages, and no program is known that sends them.
        return Wish::Say(error(&Value::Null, NO_REQUEST, "Send one message in each line."));
    };
    let Some(Value::String(method)) = message.remove("method") else {
        // An answer to a request, but this server never asks anything.
        return Wish::Nothing;
    };
    let parameters = match message.remove("params") {
        Some(Value::Object(parameters)) => parameters,
        _ => Map::new(),
    };
    let id = match message.remove("id") {
        Some(id @ (Value::String(_) | Value::Number(_))) => id,
        Some(_) => {
            return Wish::Say(error(
                &Value::Null,
                NO_REQUEST,
                "The id has to be text or a number.",
            ));
        }
        None => return notice(&method, parameters),
    };
    request(id, &method, parameters, has_greeted)
}

/// Nobody waits for an answer to these.
fn notice(method: &str, mut parameters: Map<String, Value>) -> Wish {
    match (method, parameters.remove("requestId")) {
        ("notifications/cancelled", Some(id)) => Wish::Cancel { id },
        _ => Wish::Nothing,
    }
}

fn request(id: Value, method: &str, mut parameters: Map<String, Value>, has_greeted: bool) -> Wish {
    let meta = parameters.get("_meta");
    let about = |key: &str| meta.and_then(|meta| meta.get(key));
    let era = match about(VERSION_KEY) {
        Some(version) if version == MODERN => {
            if !about(ABILITIES_KEY).is_some_and(Value::is_object) {
                let why = format!("_meta has to have {ABILITIES_KEY}.");
                return Wish::Say(error(&id, BAD_PARAMETERS, &why));
            }
            Era::Modern
        }
        Some(version) => return Wish::Say(other_version(&id, version)),
        None => Era::Older,
    };
    if era == Era::Older {
        match method {
            "initialize" => return Wish::Greeted(greeting(&id, &parameters)),
            "ping" => return Wish::Say(result(&id, json!({}), Era::Older)),
            _ if !has_greeted => {
                let why = format!("Begin with initialize, or say {VERSION_KEY} in _meta.");
                return Wish::Say(error(&id, BAD_PARAMETERS, &why));
            }
            _ => {}
        }
    }
    match (method, era) {
        ("server/discover", Era::Modern) => Wish::Say(discovery(&id)),
        ("subscriptions/listen", Era::Modern) => {
            let wanted = parameters.get("notifications").and_then(|all| all.get(TOOLS_CHANGED));
            Wish::Listen { id, to_tools: wanted == Some(&json!(true)) }
        }
        ("tools/list", _) => Wish::Tools { id, era },
        ("tools/call", _) => {
            let arguments = match parameters.remove("arguments") {
                None | Some(Value::Null) => Map::new(),
                Some(Value::Object(arguments)) => arguments,
                Some(_) => {
                    return Wish::Say(error(&id, BAD_PARAMETERS, "arguments has to be an object."));
                }
            };
            match parameters.remove("name") {
                // The application knows which there are. It can be newer than this program.
                Some(Value::String(tool)) => Wish::Call { id, era, tool, arguments },
                _ => Wish::Say(error(&id, BAD_PARAMETERS, "name has to be the name of a tool.")),
            }
        }
        _ => Wish::Say(error(&id, NO_METHOD, &format!("Unknown method: {method}"))),
    }
}

fn server() -> Value {
    json!({ "name": "shrike", "title": "Shrike", "version": env!("CARGO_PKG_VERSION") })
}

fn abilities() -> Value {
    json!({ "tools": { "listChanged": true } })
}

fn greeting(id: &Value, parameters: &Map<String, Value>) -> Value {
    let wanted = parameters.get("protocolVersion").and_then(Value::as_str);
    let version = OLDER.into_iter().find(|version| Some(*version) == wanted).unwrap_or(OLDER[0]);
    let greeting = json!({
        "protocolVersion": version,
        "capabilities": abilities(),
        "serverInfo": server(),
        "instructions": tools::INSTRUCTIONS,
    });
    result(id, greeting, Era::Older)
}

fn discovery(id: &Value) -> Value {
    let discovery = json!({
        "supportedVersions": [MODERN],
        "capabilities": abilities(),
        "instructions": tools::INSTRUCTIONS,
        "ttlMs": 0,
        "cacheScope": "private",
    });
    result(id, discovery, Era::Modern)
}

pub fn tools(id: &Value, tools: &[Value], era: Era) -> Value {
    let list = match era {
        // The user can change the rules at any time.
        Era::Modern => json!({ "tools": tools, "ttlMs": 0, "cacheScope": "private" }),
        Era::Older => json!({ "tools": tools }),
    };
    result(id, list, era)
}

pub fn answer(id: &Value, answer: &Answer, era: Era) -> Value {
    let content = json!([{ "type": "text", "text": answer.text }]);
    result(id, json!({ "content": content, "isError": answer.is_error }), era)
}

/// Says that the request to listen has arrived, and what will be told.
pub fn listening(id: &Value, to_tools: bool) -> Value {
    let told = if to_tools { json!({ TOOLS_CHANGED: true }) } else { json!({}) };
    json!({
        "jsonrpc": "2.0",
        "method": "notifications/subscriptions/acknowledged",
        "params": {
            "_meta": { SUBSCRIPTION_KEY: id },
            "notifications": told,
        },
    })
}

/// Says that there are other tools than before: to one that listens, or to everybody.
pub fn tools_changed(listener: Option<&Value>) -> Value {
    let mut message = json!({
        "jsonrpc": "2.0",
        "method": "notifications/tools/list_changed",
    });
    if let Some(id) = listener {
        message["params"] = json!({ "_meta": { SUBSCRIPTION_KEY: id } });
    }
    message
}

fn result(id: &Value, mut result: Value, era: Era) -> Value {
    if era == Era::Modern {
        result["resultType"] = json!("complete");
        result["_meta"] = json!({ SERVER_KEY: server() });
    }
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn error(id: &Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn other_version(id: &Value, wanted: &Value) -> Value {
    let mut answer = error(id, OTHER_VERSION, "Unsupported protocol version");
    answer["error"]["data"] = json!({ "supported": [MODERN], "requested": wanted });
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(line: &str, has_greeted: bool) -> Wish {
        super::read(line.as_bytes(), has_greeted)
    }

    fn modern(method: &str, mut parameters: Value) -> String {
        parameters["_meta"] = json!({ VERSION_KEY: MODERN, ABILITIES_KEY: {} });
        json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": parameters }).to_string()
    }

    fn older(method: &str, parameters: &Value) -> String {
        json!({ "jsonrpc": "2.0", "id": "a", "method": method, "params": parameters }).to_string()
    }

    fn said(wish: Wish) -> Value {
        match wish {
            Wish::Say(answer) | Wish::Greeted(answer) => answer,
            other => panic!("not ready: {other:?}"),
        }
    }

    #[test]
    fn an_older_program_gets_the_version_it_asks_for_and_never_the_new_one() {
        for (wanted, given) in [
            ("2025-06-18", "2025-06-18"),
            ("2024-11-05", "2024-11-05"),
            ("2026-07-28", "2025-11-25"),
            ("1999-01-01", "2025-11-25"),
        ] {
            let line = older("initialize", &json!({ "protocolVersion": wanted }));
            let wish = read(&line, false);
            assert!(matches!(wish, Wish::Greeted(_)));
            let answer = said(wish);
            assert_eq!(answer["id"], "a");
            assert_eq!(answer["result"]["protocolVersion"], given);
            assert!(answer["result"].get("resultType").is_none());
        }
        assert_eq!(said(read(&older("ping", &json!({})), false))["result"], json!({}));
        let early = said(read(&older("tools/list", &json!({})), false));
        assert_eq!(early["error"]["code"], BAD_PARAMETERS);
        let wish = read(&older("tools/list", &json!({ "_meta": { "progressToken": 1 } })), true);
        assert_eq!(wish, Wish::Tools { id: json!("a"), era: Era::Older });
    }

    #[test]
    fn a_modern_request_stands_for_itself() {
        let answer = said(read(&modern("server/discover", json!({})), false));
        assert_eq!(answer["result"]["supportedVersions"], json!([MODERN]));
        assert_eq!(answer["result"]["resultType"], "complete");
        assert_eq!(answer["result"]["cacheScope"], "private");
        assert_eq!(answer["result"]["_meta"][SERVER_KEY]["name"], "shrike");

        let line = modern("tools/call", json!({ "name": "get_status" }));
        let Wish::Call { tool, arguments, era, .. } = read(&line, false) else { panic!() };
        assert_eq!((tool.as_str(), arguments.len(), era), ("get_status", 0, Era::Modern));

        let line = older("tools/list", &json!({ "_meta": { VERSION_KEY: "2027-01-01" } }));
        let answer = said(read(&line, false));
        assert_eq!(answer["error"]["code"], OTHER_VERSION);
        assert_eq!(answer["error"]["data"]["supported"], json!([MODERN]));
        let line = older("tools/list", &json!({ "_meta": { VERSION_KEY: MODERN } }));
        assert_eq!(said(read(&line, true))["error"]["code"], BAD_PARAMETERS);
    }

    #[test]
    fn nonsense_gets_an_error_and_notices_get_nothing() {
        let code = |line: &str| said(read(line, true))["error"]["code"].as_i64();
        assert_eq!(code("{"), Some(NOT_JSON));
        assert_eq!(code("[]"), Some(NO_REQUEST));
        assert_eq!(code(r#"{"id":null,"method":"ping"}"#), Some(NO_REQUEST));
        assert_eq!(code(&older("resources/list", &json!({}))), Some(NO_METHOD));
        assert_eq!(code(&older("tools/call", &json!({ "name": 7 }))), Some(BAD_PARAMETERS));
        assert_eq!(said(super::read(b"\xff{}", true))["error"]["code"], NOT_JSON);
        assert_eq!(read(r#"{"method":"notifications/initialized"}"#, true), Wish::Nothing);
        assert_eq!(read(r#"{"id":4,"result":{}}"#, true), Wish::Nothing);
        let line = r#"{"method":"notifications/cancelled","params":{"requestId":3}}"#;
        assert_eq!(read(line, true), Wish::Cancel { id: json!(3) });
    }

    #[test]
    fn a_change_of_tools_is_told_as_each_generation_expects_it() {
        assert!(tools_changed(None).get("params").is_none());
        let told = tools_changed(Some(&json!(7)));
        assert_eq!(told["params"]["_meta"][SUBSCRIPTION_KEY], 7);
        assert_eq!(listening(&json!(7), true)["params"]["notifications"][TOOLS_CHANGED], true);

        // Nobody hears of what they did not ask for.
        for (wanted, to_tools) in [
            (json!({}), false),
            (json!({ "resourcesListChanged": true }), false),
            (json!({ TOOLS_CHANGED: true }), true),
        ] {
            let line = modern("subscriptions/listen", json!({ "notifications": wanted }));
            assert_eq!(read(&line, false), Wish::Listen { id: json!(1), to_tools });
        }
        assert_eq!(listening(&json!(7), false)["params"]["notifications"], json!({}));
    }
}
