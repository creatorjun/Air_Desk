//! Length-prefixed JSON shared by the local pipe and the peer transport.
use anyhow::{Result, ensure};
use serde::{Serialize, de::DeserializeOwned};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub async fn read<R: AsyncRead + Unpin, T: DeserializeOwned>(r: &mut R, limit: usize) -> Result<T> {
    let n = r.read_u32().await? as usize;
    ensure!((1..=limit).contains(&n), "invalid frame size");
    let mut buf = vec![0; n];
    r.read_exact(&mut buf).await?;
    Ok(serde_json::from_slice(&buf)?)
}

pub async fn write<W: AsyncWrite + Unpin, T: Serialize>(
    w: &mut W,
    value: &T,
    limit: usize,
) -> Result<()> {
    write_many(w, [value], limit).await
}

/// Keep each v1 frame independently readable. Only the number of writes to
/// the stream changes. Scratch space is bounded by one chunk plus one frame.
pub async fn write_many<W: AsyncWrite + Unpin, T: Serialize>(
    w: &mut W,
    values: impl IntoIterator<Item = T>,
    limit: usize,
) -> Result<()> {
    const CHUNK: usize = 64 * 1024;
    let mut buf = Vec::with_capacity(256);
    for value in values {
        let start = buf.len();
        buf.extend_from_slice(&[0; 4]);
        serde_json::to_writer(&mut buf, &value)?;
        let n = buf.len() - start - 4;
        ensure!(n <= limit, "frame too large");
        buf[start..start + 4].copy_from_slice(&u32::try_from(n)?.to_be_bytes());
        if buf.len() >= CHUNK {
            w.write_all(&buf).await?;
            buf.clear();
        }
    }
    if !buf.is_empty() {
        w.write_all(&buf).await?;
    }
    w.flush().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io,
        pin::Pin,
        task::{Context, Poll},
    };

    #[derive(Default)]
    struct Sink {
        bytes: Vec<u8>,
        writes: usize,
        flushes: usize,
    }

    impl AsyncWrite for Sink {
        fn poll_write(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            data: &[u8],
        ) -> Poll<io::Result<usize>> {
            self.writes += 1;
            self.bytes.extend_from_slice(data);
            Poll::Ready(Ok(data.len()))
        }

        fn poll_flush(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            self.flushes += 1;
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn individual_frame_limits_survive_coalescing() -> Result<()> {
        let mut sink = Sink::default();
        write_many(&mut sink, 0..64, 2).await?;
        assert_eq!((sink.writes, sink.flushes), (1, 1));
        let mut bytes = sink.bytes.as_slice();
        for value in 0..64 {
            assert_eq!(read::<_, i32>(&mut bytes, 2).await?, value);
        }
        assert!(bytes.is_empty());
        assert!(write_many(&mut sink, [100], 2).await.is_err());
        assert_eq!(sink.writes, 1);
        Ok(())
    }

    #[tokio::test]
    async fn large_bursts_use_multiple_chunks_and_one_flush() -> Result<()> {
        let mut sink = Sink::default();
        let text = "x".repeat(4096);
        write_many(&mut sink, [&text; 40], 4098).await?;
        assert_eq!((sink.writes, sink.flushes), (3, 1));
        let mut bytes = sink.bytes.as_slice();
        for _ in 0..40 {
            assert_eq!(read::<_, String>(&mut bytes, 4098).await?, text);
        }
        assert!(bytes.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn reject_invalid_prefix_before_allocation() {
        for n in [0, 65537, u32::MAX] {
            let err = read::<_, u8>(&mut &n.to_be_bytes()[..], 65536)
                .await
                .unwrap_err();
            assert_eq!(err.to_string(), "invalid frame size");
        }
    }
}
