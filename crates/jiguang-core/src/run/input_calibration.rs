//! Input reservations learned from metered requests for the same task and model binding.

use crate::{
    model::{
        InputEstimateMethod, InputSample, InputTokenEstimate, ModelError, ModelErrorKind,
        TokenReservation, Usage,
    },
    profile::ProfileId,
};

const RATE_SCALE: u64 = 1_000_000;
const INPUT_MARGIN: u64 = 60_000;
const NON_ASCII_MARGIN: u64 = 20_000;
const ENVELOPE_TOKENS: u64 = 256;
const MIN_SAMPLES: u64 = 3;
const LARGE_DISCOVERY_BYTES: u64 = 12 * 1024;

/// A known input receipt for a near-identical prompt within the current run.
pub(super) struct MeteredWire {
    wire: Vec<u8>,
    input_tokens: u64,
}

impl MeteredWire {
    pub(super) fn from_rejection(
        wire: Option<Vec<u8>>,
        error: Option<&ModelError>,
        reservation: Option<TokenReservation>,
    ) -> Option<Self> {
        let error = error.filter(|error| error.kind == ModelErrorKind::InvalidOutput)?;
        Self::from_receipt(wire, error.usage, reservation)
    }

    pub(super) fn from_receipt(
        wire: Option<Vec<u8>>,
        usage: Option<Usage>,
        reservation: Option<TokenReservation>,
    ) -> Option<Self> {
        let input_tokens = usage?.input_tokens;
        if input_tokens == 0 || input_tokens > reservation?.input.tokens {
            return None;
        }
        Some(Self {
            wire: wire?,
            input_tokens,
        })
    }

    pub(super) fn from_opening(
        wire: Option<Vec<u8>>,
        usage: Option<Usage>,
        reservation: Option<TokenReservation>,
    ) -> Option<Self> {
        Self::from_receipt(
            wire.as_deref().and_then(Self::capture_large_prompt),
            usage,
            reservation,
        )
    }

    pub(super) fn capture_large_prompt(bytes: &[u8]) -> Option<Vec<u8>> {
        if (bytes.len() as u64) < LARGE_DISCOVERY_BYTES {
            return None;
        }
        without_output_limit(bytes)
    }

    pub(super) fn estimate(&self, next: &[u8]) -> Option<InputTokenEstimate> {
        self.estimate_splice(next, 1024, 8)
    }

    pub(super) fn estimate_nearby_prompt(&self, next: &[u8]) -> Option<InputTokenEstimate> {
        self.estimate_splice(&without_output_limit(next)?, 3072, 6)
    }

    fn estimate_splice(
        &self,
        next: &[u8],
        max_bytes: usize,
        max_fraction: usize,
    ) -> Option<InputTokenEstimate> {
        let prefix = self
            .wire
            .iter()
            .zip(next)
            .take_while(|(a, b)| a == b)
            .count();
        let before = &self.wire[prefix..];
        let after = &next[prefix..];
        let suffix = before
            .iter()
            .rev()
            .zip(after.iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let changed = (before.len() - suffix).saturating_add(after.len() - suffix);
        // Keep credit for the original input and charge both sides of the splice. A
        // widely rewritten prompt must go through the ordinary input estimator.
        (changed <= max_bytes && changed <= self.wire.len() / max_fraction).then(|| {
            InputTokenEstimate {
                tokens: self
                    .input_tokens
                    .saturating_add(changed as u64)
                    .saturating_add(ENVELOPE_TOKENS),
                method: InputEstimateMethod::ReceiptCalibrated,
                uncertainty_tokens: 0,
            }
        })
    }
}

fn without_output_limit(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut wire: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let fields = wire.as_object_mut()?;
    // Provider output caps do not affect the retained prompt or tool schema.
    fields.remove("max_output_tokens");
    fields.remove("max_tokens");
    serde_json::to_vec(&wire).ok()
}

impl InputSample {
    fn measure(bytes: &[u8]) -> Option<Self> {
        let count = bytes.len() as u64;
        if count == 0 {
            return None;
        }
        let non_ascii = bytes.iter().filter(|byte| !byte.is_ascii()).count() as u64;
        Some(Self {
            bytes: count,
            non_ascii_bytes: non_ascii,
            scoped_edit: false,
        })
    }

