#[path = "support/declared_operation.rs"]
mod support;
use serde_json::json;
use support::*;

#[test]
fn declared_transfer_encoding_preserves_input_text() {
    let op = form(
        "multipart/form-data",
        json!({"type":"string","contentEncoding":"base64"}),
        json!({}),
    );
    let req = op
        .request()
        .form(&json!({"icon":"AP8="}))
        .prepare()
        .unwrap();
    let body = std::str::from_utf8(req.body().unwrap()).unwrap();
    assert_eq!(body.matches("Content-Transfer-Encoding: base64").count(), 1);
    assert!(body.contains("Content-Transfer-Encoding: base64\r\n\r\nAP8=\r\n"));
}
