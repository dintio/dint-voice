//! Line framing with a size limit.

use std::io::{self, BufRead, Write};

/// Applies I/O timeouts where the transport supports them. Windows named pipes
/// do not (`Unsupported`); callers then need another way to bound waits.
/// Returns whether the timeouts are in effect.
pub(crate) fn set_timeouts(
    stream: &interprocess::local_socket::Stream,
    recv: std::time::Duration,
    send: std::time::Duration,
) -> io::Result<bool> {
    use interprocess::local_socket::traits::Stream as _;
    match stream.set_recv_timeout(Some(recv)).and_then(|()| stream.set_send_timeout(Some(send))) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::Unsupported => Ok(false),
        Err(e) => Err(e),
    }
}

/// Outcome of [`read_line`].
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Line {
    /// A complete line without the trailing `\n` (and `\r`).
    Data(Vec<u8>),
    /// The peer closed the connection (at a line boundary).
    Eof,
    /// The line exceeded the limit; the rest of the line was not read.
    TooLarge,
}

/// Reads one `\n`-terminated line of at most `max` bytes (excluding the newline).
/// A final unterminated line before EOF is returned as data.
pub(crate) fn read_line(reader: &mut impl BufRead, max: usize) -> io::Result<Line> {
    let mut buf = Vec::new();
    loop {
        let chunk = match reader.fill_buf() {
            Ok(c) => c,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if chunk.is_empty() {
            return Ok(if buf.is_empty() { Line::Eof } else { Line::Data(trim_cr(buf)) });
        }
        let (take, done) = match chunk.iter().position(|&b| b == b'\n') {
            Some(i) => (i, true),
            None => (chunk.len(), false),
        };
        if buf.len() + take > max {
            return Ok(Line::TooLarge);
        }
        buf.extend_from_slice(&chunk[..take]);
        reader.consume(if done { take + 1 } else { take });
        if done {
            return Ok(Line::Data(trim_cr(buf)));
        }
    }
}

fn trim_cr(mut buf: Vec<u8>) -> Vec<u8> {
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    buf
}

/// Writes `line` followed by `\n` and flushes.
pub(crate) fn write_line(writer: &mut impl Write, line: &str) -> io::Result<()> {
    let mut msg = Vec::with_capacity(line.len() + 1);
    msg.extend_from_slice(line.as_bytes());
    msg.push(b'\n');
    writer.write_all(&msg)?;
    writer.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufReader, Cursor};

    #[test]
    fn lines_and_limits() {
        let mut r = BufReader::with_capacity(4, Cursor::new(b"ab\r\ncdef\nxyz".to_vec()));
        assert_eq!(read_line(&mut r, 10).unwrap(), Line::Data(b"ab".to_vec()));
        assert_eq!(read_line(&mut r, 10).unwrap(), Line::Data(b"cdef".to_vec()));
        assert_eq!(read_line(&mut r, 10).unwrap(), Line::Data(b"xyz".to_vec()));
        assert_eq!(read_line(&mut r, 10).unwrap(), Line::Eof);

        let mut r = BufReader::with_capacity(4, Cursor::new(b"0123456789abc\n".to_vec()));
        assert_eq!(read_line(&mut r, 10).unwrap(), Line::TooLarge);
        let mut r = Cursor::new(b"0123456789\n".to_vec());
        assert_eq!(read_line(&mut r, 10).unwrap(), Line::Data(b"0123456789".to_vec()));
    }

    #[test]
    fn write_appends_newline() {
        let mut out = Vec::new();
        write_line(&mut out, "{}").unwrap();
        assert_eq!(out, b"{}\n");
    }
}