    fn non_ascii_rate(self) -> u64 {
        per_byte_rate(self.non_ascii_bytes, self.bytes)
    }
}

#[derive(Clone, Copy)]
pub(super) enum InputProjection {
    Regular,
    BaselineDiscovery,
    BaselineDelivery,
    Responses,
    ResponsesSource,
    ResponsesNamed,
    ScopedRequest,
    ScopedEdit,
    ScopedReview,
    FocusedReview,
    CompactFlashFirstEdit,
    FocusedSourceRepair,
    LocatedRuntimeRepair,
}

#[derive(Default)]
struct Observations {
    count: u64,
    lowest_input_rate: u64,
    highest_input_rate: u64,
    smallest_bytes: u64,
    largest_bytes: u64,
    highest_non_ascii_rate: u64,
    largest_non_ascii_bytes: u64,
    smallest_non_ascii_bytes: u64,
}

impl Observations {
    fn record(&mut self, shape: InputSample, input: u64) {
        let rate = per_byte_rate(input, shape.bytes);
        if self.count == 0 {
            self.smallest_bytes = shape.bytes;
            self.lowest_input_rate = rate;
            self.smallest_non_ascii_bytes = shape.non_ascii_bytes;
        }
        self.count += 1;
        self.lowest_input_rate = self.lowest_input_rate.min(rate);
        self.highest_input_rate = self.highest_input_rate.max(rate);
        self.smallest_bytes = self.smallest_bytes.min(shape.bytes);
        self.largest_bytes = self.largest_bytes.max(shape.bytes);
        self.highest_non_ascii_rate = self.highest_non_ascii_rate.max(shape.non_ascii_rate());
        self.largest_non_ascii_bytes = self.largest_non_ascii_bytes.max(shape.non_ascii_bytes);
        self.smallest_non_ascii_bytes = self.smallest_non_ascii_bytes.min(shape.non_ascii_bytes);
    }

    fn comparable_size(&self, shape: InputSample, minimum_samples: u64) -> bool {
        self.count >= minimum_samples
            && shape.bytes >= self.smallest_bytes.div_ceil(2)
            && shape.bytes <= self.largest_bytes.saturating_add(self.largest_bytes / 4)
    }

    fn concordant_pair(&self, shape: InputSample) -> bool {
        self.has_concordant_pair(8)
            && shape.bytes >= self.smallest_bytes - self.smallest_bytes / 8
            && shape.bytes <= self.largest_bytes + self.largest_bytes / 8
    }

    fn has_concordant_pair(&self, size_divisor: u64) -> bool {
        self.concordant_rates()
            && self.largest_bytes <= self.smallest_bytes + self.smallest_bytes / size_divisor
    }

    fn concordant_rates(&self) -> bool {
        self.count == 2
            && self.highest_input_rate <= self.lowest_input_rate + self.lowest_input_rate / 10
    }

    fn discovery_pair_growth(&self, shape: InputSample) -> Option<u64> {
        // Trust the measured mix when the two receipts and the next request retain
        // the same amount of non-ASCII text. Charge growth beyond the largest receipt
        // at the byte bound in addition to the measured rate.
        (self.concordant_rates()
            && self.largest_bytes > self.smallest_bytes.saturating_add(self.smallest_bytes / 8)
            && self.smallest_non_ascii_bytes == shape.non_ascii_bytes
            && self.largest_non_ascii_bytes == shape.non_ascii_bytes
            && shape.bytes >= self.smallest_bytes
            && shape.bytes <= self.largest_bytes.saturating_add(self.largest_bytes / 4))
        .then(|| shape.bytes.saturating_sub(self.largest_bytes))
    }

    fn source_projection_growth(&self, shape: InputSample, compression: u64) -> Option<u64> {
        let in_range = shape.bytes >= self.smallest_bytes.div_ceil(compression)
            && shape.bytes <= self.largest_bytes.saturating_add(self.largest_bytes / 2);
        if !in_range || (self.count < MIN_SAMPLES && !self.has_concordant_pair(4)) {
            return None;
        }
        // Charge additional bytes past the ordinary sample range at the wire-byte bound.
        let comparable = self.largest_bytes.saturating_add(self.largest_bytes / 4);
        Some(shape.bytes.saturating_sub(comparable))
    }
}

#[derive(Default)]
struct ReceiptSamples {
    regular: Observations,
    scoped_edit: Observations,
}

impl ReceiptSamples {
    fn for_shape(&mut self, shape: InputSample) -> &mut Observations {
        if shape.scoped_edit {
            &mut self.scoped_edit
        } else {
            &mut self.regular
        }
    }
}

pub(crate) struct InputCalibration(Option<ReceiptSamples>);

impl InputCalibration {
    pub(crate) fn new(enabled: bool) -> Self {
        Self(enabled.then(ReceiptSamples::default))
    }

    pub(crate) fn begin_run(&mut self, retain: bool) {
        if !retain || self.0.is_none() {
            self.0 = Some(ReceiptSamples::default());
        }
    }

    pub(super) fn measure(&self, bytes: &[u8]) -> Option<InputSample> {
        self.0.as_ref()?;
        InputSample::measure(bytes)
    }

    pub(super) fn measure_scoped_edit(&self, bytes: &[u8]) -> Option<InputSample> {
        let mut shape = self.measure(bytes)?;
        shape.scoped_edit = true;
        Some(shape)
    }

