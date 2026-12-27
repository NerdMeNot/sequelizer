//! Reading a file to import, a piece at a time, off the UI thread: once
//! to learn its columns, again to send its records to the server in
//! batches, and again to save the records the server rejected. Memory
//! stays the same whatever the file's size: one piece, one record, and
//! at most a few batches on their way.

use std::io::{BufWriter, Read as _, Write as _};
use std::path::{Path, PathBuf};

use sequelizer_engine::import::{Parser, Record, Survey, Surveyed, delimiter_of};
use tokio::sync::{mpsc, watch};

/// How much of the file is read at once.
const PIECE: usize = 64 * 1024;

/// A batch for the server is this many records, or this many bytes of
/// them, whichever comes first.
const BATCH_RECORDS: usize = 500;
const BATCH_BYTES: usize = 1024 * 1024;

/// Reading progress is told at most this often, in bytes.
const TELL_EVERY: u64 = 1024 * 1024;

/// A batch of records, or why the rest of the file can't be read.
pub type Batch = Result<Vec<Record>, Box<str>>;

/// Where a file is and how it is written: what reading it again needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportFile {
    pub path: PathBuf,
    pub delimiter: char,
    /// Its first record names the columns, and isn't imported.
    pub header: bool,
}

/// Reads `path` piece by piece, giving each record to `each`. Its
/// delimiter is `delimiter`, or found from its first line. `going` hears
/// how many bytes have been read after every piece. When either answers
/// `false` the reading stops (at the end of the piece), with `Ok(None)`.
fn each_record(
    path: &Path,
    delimiter: Option<char>,
    mut going: impl FnMut(u64) -> bool,
    mut each: impl FnMut(&Record) -> bool,
) -> Result<Option<char>, String> {
    let mut stopped = false;
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut piece = vec![0; PIECE];
    let mut parser: Option<(char, Parser)> = delimiter.map(|d| (d, Parser::new(d)));
    let mut read: u64 = 0;
    loop {
        let n = match file.read(&mut piece) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.to_string()),
        };
        let bytes = piece.get(..n).unwrap_or_default();
        let (_, parser) =
            parser.get_or_insert_with(|| (delimiter_of(bytes), Parser::new(delimiter_of(bytes))));
        parser
            .feed(bytes, &mut |record| stopped = stopped || !each(record))
            .map_err(|e| e.to_string())?;
        read += u64::try_from(n).unwrap_or(u64::MAX);
        if stopped || !going(read) {
            return Ok(None);
        }
    }
    match parser {
        Some((delimiter, parser)) => {
            parser
                .finish(&mut |record| stopped = stopped || !each(record))
                .map_err(|e| e.to_string())?;
            Ok(Some(delimiter))
        }
        None => Err("the file is empty".to_owned()),
    }
}

/// Learns `path`'s columns from all its records, telling `read` (bytes
/// read, the file's size) as it goes. Its first record names them where
/// `header` says so, or with `None` where it looks to. `Ok(None)` when
/// nobody is listening any more.
///
/// # Errors
/// When the file can't be opened or read as delimited text.
pub fn survey(
    path: &Path,
    header: Option<bool>,
    read: &watch::Sender<(u64, u64)>,
) -> Result<Option<(char, Surveyed)>, String> {
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    read.send_replace((0, size));
    let mut survey = Survey::told(header);
    let mut told = 0;
    let delimiter = each_record(
        path,
        None,
        |bytes| {
            if bytes - told >= TELL_EVERY {
                told = bytes;
                read.send_replace((bytes, size));
            }
            !read.is_closed()
        },
        |record| {
            survey.add(record);
            true
        },
    )?;
    let Some(delimiter) = delimiter else {
        return Ok(None);
    };
    read.send_replace((size, size));
    let surveyed = survey.finish().map_err(|e| e.to_string())?;
    Ok(Some((delimiter, surveyed)))
}

/// Sends `file`'s records (after its header) to `batches`, a batch at a
/// time, waiting while the channel is full; stops when it closes. Run it
/// on a thread that may block.
pub fn send_batches(file: &ImportFile, batches: &mpsc::Sender<Batch>) {
    let mut batch: Vec<Record> = Vec::with_capacity(BATCH_RECORDS);
    let mut bytes = 0;
    let mut header = file.header;
    let read = each_record(
        &file.path,
        Some(file.delimiter),
        |_| true,
        |record| {
            if std::mem::take(&mut header) {
                return true;
            }
            bytes += record.size();
            // The parser reuses its record: the batch keeps its own.
            batch.push(record.clone());
            if batch.len() < BATCH_RECORDS && bytes < BATCH_BYTES {
                return true;
            }
            bytes = 0;
            let full = std::mem::replace(&mut batch, Vec::with_capacity(BATCH_RECORDS));
            batches.blocking_send(Ok(full)).is_ok()
        },
    );
    // A closed channel means the import is over: nothing is listening.
    match read {
        Ok(Some(_)) if !batch.is_empty() => batches.blocking_send(Ok(batch)).ok(),
        Ok(_) => None,
        Err(why) => batches.blocking_send(Err(why.into())).ok(),
    };
}

