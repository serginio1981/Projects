//! Byte transports between the edge equipment and the peripheral node.
//!
//! [`Transport`] is the extension point for the real serial port (UART or USB-CDC). This
//! crate provides:
//! - [`MemoryTransport`]: an in-memory pair of endpoints, for tests;
//! - [`TcpTransport`]: TCP over `std::net`, to talk to the `pedal-node-sim` executable of the
//!   firmware (`firmware/pedal-node`), which serves the node's serial line on
//!   `127.0.0.1:<port>`;
//! - [`crate::sim_node::SimNodeTransport`]: a node simulated in Rust behind the same trait.
//!
//! A real serial port is **not implemented** (it needs hardware and system dependencies):
//! an implementation must honour the same non-blocking contract.

use std::collections::VecDeque;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use thiserror::Error;

/// Why a transport cannot be used any more.
#[derive(Debug, Error)]
pub enum TransportError {
    /// The other end closed the connection (or the endpoint was closed).
    #[error("transport closed")]
    Closed,
    /// Operating-system error.
    #[error("transport I/O error: {0}")]
    Io(#[from] io::Error),
}

/// A bidirectional byte stream that never blocks.
///
/// Contract of every implementation:
/// - `read` copies the bytes available now into `buf` and returns how many; `Ok(0)` means
///   nothing is available at the moment (not end of stream);
/// - `write` takes as many bytes of `data` as it can without waiting and returns how many it
///   took (possibly 0 when the transmitter is busy); bytes not taken stay with the caller;
/// - once either returns [`TransportError::Closed`], the transport stays closed.
pub trait Transport {
    /// Reads the bytes available now.
    ///
    /// # Errors
    /// [`TransportError::Closed`] at end of stream; [`TransportError::Io`] otherwise.
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, TransportError>;

    /// Writes as much of `data` as possible without waiting.
    ///
    /// # Errors
    /// [`TransportError::Closed`] when the other end is gone; [`TransportError::Io`]
    /// otherwise.
    fn write(&mut self, data: &[u8]) -> Result<usize, TransportError>;
}

impl<T: Transport + ?Sized> Transport for Box<T> {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, TransportError> {
        (**self).read(buf)
    }

    fn write(&mut self, data: &[u8]) -> Result<usize, TransportError> {
        (**self).write(data)
    }
}

// ------------------------------------------------------------------------------------------
// In memory
// ------------------------------------------------------------------------------------------

#[derive(Debug)]
struct Pipe {
    bytes: VecDeque<u8>,
    capacity: usize,
    closed: bool,
}

type SharedPipe = Arc<Mutex<Pipe>>;

fn lock(pipe: &SharedPipe) -> MutexGuard<'_, Pipe> {
    // A panic while holding this lock can only come from a test thread that already failed;
    // the pipe holds plain bytes, so the data is still consistent.
    pipe.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// One end of an in-memory byte pipe. [`MemoryTransport::pair`] returns two connected ends;
/// what one writes, the other reads. Each direction holds at most `capacity` bytes, so a
/// reader that falls behind makes `write` take fewer bytes, as a real transmitter would.
#[derive(Debug)]
pub struct MemoryTransport {
    incoming: SharedPipe,
    outgoing: SharedPipe,
}

impl MemoryTransport {
    /// Two connected ends, each direction buffering up to `capacity` bytes.
    #[must_use]
    pub fn pair(capacity: usize) -> (MemoryTransport, MemoryTransport) {
        let new_pipe = || {
            Arc::new(Mutex::new(Pipe {
                bytes: VecDeque::new(),
                capacity,
                closed: false,
            }))
        };
        let a_to_b = new_pipe();
        let b_to_a = new_pipe();
        (
            MemoryTransport {
                incoming: Arc::clone(&b_to_a),
                outgoing: Arc::clone(&a_to_b),
            },
            MemoryTransport {
                incoming: a_to_b,
                outgoing: b_to_a,
            },
        )
    }

    /// Closes both directions: the other end reads what is left and then gets
    /// [`TransportError::Closed`].
    pub fn close(&self) {
        lock(&self.incoming).closed = true;
        lock(&self.outgoing).closed = true;
    }

    /// Bytes written by the other end and not read yet.
    #[must_use]
    pub fn available(&self) -> usize {
        lock(&self.incoming).bytes.len()
    }
}

impl Drop for MemoryTransport {
    /// Dropping an end is unplugging it: the other end reads what is left and then gets
    /// [`TransportError::Closed`], as with [`MemoryTransport::close`].
    fn drop(&mut self) {
        self.close();
    }
}

impl Transport for MemoryTransport {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, TransportError> {
        let mut pipe = lock(&self.incoming);
        if pipe.bytes.is_empty() && pipe.closed {
            return Err(TransportError::Closed);
        }
        let n = buf.len().min(pipe.bytes.len());
        for (slot, b) in buf.iter_mut().zip(pipe.bytes.drain(..n)) {
            *slot = b;
        }
        Ok(n)
    }

