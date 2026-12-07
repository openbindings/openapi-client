use super::{BodyState, Header, append_bounded};
use flate2::bufread::GzDecoder;
use std::io::Read;

// Only gzip and its alias can be removed. Validate the whole list before decoding.
// Every admitted layer uses the same decoder, so only its count is needed.
pub(super) fn layers(headers: &[Header]) -> Option<usize> {
    let mut layers = 0;
    for coding in headers
        .iter()
        .filter(|h| h.name().eq_ignore_ascii_case("content-encoding"))
        .flat_map(|h| h.value().split(|&b| b == b','))
        .map(<[u8]>::trim_ascii)
        .filter(|coding| !coding.is_empty())
    {
        if !(coding.eq_ignore_ascii_case(b"gzip") || coding.eq_ignore_ascii_case(b"x-gzip")) {
            return None;
        }
        layers += 1;
    }
    (layers > 0).then_some(layers)
}

pub(super) async fn decode(
    wire: &[u8],
    layers: usize,
    limit: usize,
) -> Option<(Vec<u8>, BodyState)> {
    let mut previous = None;
    let mut chunk = vec![0; 16 * 1024];
    // The outermost stream is the last coding listed. Keep the original wire
    // bytes until every layer and every member trailer has been checked.
    for _ in 0..layers {
        let mut reader = GzDecoder::new(previous.as_deref().unwrap_or(wire));
        let mut decoded = Vec::new();
        loop {
            // Give cancellation and the total deadline a turn, even for empty members.
            tokio::task::consume_budget().await;
            // Read at most one byte beyond the bound, including at exact capacity.
            let wanted = chunk.len().min((limit - decoded.len()).saturating_add(1));
            let count = reader.read(&mut chunk[..wanted]).ok()?;
            if count == 0 {
                let rest = *reader.get_ref();
                if rest.is_empty() {
                    break;
                }
                reader.reset(rest);
            } else if !append_bounded(&mut decoded, &chunk[..count], limit) {
                return Some((decoded, BodyState::Truncated));
            }
        }
        previous = Some(decoded);
    }
    previous.map(|bytes| (bytes, BodyState::Complete))
}
