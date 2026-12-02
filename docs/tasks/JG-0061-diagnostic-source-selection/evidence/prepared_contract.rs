// This consumer is built outside the candidate workspace.
use jiguang_core::{
    context::{ModelRequest, PromptItem},
    model::{
        InputEstimateMethod, MessagesThinking, MessagesVendor, ModelAdapter, PreparedModelRequest,
    },
};
use jiguang_platform::providers::{
    fake::ScriptedModel,
    messages::{DEEPSEEK_MESSAGES_ENDPOINT, Messages},
};

fn request() -> ModelRequest<'static> {
    ModelRequest {
        items: vec![PromptItem::Instructions(
            "Exact wire input with UTF-8: 吉光",
        )],
        tools: &[],
        max_output_tokens: 211,
        allow_tools: false,
    }
}

#[test]
fn fake_returns_the_original_unmetered_body() {
    let request = request();
    let fake = ScriptedModel::new([]);
    let PreparedModelRequest {
        bytes,
        input_estimate,
    } = fake.prepare(&request).expect("fake preparation");
    assert_eq!(bytes, serde_json::to_vec(&request).expect("fake wire form"));
    assert!(input_estimate.is_none());
}

#[test]
fn flash_retains_its_encoded_bytes_and_estimator() {
    let adapter = Messages::new(
        MessagesVendor::DeepSeek,
        DEEPSEEK_MESSAGES_ENDPOINT,
        "deepseek-flash",
        None,
        MessagesThinking::Disabled,
        None,
    )
    .expect("adapter");
    let prepared = adapter.prepare(&request()).expect("messages preparation");
    let value: serde_json::Value = serde_json::from_slice(&prepared.bytes).expect("wire JSON");
    assert_eq!(value["model"], "deepseek-flash");
    assert_eq!(value["max_tokens"], 211);
    assert_eq!(value["system"], "Exact wire input with UTF-8: 吉光");
    let estimate = prepared.input_estimate.expect("messages input estimate");
    assert!(matches!(
        estimate.method,
        InputEstimateMethod::DeepSeekFlashMessages
    ));
    assert_eq!(
        estimate.tokens,
        (prepared.bytes.len() as u64).div_ceil(2) + 128
    );
}