    fn estimate(
        &self,
        shape: InputSample,
        projection: InputProjection,
    ) -> Option<InputTokenEstimate> {
        let receipts = self.0.as_ref()?;
        let (samples, minimum) = match projection {
            InputProjection::FocusedReview => (&receipts.scoped_edit, 1),
            InputProjection::ScopedEdit | InputProjection::ScopedReview => {
                (&receipts.scoped_edit, 2)
            }
            _ => (&receipts.regular, MIN_SAMPLES),
        };
        let allow_pair = matches!(projection, InputProjection::Responses)
            || (matches!(projection, InputProjection::BaselineDiscovery)
                && shape.bytes >= LARGE_DISCOVERY_BYTES);
        let concordant_pair = allow_pair && samples.concordant_pair(shape);
        let growth = match projection {
            InputProjection::ResponsesSource
            | InputProjection::ScopedReview
            | InputProjection::LocatedRuntimeRepair => {
                samples.source_projection_growth(shape, 2)?
            }
            InputProjection::ResponsesNamed => samples.source_projection_growth(shape, 3)?,
            InputProjection::FocusedReview => {
                // One receipt is useful only for a comparable, smaller scoped request.
                let non_ascii_limit =
                    samples.largest_non_ascii_bytes + samples.largest_non_ascii_bytes / 8;
                if !samples.comparable_size(shape, minimum)
                    || shape.bytes > samples.largest_bytes
                    || shape.non_ascii_bytes > non_ascii_limit
                {
                    return None;
                }
                0
            }
            _ if samples.comparable_size(shape, minimum) || concordant_pair => 0,
            InputProjection::BaselineDiscovery | InputProjection::ScopedRequest => {
                samples.discovery_pair_growth(shape)?
            }
            _ => return None,
        };
        let non_ascii_limit = samples
            .highest_non_ascii_rate
            .saturating_add(NON_ASCII_MARGIN);
        let concentration = shape.non_ascii_rate().saturating_sub(non_ascii_limit);
        let extra = match projection {
            InputProjection::Regular
            | InputProjection::BaselineDiscovery
            | InputProjection::Responses
                if concentration == 0 =>
            {
                0
            }
            InputProjection::Regular
            | InputProjection::BaselineDiscovery
            | InputProjection::Responses => return None,
            // Newly retained localized source and policy text may be denser than the samples.
            InputProjection::BaselineDelivery
            | InputProjection::ResponsesSource
            | InputProjection::ResponsesNamed => shape
                .non_ascii_bytes
                .saturating_sub(samples.largest_non_ascii_bytes),
            // Keep a full additional allowance for multilingual policy and evidence.
            InputProjection::FocusedReview => shape.non_ascii_bytes,
            // A compact projection can remove ASCII while retaining the same multilingual
            // instructions. Reserve separately for the increased share seen in this body.
            InputProjection::CompactFlashFirstEdit
                if shape.non_ascii_bytes <= samples.largest_non_ascii_bytes =>
            {
                shape
                    .bytes
                    .saturating_mul(concentration)
                    .div_ceil(RATE_SCALE)
            }
            InputProjection::CompactFlashFirstEdit => return None,
            // A repair can introduce non-ASCII diagnostics absent from discovery. Charge
            // the extra bytes and any concentration introduced by dropping ASCII history.
            InputProjection::FocusedSourceRepair | InputProjection::LocatedRuntimeRepair => shape
                .non_ascii_bytes
                .saturating_sub(samples.largest_non_ascii_bytes)
                .saturating_add(
                    shape
                        .bytes
                        .saturating_mul(concentration)
                        .div_ceil(RATE_SCALE),
                ),
            // Scoped receipts already price the retained multilingual text at a measured rate.
            // Charge the full bound again only for a materially different text mix.
            InputProjection::ScopedRequest
            | InputProjection::ScopedEdit
            | InputProjection::ScopedReview
                if concentration == 0
                    && shape.non_ascii_bytes <= samples.largest_non_ascii_bytes =>
            {
                0
            }
            InputProjection::ScopedRequest
            | InputProjection::ScopedEdit
            | InputProjection::ScopedReview => shape.non_ascii_bytes,
        };
        let tokens = shape
            .bytes
            .saturating_mul(samples.highest_input_rate.saturating_add(INPUT_MARGIN))
            .div_ceil(RATE_SCALE)
            .saturating_add(ENVELOPE_TOKENS)
            .saturating_add(growth)
            .saturating_add(extra);
        Some(InputTokenEstimate {
            tokens,
            method: InputEstimateMethod::ReceiptCalibrated,
            uncertainty_tokens: 0,
        })
    }

