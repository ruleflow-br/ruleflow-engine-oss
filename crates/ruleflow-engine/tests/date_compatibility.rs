//! Public façade contract for the versioned civil date migration.

use ruleflow_engine::{RuleFlowDate, Value};

#[test]
fn civil_date_is_constructible_without_a_third_party_type() {
    let date = RuleFlowDate::from_ymd_opt(2024, 2, 29).unwrap();
    let value = Value::from(date);
    assert_eq!(value, Value::Date(date));
    assert_eq!(
        serde_json::to_value(&value).unwrap(),
        serde_json::json!("2024-02-29")
    );
    // The wire representation is deliberately still a JSON string.
    let decoded: Value = serde_json::from_str("\"2024-02-29\"").unwrap();
    assert_eq!(decoded, Value::from("2024-02-29"));
}
