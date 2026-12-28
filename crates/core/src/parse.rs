//! Reads the small model's output. Anything that isn't a valid call is reported, never acted on.

use crate::action::{Action, EditSpec};
use serde_json::{Map, Number, Value};

const START: &str = "<start_function_call>call:";
const END: &str = "}<end_function_call>";
const ESCAPE: &str = "<escape>";

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Understood {
    pub edits: Vec<EditSpec>,
    /// Part of the request, or all of it, isn't something Saycut can do.
    pub unsupported: bool,
}

pub fn understand(output: &str) -> Understood {
    let mut calls = output.split(START).skip(1).peekable();
    let mut result = Understood {
        edits: Vec::new(),
        unsupported: calls.peek().is_none(),
    };
    for call in calls {
        match edit(call) {
            Some(spec) => result.edits.push(spec),
            None => result.unsupported = true,
        }
    }
    result
}

fn edit(call: &str) -> Option<EditSpec> {
    let (name, rest) = call.split_once('{')?;
    let (body, _) = rest.split_once(END)?;
    let mut fields = arguments(body)?;
    fields.insert("action".into(), name.into());
    let spec: EditSpec = serde_json::from_value(Value::Object(fields)).ok()?;
    Action::try_from(&spec).ok()?;
    Some(spec)
}

fn arguments(mut body: &str) -> Option<Map<String, Value>> {
    let mut fields = Map::new();
    while !body.is_empty() {
        let (key, rest) = body.split_once(':')?;
        let (value, rest) = match rest.strip_prefix(ESCAPE) {
            Some(quoted) => {
                let (text, rest) = quoted.split_once(ESCAPE)?;
                (Value::from(text), rest)
            }
            None => {
                let end = rest.find(',').unwrap_or(rest.len());
                (Value::Number(number(&rest[..end])?), &rest[end..])
            }
        };
        if fields.insert(key.into(), value).is_some() {
            return None;
        }
        body = match rest.strip_prefix(',') {
            Some(more) if !more.is_empty() => more,
            None if rest.is_empty() => rest,
            _ => return None,
        };
    }
    Some(fields)
}

fn number(text: &str) -> Option<Number> {
    match text.parse::<u32>() {
        Ok(whole) => Some(whole.into()),
        Err(_) => Number::from_f64(text.parse().ok()?),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::action::{Effect, TrimMode};

    fn call(body: &str) -> String {
        format!("<start_function_call>call:{body}<end_function_call>")
    }

    #[test]
    fn reads_the_documented_call() {
        let got = understand(&call(
            "trim{mode:<escape>remove_start<escape>,time:<escape>10s<escape>}",
        ));
        assert!(!got.unsupported);
        assert_eq!(got.edits[0].mode, Some(TrimMode::RemoveStart));
        assert_eq!(got.edits[0].time.as_deref(), Some("10s"));
    }

    #[test]
    fn keeps_the_supported_part() {
        let text = call("volume{percent:0}")
            + &call("unsupported{}")
            + &call("effect{name:<escape>reverse<escape>}");
        let got = understand(&text);
        assert!(got.unsupported);
        assert_eq!(got.edits.len(), 2);
        assert_eq!(got.edits[1].name, Some(Effect::Reverse));
    }

    #[test]
    fn never_returns_a_broken_call() {
        for text in [
            "",
            "hello",
            "<start_function_call>call:trim{mode:<escape>remove_start<escape>",
            &call("trim{mode:<escape>remove_start<escape>}"),
            &call("speed{factor:99}"),
            &call("speed{factor:}"),
            &call("speed{factor:2,factor:3}"),
            &call("speed{factor:2,}"),
            &call("speed{factor:NaN}"),
            &call("delete{path:<escape>C:<escape>}"),
            &call("cut{from:<escape>0:20<escape>,to:<escape>0:10<escape>}"),
        ] {
            let got = understand(text);
            assert!(got.edits.is_empty() && got.unsupported, "{text}");
        }
    }
}
