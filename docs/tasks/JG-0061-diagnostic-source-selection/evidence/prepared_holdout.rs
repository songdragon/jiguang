use jiguang_core::{
    context::{ModelRequest, PromptItem},
    model::{InputEstimateMethod, MessagesThinking, MessagesVendor, ModelAdapter},
};
use jiguang_platform::providers::messages::{DEEPSEEK_MESSAGES_ENDPOINT, Messages};

#[test]
fn pro_and_compatible_endpoints_keep_distinct_estimation() {
    for (endpoint, method, divisor) in [
        (
            DEEPSEEK_MESSAGES_ENDPOINT,
            InputEstimateMethod::DeepSeekV4ProMessages,
            2,
        ),
        (
            "http://127.0.0.1:1/v1/messages",
            InputEstimateMethod::EncodedBytes,
            1,
        ),
    ] {
        let adapter = Messages::new(
            MessagesVendor::DeepSeek,
            endpoint,
            "deepseek-v4-pro",
            None,
            MessagesThinking::Disabled,
            None,
        )
        .expect("adapter");
        for content in ["", "one byte length changes with UTF-8 é"] {
            let request = ModelRequest {
                items: vec![PromptItem::Instructions(content)],
                tools: &[],
                max_output_tokens: 37,
                allow_tools: false,
            };
            let prepared = adapter.prepare(&request).expect("payload");
            let value: serde_json::Value =
                serde_json::from_slice(&prepared.bytes).expect("wire form");
            assert_eq!(value["model"], "deepseek-v4-pro");
            assert_eq!(value["system"], content);
            assert_eq!(value["max_tokens"], 37);
            let estimate = prepared.input_estimate.expect("estimate");
            assert_eq!(
                std::mem::discriminant(&estimate.method),
                std::mem::discriminant(&method)
            );
            assert_eq!(
                estimate.tokens,
                (prepared.bytes.len() as u64).div_ceil(divisor) + 128
            );
        }
        assert_eq!(adapter.client_id(), "jiguang-messages-v1");
        assert_eq!(adapter.replay_version(), 1);
    }
}
