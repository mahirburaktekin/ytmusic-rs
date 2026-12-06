//! Tiny, panic-free navigation helpers over [`serde_json::Value`].
//!
//! YouTube Music responses are deeply nested and change shape over time, so
//! every lookup returns an `Option` and callers skip what they cannot parse.

use serde_json::Value;

/// Walk a path of object keys (`&str`) and array indices (`usize`).
///
/// ```
/// # use serde_json::json;
/// # use ytm_api::nav;
/// let v = json!({"a": [{"b": 1}]});
/// assert_eq!(nav!(&v, "a", 0, "b").and_then(|x| x.as_u64()), Some(1));
/// assert!(nav!(&v, "a", 3, "b").is_none());
/// ```
#[macro_export]
macro_rules! nav {
    ($v:expr $(, $k:expr)* $(,)?) => {{
        let r: Option<&serde_json::Value> = Some($v);
        $( let r = r.and_then(|x| x.get($k)); )*
        r
    }};
}

/// `nav!` + `as_str`, returning an owned `String`.
#[macro_export]
macro_rules! nav_str {
    ($v:expr $(, $k:expr)* $(,)?) => {
        $crate::nav!($v $(, $k)*).and_then(|x| x.as_str()).map(|s| s.to_string())
    };
}

/// Elements of an array value (empty when missing / not an array).
pub fn arr(v: Option<&Value>) -> &[Value] {
    v.and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

/// If `v` is an object with exactly one renderer key (`{"fooRenderer": {...}}`),
/// return `(key, inner)`.
pub fn renderer(v: &Value) -> Option<(&str, &Value)> {
    let obj = v.as_object()?;
    obj.iter()
        .find(|(k, _)| k.ends_with("Renderer") || k.ends_with("Model"))
        .map(|(k, v)| (k.as_str(), v))
}

/// Depth-first search for the first value stored under `key`.
pub fn find_key<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    match v {
        Value::Object(map) => {
            if let Some(x) = map.get(key) {
                return Some(x);
            }
            map.values().find_map(|x| find_key(x, key))
        }
        Value::Array(items) => items.iter().find_map(|x| find_key(x, key)),
        _ => None,
    }
}

/// Collect every value stored under `key`, depth first (does not descend into matches).
pub fn find_all<'a>(v: &'a Value, key: &str, out: &mut Vec<&'a Value>) {
    match v {
        Value::Object(map) => {
            for (k, x) in map {
                if k == key {
                    out.push(x);
                } else {
                    find_all(x, key, out);
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|x| find_all(x, key, out)),
        _ => {}
    }
}

/// Text of a `{"runs": [...]}` or `{"simpleText": ".."}` object, runs joined.
pub fn text(v: Option<&Value>) -> Option<String> {
    let v = v?;
    if let Some(s) = v.get("simpleText").and_then(Value::as_str) {
        return Some(s.to_string());
    }
    if let Some(s) = v.get("content").and_then(Value::as_str) {
        return Some(s.to_string());
    }
    let runs = v.get("runs")?.as_array()?;
    let s: String = runs
        .iter()
        .filter_map(|r| r.get("text")?.as_str())
        .collect();
    Some(s)
}

/// Text of the first run only.
pub fn first_run(v: Option<&Value>) -> Option<String> {
    let v = v?;
    v.get("simpleText")
        .or_else(|| v.get("runs")?.get(0)?.get("text"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn navigates_defensively() {
        let v = json!({"a": {"b": [1, {"c": "x"}]}});
        assert_eq!(nav_str!(&v, "a", "b", 1, "c").as_deref(), Some("x"));
        assert!(nav!(&v, "a", "b", 5).is_none());
        assert!(nav!(&v, "a", 0).is_none());
        assert_eq!(arr(nav!(&v, "a", "b")).len(), 2);
        assert!(arr(nav!(&v, "zzz")).is_empty());
        assert_eq!(find_key(&v, "c").and_then(Value::as_str), Some("x"));
    }

    #[test]
    fn joins_runs() {
        let v = json!({"runs": [{"text": "a"}, {"text": " • "}, {"text": "b"}]});
        assert_eq!(text(Some(&v)).as_deref(), Some("a • b"));
        assert_eq!(first_run(Some(&v)).as_deref(), Some("a"));
        assert_eq!(
            text(Some(&json!({"simpleText": "s"}))).as_deref(),
            Some("s")
        );
    }
}
