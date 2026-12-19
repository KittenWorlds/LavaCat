//! Bounded in-memory cursor used by the custom AVIO probe.

use std::io::{self, Read, Seek, SeekFrom};

/// Maximum compressed input size for the probe; checked before unbounded reads.
pub const MAX_BODY_BYTES: usize = 256 * 1024 * 1024;

/// Read at most the budget plus one sentinel byte from a file or stream.
pub fn read_bounded(reader: impl Read) -> io::Result<Vec<u8>> {
    read_with_limit(reader, MAX_BODY_BYTES)
}

fn read_with_limit(reader: impl Read, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "media body exceeds budget",
        ));
    }
    Ok(bytes)
}

/// Perform a seek without allowing negative positions, overflow or past-EOF.
/// FFmpeg's AVSEEK_SIZE is handled separately without changing this cursor.
pub fn seek(cursor: &mut io::Cursor<Vec<u8>>, offset: i64, whence: i32) -> io::Result<u64> {
    let target = position(
        cursor.position(),
        cursor.get_ref().len() as u64,
        offset,
        whence,
    )?;
    cursor.seek(SeekFrom::Start(target))
}

/// Checked AVIO absolute position for SEEK_SET/CUR/END.
pub(crate) fn position(current: u64, length: u64, offset: i64, whence: i32) -> io::Result<u64> {
    let target = match whence {
        0 => i128::from(offset),
        1 => i128::from(current) + i128::from(offset),
        2 => i128::from(length) + i128::from(offset),
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unknown seek mode",
            ));
        }
    };
    if !(0..=i128::from(length)).contains(&target) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "seek outside media body",
        ));
    }
    Ok(target as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checked_seek_keeps_position_after_failure() {
        let mut c = io::Cursor::new(vec![1, 2, 3]);
        assert_eq!(seek(&mut c, 2, 0).unwrap(), 2);
        for (offset, whence) in [(-1, 0), (i64::MAX, 1), (i64::MIN, 2), (4, 0), (0, 3)] {
            assert!(seek(&mut c, offset, whence).is_err());
            assert_eq!(c.position(), 2);
        }
        assert_eq!(seek(&mut c, -1, 2).unwrap(), 2);
        assert_eq!(seek(&mut c, -2, 1).unwrap(), 0);
        assert_eq!(seek(&mut c, 3, 0).unwrap(), 3);
    }

    #[test]
    fn bounded_read_stops_after_one_sentinel_byte() {
        let mut input = io::Cursor::new(vec![0; 12]);
        assert!(read_with_limit(&mut input, 4).is_err());
        assert_eq!(input.position(), 5);
        assert_eq!(read_with_limit(&b"1234"[..], 4).unwrap(), b"1234");
    }

    #[test]
    fn read_propagates_io_errors_and_eof() {
        assert_eq!(read_bounded(&b"data"[..]).unwrap(), b"data");
        assert!(read_bounded(io::empty()).unwrap().is_empty());
        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::other("read failed"))
            }
        }
        assert!(read_bounded(Broken).is_err());
    }
}
