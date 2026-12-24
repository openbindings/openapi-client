//! Additional streaming read boundary checks.
use super::*;
use crate::{Code, HostCapabilities, Provenance, ResponseInput, TransportResult, UploadState};
use dynamic_openapi_client::transport::HeaderDelivery;
use dynamic_openapi_client::{Document, Limits};
use std::time::Duration;

#[derive(Default)]
struct Probe {
    seen: Vec<u8>,
    max_block: usize,
    reject: bool,
}
impl ResponseObserver for Probe {
    async fn chunk(&mut self, _: u16, _: &[Header], b: &[u8]) -> bool {
        assert!(!b.is_empty());
        self.max_block = self.max_block.max(b.len());
        self.seen.extend_from_slice(b);
        !self.reject
    }
}

fn body<'a>(probe: &'a mut Probe, token: &'a Cancellation, retained: usize) -> Body<'a, 'a, Probe> {
    Body {
        observer: probe,
        status: 200,
        headers: &[],
        started: Instant::now(),
        timeout: Duration::from_secs(15),
        cancellation: token,
        retained,
        offered: 0,
        bytes: Vec::new(),
        wire: 0,
        cutoff: None,
    }
}

fn gzip(b: &[u8]) -> Vec<u8> {
    let mut w = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    w.write_all(b).unwrap();
    w.finish().unwrap()
}

async fn inflate(chunks: &[&[u8]], limit: usize) -> (Stop, Vec<u8>) {
    let token = Cancellation::default();
    let mut probe = Probe::default();
    let mut b = body(&mut probe, &token, 1);
    let mut decoder = MultiGzDecoder::new(Block {
        bytes: Vec::new(),
        room: limit,
        over: false,
    });
    let mut stop = (BodyState::Complete, None);
    for (i, chunk) in chunks.iter().chain(std::iter::once(&&[][..])).enumerate() {
        if let Err(result) = b.inflate(&mut decoder, chunk, i == chunks.len()).await {
            stop = result;
            break;
        }
    }
    // However far the input expands, one block of output is held at a time.
    assert!(decoder.get_ref().bytes.capacity() <= 64 * 1024);
    let n = b.offered;
    assert!(b.bytes.len() <= 1);
    assert_eq!(n, probe.seen.len());
    assert!(probe.max_block <= 8192);
    (stop, probe.seen)
}

