//! Measure final provider wire bytes on stdin without a client or credentials.

use std::io::{self, Read};

use jiguang_platform::providers::request_meter::{MAX_REQUEST_BYTES, measure};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let [model]: [String; 1] = std::env::args()
        .skip(1)
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| "usage: request_meter MODEL < request.json")?;
    let mut body = Vec::new();
    io::stdin()
        .lock()
        .take(MAX_REQUEST_BYTES as u64 + 1)
        .read_to_end(&mut body)?;
    let reading = measure(&model, &body)?;
    serde_json::to_writer(io::stdout().lock(), &reading)?;
    Ok(())
}