/// Writes the records of `file` that `rejects` picks (by line) to `out`
/// as CSV, under `names`: the rows to fix and import again. Answers how
/// many were written.
///
/// # Errors
/// When either file can't be read or written.
pub fn write_rejected(
    file: &ImportFile,
    rejects: impl Fn(u32) -> bool,
    names: &[&str],
    out: &Path,
) -> Result<u64, String> {
    use sequelizer_engine::export::{Format, Kind, Writer};
    let columns: Vec<(&str, Kind)> = names.iter().map(|n| (*n, Kind::Text)).collect();
    let writer = Writer {
        format: Format::Csv,
        columns: &columns,
    };
    let mut to = BufWriter::new(std::fs::File::create(out).map_err(|e| e.to_string())?);
    // One line's text, reused for every record.
    let mut text = String::new();
    writer.header(&mut text);
    let mut failed: Option<std::io::Error> = to.write_all(text.as_bytes()).err();
    let mut header = file.header;
    let mut written = 0;
    each_record(
        &file.path,
        Some(file.delimiter),
        |_| true,
        |record| {
            if std::mem::take(&mut header) || !rejects(record.line) {
                return true;
            }
            let values: Vec<Option<&str>> = (0..names.len())
                .map(|i| Some(record.get(i).unwrap_or_default()))
                .collect();
            text.clear();
            writer.row(&values, &mut text);
            failed = to.write_all(text.as_bytes()).err();
            written += 1;
            failed.is_none()
        },
    )?;
    match failed {
        Some(error) => Err(error.to_string()),
        None => to.flush().map(|()| written).map_err(|e| e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use super::{ImportFile, send_batches, survey, write_rejected};
    use tokio::sync::{mpsc, watch};

    /// A file in the temporary folder, removed when dropped.
    struct Temp(std::path::PathBuf);

    impl Drop for Temp {
        fn drop(&mut self) {
            std::fs::remove_file(&self.0).ok();
        }
    }

    fn temp(name: &str, text: &str) -> Temp {
        let path = std::env::temp_dir().join(format!("sqz-{}-{name}", std::process::id()));
        std::fs::write(&path, text).unwrap();
        Temp(path)
    }

    /// 3,000 records, read in pieces and batches: the survey sees them
    /// all; the batches hold each once, in order, after the header; the
    /// rejected are written back as CSV.
    #[test]
    fn a_file_is_surveyed_sent_and_its_rejected_saved_a_piece_at_a_time() {
        let text = (1..=3000).fold(String::from("n;note\n"), |mut out, n| {
            writeln!(out, "{n};\"{}\"", "x".repeat(n % 300)).unwrap();
            out
        });
        let file = temp("batches.csv", &text);
        let (tell, heard) = watch::channel((0, 0));
        let (delimiter, surveyed) = survey(&file.0, None, &tell).unwrap().unwrap();
        assert_eq!(
            (delimiter, surveyed.header, surveyed.records),
            (';', true, 3000)
        );
        let size = u64::try_from(text.len()).unwrap();
        assert_eq!(*heard.borrow(), (size, size));

        let import = ImportFile {
            path: file.0.clone(),
            delimiter,
            header: true,
        };
        let (batches, mut queue) = mpsc::channel(2);
        let reading = std::thread::spawn(move || send_batches(&import, &batches));
        let mut lines = Vec::new();
        let mut most = 0;
        while let Some(batch) = queue.blocking_recv() {
            let batch = batch.unwrap();
            most = most.max(batch.len());
            lines.extend(batch.iter().map(|r| r.line));
        }
        reading.join().unwrap();
        assert_eq!(lines, (2..=3001).collect::<Vec<u32>>());
        assert!(most <= super::BATCH_RECORDS);

        let out = temp("rejected.csv", "");
        let import = ImportFile {
            path: file.0.clone(),
            delimiter,
            header: true,
        };
        let written =
            write_rejected(&import, |l| l == 3 || l == 301, &["n", "note"], &out.0).unwrap();
        assert_eq!(written, 2);
        assert_eq!(
            std::fs::read_to_string(&out.0).unwrap(),
            "n,note\n2,xx\n300,\"\"\n"
        );
    }

    /// Nobody listening: the survey stops; a closed channel stops the
    /// batches.
    #[test]
    fn reading_stops_when_nobody_listens() {
        let text = "a,b\n".repeat(200_000);
        let file = temp("stop.csv", &text);
        let (tell, heard) = watch::channel((0, 0));
        drop(heard);
        assert_eq!(survey(&file.0, None, &tell), Ok(None));
        let (batches, queue) = mpsc::channel(1);
        drop(queue);
        let import = ImportFile {
            path: file.0.clone(),
            delimiter: ',',
            header: false,
        };
        // Returns, rather than reading on.
        send_batches(&import, &batches);
    }

    #[test]
    fn what_cant_be_read_says_why() {
        let file = temp("bad.csv", "a,b\n1,\"open\n");
        let (tell, _heard) = watch::channel((0, 0));
        assert_eq!(
            survey(&file.0, None, &tell),
            Err("a quoted field opened on line 2 never closes".to_owned())
        );
        let empty = temp("empty.csv", "");
        assert_eq!(
            survey(&empty.0, None, &tell),
            Err("the file is empty".to_owned())
        );
    }
}
