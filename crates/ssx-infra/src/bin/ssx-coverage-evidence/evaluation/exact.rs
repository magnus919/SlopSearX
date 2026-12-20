use serde_json::{Value, json};
use ssx_json::Value as ExactValue;

type Result<T> = std::result::Result<T, String>;

pub(super) fn decode(raw: &[u8]) -> Result<Value> {
    fn convert(value: ExactValue) -> Result<Value> {
        Ok(match value {
            ExactValue::Null => Value::Null,
            ExactValue::Bool(value) => json!(value),
            ExactValue::String(value) => json!(value),
            ExactValue::Number(value) => Value::Number(
                value
                    .as_i64()
                    .map(Into::into)
                    .or_else(|| value.as_u64().map(Into::into))
                    .or_else(|| value.as_f64().and_then(serde_json::Number::from_f64))
                    .ok_or("evaluation number out of range")?,
            ),
            ExactValue::Array(values) => {
                Value::Array(values.into_iter().map(convert).collect::<Result<_>>()?)
            }
            ExactValue::Object(values) => Value::Object(
                values
                    .into_iter()
                    .map(|(key, value)| Ok((key, convert(value)?)))
                    .collect::<Result<_>>()?,
            ),
        })
    }
    let exact = ssx_json::from_slice(raw).map_err(|_| "invalid evaluation JSON")?;
    convert(exact)
}
