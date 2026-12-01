use std::io;
use std::str::FromStr;

use rust_decimal::Decimal;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Number, Value, json};

pub const JSONRPC_VERSION: &str = "2.0";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WaveChannelMix {
    #[serde(default, alias = "Id", alias = "ID")]
    pub id: String,
    #[serde(
        default,
        alias = "Level",
        alias = "LEVEL",
        deserialize_with = "de_decimal"
    )]
    pub level: Decimal,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WaveChannel {
    #[serde(default, alias = "Id", alias = "ID")]
    pub id: String,
    #[serde(default, alias = "Name", alias = "NAME")]
    pub name: String,
    #[serde(default, alias = "Mixes", alias = "MIXES")]
    pub mixes: Vec<WaveChannelMix>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WaveMix {
    #[serde(default, alias = "Id", alias = "ID")]
    pub id: String,
    #[serde(default, alias = "Name", alias = "NAME")]
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct WaveLinkState {
    pub channels: Vec<WaveChannel>,
    pub mixes: Vec<WaveMix>,
}

fn de_decimal<'de, D: Deserializer<'de>>(d: D) -> Result<Decimal, D::Error> {
    match Value::deserialize(d)? {
        Value::Number(n) => Decimal::from_str(&n.to_string()).map_err(serde::de::Error::custom),
        Value::String(s) => Decimal::from_str(&s).map_err(serde::de::Error::custom),
        other => Err(serde::de::Error::custom(format!(
            "expected decimal, found {}",
            match other {
                Value::Null => "null",
                Value::Bool(_) => "boolean",
                Value::Array(_) => "array",
                Value::Object(_) => "object",
                _ => "unknown",
            }
        ))),
    }
}

fn decimal_value(d: Decimal) -> Value {
    let text = d.normalize().to_string();
    match Number::from_str(&text) {
        Ok(n) => Value::Number(n),
        Err(_) => Value::Number(Number::from(0)),
    }
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::other(message.into())
}

fn extract_collection(result: Value, property: &str) -> io::Result<Value> {
    match result {
        r @ Value::Array(_) => Ok(r),
        Value::Object(map) => map.get(property).cloned().ok_or_else(|| {
            invalid(format!(
                "Wave Link returned an unexpected {property} payload."
            ))
        }),
        _ => Err(invalid(format!(
            "Wave Link returned an unexpected {property} payload."
        ))),
    }
}

fn decode_list<T: for<'de> Deserialize<'de>>(value: Value) -> io::Result<Vec<T>> {
    if value.is_null() {
        return Ok(Vec::new());
    }
    serde_json::from_value(value).map_err(|e| invalid(e.to_string()))
}

pub fn request(id: i32, method: &str, params: Option<Value>) -> Value {
    let mut map = serde_json::Map::new();
    map.insert("id".into(), Value::from(id));
    map.insert("jsonrpc".into(), Value::from(JSONRPC_VERSION));
    map.insert("method".into(), Value::from(method));
    if let Some(params) = params {
        map.insert("params".into(), params);
    }
    Value::Object(map)
}

pub fn result(response: Value) -> io::Result<Value> {
    match response {
        Value::Object(mut map) => map
            .remove("result")
            .ok_or_else(|| invalid("Wave Link returned no result.")),
        _ => Err(invalid("Wave Link returned no result.")),
    }
}

pub fn channels(response: Value) -> io::Result<Vec<WaveChannel>> {
    decode_list(extract_collection(result(response)?, "channels")?)
}

pub fn mixes(response: Value) -> io::Result<Vec<WaveMix>> {
    decode_list(extract_collection(result(response)?, "mixes")?)
}

pub fn set_channel_params(channel: &str, mix: &str, level: Decimal) -> Value {
    let level = level.clamp(Decimal::ZERO, Decimal::ONE);
    json!({
        "id": channel,
        "mixes": [ { "id": mix, "level": decimal_value(level) } ]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_serializes_without_params() {
        let v = request(7, "getChannels", None);
        assert_eq!(v["id"], json!(7));
        assert_eq!(v["jsonrpc"], json!("2.0"));
        assert_eq!(v["method"], json!("getChannels"));
        assert!(v.get("params").is_none());
    }

    #[test]
    fn request_includes_params() {
        let v = request(1, "setChannel", Some(json!({ "id": "a" })));
        assert_eq!(v["params"], json!({ "id": "a" }));
    }

    #[test]
    fn set_channel_params_clamps_and_keeps_number() {
        let v = set_channel_params("ch", "mix", Decimal::new(15, 1));
        assert_eq!(v["id"], json!("ch"));
        assert_eq!(v["mixes"][0]["id"], json!("mix"));
        assert!(v["mixes"][0]["level"].is_number());
        assert_eq!(v["mixes"][0]["level"], json!(1));
        let v = set_channel_params("ch", "mix", Decimal::new(-25, 2));
        assert!(v["mixes"][0]["level"].is_number());
        assert_eq!(v["mixes"][0]["level"], json!(0));
        let v = set_channel_params("ch", "mix", Decimal::new(35, 2));
        assert_eq!(v["mixes"][0]["level"], json!(0.35));
    }

    #[test]
    fn result_missing_text() {
        let err = result(json!({ "id": 1 })).unwrap_err();
        assert_eq!(err.to_string(), "Wave Link returned no result.");
        let err = result(json!([1])).unwrap_err();
        assert_eq!(err.to_string(), "Wave Link returned no result.");
        assert_eq!(result(json!({ "result": 5 })).unwrap(), json!(5));
    }

    #[test]
    fn channels_decode_object_and_array_and_case_insensitive() {
        let r = json!({ "result": { "channels": [
            { "id": "c1", "name": "Mic", "mixes": [ { "id": "m1", "level": 0.5 } ] }
        ]}});
        let c = channels(r).unwrap();
        assert_eq!(c[0].id, "c1");
        assert_eq!(c[0].mixes[0].level, Decimal::new(5, 1));

        let r = json!({ "result": [ { "Id": "c2", "Name": "Game", "Mixes": [ { "ID": "m2", "LEVEL": 1 } ] } ] });
        let c = channels(r).unwrap();
        assert_eq!(c[0].name, "Game");
        assert_eq!(c[0].mixes[0].id, "m2");
        assert_eq!(c[0].mixes[0].level, Decimal::ONE);

        let c = channels(json!({ "result": { "channels": Value::Null } })).unwrap();
        assert!(c.is_empty());
        let c = channels(json!({ "result": [ {} ] })).unwrap();
        assert_eq!(c[0], WaveChannel::default());
    }

    #[test]
    fn channels_unexpected_payload_text() {
        let err = channels(json!({ "result": { "mixes": [] } })).unwrap_err();
        assert_eq!(
            err.to_string(),
            "Wave Link returned an unexpected channels payload."
        );
        let err = channels(json!({ "result": "x" })).unwrap_err();
        assert_eq!(
            err.to_string(),
            "Wave Link returned an unexpected channels payload."
        );
    }

    #[test]
    fn mixes_decode() {
        let m =
            mixes(json!({ "result": { "mixes": [ { "id": "m1", "name": "Stream" } ] } })).unwrap();
        assert_eq!(m[0].id, "m1");
        assert_eq!(m[0].name, "Stream");
        let err = mixes(json!({ "result": { "channels": [] } })).unwrap_err();
        assert_eq!(
            err.to_string(),
            "Wave Link returned an unexpected mixes payload."
        );
    }
}