#[tokio::test]
async fn gzip_splits_and_malformed() {
    let first = gzip(br#"{"v":1}"#);
    let second = gzip(b"\n{}");
    let joined = [first.clone(), second.clone()].concat();
    let truth = b"{\"v\":1}\n{}";

    for i in 0..=joined.len() {
        let (stop, out) = inflate(&[&joined[..i], &joined[i..]], truth.len()).await;
        assert_eq!(
            (stop, out),
            ((BodyState::Complete, None), truth.to_vec()),
            "split={i}"
        );
    }
    let all = joined.chunks(1).collect::<Vec<_>>();
    let (stop, out) = inflate(&all, truth.len()).await;
    assert_eq!((stop, out), ((BodyState::Complete, None), truth.to_vec()));
    for i in 1..joined.len() {
        let (stop, out) = inflate(&[&joined[..i]], truth.len()).await;
        assert!(truth.starts_with(&out));
        assert_eq!(
            stop.0,
            if i == first.len() {
                BodyState::Complete
            } else {
                BodyState::Failed
            },
            "prefix={i}"
        );
    }
    for i in [0, 1, 2, 3, joined.len() - 1, joined.len() - 8] {
        let mut bad = joined.clone();
        bad[i] ^= 255;
        let (stop, out) = inflate(&[&bad], truth.len()).await;
        assert_eq!(stop.0, BodyState::Failed, "corruption={i}");
        assert!(truth.starts_with(&out));
    }
}

#[tokio::test]
async fn expansion_and_cutoffs() {
    let plain = vec![b'x'; 4 * 1024 * 1024];
    let wire = gzip(&plain);
    for limit in [
        0,
        1,
        7,
        8191,
        8192,
        8193,
        65535,
        plain.len() - 1,
        plain.len(),
        usize::MAX,
    ] {
        let (stop, out) = inflate(&[&wire], limit).await;
        assert_eq!(out, plain[..limit.min(plain.len())]);
        assert_eq!(
            stop.0,
            if limit >= plain.len() {
                BodyState::Complete
            } else {
                BodyState::Truncated
            }
        );
    }
}

#[tokio::test]
async fn response_cutoffs() {
    let token = Cancellation::default();
    let plain = vec![b'x'; 8193];
    let wire = gzip(&plain);
    for (gzip, limit, data, cutoff, offered) in [
        (false, 0, vec![1], Some(StreamLimit::Wire), 0),
        (false, 1, vec![1], None, 1),
        (false, 1, vec![1, 2], Some(StreamLimit::Wire), 1),
        (true, 0, wire.clone(), Some(StreamLimit::Wire), 0),
        (true, 8, wire.clone(), Some(StreamLimit::Wire), 0),
        (true, 8192, wire.clone(), Some(StreamLimit::Decoded), 8192),
        (true, 8193, wire, None, 8193),
    ] {
        let mut response = reqwest::Response::from(http::Response::new(data));
        let mut probe = Probe::default();
        let mut cancelled = std::pin::pin!(token.cancelled());
        let (bytes, state, detail, _, evidence) = body(&mut probe, &token, limit.min(1))
            .read(&mut response, limit, gzip, true, cancelled.as_mut())
            .await;
        assert_eq!(
            state,
            if cutoff.is_some() {
                BodyState::Truncated
            } else {
                BodyState::Complete
            }
        );
        assert_eq!(detail, None);
        assert_eq!(probe.seen.len(), offered);
        assert_eq!(bytes, probe.seen[..offered.min(1)]);
        assert_eq!(
            evidence,
            Some(StreamEvidence {
                offered,
                limit: cutoff
            })
        );
    }
}

#[tokio::test]
async fn refuses_after_first_offered_chunk() {
    let token = Cancellation::default();
    for gzip_mode in [false, true] {
        let mut probe = Probe {
            reject: true,
            ..Probe::default()
        };
        let data = if gzip_mode {
            gzip(b"abc")
        } else {
            b"abc".to_vec()
        };
        let mut response = reqwest::Response::from(http::Response::new(data));
        let mut cancelled = std::pin::pin!(token.cancelled());
        let (bytes, state, detail, _, evidence) = body(&mut probe, &token, 2)
            .read(&mut response, 100, gzip_mode, true, cancelled.as_mut())
            .await;
        assert_eq!(state, BodyState::Failed);
        assert_eq!(detail, Some("response observation stopped"));
        assert_eq!(bytes, b"ab");
        assert_eq!(
            evidence,
            Some(StreamEvidence {
                offered: 3,
                limit: None
            })
        );
    }
}

#[tokio::test]
async fn streamed_evidence() {
    let doc=Document::parse(
        r#"{"openapi":"3.1.0","servers":[{"url":"https://example.invalid"}],"paths":{"/":{"get":{"operationId":"run"}}}}"#,
        None,
        Limits {stream_bytes:4,..Limits::default()},
    ).unwrap();
    let request = doc
        .operation_id("run")
        .unwrap()
        .request()
        .prepare()
        .unwrap();
    let wire = Some(StreamLimit::Wire);
    let decoded = Some(StreamLimit::Decoded);
    use BodyState::{Complete, Failed, Truncated};
    use Provenance::{HostDelivered, Wire};
    for (offered, prefix, body_state, provenance, limit, invalid) in [
        (0, 0, Complete, Wire, None, false),
        (0, 1, Complete, Wire, None, true),
        (1, 1, Complete, Wire, None, false),
        (4, 2, Truncated, Wire, wire, false),
        (5, 0, Truncated, Wire, wire, true),
        (usize::MAX, 0, Failed, Wire, None, true),
        (3, 0, Truncated, Wire, wire, true),
        (3, 0, Truncated, HostDelivered, wire, false),
        (0, 0, Truncated, HostDelivered, wire, false),
        (3, 0, Truncated, HostDelivered, decoded, true),
        (4, 1, Truncated, HostDelivered, decoded, false),
        (4, 1, Complete, HostDelivered, decoded, true),
        (4, 1, Failed, HostDelivered, wire, true),
        (4, 1, Truncated, Wire, decoded, true),
    ] {
        let out = request
            .invoke(
                Cancellation::default(),
                &HostCapabilities::programmable(),
                |_, _| async move {
                    let mut input = ResponseInput::new(
                        200,
                        vec![Header::new("content-type", "application/json")],
                        vec![b'1'; prefix].into(),
                        body_state,
                        provenance,
                    );
                    input.stream = Some(StreamEvidence { offered, limit });
                    input.header_delivery = HeaderDelivery::Complete;
                    TransportResult {
                        response: Some(input),
                        upload: UploadState::Unknown,
                        error_detail: None,
                    }
                },
            )
            .await;
        let d = out.body_json().unwrap_err();
        assert_eq!(
            d.code(),
            if invalid {
                Code::InvalidHostEvidence
            } else {
                Code::IncompleteBody
            }
        );
        assert!(out.raw().is_none());
        assert_eq!(out.stream_prefix().unwrap().len(), prefix);
        assert_eq!(out.stream_limit(), limit);
        if !invalid {
            assert_eq!(d.reason().is_some(), limit.is_some());
        }
    }
}
