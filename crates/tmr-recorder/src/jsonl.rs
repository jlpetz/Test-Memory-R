use std::fs::File;
use std::io::{self, BufRead, Read, Seek, SeekFrom, Write};

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::{Header, MAX_HEADER, MAX_RECORD};

/// The caller owns destination selection and supplies a writable, empty file with exclusive write access.
/// Each append prepares a complete line before writing it. A retry repairs a partial append on the same file handle.
pub struct JsonlWriter {
    file: File,
    line: Vec<u8>,
    complete: u64,
    partial: bool,
}

impl JsonlWriter {
    pub fn from_empty(mut file: File) -> io::Result<Self> {
        if file.metadata()?.len() != 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "new flight recording requires an empty file"));
        }
        file.rewind()?;
        Ok(Self { file, line: Vec::with_capacity(1024), complete: 0, partial: false })
    }

    pub fn has_header(&self) -> bool {
        self.complete != 0
    }

    pub fn write_header(&mut self, header: &Header<impl Serialize>) -> io::Result<()> {
        if self.has_header() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "flight recording already has a header"));
        }
        self.append(header, MAX_HEADER)
    }

    pub fn write_record(&mut self, record: &impl Serialize) -> io::Result<()> {
        if !self.has_header() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "write the recording header before its first record"));
        }
        self.append(record, MAX_RECORD)
    }

    pub fn sync_all(&self) -> io::Result<()> {
        self.file.sync_all()
    }

    fn append(&mut self, record: &impl Serialize, limit: usize) -> io::Result<()> {
        self.line.clear();
        serde_json::to_writer(&mut self.line, record)?;
        self.line.push(b'\n');
        if self.line.len() > limit {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "live record exceeds its size bound"));
        }
        if self.partial {
            self.file.seek(SeekFrom::Start(self.complete))?;
            self.file.set_len(self.complete)?;
        }
        self.partial = true;
        self.file.write_all(&self.line)?;
        self.complete += self.line.len() as u64;
        self.partial = false;
        Ok(())
    }
}

/// Reuse the input buffer for the next record. EOF and an unterminated last line both return false.
pub fn read_line(reader: &mut impl BufRead, limit: usize, bytes: &mut Vec<u8>) -> io::Result<bool> {
    bytes.clear();
    reader.take(limit as u64 + 1).read_until(b'\n', bytes)?;
    if bytes.len() > limit {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("A recording row exceeds its {limit}-byte format limit.")));
    }
    Ok(bytes.last() == Some(&b'\n'))
}

/// Recover the last complete record of a requested type matching a predicate. Skip torn, oversized or malformed rows.
/// Version 1 rotating segments may start directly with a sample.
pub fn last_complete_record<T: DeserializeOwned>(file: &mut File, matches: impl Fn(&T) -> bool) -> io::Result<Option<T>> {
    const BLOCK: usize = 8192;
    let mut position = file.metadata()?.len();
    let mut block = [0; BLOCK];
    let mut reversed = Vec::with_capacity(1024);
    let mut complete = false;
    while position > 0 {
        let count = position.min(BLOCK as u64) as usize;
        position -= count as u64;
        file.seek(SeekFrom::Start(position))?;
        file.read_exact(&mut block[..count])?;
        for byte in block[..count].iter().rev().copied().chain((position == 0).then_some(b'\n')) {
            if byte == b'\n' {
                if complete {
                    reversed.reverse();
                    if let Ok(record) = serde_json::from_slice::<T>(&reversed)
                        && matches(&record)
                    {
                        return Ok(Some(record));
                    }
                }
                reversed.clear();
                complete = true;
            } else if complete {
                if reversed.len() >= MAX_RECORD {
                    complete = false;
                } else {
                    reversed.push(byte);
                }
            }
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Frame, NoFields, SampleRow, SampleStamp};

    #[test]
    fn a_partial_write_is_removed_before_retrying_on_the_owned_file_handle() {
        let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let path = std::env::temp_dir().join(format!("tmr-recorder-{}-{nonce}.jsonl", std::process::id()));
        let mut writer = JsonlWriter::from_empty(File::create_new(&path).unwrap()).unwrap();
        let header = Header::new("r".into(), 2000, NoFields {});
        let stamp = SampleStamp { run_id: "r".into(), seq: 2, run_ms: 2000, at_unix_ms: 1234 };
        let frame = Frame::<NoFields>::default();
        let sample = SampleRow::new(&stamp, &frame);
        assert!(writer.write_record(&sample).is_err());
        writer.write_header(&header).unwrap();
        assert!(writer.write_header(&header).is_err());
        writer.file.write_all(b"partial JSON left by an interrupted write_all").unwrap();
        writer.partial = true;
        writer.write_record(&sample).unwrap();
        drop(writer);
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let rows: Vec<serde_json::Value> = text.lines().map(|s| serde_json::from_str(s).unwrap()).collect();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["kind"], "header");
        assert_eq!(rows[1]["kind"], "sample");
        assert_eq!(rows[1]["seq"], 2);
        assert_eq!(rows[1]["run_id"], "r");
    }
}
