//! Rows on their way to a file or the clipboard, in the forms Export
//! offers. Rows are given a part at a time and come back as the bytes to
//! write, so however many there are, only a part is held. No IO.

use crate::export::{Format, Kind, Writer, names_apart};
use crate::xlsx::{End, Full, Workbook};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    Csv,
    Excel,
    /// One object a line.
    Json,
    /// Tab-separated, for pasting into a spreadsheet's cells.
    Pasted,
}

impl Form {
    /// The file name's ending, without the dot.
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Csv => "csv",
            Self::Excel => "xlsx",
            Self::Json => "jsonl",
            Self::Pasted => "tsv",
        }
    }

    /// Whether the columns' names can go in a first row of their own: in
    /// JSON each value has its name beside it already.
    #[must_use]
    pub const fn names_first(self) -> bool {
        !matches!(self, Self::Json)
    }
}

/// What the columns are called, and what kind of value each holds.
type Columns = Box<[(Box<str>, Kind)]>;

#[derive(Debug)]
enum To {
    Text(Format),
    Sheet(Workbook),
}

/// A file being made of rows.
#[derive(Debug)]
pub struct RowsFile {
    to: To,
    columns: Columns,
}

impl RowsFile {
    /// A new file for rows of `columns`, their names first when `names`,
    /// and the bytes it starts with.
    ///
    /// # Errors
    /// The names alone fill the file.
    pub fn new(form: Form, columns: Columns, names: bool) -> Result<(Self, Vec<u8>), Full> {
        let format = match form {
            Form::Csv => Format::Csv,
            Form::Json => Format::JsonLines,
            Form::Pasted => Format::Tsv,
            Form::Excel => {
                let (mut book, mut start) = Workbook::new();
                if names {
                    let mut row = String::new();
                    let names = columns.iter().map(|(name, _)| (Some(&**name), Kind::Text));
                    book.row(names, &mut row)?;
                    start.extend(row.as_bytes());
                }
                let to = To::Sheet(book);
                return Ok((Self { to, columns }, start));
            }
        };
        let columns = if format == Format::JsonLines {
            let apart = names_apart(columns.iter().map(|(name, _)| &**name));
            let kinds = columns.iter().map(|(_, kind)| *kind);
            // The file's own names.
            let apart = apart.into_iter().map(|name| name.into_owned().into());
            apart.zip(kinds).collect()
        } else {
            columns
        };
        let file = Self {
            to: To::Text(format),
            columns,
        };
        let mut start = String::new();
        if names {
            file.with_writer(format, |writer| writer.header(&mut start));
        }
        Ok((file, start.into_bytes()))
    }

    fn with_writer(&self, format: Format, write: impl FnOnce(Writer<'_>)) {
        let columns: Vec<(&str, Kind)> = self.columns.iter().map(|(n, k)| (&**n, *k)).collect();
        write(Writer {
            format,
            columns: &columns,
        });
    }

    /// The next rows, as the bytes to write after what came before.
    ///
    /// # Errors
    /// The file can hold no more; none of these rows should be written.
    pub fn rows<'v>(
        &mut self,
        rows: impl Iterator<Item = Vec<Option<&'v str>>>,
    ) -> Result<Vec<u8>, Full> {
        let mut out = String::new();
        if let To::Text(format) = self.to {
            self.with_writer(format, |writer| {
                rows.for_each(|row| writer.row(&row, &mut out));
            });
        } else if let To::Sheet(book) = &mut self.to {
            for row in rows {
                let kinds = self.columns.iter().map(|(_, kind)| *kind);
                book.row(row.into_iter().zip(kinds), &mut out)?;
            }
        }
        Ok(out.into_bytes())
    }

    /// What is left to write once every row has been: a workbook has an
    /// end, text has none.
    #[must_use]
    pub fn end(self) -> Option<End> {
        match self.to {
            To::Text(_) => None,
            To::Sheet(book) => Some(book.end()),
        }
    }
}

/// A file's name for something called `title`: "Revenue by country" is
/// "revenue-by-country". Letters of any script stay; what a file system
/// may refuse goes.
#[must_use]
pub fn file_name(title: &str, form: Form) -> String {
    let words: Vec<String> = title
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect();
    let name = words.join("-");
    let name: String = name.chars().take(80).collect();
    let name = if name.is_empty() { "rows" } else { &name };
    format!("{name}.{}", form.extension())
}

#[cfg(test)]
mod tests {
    use super::{Form, RowsFile, file_name};
    use crate::export::Kind;

    fn made(form: Form, names: bool) -> String {
        let columns = Box::new([("n".into(), Kind::Number), ("who".into(), Kind::Text)]);
        let (mut file, start) = RowsFile::new(form, columns, names).unwrap();
        let rows = [vec![Some("1"), Some("a, b")], vec![Some("2"), None]];
        let rows = file.rows(rows.into_iter()).unwrap();
        String::from_utf8([start, rows].concat()).unwrap()
    }

    #[test]
    fn the_names_go_first_only_when_asked() {
        assert_eq!(made(Form::Csv, true), "n,who\n1,\"a, b\"\n2,\n");
        assert_eq!(made(Form::Csv, false), "1,\"a, b\"\n2,\n");
        assert_eq!(made(Form::Pasted, true), "n\twho\n1\ta, b\n2\t\n");
        let json = "{\"n\": 1, \"who\": \"a, b\"}\n{\"n\": 2, \"who\": null}\n";
        assert_eq!(made(Form::Json, true), json);
    }

    // `SELECT a.id, b.id`: a reader of JSON keeps one value a name.
    #[test]
    fn two_columns_of_one_name_are_told_apart_in_json() {
        let columns = ["id", "id", "id_2", "id"].map(|name| (name.into(), Kind::Number));
        let row = || [vec![Some("1"), Some("2"), Some("3"), Some("4")]].into_iter();
        let (mut file, _) = RowsFile::new(Form::Json, Box::new(columns), true).unwrap();
        let json = String::from_utf8(file.rows(row()).unwrap()).unwrap();
        assert_eq!(json, "{\"id\": 1, \"id_3\": 2, \"id_2\": 3, \"id_4\": 4}\n");
    }

    #[test]
    fn a_files_name_is_its_title_made_plain() {
        assert_eq!(
            file_name("Revenue by country", Form::Csv),
            "revenue-by-country.csv"
        );
        assert_eq!(file_name("a/b: ../c", Form::Excel), "a-b-c.xlsx");
        assert_eq!(file_name("Umsätze 2026", Form::Json), "umsätze-2026.jsonl");
        assert_eq!(file_name(" / ", Form::Csv), "rows.csv");
    }
}
