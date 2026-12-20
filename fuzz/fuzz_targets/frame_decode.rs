#![no_main]

use std::future::Future;
use std::pin::{pin, Pin};
use std::task::{Context, Poll, Waker};

use libfuzzer_sys::fuzz_target;
use tokio::io::{AsyncRead, ReadBuf};

struct ShortChunkReader<'a> {
    rest: &'a [u8],
    step: usize,
}

impl AsyncRead for ShortChunkReader<'_> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if self.rest.is_empty() || buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        let take = self.rest.len().min(buf.remaining()).min(self.step.max(1));
        buf.put_slice(&self.rest[..take]);
        self.rest = &self.rest[take..];
        Poll::Ready(Ok(()))
    }
}

fuzz_target!(|data: &[u8]| {
    let decoded = handfast_proto::frame::decode(data);
    if let Ok(ref packet) = decoded {
        let _ = packet.validate();
        let _ = packet.payload();
        let _ = packet.payload_offer();
        let _ = packet.payload_offer_in_range(0, 0);
        let mut out = Vec::new();
        if handfast_proto::frame::encode_into(packet, &mut out).is_ok() {
            let reparsed = handfast_proto::frame::decode(&out)
                .expect("valid encoded frame must decode back cleanly");
            assert_eq!(&reparsed, packet);
        }
    }

    // Exercise async `read_frame_into` across both contiguous and 2-byte short reads.
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    let mut scratch = Vec::new();

    let mut contiguous = data;
    let _ = pin!(handfast_proto::frame::read_frame_into(
        &mut contiguous,
        &mut scratch
    ))
    .poll(&mut cx);

    let step = (data.first().copied().unwrap_or(1) as usize % 3) + 1;
    let mut chunked = ShortChunkReader { rest: data, step };
    let _ = pin!(handfast_proto::frame::read_frame_into(
        &mut chunked,
        &mut scratch
    ))
    .poll(&mut cx);
});
