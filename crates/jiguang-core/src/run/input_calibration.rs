//! Input reservations learned from metered requests in the current Run.

use crate::model::{InputEstimateMethod, InputTokenEstimate, Usage};

const RATE_SCALE: u64 = 1_000_000;
const INPUT_MARGIN: u64 = 60_000;
const NON_ASCII_MARGIN: u64 = 20_000;
const ENVELOPE_TOKENS: u64 = 256;
const MIN_SAMPLES: u64 = 3;

#[derive(Clone, Copy)]
pub(super) struct InputShape {
    bytes: u64,
    non_ascii_bytes: u64,
}

impl InputShape {
    fn measure(bytes: &[u8]) -> Option<Self> {
        let count = bytes.len() as u64;
        if count == 0 {
            return None;
        }
        let non_ascii = bytes.iter().filter(|byte| !byte.is_ascii()).count() as u64;
        Some(Self {
            bytes: count,
            non_ascii_bytes: non_ascii,
        })
    }

    fn non_ascii_rate(self) -> u64 {
        per_byte_rate(self.non_ascii_bytes, self.bytes)
    }
}

#[derive(Clone, Copy)]
pub(super) enum InputProjection {
    Regular,
    ScopedCompiler,
}

#[derive(Default)]
struct Observations {
    count: u64,
    highest_input_rate: u64,
    smallest_bytes: u64,
    largest_bytes: u64,
    highest_non_ascii_rate: u64,
}

impl Observations {
    fn record(&mut self, shape: InputShape, input: u64) {
        if self.count == 0 {
            self.smallest_bytes = shape.bytes;
        }
        self.count += 1;
        self.highest_input_rate = self
            .highest_input_rate
            .max(per_byte_rate(input, shape.bytes));
        self.smallest_bytes = self.smallest_bytes.min(shape.bytes);
        self.largest_bytes = self.largest_bytes.max(shape.bytes);
        self.highest_non_ascii_rate = self.highest_non_ascii_rate.max(shape.non_ascii_rate());
    }

    fn comparable_size(&self, shape: InputShape) -> bool {
        self.count >= MIN_SAMPLES
            && shape.bytes >= self.smallest_bytes.div_ceil(2)
            && shape.bytes <= self.largest_bytes.saturating_add(self.largest_bytes / 4)
    }
}

pub(super) struct InputCalibration(Option<Observations>);

impl InputCalibration {
    pub(super) fn new(enabled: bool) -> Self {
        Self(enabled.then(Observations::default))
    }

    pub(super) fn measure(&self, bytes: &[u8]) -> Option<InputShape> {
        self.0.as_ref()?;
        InputShape::measure(bytes)
    }

    fn estimate(
        &self,
        shape: InputShape,
        projection: InputProjection,
    ) -> Option<InputTokenEstimate> {
        let samples = self
            .0
            .as_ref()
            .filter(|samples| samples.comparable_size(shape))?;
        let extra = match projection {
            InputProjection::Regular => {
                if shape.non_ascii_rate()
                    > samples
                        .highest_non_ascii_rate
                        .saturating_add(NON_ASCII_MARGIN)
                {
                    return None;
                }
                0
            }
            // Project instructions can occupy a greater share of a compact request.
            InputProjection::ScopedCompiler => shape.non_ascii_bytes,
        };
        let tokens = shape
            .bytes
            .saturating_mul(samples.highest_input_rate.saturating_add(INPUT_MARGIN))
            .div_ceil(RATE_SCALE)
            .saturating_add(ENVELOPE_TOKENS)
            .saturating_add(extra);
        Some(InputTokenEstimate {
            tokens,
            method: InputEstimateMethod::ReceiptCalibrated,
        })
    }

    pub(super) fn choose(
        &self,
        sample: Option<InputShape>,
        standard: InputTokenEstimate,
        remaining: u64,
        desired_output: u64,
        projection: InputProjection,
    ) -> InputTokenEstimate {
        if standard.tokens.saturating_add(desired_output) <= remaining {
            return standard;
        }
        sample
            .and_then(|shape| self.estimate(shape, projection))
            .filter(|estimate| estimate.tokens < standard.tokens)
            .unwrap_or(standard)
    }

