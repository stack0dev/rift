//! Write file data into the allocation that will hold the Rift value.
//! Read in chunks only after we reach the reported file size.
use super::failed;
use crate::thin::Grow;
use crate::value::{Bytes, Text, Value};
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

#[derive(Clone, Copy)]
pub(super) enum Format {
    Text,
    Bytes,
}

impl Format {
    pub(super) fn file(self, path: &Path, raw: &str) -> Result<Value, String> {
        let file = File::open(path).map_err(|e| failed("read", raw, e))?;
        // A size on an open file is only a hint. A pipe can report zero,
        // and another writer can add or remove data during a read.
        let size = file
            .metadata()
            .ok()
            .filter(|m| m.is_file())
            .map_or(0, |m| m.len());
        self.read(file, size)
            .map_err(|e| failed("read", raw, e))?
            .ok_or_else(|| format!("cannot read `{raw}`: the file is not UTF-8 text"))
    }

    fn read(self, mut reader: impl Read, size: u64) -> io::Result<Option<Value>> {
        let capacity = usize::try_from(size).map_err(|_| io::ErrorKind::OutOfMemory)?;
        let fill = |buf: &mut [u8]| {
            let mut used = 0;
            while used < buf.len() {
                let n = read_chunk(&mut reader, &mut buf[used..])?;
                if n == 0 {
                    break;
                }
                used += n;
            }
            Ok(used)
        };
        match self {
            Self::Bytes => {
                let mut out = Bytes::read_prefix(capacity, fill)?;
                if out.len() == capacity {
                    read_more(reader, |chunk| out.extend_from_slice(chunk))?;
                }
                Ok(Some(Value::Bytes(out)))
            }
            Self::Text => {
                let mut out = Grow::read_prefix(capacity, fill)?;
                if out.len() == capacity {
                    read_more(reader, |chunk| out.push(chunk))?;
                }
                Ok(Text::from_utf8(out).map(Value::Text))
            }
        }
    }
}

fn read_chunk(reader: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    loop {
        match reader.read(buf) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            result => return result,
        }
    }
}

fn read_more(mut reader: impl Read, mut append: impl FnMut(&[u8])) -> io::Result<()> {
    // The file usually ends at the size given by metadata.
    let mut probe = [0; 32];
    let n = read_chunk(&mut reader, &mut probe)?;
    if n == 0 {
        return Ok(());
    }
    append(&probe[..n]);
    let mut buf = vec![0; 256 * 1024];
    loop {
        let n = read_chunk(&mut reader, &mut buf)?;
        if n == 0 {
            return Ok(());
        }
        append(&buf[..n]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Pieces<'a> {
        data: &'a [u8],
        width: usize,
        interrupt: bool,
    }

    impl Read for Pieces<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.interrupt = !self.interrupt;
            if self.interrupt {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let n = self.width.min(buf.len());
            self.data.read(&mut buf[..n])
        }
    }

    #[test]
    fn short_reads_preserve_bytes_and_validate_text_across_boundaries() {
        for data in [
            "".as_bytes(),
            b"abc\x00xyz",
            "aé界🦀z".as_bytes(),
            b"broken\xff",
            b"\xe2\x82",
            b"\xf0\x9f\x91\x00",
        ] {
            for width in 1..=5 {
                for size in [0, 2, data.len() as u64, 512] {
                    let pieces = || Pieces {
                        data,
                        width,
                        interrupt: false,
                    };
                    let bytes = Format::Bytes.read(pieces(), size).unwrap().unwrap();
                    assert_eq!(bytes.as_bytes().as_slice(), data);
                    let text = Format::Text.read(pieces(), size).unwrap();
                    assert_eq!(
                        text.as_ref().map(Value::as_text_ascii),
                        std::str::from_utf8(data).ok().map(|s| (s, s.is_ascii()))
                    );
                }
            }
        }
    }

    #[test]
    fn an_unrepresentable_file_size_returns_an_error() {
        for kind in [Format::Text, Format::Bytes] {
            let err = kind.read(io::empty(), u64::MAX).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::OutOfMemory);
        }
    }

    #[test]
    fn read_error_takes_precedence_over_invalid_utf8() {
        struct Failing;
        impl Read for Failing {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::ErrorKind::Other.into())
            }
        }
        for kind in [Format::Text, Format::Bytes] {
            let stream = b"\xff".as_slice().chain(Failing);
            assert_eq!(
                kind.read(stream, 1).unwrap_err().kind(),
                io::ErrorKind::Other
            );
        }
    }
}
