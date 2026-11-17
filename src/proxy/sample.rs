use {super::*, crate::proxy::sse::push_capped_tail};

pub(super) const SAMPLE_TRANSCRIPT_CAP: usize = 8192;

/// Decide whether a request is sampled for detailed logging. Counter-based
/// when `every_n > 0` (takes precedence); otherwise a deterministic
/// pseudo-random draw derived from the counter is compared to `rate`, so
/// sampling needs no entropy source and reproduces for the same counter.
pub(super) fn should_sample(counter: u64, every_n: u32, rate: f64) -> bool {
    if every_n > 0 {
        return counter.is_multiple_of(every_n as u64);
    }
    if rate > 0.0 {
        let mut h = DefaultHasher::new();
        counter.hash(&mut h);
        let frac = (h.finish() >> 11) as f64 / (1u64 << 53) as f64;
        return frac < rate;
    }
    false
}

/// Stable (in-process) hash of arbitrary bytes, used to correlate a sampled
/// request with its response.
pub(super) fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish()
}

/// Cap `bytes` to the sample-transcript cap, keeping the newest bytes.
/// Returns the transcript and whether truncation occurred.
pub(super) fn sample_transcript(bytes: &[u8]) -> (Vec<u8>, bool) {
    let mut transcript = Vec::new();
    push_capped_tail(&mut transcript, bytes, SAMPLE_TRANSCRIPT_CAP);
    let truncated = transcript.len() < bytes.len();
    (transcript, truncated)
}

/// Log a sampled request/response body: canonical bytes hashed and transcript
/// truncated to `SAMPLE_TRANSCRIPT_CAP`. DEBUG level, only when `sampled`.
pub(super) fn log_sampled_transcript(request_id: &str, upstream: Option<&str>, bytes: &[u8]) {
    let hash = hash_bytes(bytes);
    let (transcript, truncated) = sample_transcript(bytes);
    tracing::debug!(
        request_id,
        upstream,
        hash,
        transcript_len = transcript.len(),
        truncated,
        transcript = %String::from_utf8_lossy(&transcript),
        "sampled transcript"
    );
}