    pub(super) fn record(
        &mut self,
        shape: Option<InputShape>,
        usage: Option<Usage>,
        reservation: Option<InputTokenEstimate>,
        successful: bool,
    ) {
        let Some(samples) = self.0.as_mut() else {
            return;
        };
        let Some(usage) = usage.filter(|usage| usage.input_tokens > 0) else {
            self.0 = None;
            return;
        };
        if let Some(estimate) = reservation
            && matches!(estimate.method, InputEstimateMethod::ReceiptCalibrated)
            && usage.input_tokens > estimate.tokens
        {
            self.0 = None;
            return;
        }
        if let Some(shape) = shape.filter(|_| successful) {
            samples.record(shape, usage.input_tokens);
        }
    }
}

fn per_byte_rate(tokens: u64, bytes: u64) -> u64 {
    tokens.saturating_mul(RATE_SCALE).div_ceil(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage(input_tokens: u64) -> Usage {
        Usage {
            input_tokens,
            output_tokens: 100,
        }
    }

    #[test]
    fn uses_three_successful_comparable_receipts_and_the_max_rate() {
        let mut calibration = InputCalibration::new(true);
        let shape = calibration.measure(&[b'a'; 14_000]).unwrap();
        for input in [3250, 3300] {
            calibration.record(Some(shape), Some(usage(input)), None, true);
        }
        assert!(
            calibration
                .estimate(shape, InputProjection::Regular)
                .is_none()
        );
        calibration.record(Some(shape), Some(usage(9000)), None, false);
        assert!(
            calibration
                .estimate(shape, InputProjection::Regular)
                .is_none()
        );
        calibration.record(Some(shape), Some(usage(3200)), None, true);
        let observed = calibration
            .estimate(shape, InputProjection::Regular)
            .unwrap();
        assert_eq!(observed.tokens, 4397);
        assert!(matches!(
            observed.method,
            InputEstimateMethod::ReceiptCalibrated
        ));

        let longer = calibration.measure(&[b'a'; 17_501]).unwrap();
        assert!(
            calibration
                .estimate(longer, InputProjection::Regular)
                .is_none()
        );
        let shorter = calibration.measure(&[b'a'; 6999]).unwrap();
        assert!(
            calibration
                .estimate(shorter, InputProjection::Regular)
                .is_none()
        );
        let unicode = calibration.measure(&[0xe4; 14_000]).unwrap();
        assert!(
            calibration
                .estimate(unicode, InputProjection::Regular)
                .is_none()
        );
    }

    #[test]
    fn scoped_compiler_reserves_extra_for_non_ascii_bytes_within_the_observed_size_range() {
        let mut calibration = InputCalibration::new(true);
        let normal = calibration.measure(&[b'a'; 14_000]).unwrap();
        for _ in 0..MIN_SAMPLES {
            calibration.record(Some(normal), Some(usage(3200)), None, true);
        }
        let body = format!("{}{}", "a".repeat(7200), "界".repeat(600));
        let scoped = calibration.measure(body.as_bytes()).unwrap();
        assert!(
            calibration
                .estimate(scoped, InputProjection::Regular)
                .is_none()
        );
        let reservation = calibration
            .estimate(scoped, InputProjection::ScopedCompiler)
            .unwrap();
        assert_eq!(reservation.tokens, 4654);
        let too_short = calibration.measure(&[b'a'; 6999]).unwrap();
        assert!(
            calibration
                .estimate(too_short, InputProjection::ScopedCompiler)
                .is_none()
        );
    }

    #[test]
    fn missing_or_underestimated_usage_disables_calibration_for_the_run() {
        assert!(InputCalibration::new(false).measure(b"ignored").is_none());
        for usage in [None, Some(usage(4600))] {
            let mut calibration = InputCalibration::new(true);
            let shape = calibration.measure(&[b'x'; 14_000]).unwrap();
            for _ in 0..MIN_SAMPLES {
                calibration.record(
                    Some(shape),
                    Some(Usage {
                        input_tokens: 3200,
                        output_tokens: 50,
                    }),
                    None,
                    true,
                );
            }
            let estimate = calibration
                .estimate(shape, InputProjection::Regular)
                .unwrap();
            calibration.record(Some(shape), usage, Some(estimate), true);
            assert!(calibration.measure(b"later").is_none());
            assert!(
                calibration
                    .estimate(shape, InputProjection::Regular)
                    .is_none()
            );
        }
    }
}
