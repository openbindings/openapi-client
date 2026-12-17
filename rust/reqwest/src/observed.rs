// Only selected observations pass through the incremental reader.
// Regardless of framing, offer each output before the next network read.
use super::{
    BodyState, Cancellation, Header, Provenance, StreamEvidence, StreamLimit,
    advanced::ResponseObserver, append_bounded, body_error,
};
use flate2::write::MultiGzDecoder;
use std::io::{self, Write};
use tokio::time::Instant;

type Stop = (BodyState, Option<&'static str>);
const CANCELLED: Stop = (
    BodyState::Failed,
    Some("local cancellation during response body"),
);
const TIMEOUT: Stop = (BodyState::Failed, Some("response body deadline exceeded"));
const SEGMENT: usize = 8192;

pub(super) struct Body<'a, 'b, O> {
    pub observer: &'a mut O,
    pub status: u16,
    pub headers: &'b [Header],
    pub started: Instant,
    pub timeout: std::time::Duration,
    pub cancellation: &'b Cancellation,
    pub retained: usize,
    pub offered: usize,
    pub bytes: Vec<u8>,
    pub wire: usize,
    pub cutoff: Option<StreamLimit>,
}

// The writer receives only the currently decoded block. Drop the writer on
// overflow after offering exactly the remaining allowance to the observer.
struct Block {
    bytes: Vec<u8>,
    room: usize,
    over: bool,
}
impl Write for Block {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.room == 0 && !bytes.is_empty() {
            self.over = true;
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let take = self.room.min(bytes.len());
        self.bytes.extend_from_slice(&bytes[..take]);
        self.room -= take;
        Ok(take)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<O: ResponseObserver> Body<'_, '_, O> {
    fn check(&self) -> Result<(), Stop> {
        if self.cancellation.is_cancelled() {
            return Err(CANCELLED);
        }
        if self.started.elapsed() >= self.timeout {
            return Err(TIMEOUT);
        }
        Ok(())
    }
    async fn deliver(&mut self, bytes: &[u8]) -> Result<(), Stop> {
        self.check()?;
        self.offered += bytes.len();
        append_bounded(&mut self.bytes, bytes, self.retained);
        if !bytes.is_empty() {
            let accepted = self.observer.chunk(self.status, self.headers, bytes).await;
            self.check()?;
            if !accepted {
                return Err((BodyState::Failed, Some("response observation stopped")));
            }
        }
        Ok(())
    }

    // Flush every admitted network prefix. Finish only at clean HTTP EOF.
    // A failing step may have produced a final block before discovering the error.
    async fn inflate(
        &mut self,
        decoder: &mut MultiGzDecoder<Block>,
        mut input: &[u8],
        eof: bool,
    ) -> Result<(), Stop> {
        loop {
            tokio::task::consume_budget().await;
            self.check()?;
            let last = input.is_empty();
            let result = if last {
                if eof {
                    decoder.try_finish()
                } else {
                    decoder.flush()
                }
            } else {
                decoder
                    .write(&input[..SEGMENT.min(input.len())])
                    .and_then(|n| {
                        if n == 0 {
                            return Err(io::ErrorKind::WriteZero.into());
                        }
                        input = &input[n..];
                        Ok(())
                    })
            };
            let block = decoder.get_mut();
            for bytes in block.bytes.chunks(SEGMENT) {
                self.deliver(bytes).await?;
            }
            block.bytes.clear();
            if block.over {
                self.cutoff = Some(StreamLimit::Decoded);
                return Err((BodyState::Truncated, None));
            }
            if result.is_err() {
                return Err((
                    BodyState::Failed,
                    Some("invalid or incomplete gzip response"),
                ));
            }
            if last {
                return Ok(());
            }
        }
    }

    async fn collect(
        &mut self,
        response: &mut reqwest::Response,
        limit: usize,
        gzip: bool,
    ) -> Result<(), Stop> {
        let mut decoder = gzip.then(|| {
            MultiGzDecoder::new(Block {
                bytes: Vec::new(),
                room: limit,
                over: false,
            })
        });
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| (BodyState::Failed, Some(body_error(&e))))?
        {
            let admitted = &chunk[..chunk.len().min(limit - self.wire)];
            self.wire += admitted.len();
            if let Some(decoder) = &mut decoder {
                self.inflate(decoder, admitted, false).await?;
            } else {
                self.deliver(admitted).await?;
            }
            if admitted.len() != chunk.len() {
                self.cutoff = Some(StreamLimit::Wire);
                return Err((BodyState::Truncated, None));
            }
        }
        if let Some(decoder) = &mut decoder
            && self.wire != 0
        {
            self.inflate(decoder, &[], true).await?;
        }
        self.check()
    }

    pub async fn read(
        mut self,
        response: &mut reqwest::Response,
        limit: usize,
        gzip: bool,
        stream: bool,
        cancelled: std::pin::Pin<&mut impl std::future::Future<Output = ()>>,
    ) -> (
        Vec<u8>,
        BodyState,
        Option<&'static str>,
        Provenance,
        Option<StreamEvidence>,
    ) {
        let (state, detail) = tokio::select! {
            biased;
            () = cancelled => CANCELLED,
            () = tokio::time::sleep(self.timeout.saturating_sub(self.started.elapsed())) => TIMEOUT,
            result = self.collect(response, limit, gzip) => result.err().unwrap_or((BodyState::Complete, None)),
        };
        let provenance = if !gzip || self.wire == 0 {
            Provenance::Wire
        } else if state == BodyState::Complete {
            Provenance::Decoded
        } else {
            Provenance::HostDelivered
        };
        // A zero-octet gzip-labelled response was not decoded or observed.
        let stream = (stream && (!gzip || self.wire != 0 || self.cutoff.is_some())).then_some(
            StreamEvidence {
                offered: self.offered,
                limit: self.cutoff,
            },
        );
        (self.bytes, state, detail, provenance, stream)
    }
}

#[cfg(test)]
#[path = "observed_tests.rs"]
mod tests;
