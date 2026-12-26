//! Anonymous Windows pipes block in the kernel. Keep one pump per direction
//! so a blocked read never holds the writer open after transport shutdown.
//! The endpoint retires the job on I/O failure, closing the worker ends and
//! releasing any blocked pump. The caller never waits for a thread to join.
use std::{
    io::{self, PipeReader, PipeWriter, Read, Write},
    sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    thread,
    time::{Duration, Instant},
};

const CHUNK: usize = 16 * 1024;

pub(super) struct TimedStream {
    pub(super) deadline: Instant,
    // A timeout invalidates both directions. A late write acknowledgement
    // or reply must never be accepted on a subsequent exchange.
    pipes: Option<Pipes>,
}

struct Pipes {
    read: Receiver<io::Result<Vec<u8>>>,
    buffered: io::Cursor<Vec<u8>>,
    eof: bool,
    write: SyncSender<(Instant, Vec<u8>)>,
    written: Receiver<io::Result<usize>>,
}

fn remaining(deadline: Instant) -> io::Result<Duration> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(io::ErrorKind::TimedOut.into());
    }
    Ok(left)
}

fn receive<T>(rx: &Receiver<io::Result<T>>, deadline: Instant) -> io::Result<T> {
    let value = rx
        .recv_timeout(remaining(deadline)?)
        .map_err(|e| match e {
            RecvTimeoutError::Timeout => io::ErrorKind::TimedOut,
            RecvTimeoutError::Disconnected => io::ErrorKind::BrokenPipe,
        })??;
    remaining(deadline)?;
    Ok(value)
}

impl TimedStream {
    pub(super) fn pair(deadline: Instant) -> io::Result<(Self, PipeReader, PipeWriter)> {
        let (input, mut requests) = io::pipe()?;
        let (mut replies, output) = io::pipe()?;
        let (reply, read) = mpsc::sync_channel(1);
        let (write, pending) = mpsc::sync_channel::<(Instant, Vec<u8>)>(1);
        let (ack, written) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("worker-stdout".into())
            .spawn(move || {
                let mut chunk = [0; CHUNK];
                loop {
                    let result = match replies.read(&mut chunk) {
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        result => result.map(|n| chunk[..n].to_vec()),
                    };
                    let end = !matches!(&result, Ok(bytes) if !bytes.is_empty());
                    if reply.send(result).is_err() || end {
                        break;
                    }
                }
            })?;
        thread::Builder::new()
            .name("worker-stdin".into())
            .spawn(move || {
                for (expiry, bytes) in pending {
                    let result = remaining(expiry).and_then(|_| requests.write(&bytes));
                    if ack.send(result).is_err() {
                        break;
                    }
                }
            })?;
        let pipes = Pipes {
            read,
            buffered: io::Cursor::default(),
            eof: false,
            write,
            written,
        };
        Ok((
            Self {
                deadline,
                pipes: Some(pipes),
            },
            input,
            output,
        ))
    }

    pub(super) fn remaining(&self) -> io::Result<Duration> {
        if self.pipes.is_none() {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        remaining(self.deadline)
    }

    fn transfer<T>(
        &mut self,
        f: impl FnOnce(&mut Pipes, Instant) -> io::Result<T>,
    ) -> io::Result<T> {
        let pipes = self.pipes.as_mut().ok_or(io::ErrorKind::BrokenPipe)?;
        let result = remaining(self.deadline).and_then(|_| f(pipes, self.deadline));
        if let Err(e) = &result
            && e.kind() != io::ErrorKind::Interrupted
        {
            self.pipes = None;
        }
        result
    }
}

impl Read for TimedStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.transfer(|p, deadline| {
            if buf.is_empty() || p.eof {
                return Ok(0);
            }
            if p.buffered.position() == p.buffered.get_ref().len() as u64 {
                let bytes = receive(&p.read, deadline)?;
                p.eof = bytes.is_empty();
                p.buffered = io::Cursor::new(bytes);
            }
            p.buffered.read(buf)
        })
    }
}