    pub(super) fn choose(
        &self,
        sample: Option<InputSample>,
        standard: InputTokenEstimate,
        standard_fits: bool,
        projection: InputProjection,
    ) -> InputTokenEstimate {
        if standard_fits {
            return standard;
        }
        sample
            .and_then(|shape| self.estimate(shape, projection))
            .filter(|estimate| estimate.tokens < standard.tokens)
            .unwrap_or(standard)
    }

    pub(crate) fn record(
        &mut self,
        shape: Option<InputSample>,
        usage: Option<Usage>,
        reservation: Option<InputTokenEstimate>,
        metered_response: bool,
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
        if let Some(shape) = shape.filter(|_| metered_response) {
            samples.for_shape(shape).record(shape, usage.input_tokens);
        }
    }
}

pub(super) fn accepts_failure_receipt(
    profile: ProfileId,
    kind: ModelErrorKind,
    decoded_reply: bool,
) -> bool {
    if kind == ModelErrorKind::OutputLimit {
        return matches!(
            profile,
            ProfileId::OpenAiResponsesV8
                | ProfileId::OpenAiResponsesV9
                | ProfileId::DeepSeekFlashMessagesV19
        );
    }
    if kind != ModelErrorKind::InvalidOutput {
        return false;
    }
    match profile {
        // Responses can give a final input receipt even when the output is capped
        // before it forms a usable turn. Only a measured receipt becomes a sample.
        ProfileId::OpenAiResponsesV8 | ProfileId::OpenAiResponsesV9 => true,
        ProfileId::DeepSeekFlashMessagesV15
        | ProfileId::DeepSeekFlashMessagesV16
        | ProfileId::DeepSeekFlashMessagesV17
        | ProfileId::DeepSeekFlashMessagesV18
        | ProfileId::DeepSeekFlashMessagesV19 => decoded_reply,
        _ => false,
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
    fn scoped_retry_prices_only_a_small_change_in_the_rejected_request() {
        let wire = [b'a'; 20_914];
        let rejection = ModelError {
            usage: Some(usage(4640)),
            ..ModelError::new(ModelErrorKind::InvalidOutput, "invalid reply")
        };
        let reservation = TokenReservation {
            input: InputTokenEstimate {
                tokens: 21042,
                method: InputEstimateMethod::EncodedBytes,
                uncertainty_tokens: 0,
            },
            output_tokens: 3200,
        };
        let retry =
            MeteredWire::from_rejection(Some(wire.to_vec()), Some(&rejection), Some(reservation))
                .unwrap();
        let mut next = wire.to_vec();
        next.splice(5000..5000, [b'b'; 136]);
        assert_eq!(retry.estimate(&next).unwrap().tokens, 5032);
        next[9000] = b'c';
        assert!(retry.estimate(&next).is_none());

        let overrun = ModelError {
            usage: Some(usage(21043)),
            ..ModelError::new(ModelErrorKind::InvalidOutput, "invalid reply")
        };
        assert!(
            MeteredWire::from_rejection(Some(wire.to_vec()), Some(&overrun), Some(reservation))
                .is_none()
        );
        assert!(
            MeteredWire::from_rejection(Some(wire.to_vec()), None, Some(reservation)).is_none()
        );
    }

    #[test]
    fn opening_receipt_ignores_output_cap_and_bounds_the_charge_for_new_observations() {
        let wire = |tail: &str, cap: u64| {
            serde_json::to_vec(&serde_json::json!({
                "max_tokens": cap,
                "messages": ["rules ".repeat(3400), tail],
                "tools": ["verify"],
            }))
            .unwrap()
        };
        let prior = MeteredWire::from_opening(
            Some(wire("ABC", 5340)),
            Some(usage(5061)),
            Some(TokenReservation {
                input: InputTokenEstimate {
                    tokens: 20660,
                    method: InputEstimateMethod::EncodedBytes,
                    uncertainty_tokens: 0,
                },
                output_tokens: 5340,
            }),
        )
        .unwrap();
        assert_eq!(
            prior
                .estimate_nearby_prompt(&wire("ABC", 6000))
                .unwrap()
                .tokens,
            5317
        );
        assert_eq!(
            prior
                .estimate_nearby_prompt(&wire("ABCDEF", 6000))
                .unwrap()
                .tokens,
            5320
        );
        assert!(
            prior
                .estimate_nearby_prompt(&wire(&"a".repeat(4000), 6000))
                .is_none()
        );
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
    fn baseline_discovery_calibrates_only_after_two_concordant_near_size_receipts() {
        let mut calibration = InputCalibration::new(true);
        let reading = InputSample {
            bytes: 20_775,
            non_ascii_bytes: 500,
            scoped_edit: false,
        };
        let next = InputSample {
            bytes: 20_850,
            ..reading
        };
        let projection = InputProjection::BaselineDiscovery;
        calibration.record(Some(reading), Some(usage(4684)), None, true);
        assert!(calibration.estimate(next, projection).is_none());
        calibration.record(Some(reading), Some(usage(4690)), None, true);
        let estimate = calibration.estimate(next, projection).unwrap();
        assert!((5_500..6_700).contains(&estimate.tokens));
        assert!(
            calibration
                .estimate(
                    InputSample {
                        bytes: 24_000,
                        ..next
                    },
                    projection
                )
                .is_none()
        );
        assert!(
            calibration
                .estimate(
                    InputSample {
                        non_ascii_bytes: 2_000,
                        ..next
                    },
                    projection
                )
                .is_none()
        );
    }

    #[test]
    fn scoped_review_charges_for_growth_beyond_the_edit_sample_range() {
        let mut calibration = InputCalibration::new(true);
        let sample = calibration.measure_scoped_edit(&[b'a'; 16_000]).unwrap();
        for measured in [3600, 3700, 3650] {
            calibration.record(Some(sample), Some(usage(measured)), None, true);
        }
        let estimate =
            |bytes, projection| calibration.estimate(InputSample { bytes, ..sample }, projection);
        let ordinary_limit = estimate(20_000, InputProjection::ScopedReview)
            .unwrap()
            .tokens;
        let above_limit = estimate(21_000, InputProjection::ScopedReview)
            .unwrap()
            .tokens;
        assert!(above_limit >= ordinary_limit + 1000);
        assert!(estimate(21_000, InputProjection::ScopedEdit).is_none());
        assert!(estimate(24_001, InputProjection::ScopedReview).is_none());
    }

    #[test]
    fn one_scoped_receipt_admits_a_narrower_review_turn_with_margin() {
        let mut calibration = InputCalibration::new(true);
        let sample = InputSample {
            bytes: 10_966,
            non_ascii_bytes: 1_794,
            scoped_edit: true,
        };
        calibration.record(Some(sample), Some(usage(2_600)), None, true);
        let estimate = |bytes, non_ascii_bytes, projection| {
            calibration.estimate(
                InputSample {
                    bytes,
                    non_ascii_bytes,
                    ..sample
                },
                projection,
            )
        };
        let projection = InputProjection::FocusedReview;
        let estimated = estimate(7_613, 1_809, projection).unwrap();
        assert!(estimated.tokens > 2_600 && estimated.tokens + 512 < 6_917);
        let closeout = estimate(7_145, 1_821, projection).unwrap();
        assert!(closeout.tokens > 2_600 && closeout.tokens + 128 < 4_690);
        assert!(estimate(7_613, 1_794, InputProjection::ScopedEdit).is_none());
        assert!(estimate(7_613, 2_019, projection).is_none());
        assert!(estimate(10_967, 1_794, projection).is_none());
        assert!(estimate(2_000, 100, projection).is_none());
    }

    #[test]
    fn nearby_discovery_receipts_bound_a_located_runtime_repair() {
        let mut calibration = InputCalibration::new(true);
        let sample = |bytes, non_ascii_bytes| InputSample {
            bytes,
            non_ascii_bytes,
            scoped_edit: false,
        };
        let request = sample(9_400, 1_821);
        let projection = InputProjection::LocatedRuntimeRepair;
        calibration.record(Some(sample(13_560, 1_794)), Some(usage(3_672)), None, true);
        assert!(calibration.estimate(request, projection).is_none());
        calibration.record(Some(sample(15_126, 1_800)), Some(usage(4_177)), None, true);
        let estimate = calibration.estimate(request, projection).unwrap();
        assert!(estimate.tokens > 3_000 && estimate.tokens + 1_536 < 9_477);
        assert!(
            calibration
                .estimate(sample(4_000, 1_821), projection)
                .is_none()
        );
    }

    #[test]
    fn two_concordant_responses_receipts_open_the_third_request() {
        // Exact shape and receipts from the two cold runs in JG-0113.
        for (first, second, unicode, measured, remaining) in [
            (13_920, 14_176, 1_791, [3_113, 3_195], 13_528),
            (13_932, 14_188, 1_794, [3_098, 3_180], 13_600),
        ] {
            let shape = |bytes, non_ascii_bytes| InputSample {
                bytes,
                non_ascii_bytes,
                scoped_edit: false,
            };
            let standard = InputTokenEstimate {
                tokens: second + 128,
                method: InputEstimateMethod::EncodedBytes,
                uncertainty_tokens: 0,
            };
            let output = 6_000;
            let candidate = shape(second, unicode);
            let mut calibration = InputCalibration::new(true);
            let choose = |calibration: &InputCalibration, projection| {
                calibration.choose(
                    Some(candidate),
                    standard,
                    standard.tokens + output <= remaining,
                    projection,
                )
            };
            calibration.record(
                Some(shape(first, unicode)),
                Some(usage(measured[0])),
                None,
                true,
            );
            assert_eq!(
                choose(&calibration, InputProjection::Responses).tokens,
                standard.tokens
            );
            calibration.record(Some(candidate), Some(usage(measured[1])), None, true);
            assert_eq!(
                choose(&calibration, InputProjection::Regular).tokens,
                standard.tokens
            );
            let selected = choose(&calibration, InputProjection::Responses);
            assert!(matches!(
                selected.method,
                InputEstimateMethod::ReceiptCalibrated
            ));
            assert!(selected.tokens > measured[1]);
            assert!(selected.tokens + output < remaining);
            assert!(
                calibration
                    .estimate(
                        shape(second + second / 8 + 1, unicode),
                        InputProjection::Responses
                    )
                    .is_none()
            );
            assert!(
                calibration
                    .estimate(shape(second, unicode + 600), InputProjection::Responses)
                    .is_none()
            );
        }
    }

    #[test]
    fn bounded_discovery_pairs_use_the_cold_matrix_receipts_without_repricing_known_text() {
        for (small, large, used, unicode, next, remaining, projection) in [
            (
                10_221,
                17_005,
                [2570, 4481],
                1791,
                19_167,
                18_781,
                InputProjection::BaselineDiscovery,
            ),
            (
                11_520,
                14_223,
                [2459, 3116],
                1794,
                15_122,
                12_618,
                InputProjection::ScopedRequest,
            ),
        ] {
            let shape = |bytes, non_ascii_bytes| InputSample {
                bytes,
                non_ascii_bytes,
                scoped_edit: false,
            };
            let mut calibration = InputCalibration::new(true);
            calibration.record(
                Some(shape(small, unicode)),
                Some(usage(used[0])),
                None,
                true,
            );
            assert!(
                calibration
                    .estimate(shape(next, unicode), projection)
                    .is_none()
            );
            calibration.record(
                Some(shape(large, unicode)),
                Some(usage(used[1])),
                None,
                true,
            );
            let reserve = calibration
                .estimate(shape(next, unicode), projection)
                .unwrap();
            assert!(matches!(
                reserve.method,
                InputEstimateMethod::ReceiptCalibrated
            ));
            assert!(reserve.tokens >= used[1] + next - large);
            assert!(reserve.tokens + 6_000 <= remaining);
            assert!(
                calibration
                    .estimate(shape(next, unicode + 1), projection)
                    .is_none()
            );
            assert!(
                calibration
                    .estimate(shape(large + large / 4 + 1, unicode), projection)
                    .is_none()
            );
        }
    }

    #[test]
    fn scoped_observation_reuses_measured_multilingual_input_without_an_extra_charge() {
        let mut calibration = InputCalibration::new(true);
        for (bytes, input) in [
            (10_811, 2909),
            (13_471, 3586),
            (22_960, 6895),
            (16_286, 4576),
        ] {
            calibration.record(
                Some(InputSample {
                    bytes,
                    non_ascii_bytes: 1791,
                    scoped_edit: false,
                }),
                Some(usage(input)),
                None,
                true,
            );
        }
        let next = InputSample {
            bytes: 15_200,
            non_ascii_bytes: 1791,
            scoped_edit: false,
        };
        let standard = InputTokenEstimate {
            tokens: 7728,
            method: InputEstimateMethod::DeepSeekFlashMessages,
            uncertainty_tokens: 0,
        };
        let selected =
            calibration.choose(Some(next), standard, false, InputProjection::ScopedRequest);
        assert!(matches!(
            selected.method,
            InputEstimateMethod::ReceiptCalibrated
        ));
        assert!(selected.tokens + 768 < 7333);
        let extra = calibration
            .estimate(
                InputSample {
                    non_ascii_bytes: 2391,
                    ..next
                },
                InputProjection::ScopedRequest,
            )
            .unwrap();
        assert_eq!(extra.tokens - selected.tokens, 2391);
    }

    #[test]
    fn two_responses_receipts_with_different_token_density_keep_the_standard_bound() {
        let mut calibration = InputCalibration::new(true);
        let shape = calibration.measure(&[b'x'; 14_000]).unwrap();
        for tokens in [3_200, 3_600] {
            calibration.record(Some(shape), Some(usage(tokens)), None, true);
        }
        assert!(
            calibration
                .estimate(shape, InputProjection::Responses)
                .is_none()
        );
    }

    #[test]
    fn prewrite_reserves_extra_for_growing_request_and_localized_source() {
        // Request geometry from the third event-pagination turn in JG-0114.
        let shape = |bytes, non_ascii_bytes| InputSample {
            bytes,
            non_ascii_bytes,
            scoped_edit: false,
        };
        let mut calibration = InputCalibration::new(true);
        for (bytes, tokens) in [(13_920, 3_116), (14_176, 3_198)] {
            calibration.record(Some(shape(bytes, 1_791)), Some(usage(tokens)), None, true);
        }
        let expanded = shape(18_054, 3_129);
        assert!(
            calibration
                .estimate(expanded, InputProjection::Responses)
                .is_none()
        );
        let ascii = calibration
            .estimate(
                shape(expanded.bytes, 1_791),
                InputProjection::ResponsesSource,
            )
            .unwrap();
        let selected = calibration
            .estimate(expanded, InputProjection::ResponsesSource)
            .unwrap();
        assert_eq!(selected.tokens - ascii.tokens, 3_129 - 1_791);
        assert!(selected.tokens + 6_000 <= 13_525);
        assert!(
            calibration
                .estimate(shape(21_265, 3_129), InputProjection::ResponsesSource)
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
            .estimate(scoped, InputProjection::ScopedRequest)
            .unwrap();
        assert_eq!(reservation.tokens, 4654);
        let too_short = calibration.measure(&[b'a'; 6999]).unwrap();
        assert!(
            calibration
                .estimate(too_short, InputProjection::ScopedRequest)
                .is_none()
        );
    }

    #[test]
    fn comparable_flash_receipts_restore_edit_output_after_action_rejections() {
        let mut calibration = InputCalibration::new(true);
        let shape = |bytes| InputSample {
            bytes,
            non_ascii_bytes: 1791,
            scoped_edit: false,
        };
        let standard = InputTokenEstimate {
            tokens: 6128,
            method: InputEstimateMethod::DeepSeekFlashMessages,
            uncertainty_tokens: 0,
        };
        let reserve = |calibration: &InputCalibration, body, projection| {
            calibration.choose(Some(body), standard, false, projection)
        };
        // The compact request drops ASCII replay while retaining the multilingual instructions.
        for (bytes, tokens) in [(18_438, 5261), (18_749, 5324)] {
            calibration.record(Some(shape(bytes)), Some(usage(tokens)), None, true);
        }
        assert_eq!(
            reserve(
                &calibration,
                shape(12000),
                InputProjection::CompactFlashFirstEdit
            )
            .tokens,
            standard.tokens,
        );
        calibration.record(Some(shape(17_482)), Some(usage(4824)), None, true);
        assert_eq!(
            reserve(&calibration, shape(12000), InputProjection::Regular).tokens,
            standard.tokens,
        );
        let chosen = reserve(
            &calibration,
            shape(12000),
            InputProjection::CompactFlashFirstEdit,
        );
        assert!(matches!(
            chosen.method,
            InputEstimateMethod::ReceiptCalibrated
        ));
        assert_eq!(chosen.tokens, 4723);
        assert!(6899 - chosen.tokens >= 2048);

        let unseen = InputSample {
            bytes: 12000,
            non_ascii_bytes: 1792,
            scoped_edit: false,
        };
        assert_eq!(
            reserve(&calibration, unseen, InputProjection::CompactFlashFirstEdit).tokens,
            standard.tokens,
        );
    }

    #[test]
    fn flash_repair_uses_comparable_metered_discovery_without_training_on_the_repair() {
        let mut calibration = InputCalibration::new(true);
        let sample = InputSample {
            bytes: 10_342,
            non_ascii_bytes: 1796,
            scoped_edit: false,
        };
        let choose = |calibration: &InputCalibration, shape| {
            calibration.choose(
                Some(shape),
                InputTokenEstimate {
                    tokens: 5299,
                    method: InputEstimateMethod::DeepSeekFlashMessages,
                    uncertainty_tokens: 0,
                },
                false,
                InputProjection::FocusedSourceRepair,
            )
        };
        for (bytes, input) in [(10_918, 2918), (13_528, 3563)] {
            calibration.record(
                Some(InputSample {
                    bytes,
                    non_ascii_bytes: 1794,
                    ..sample
                }),
                Some(usage(input)),
                None,
                true,
            );
        }
        assert_eq!(choose(&calibration, sample).tokens, 5299);
        calibration.record(
            Some(InputSample {
                bytes: 16_684,
                non_ascii_bytes: 1794,
                ..sample
            }),
            Some(usage(4381)),
            None,
            true,
        );
        let reserve = choose(&calibration, sample);
        assert!(matches!(
            reserve.method,
            InputEstimateMethod::ReceiptCalibrated
        ));
        assert!(reserve.tokens > 2799);
        assert!(6406 - reserve.tokens >= 2700);
        assert_eq!(
            choose(
                &calibration,
                InputSample {
                    bytes: 22_000,
                    ..sample
                }
            )
            .tokens,
            5299
        );
    }

    #[test]
    fn output_limited_responses_can_supply_a_scoped_input_receipt() {
        let profile = ProfileId::OpenAiResponsesV8;
        assert!(accepts_failure_receipt(
            profile,
            ModelErrorKind::InvalidOutput,
            false
        ));
        assert!(!accepts_failure_receipt(
            profile,
            ModelErrorKind::Timeout,
            false
        ));
        assert!(!accepts_failure_receipt(
            ProfileId::OpenAiResponsesV7,
            ModelErrorKind::InvalidOutput,
            false
        ));
        assert!(!accepts_failure_receipt(
            ProfileId::DeepSeekFlashMessagesV17,
            ModelErrorKind::InvalidOutput,
            false
        ));
        assert!(accepts_failure_receipt(
            ProfileId::DeepSeekFlashMessagesV19,
            ModelErrorKind::OutputLimit,
            false
        ));
    }

    #[test]
    fn scoped_edit_calibrates_separately_from_ordinary_requests() {
        let mut calibration = InputCalibration::new(true);
        let candidate = calibration.measure_scoped_edit(&[b'x'; 11_354]).unwrap();
        let standard = InputTokenEstimate {
            tokens: 11_482,
            method: InputEstimateMethod::EncodedBytes,
            uncertainty_tokens: 0,
        };
        let ordinary = calibration.measure(&[b'x'; 11_165]);
        calibration.record(ordinary, Some(usage(2564)), None, true);
        let first = calibration.measure_scoped_edit(&[b'x'; 14_859]);
        calibration.record(first, Some(usage(3435)), None, true);
        assert_eq!(
            calibration
                .choose(
                    Some(candidate),
                    standard,
                    false,
                    InputProjection::ScopedEdit,
                )
                .tokens,
            standard.tokens
        );
        let second = calibration.measure_scoped_edit(&[b'x'; 11_165]);
        calibration.record(second, Some(usage(2564)), None, true);
        let selected = calibration.choose(
            Some(candidate),
            standard,
            false,
            InputProjection::ScopedEdit,
        );
        assert!(matches!(
            selected.method,
            InputEstimateMethod::ReceiptCalibrated
        ));
        assert!(selected.tokens + 768 < 11926);
        assert!(selected.tokens > 3435);
    }

    #[test]
    fn scoped_edit_reuses_priced_multilingual_context_when_receipts_match() {
        let mut calibration = InputCalibration::new(true);
        let shape = |bytes, non_ascii_bytes| InputSample {
            bytes,
            non_ascii_bytes,
            scoped_edit: true,
        };
        calibration.record(Some(shape(7_761, 1_794)), Some(usage(2_082)), None, true);
        calibration.record(Some(shape(7_993, 1_794)), Some(usage(2_125)), None, true);
        let standard = InputTokenEstimate {
            tokens: 4_090,
            method: InputEstimateMethod::DeepSeekFlashMessages,
            uncertainty_tokens: 0,
        };
        let select = |candidate| {
            calibration.choose(
                Some(candidate),
                standard,
                false,
                InputProjection::ScopedEdit,
            )
        };
        let matching = select(shape(7_924, 1_794));
        assert!(matches!(
            matching.method,
            InputEstimateMethod::ReceiptCalibrated
        ));
        assert!(matching.tokens > 2_125 && matching.tokens + 768 <= 3_800);
        assert_eq!(select(shape(7_924, 2_300)).tokens, standard.tokens);
    }

    #[test]
    fn compact_baseline_delivery_uses_three_comparable_receipts() {
        let shape = |bytes, non_ascii_bytes| InputSample {
            bytes,
            non_ascii_bytes,
            scoped_edit: false,
        };
        let mut calibration = InputCalibration::new(true);
        let standard = InputTokenEstimate {
            tokens: 7_774,
            method: InputEstimateMethod::EncodedBytes,
            uncertainty_tokens: 0,
        };
        let estimate = |calibration: &InputCalibration, sample| {
            calibration.choose(
                Some(sample),
                standard,
                false,
                InputProjection::BaselineDelivery,
            )
        };
        // Observed discovery receipts from the same GLM search task.
        for (bytes, tokens) in [(10_324, 2_590), (14_742, 3_886)] {
            calibration.record(Some(shape(bytes, 1_794)), Some(usage(tokens)), None, true);
        }
        let delivery = shape(7_646, 1_794);
        assert!(matches!(
            estimate(&calibration, delivery).method,
            InputEstimateMethod::EncodedBytes
        ));
        calibration.record(Some(shape(15_299, 1_794)), Some(usage(4_189)), None, true);
        let selected = estimate(&calibration, delivery);
        assert!(matches!(
            selected.method,
            InputEstimateMethod::ReceiptCalibrated
        ));
        assert!(selected.tokens > 1_764 && selected.tokens + 3_000 <= 6_347);
        assert_eq!(
            estimate(&calibration, shape(7_646, 2_300)).tokens,
            selected.tokens + 506
        );
        assert!(matches!(
            estimate(&calibration, shape(4_000, 1_794)).method,
            InputEstimateMethod::EncodedBytes
        ));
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
