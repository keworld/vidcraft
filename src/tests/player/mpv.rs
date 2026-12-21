//! Tests for `src/player/mpv`.
use super::*;

#[test]
fn node_value_accessors() {
    let value = NodeValue::Map(vec![
        ("w".to_string(), NodeValue::Int(1920)),
        ("format".to_string(), NodeValue::String("bgra".to_string())),
    ]);
    assert_eq!(value.get("w").and_then(NodeValue::as_int), Some(1920));
    assert_eq!(
        value.get("format").and_then(NodeValue::as_str),
        Some("bgra")
    );
    assert_eq!(value.get("missing"), None);
    assert_eq!(NodeValue::Bytes(vec![1, 2]).as_bytes(), Some(&[1u8, 2][..]));
    assert_eq!(NodeValue::None.as_int(), None);
}