impl Write for TimedStream {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.transfer(|p, deadline| {
            if bytes.is_empty() {
                return Ok(0);
            }
            // At most one write can be in flight. Hand the pump a bounded
            // copy, then acknowledge exactly the bytes the kernel accepted.
            p.write
                .try_send((deadline, bytes[..bytes.len().min(CHUNK)].to_vec()))
                .map_err(|_| io::ErrorKind::BrokenPipe)?;
            receive(&p.written, deadline)
        })
    }

    fn flush(&mut self) -> io::Result<()> {
        // Each write has completed on an unbuffered pipe before we return.
        self.transfer(|_, _| Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deadline() -> Instant {
        Instant::now() + Duration::from_secs(3)
    }

    #[test]
    fn partial_reads_and_multiple_writes_preserve_the_wire_bytes() {
        let (mut host, mut input, mut output) = TimedStream::pair(deadline()).unwrap();
        let worker = thread::spawn(move || {
            let mut bytes = vec![0; CHUNK * 3 + 7];
            input.read_exact(&mut bytes).unwrap();
            assert_eq!(bytes, vec![42; CHUNK * 3 + 7]);
            output.write_all(b"hello").unwrap();
            output.write_all(&bytes).unwrap();
        });
        host.write_all(&vec![42; CHUNK * 3 + 7]).unwrap();
        host.flush().unwrap();
        let mut greeting = [0; 5];
        host.read_exact(&mut greeting[..1]).unwrap();
        host.read_exact(&mut greeting[1..]).unwrap();
        assert_eq!(&greeting, b"hello");
        let mut received = Vec::new();
        host.read_to_end(&mut received).unwrap();
        assert_eq!(received, vec![42; CHUNK * 3 + 7]);
        assert_eq!(host.read(&mut [0]).unwrap(), 0);
        worker.join().unwrap();
    }

    #[test]
    fn dropping_idle_transport_closes_stdin_even_when_stdout_is_silent() {
        let (host, mut input, _output) = TimedStream::pair(deadline()).unwrap();
        let (done, wait) = mpsc::channel();
        thread::spawn(move || done.send(input.read(&mut [0])).unwrap());
        drop(host);
        assert_eq!(
            wait.recv_timeout(Duration::from_secs(2)).unwrap().unwrap(),
            0
        );
    }

    #[test]
    fn slow_reply_cannot_renew_the_deadline_or_satisfy_a_later_call() {
        let (mut host, _input, mut output) = TimedStream::pair(deadline()).unwrap();
        let worker = thread::spawn(move || {
            for _ in 0..50 {
                if output.write_all(b"x").is_err() {
                    break;
                }
                thread::sleep(Duration::from_millis(15));
            }
        });
        host.deadline = Instant::now() + Duration::from_millis(120);
        let result = host.read_exact(&mut [0; 50]);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
        host.deadline = deadline();
        assert_eq!(
            host.read(&mut [0]).unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
        assert_eq!(
            host.remaining().unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
        worker.join().unwrap();
    }

    #[test]
    fn silent_worker_times_out_and_stdin_closes_without_waiting_for_stdout() {
        let (mut host, mut input, _output) = TimedStream::pair(deadline()).unwrap();
        let (done, wait) = mpsc::channel();
        thread::spawn(move || {
            host.deadline = Instant::now() + Duration::from_millis(120);
            let result = host.read(&mut [0]);
            let eof = input.read(&mut [0]);
            done.send((result, eof)).unwrap();
        });
        let (result, eof) = wait.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert_eq!(eof.unwrap(), 0);
    }

    #[test]
    fn blocked_write_expires_and_transport_can_be_dropped_before_the_worker() {
        let (mut host, _input, _output) = TimedStream::pair(deadline()).unwrap();
        let (done, wait) = mpsc::channel();
        thread::spawn(move || {
            host.deadline = Instant::now() + Duration::from_millis(120);
            let result = host.write_all(&vec![0; 2 * 1024 * 1024]);
            host.deadline = deadline();
            let retry = host.write(b"new");
            drop(host);
            done.send((result, retry)).unwrap();
        });
        let (first, retry) = wait.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(first.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert_eq!(retry.unwrap_err().kind(), io::ErrorKind::BrokenPipe);
    }
}