    fn write(&mut self, data: &[u8]) -> Result<usize, TransportError> {
        let mut pipe = lock(&self.outgoing);
        if pipe.closed {
            return Err(TransportError::Closed);
        }
        let n = data
            .len()
            .min(pipe.capacity.saturating_sub(pipe.bytes.len()));
        pipe.bytes.extend(&data[..n]);
        Ok(n)
    }
}

// ------------------------------------------------------------------------------------------
// TCP
// ------------------------------------------------------------------------------------------

/// TCP client socket in non-blocking mode, with Nagle's algorithm off (small frames must
/// leave at once).
#[derive(Debug)]
pub struct TcpTransport {
    stream: TcpStream,
}

impl TcpTransport {
    /// Connects to `addr` (waiting at most `timeout`) and switches the socket to non-blocking
    /// mode.
    ///
    /// # Errors
    /// The error of the connection or of the socket options.
    pub fn connect(addr: SocketAddr, timeout: Duration) -> io::Result<Self> {
        let stream = TcpStream::connect_timeout(&addr, timeout)?;
        Self::from_stream(stream)
    }

    /// Wraps an already connected stream.
    ///
    /// # Errors
    /// The error of the socket options.
    pub fn from_stream(stream: TcpStream) -> io::Result<Self> {
        stream.set_nodelay(true)?;
        stream.set_nonblocking(true)?;
        Ok(Self { stream })
    }

    /// Local address of the socket.
    ///
    /// # Errors
    /// The error of the operating system.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.stream.local_addr()
    }
}

impl Transport for TcpTransport {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, TransportError> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            return match self.stream.read(buf) {
                Ok(0) => Err(TransportError::Closed),
                Ok(n) => Ok(n),
                Err(e) if e.kind() == ErrorKind::WouldBlock => Ok(0),
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) if is_disconnect(&e) => Err(TransportError::Closed),
                Err(e) => Err(TransportError::Io(e)),
            };
        }
    }

    fn write(&mut self, data: &[u8]) -> Result<usize, TransportError> {
        if data.is_empty() {
            return Ok(0);
        }
        loop {
            return match self.stream.write(data) {
                Ok(0) => Err(TransportError::Closed),
                Ok(n) => Ok(n),
                Err(e) if e.kind() == ErrorKind::WouldBlock => Ok(0),
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) if is_disconnect(&e) => Err(TransportError::Closed),
                Err(e) => Err(TransportError::Io(e)),
            };
        }
    }
}

fn is_disconnect(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        ErrorKind::ConnectionReset
            | ErrorKind::ConnectionAborted
            | ErrorKind::BrokenPipe
            | ErrorKind::NotConnected
            | ErrorKind::UnexpectedEof
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn memory_pair_moves_bytes_both_ways_with_backpressure() {
        let (mut a, mut b) = MemoryTransport::pair(4);
        assert_eq!(
            a.write(&[1, 2, 3, 4, 5, 6]).unwrap(),
            4,
            "capacity limits a write"
        );
        assert_eq!(a.write(&[9]).unwrap(), 0, "full: nothing taken");
        assert_eq!(b.available(), 4);
        let mut buf = [0u8; 3];
        assert_eq!(b.read(&mut buf).unwrap(), 3);
        assert_eq!(buf, [1, 2, 3]);
        assert_eq!(b.write(&[7]).unwrap(), 1);
        assert_eq!(a.read(&mut buf).unwrap(), 1);
        assert_eq!(buf[0], 7);
        assert_eq!(
            a.read(&mut buf).unwrap(),
            0,
            "nothing available is not an error"
        );
        a.close();
        assert_eq!(
            b.read(&mut buf).unwrap(),
            1,
            "what was written is still delivered"
        );
        assert!(matches!(b.read(&mut buf), Err(TransportError::Closed)));
        assert!(matches!(b.write(&[1]), Err(TransportError::Closed)));
    }

    #[test]
    fn dropping_an_end_closes_the_pair() {
        let (mut a, b) = MemoryTransport::pair(8);
        assert_eq!(a.write(&[1, 2]).unwrap(), 2);
        let (c, mut d) = MemoryTransport::pair(8);
        drop(b);
        let mut buf = [0u8; 4];
        assert!(matches!(a.read(&mut buf), Err(TransportError::Closed)));
        assert!(matches!(a.write(&[1]), Err(TransportError::Closed)));
        // What was written before the drop is still delivered to the end that stays.
        let mut c = c;
        assert_eq!(c.write(&[7]).unwrap(), 1);
        drop(c);
        assert_eq!(d.read(&mut buf).unwrap(), 1);
        assert_eq!(buf[0], 7);
        assert!(matches!(d.read(&mut buf), Err(TransportError::Closed)));
    }

    #[test]
    fn tcp_is_non_blocking_and_reports_closure() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let mut client = TcpTransport::connect(addr, Duration::from_secs(5)).unwrap();
        let (mut server, _) = listener.accept().unwrap();
        let mut buf = [0u8; 8];
        assert_eq!(client.read(&mut buf).unwrap(), 0, "would block -> 0");
        assert_eq!(client.write(&[1, 2, 3]).unwrap(), 3);
        let mut got = [0u8; 3];
        server.read_exact(&mut got).unwrap();
        assert_eq!(got, [1, 2, 3]);
        server.write_all(&[4, 5]).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut received = Vec::new();
        while received.len() < 2 && std::time::Instant::now() < deadline {
            let n = client.read(&mut buf).unwrap();
            received.extend_from_slice(&buf[..n]);
            std::thread::yield_now();
        }
        assert_eq!(received, [4, 5]);
        drop(server);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            match client.read(&mut buf) {
                Err(TransportError::Closed) => break,
                Ok(0) if std::time::Instant::now() < deadline => std::thread::yield_now(),
                other => panic!("expected Closed, got {other:?}"),
            }
        }
    }
}
