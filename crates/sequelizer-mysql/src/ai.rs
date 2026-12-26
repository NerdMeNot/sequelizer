//! The AI's session, and what holds a drafted write to being one.
//!
//! It is a connection of its own whose transactions only read, so the
//! server refuses any change. The server doesn't say what a query would
//! reach before it runs, so each one is judged here first, from its words
//! and what the server lists, and refused wherever that leaves a doubt:
//!
//! 1. It must be one `SELECT`, with nothing the server alone would read
//!    in it (`/*! … */`), nothing it keeps (`INTO`, `:=`) and no row
//!    locked.
//! 2. Every function it calls must be one known only to work out a value.
//!    One that waits, locks or reads a file isn't, nor is one defined in
//!    the database, whose body isn't in the query.
//! 3. Any word in it that is a table's name counts as that table read,
//!    and through a view all that the view reads: each must be inside the
//!    connection's [`AiScope`], and no other database's.
//! 4. Where personal columns aren't sent, it may use none by name, nor
//!    take all the columns of a table that has one.
//! 5. It has a time limit and a row limit.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use sequelizer_engine::result::{Limits, Rows};
use sequelizer_engine::{
    AiAccess, AiScope, AiVerdict, Capabilities, Dialect, Engine, Marked, Personal, StatementKind,
};
use sequelizer_sql::{TokenKind, tokens};
use tokio::runtime::Handle;

use crate::line::{Heard, Line, Row};
use crate::lists::{Part, owned, text, together};
use crate::object::reads;
use crate::plan::{lines, planned, timed};
use crate::rows::only_select;
use crate::sql::body;
use crate::{Canceller, ConnectOptions, MAIN, Result, connected, refused};

/// What one read may do.
#[derive(Debug, Clone)]
pub struct Reading {
    pub access: AiAccess,
    pub scope: AiScope,
    pub limits: Limits,
    /// What happens to personal columns, and those marked so by people.
    pub personal: (Personal, Marked),
}

/// Functions, and types a value is made into, that only work out a value.
/// Kept in order, to be looked in.
static SAFE: &[&str] = &[
    "abs",
    "acos",
    "add_months",
    "adddate",
    "addtime",
    "aes_decrypt",
    "aes_encrypt",
    "any_value",
    "ascii",
    "asin",
    "atan",
    "atan2",
    "avg",
    "bigint",
    "bin",
    "bin_to_uuid",
    "binary",
    "bit",
    "bit_and",
    "bit_count",
    "bit_length",
    "bit_or",
    "bit_xor",
    "blob",
    "boolean",
    "cast",
    "ceil",
    "ceiling",
    "char",
    "char_length",
    "character_length",
    "charset",
    "chr",
    "coalesce",
    "coercibility",
    "collation",
    "column_exists",
    "column_json",
    "column_list",
    "compress",
    "concat",
    "concat_operator_oracle",
    "concat_ws",
    "connection_id",
    "conv",
    "convert",
    "convert_tz",
    "cos",
    "cot",
    "count",
    "crc32",
    "crc32c",
    "cume_dist",
    "curdate",
    "current_date",
    "current_role",
    "current_time",
    "current_timestamp",
    "current_user",
    "curtime",
    "database",
    "date",
    "date_add",
    "date_format",
    "date_sub",
    "datediff",
    "datetime",
    "day",
    "dayname",
    "dayofmonth",
    "dayofweek",
    "dayofyear",
    "dec",
    "decimal",
    "decode",
    "decode_oracle",
    "default",
    "degrees",
    "dense_rank",
    "distance",
    "double",
    "elt",
    "encode",
    "encrypt",
    "exp",
    "export_set",
    "extract",
    "extractvalue",
    "field",
    "find_in_set",
    "first_value",
    "float",
    "floor",
    "format",
    "format_bytes",
    "format_pico_time",
    "found_rows",
    "from_base64",
    "from_days",
    "from_unixtime",
    "geomcollection",
    "geometrycollection",
    "get_format",
    "greatest",
    "group_concat",
    "grouping",
    "hex",
    "hour",
    "icu_version",
    "if",
    "ifnull",
    "inet6_aton",
    "inet6_ntoa",
    "inet_aton",
    "inet_ntoa",
    "insert",
    "instr",
    "int",
    "integer",
    "interval",
    "is_ipv4",
    "is_ipv4_compat",
    "is_ipv4_mapped",
    "is_ipv6",
    "is_uuid",
    "isnull",
    "json",
    "json_array",
    "json_array_append",
    "json_array_insert",
    "json_array_intersect",
    "json_arrayagg",
    "json_compact",
    "json_contains",
    "json_contains_path",
    "json_depth",
    "json_detailed",
    "json_equals",
    "json_exists",
    "json_extract",
    "json_insert",
    "json_key_value",
    "json_keys",
    "json_length",
    "json_loose",
    "json_merge",
    "json_merge_patch",
    "json_merge_preserve",
    "json_normalize",
    "json_object",
    "json_object_filter_keys",
    "json_object_to_array",
    "json_objectagg",
    "json_overlaps",
    "json_pretty",
    "json_query",
    "json_quote",
    "json_remove",
    "json_replace",
    "json_schema_valid",
    "json_schema_validation_report",
    "json_search",
    "json_set",
    "json_storage_free",
    "json_storage_size",
    "json_table",
    "json_type",
    "json_unquote",
    "json_valid",
    "json_value",
    "lag",
    "last_day",
    "last_insert_id",
    "last_value",
    "lcase",
    "lead",
    "least",
    "left",
    "length",
    "lengthb",
    "linestring",
    "ln",
    "localtime",
    "localtimestamp",
    "locate",
    "log",
    "log10",
    "log2",
    "longblob",
    "longtext",
    "lower",
    "lpad",
    "lpad_oracle",
    "ltrim",
    "ltrim_oracle",
    "make_set",
    "makedate",
    "maketime",
    "max",
    "mbrcontains",
    "mbrcoveredby",
    "mbrcovers",
    "mbrdisjoint",
    "mbrequals",
    "mbrintersects",
    "mbroverlaps",
    "mbrtouches",
    "mbrwithin",
    "md5",
    "median",
    "mediumblob",
    "mediumint",
    "mediumtext",
    "microsecond",
    "mid",
    "min",
    "minute",
    "mod",
    "month",
    "monthname",
    "multilinestring",
    "multipoint",
    "multipolygon",
    "national",
    "natural_sort_key",
    "nchar",
    "now",
    "nth_value",
    "ntile",
    "nullif",
    "numeric",
    "nvarchar",
    "nvl",
    "nvl2",
    "oct",
    "octet_length",
    "ord",
    "percent_rank",
    "percentile_cont",
    "percentile_disc",
    "period_add",
    "period_diff",
    "pi",
    "point",
    "polygon",
    "position",
    "pow",
    "power",
    "quarter",
    "quote",
    "radians",
    "rand",
    "random_bytes",
    "rank",
    "real",
    "regexp_instr",
    "regexp_like",
    "regexp_replace",
    "regexp_substr",
    "replace",
    "replace_oracle",
    "reverse",
    "right",
    "round",
    "row",
    "row_count",
    "row_number",
    "rpad",
    "rpad_oracle",
    "rtrim",
    "rtrim_oracle",
    "schema",
    "schemas",
    "sec_to_time",
    "second",
    "session_user",
    "sformat",
    "sha",
    "sha1",
    "sha2",
    "sign",
    "signed",
    "sin",
    "smallint",
    "soundex",
    "space",
    "sqrt",
    "st_area",
    "st_asbinary",
    "st_asgeojson",
    "st_astext",
    "st_buffer",
    "st_buffer_strategy",
    "st_centroid",
    "st_collect",
    "st_contains",
    "st_convexhull",
    "st_crosses",
    "st_difference",
    "st_dimension",
    "st_disjoint",
    "st_distance",
    "st_distance_sphere",
    "st_endpoint",
    "st_envelope",
    "st_equals",
    "st_exteriorring",
    "st_frechetdistance",
    "st_geohash",
    "st_geomcollfromtext",
    "st_geomcollfromwkb",
    "st_geometryn",
    "st_geometrytype",
    "st_geomfromgeojson",
    "st_geomfromtext",
    "st_geomfromwkb",
    "st_hausdorffdistance",
    "st_interiorringn",
    "st_intersection",
    "st_intersects",
    "st_isclosed",
    "st_isempty",
    "st_issimple",
    "st_isvalid",
    "st_latfromgeohash",
    "st_latitude",
    "st_length",
    "st_linefromtext",
    "st_linefromwkb",
    "st_lineinterpolatepoint",
    "st_lineinterpolatepoints",
    "st_longfromgeohash",
    "st_longitude",
    "st_makeenvelope",
    "st_mlinefromtext",
    "st_mlinefromwkb",
    "st_mpointfromtext",
    "st_mpointfromwkb",
    "st_mpolyfromtext",
    "st_mpolyfromwkb",
    "st_numgeometries",
    "st_numinteriorrings",
    "st_numpoints",
    "st_overlaps",
    "st_pointatdistance",
    "st_pointfromgeohash",
    "st_pointfromtext",
    "st_pointfromwkb",
    "st_pointn",
    "st_polyfromtext",
    "st_polyfromwkb",
    "st_simplify",
    "st_srid",
    "st_startpoint",
    "st_swapxy",
    "st_symdifference",
    "st_touches",
    "st_transform",
    "st_union",
    "st_validate",
    "st_within",
    "st_x",
    "st_y",
    "statement_digest",
    "statement_digest_text",
    "std",
    "stddev",
    "stddev_pop",
    "stddev_samp",
    "str_to_date",
    "strcmp",
    "string_to_vector",
    "subdate",
    "substr",
    "substr_oracle",
    "substring",
    "substring_index",
    "subtime",
    "sum",
    "sys_guid",
    "sysdate",
    "system_user",
    "tan",
    "time",
    "time_format",
    "time_to_sec",
    "timediff",
    "timestamp",
    "timestampadd",
    "timestampdiff",
    "tinyblob",
    "tinyint",
    "tinytext",
    "to_base64",
    "to_char",
    "to_days",
    "to_seconds",
    "trim",
    "trim_oracle",
    "truncate",
    "ucase",
    "uncompress",
    "uncompressed_length",
    "unhex",
    "unix_timestamp",
    "unsigned",
    "updatexml",
    "upper",
    "user",
    "utc_date",
    "utc_time",
    "utc_timestamp",
    "uuid",
    "uuid_short",
    "uuid_to_bin",
    "uuid_v4",
    "uuid_v7",
    "values",
    "var_pop",
    "var_samp",
    "varbinary",
    "varchar",
    "variance",
    "vec_distance",
    "vec_distance_cosine",
    "vec_distance_euclidean",
    "vec_fromtext",
    "vec_totext",
    "vector_dim",
    "vector_to_string",
    "version",
    "week",
    "weekday",
    "weekofyear",
    "weight_string",
    "year",
    "yearweek",
];

/// Words of the language a bracket may follow.
pub const SYNTAX: &[&str] = &[
    "all",
    "and",
    "any",
    "as",
    "between",
    "binary",
    "by",
    "case",
    "columns",
    "cross",
    "distinct",
    "div",
    "else",
    "except",
    "exists",
    "from",
    "having",
    "in",
    "index",
    "inner",
    "intersect",
    "is",
    "join",
    "key",
    "lateral",
    "like",
    "limit",
    "not",
    "offset",
    "on",
    "or",
    "over",
    "partition",
    "path",
    "regexp",
    "rlike",
    "rollup",
    "select",
    "separator",
    "some",
    "then",
    "union",
    "using",
    "when",
    "where",
    "xor",
];

/// Words no query of the AI's has: they keep something, hold rows, or run
/// what isn't in the text.
const NEVER: &[(&str, &str)] = &[
    ("into", "writes its result somewhere"),
    ("procedure", "runs a procedure"),
    ("lock", "locks rows"),
    ("nextval", "takes a number from a sequence"),
    ("setval", "changes a sequence"),
];

/// A statement's words, without its spaces and comments.
struct Words<'s>(Vec<(TokenKind, &'s str)>);

/// Something named in a statement: `t`, `shop.t`, `t.id`.
type Path = Vec<String>;

impl<'s> Words<'s> {
    fn of(sql: &'s str) -> Self {
        let words = tokens(Dialect::MySql, sql)
            .filter(|token| !matches!(token.kind, TokenKind::Whitespace | TokenKind::Comment))
            .filter_map(|token| Some((token.kind, sql.get(token.range)?)));
        Self(words.collect())
    }

    fn at(&self, at: usize) -> &'s str {
        self.0.get(at).map_or("", |(_, word)| word)
    }

    fn before(&self, at: usize) -> &'s str {
        at.checked_sub(1).map_or("", |at| self.at(at))
    }

    fn is(&self, at: usize, word: &str) -> bool {
        self.at(at).eq_ignore_ascii_case(word)
    }

    /// The name at a place, its quotes taken off and in small letters.
    fn name(&self, at: usize) -> Option<String> {
        let (kind, word) = self.0.get(at)?;
        match kind {
            TokenKind::QuotedIdentifier => {
                let inside = word.trim_start_matches('`').trim_end_matches('`');
                Some(inside.replace("``", "`").to_lowercase())
            }
            TokenKind::Identifier | TokenKind::Keyword => Some(word.to_lowercase()),
            _ => None,
        }
    }

    /// Everything named, each path whole.
    fn paths(&self) -> Vec<Path> {
        let mut paths: Vec<Path> = Vec::new();
        for at in 0..self.0.len() {
            let Some(name) = self.name(at) else { continue };
            let goes_on = self.before(at) == "." && at >= 2 && self.name(at - 2).is_some();
            match paths.pop() {
                Some(mut path) if goes_on => {
                    // `FROM .t`: a word of the language before a dot may
                    // be none of its path.
                    let is_word = matches!(self.0.get(at - 2), Some((TokenKind::Keyword, _)));
                    paths.extend(is_word.then(|| vec![name.clone()]));
                    path.push(name);
                    paths.push(path);
                }
                last => {
                    paths.extend(last);
                    paths.push(vec![name]);
                }
            }
        }
        paths
    }

    /// Where the bracket that opens at `at` closes.
    fn closes(&self, at: usize) -> usize {
        let mut depth = 0_usize;
        for (place, (_, word)) in self.0.iter().enumerate().skip(at) {
            match *word {
                "(" => depth += 1,
                ")" if depth == 1 => return place,
                ")" => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        self.0.len()
    }

    /// A function it calls that isn't known to be harmless.
    fn unknown_call(&self, theirs: &BTreeSet<String>) -> Option<String> {
        (0..self.0.len()).find_map(|at| {
            if self.at(at + 1) != "(" {
                return None;
            }
            let name = self.name(at)?;
            let is_quoted = matches!(self.0.get(at), Some((TokenKind::QuotedIdentifier, _)));
            let before = self.before(at);
            // `WITH t (a, b) AS (…)`, `(…) AS t (a, b)`: names, not calls.
            // So is `INSERT INTO t (a, b)`.
            let is_named = before == ")"
                || ["as", "into", "insert", "ignore"]
                    .iter()
                    .any(|word| before.eq_ignore_ascii_case(word))
                || {
                    let after = self.closes(at + 1);
                    let first = ["with", "recursive", ","];
                    first.iter().any(|word| before.eq_ignore_ascii_case(word))
                        && self.is(after + 1, "as")
                        && self.at(after + 2) == "("
                };
            if is_named {
                return None;
            }
            let is_known = !is_quoted
                && before != "."
                && (SAFE.binary_search(&&*name).is_ok() || SYNTAX.contains(&&*name))
                && !theirs.contains(&name);
            (!is_known).then_some(name)
        })
    }

    /// Each `*` that stands for columns: of the table named before it, or
    /// of all.
    fn wildcards(&self) -> Vec<Option<String>> {
        let ends = ["from", ",", ")", ";", "", "union", "except", "intersect"];
        (0..self.0.len())
            .filter(|at| self.at(*at) == "*")
            .filter_map(|at| {
                let before = at.checked_sub(1).and_then(|at| self.0.get(at));
                if self.before(at) == "." {
                    return Some(at.checked_sub(2).and_then(|at| self.name(at)));
                }
                // `count(*)` counts rows, and tells nothing of a column.
                if self.before(at) == "(" {
                    return None;
                }
                let times = before.is_some_and(|(kind, word)| {
                    *word == ")" || !matches!(kind, TokenKind::Keyword | TokenKind::Punctuation)
                });
                let ended = ends.iter().any(|end| self.is(at + 1, end));
                (!times || ended).then_some(None)
            })
            .collect()
    }

    /// What tables go by in it: `orders o`, `orders AS o`.
    fn aliases(&self, known: &Known) -> BTreeMap<String, BTreeSet<String>> {
        let mut aliases: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for at in 0..self.0.len() {
            let Some(table) = self.name(at).filter(|name| known.tables.contains_key(name)) else {
                continue;
            };
            let next = if self.is(at + 1, "as") {
                at + 2
            } else {
                at + 1
            };
            let alias = self
                .name(next)
                .filter(|_| !matches!(self.0.get(next), Some((TokenKind::Keyword, _))));
            for name in alias.into_iter().chain([table.clone()]) {
                aliases.entry(name).or_default().insert(table.clone());
            }
        }
        aliases
    }
}

/// What the server lists, as far as a query is judged by it. Names in
/// small letters.
#[derive(Debug, Default)]
struct Known {
    database: String,
    /// Each table; a view with what it is made with.
    tables: BTreeMap<String, Option<Box<str>>>,
    /// Every table's name as it is written: a server may tell two apart by
    /// their capitals alone.
    written: Vec<Box<str>>,
    others: BTreeSet<String>,
    functions: BTreeSet<String>,
    personal: BTreeMap<String, BTreeSet<String>>,
}

impl Known {
    fn read(line: &Line, database: &str, marked: &Marked) -> Result<Self> {
        let parts = [
            Part::new(
                &["TABLE_NAME"],
                "FROM information_schema.TABLES WHERE TABLE_SCHEMA = DATABASE()".to_owned(),
            ),
            Part::new(
                &["TABLE_NAME", "VIEW_DEFINITION"],
                "FROM information_schema.VIEWS WHERE TABLE_SCHEMA = DATABASE()".to_owned(),
            ),
            Part::new(
                &["SCHEMA_NAME"],
                "FROM information_schema.SCHEMATA WHERE SCHEMA_NAME <> DATABASE()".to_owned(),
            ),
            Part::new(
                &["ROUTINE_NAME"],
                "FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA = DATABASE()".to_owned(),
            ),
            Part::new(
                &["TABLE_NAME", "COLUMN_NAME"],
                "FROM information_schema.COLUMNS WHERE TABLE_SCHEMA = DATABASE() \
                 AND LOCATE('[pii]', LOWER(COLUMN_COMMENT)) > 0"
                    .to_owned(),
            ),
        ];
        let read = together(line, &parts)?;
        let [tables, views, others, functions, commented] = read.as_slice() else {
            return Ok(Self::default());
        };
        let names = |rows: &[Row]| rows.iter().map(|row| text(row, 0).to_lowercase()).collect();
        let mut known = Self {
            database: database.to_lowercase(),
            tables: tables
                .iter()
                .map(|row| (text(row, 0).to_lowercase(), None))
                .collect(),
            written: tables.iter().map(|row| text(row, 0).into()).collect(),
            others: names(others),
            functions: names(functions),
            personal: BTreeMap::new(),
        };
        // These are there whether or not the login is shown them.
        known
            .others
            .extend(["mysql", "sys", "information_schema", "performance_schema"].map(Into::into));
        for row in views {
            let made = owned(row, 1).unwrap_or_default();
            known.tables.insert(text(row, 0).to_lowercase(), Some(made));
        }
        let commented = commented.iter().map(|row| (text(row, 0), text(row, 1)));
        let marked = marked.columns().iter().map(|c| (&*c.table, &*c.column));
        for (table, column) in commented.chain(marked) {
            known
                .personal
                .entry(table.to_lowercase())
                .or_default()
                .insert(column.to_lowercase());
        }
        Ok(known)
    }

    /// The tables and views named in `words`, or why it reaches something
    /// else.
    fn named(&self, words: &Words<'_>) -> Result<BTreeSet<String>> {
        let mut found = BTreeSet::new();
        for path in words.paths() {
            let [first, rest @ ..] = path.as_slice() else {
                continue;
            };
            if let ([second, ..], true) = (rest, *first == self.database) {
                found.insert(second.clone());
            } else if !rest.is_empty() && self.others.contains(first) {
                return Err(refused(format!(
                    "the query reads {first}.{}, which isn't of this database",
                    rest.join(".")
                )));
            }
            if self.tables.contains_key(first) {
                found.insert(first.clone());
            }
        }
        found.retain(|name| self.tables.contains_key(name));
        Ok(found)
    }

    /// All of `found`, and what the views among it read.
    fn reached(&self, found: &BTreeSet<String>) -> Result<BTreeSet<String>> {
        let mut reached = BTreeSet::new();
        let mut left: Vec<String> = found.iter().cloned().collect();
        while let Some(name) = left.pop() {
            if !reached.insert(name.clone()) {
                continue;
            }
            let Some(Some(made)) = self.tables.get(&name) else {
                continue;
            };
            if made.is_empty() {
                return Err(refused(format!(
                    "the query reads the view {name}, and this login may not see what it is made \
                     with, so what it reads can't be checked"
                )));
            }
            let words = Words::of(made);
            if let Some(function) = words.unknown_call(&self.functions) {
                return Err(calls(&function));
            }
            for table in reads(made, &self.database) {
                if table.contains('.') {
                    return Err(refused(format!(
                        "the query reads {table} through the view {name}, which isn't of this \
                         database"
                    )));
                }
                left.push(table.to_lowercase());
            }
        }
        Ok(reached)
    }

    /// The personal columns of a table; a view's are those it shows under
    /// their own names. One it uses in any other way can't be followed.
    fn personal_in(&self, name: &str) -> Result<BTreeSet<String>> {
        // The marks are added to.
        let mut own = self.personal.get(name).cloned().unwrap_or_default();
        let Some(Some(made)) = self.tables.get(name) else {
            return Ok(own);
        };
        let words = Words::of(made);
        for table in reads(made, &self.database) {
            for column in self.personal_in(&table.to_lowercase())? {
                let uses: Vec<usize> = (0..words.0.len())
                    .filter(|at| words.name(*at).as_ref() == Some(&column))
                    .collect();
                match uses.as_slice() {
                    [] => {}
                    // `` `c`.`email` AS `email` ``
                    [first, again]
                        if words.before(*first) == "."
                            && words.is(first + 1, "as")
                            && *again == first + 2 =>
                    {
                        own.insert(column);
                    }
                    _ => {
                        return Err(refused(format!(
                            "the view {name} works out something from {column}, a personal \
                             column, and this connection never sends personal columns: read its \
                             tables instead"
                        )));
                    }
                }
            }
        }
        Ok(own)
    }
}

fn calls(function: &str) -> crate::Error {
    refused(format!(
        "the query calls {function}(), which isn't a function known only to work out a value, so \
         the AI doesn't run it: run it yourself if you mean to"
    ))
}

/// What holds for a drafted write too: nothing hidden from this side, and
/// only functions that work out a value.
fn is_open(sql: &str, words: &Words<'_>, functions: &BTreeSet<String>) -> Result<()> {
    if ["/*!", "/*M!", "/*m!"]
        .iter()
        .any(|start| sql.contains(start))
    {
        return Err(refused(
            "the statement has a comment the server would run, which the AI never writes",
        ));
    }
    // Told apart or together, as the reader of it likes.
    if (0..words.0.len()).any(|at| words.at(at).starts_with(':')) {
        return Err(refused(
            "the statement sets a variable, which the AI never does",
        ));
    }
    match words.unknown_call(functions) {
        Some(function) => Err(calls(&function)),
        None => Ok(()),
    }
}

/// Whether a drafted write calls only what works out a value.
pub fn may_change(line: &Line, database: &str, sql: &str) -> Result<()> {
    let known = Known::read(line, database, &Marked::default())?;
    is_open(sql, &Words::of(sql), &known.functions)?;
    known.named(&Words::of(sql)).map(drop)
}

/// Refuses a query written another way that calls something the first
/// doesn't, unless it only works out a value.
pub fn brings_nothing(line: &Line, database: &str, sql: &str, other: &str) -> Result<()> {
    let known = Known::read(line, database, &Marked::default())?;
    only_select(other)?;
    let first = Words::of(sql);
    match Words::of(other).unknown_call(&known.functions) {
        Some(function)
            if !first
                .paths()
                .iter()
                .any(|path| path.last() == Some(&function)) =>
        {
            Err(calls(&function))
        }
        _ => Ok(()),
    }
}

/// A function of a statement that may do more than work out a value.
pub fn acts(line: &Line, database: &str, sql: &str) -> Result<Option<String>> {
    let known = Known::read(line, database, &Marked::default())?;
    Ok(Words::of(sql).unknown_call(&known.functions))
}

/// Whether a query may run, as this module's words say.
fn judge(sql: &str, known: &Known, reading: &Reading) -> Result<()> {
    only_select(sql)?;
    let words = Words::of(body(sql));
    is_open(sql, &words, &known.functions)?;
    for at in 0..words.0.len() {
        let is_word = matches!(
            words.0.get(at),
            Some((TokenKind::Keyword | TokenKind::Identifier, _))
        );
        // `t.lock` is a column.
        if !is_word || words.before(at) == "." {
            continue;
        }
        if let Some((_, does)) = NEVER.iter().find(|(word, _)| words.is(at, word)) {
            return Err(refused(format!(
                "the query {does}, which the AI never does"
            )));
        }
        if words.is(at, "for")
            && ["update", "share"]
                .iter()
                .any(|word| words.is(at + 1, word))
        {
            return Err(refused("the query locks rows, which the AI never does"));
        }
        if words.is(at, "value") && words.is(at + 1, "for") {
            return Err(refused(
                "the query takes a number from a sequence, which the AI never does",
            ));
        }
    }
    let named = known.named(&words)?;
    let reached = known.reached(&named)?;
    let outside = known
        .written
        .iter()
        .find(|name| reached.contains(&name.to_lowercase()) && !reading.scope.allows(MAIN, name));
    if let Some(outside) = outside {
        return Err(refused(format!(
            "the query reads {outside}, outside what this connection lets the AI read"
        )));
    }
    let (treated, _) = &reading.personal;
    if *treated == Personal::Sent {
        return Ok(());
    }
    let personal: BTreeMap<&String, BTreeSet<String>> = named
        .iter()
        .map(|name| Ok((name, known.personal_in(name)?)))
        .collect::<Result<_>>()?;
    not_personal(&words, &personal, &words.aliases(known))
}

/// Refuses a query that uses a personal column.
fn not_personal(
    words: &Words<'_>,
    personal: &BTreeMap<&String, BTreeSet<String>>,
    aliases: &BTreeMap<String, BTreeSet<String>>,
) -> Result<()> {
    if personal.values().all(BTreeSet::is_empty) {
        return Ok(());
    }
    let no = |what: &str| {
        Err(refused(format!(
            "the query uses {what}, and this connection never sends personal columns: name the \
             columns you need and leave it out"
        )))
    };
    // Whether what goes by `alias` has a column that `is` one.
    let has = |alias: &String, is: &dyn Fn(&BTreeSet<String>) -> bool| {
        aliases.get(alias).is_none_or(|tables| {
            tables
                .iter()
                .any(|table| personal.get(table).is_some_and(is))
        })
    };
    for path in words.paths() {
        let Some(column) = path.last() else { continue };
        let is_theirs = |columns: &BTreeSet<String>| columns.contains(column);
        let is_used = match path.iter().rev().nth(1) {
            Some(alias) => personal.values().any(is_theirs) && has(alias, &is_theirs),
            None => personal.values().any(is_theirs),
        };
        if is_used {
            return no(&format!("{column}, a personal column"));
        }
    }
    for all in words.wildcards() {
        let is_used = all.is_none_or(|alias| has(&alias, &|columns| !columns.is_empty()));
        if is_used {
            return no("*, which takes a personal column too");
        }
    }
    for word in ["natural", "table"] {
        if (0..words.0.len()).any(|at| words.is(at, word) && words.before(at) != ".") {
            return no(&format!(
                "{}, which takes every column",
                word.to_uppercase()
            ));
        }
    }
    Ok(())
}

/// Why nothing is read where the AI may only suggest.
fn no_reads() -> crate::Error {
    refused(
        "this connection's AI access does not let the AI run queries; it can suggest SQL for you \
         to run",
    )
}

/// A connection for the AI: it reads, and nothing else.
#[derive(Debug)]
pub struct AiMySql {
    line: Line,
    engine: Engine,
    capabilities: Capabilities,
    database: Box<str>,
}

impl AiMySql {
    pub fn connect(io: &Handle, options: &ConnectOptions<'_>) -> Result<Self> {
        let (line, _, (engine, version), database) = connected(io, options, &mut |_| ())?;
        line.run(&crate::own_setup())?;
        line.run("SET SESSION TRANSACTION READ ONLY")?;
        Ok(Self {
            line,
            engine,
            capabilities: engine.capabilities(version),
            database,
        })
    }

    #[must_use]
    pub const fn capabilities(&self) -> Capabilities {
        self.capabilities
    }

    /// Stops what it runs, from any thread.
    #[must_use]
    pub fn canceller(&self) -> Canceller {
        self.line.canceller()
    }

    /// Runs one query and returns its first rows.
    pub fn read(&self, sql: &str, reading: &Reading) -> Result<Rows> {
        self.held(sql, reading, |limit| {
            let most = usize::try_from(reading.limits.rows).unwrap_or(usize::MAX);
            let mut answer = self.line.ask(body(sql), Some(limit))?;
            let mut said = Vec::new();
            let (mut rows, mut spare, mut more) = (Vec::new(), String::new(), false);
            loop {
                match answer.next().map_err(|error| error.in_statement(sql))? {
                    Heard::Columns(columns) => said = columns,
                    Heard::Rows(lot) => {
                        for row in lot.rows() {
                            if rows.len() == most {
                                more = true;
                                break;
                            }
                            rows.push(crate::line::texts(&said, row, &mut spare)?);
                        }
                    }
                    Heard::Done(_) => break,
                    Heard::LetGo => return Err(crate::line::gone()),
                }
                if more {
                    break;
                }
            }
            Ok(Rows {
                columns: said.into_iter().map(|column| column.name).collect(),
                rows,
                more,
                withheld: Box::new([]),
            })
        })
    }

    /// How a query would run, a step a line; with `timed`, how long each
    /// took. The same checks come first: what a query takes can tell of
    /// the values it reads.
    pub fn plan(&self, sql: &str, reading: &Reading, is_timed: bool) -> Result<Box<[Box<str>]>> {
        self.held(sql, reading, |limit| {
            let plan = if is_timed {
                timed(&self.line, self.engine, sql, Some(limit))
            } else {
                planned(&self.line, self.engine, sql)
            };
            Ok(lines(&plan.map_err(|error| error.in_statement(sql))?))
        })
    }

    /// Runs `work` in a transaction that only reads, once the query is
    /// judged.
    fn held<T>(
        &self,
        sql: &str,
        reading: &Reading,
        work: impl FnOnce(Duration) -> Result<T>,
    ) -> Result<T> {
        if reading.access.verdict(StatementKind::Read) != AiVerdict::Run {
            return Err(no_reads());
        }
        let known = Known::read(&self.line, &self.database, &reading.personal.1)?;
        judge(sql, &known, reading)?;
        // For a table someone else is altering.
        let wait = reading.limits.lock_timeout.as_secs().max(1);
        self.line.run(&format!(
            "SET SESSION lock_wait_timeout = {wait}, innodb_lock_wait_timeout = {wait}"
        ))?;
        self.line.run("START TRANSACTION READ ONLY")?;
        let worked = work(reading.limits.statement_timeout);
        // Nothing was changed: ended either way.
        self.line.run("ROLLBACK")?;
        worked
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known() -> Known {
        let view = |made: &str| Some(Box::from(made));
        Known {
            database: "shop".into(),
            tables: [
                ("orders", None),
                ("customers", None),
                ("products", None),
                (
                    "people",
                    view("select `c`.`id` AS `id`,`c`.`email` AS `email` from `shop`.`customers` `c`"),
                ),
                (
                    "mails",
                    view("select lower(`c`.`email`) AS `m` from `shop`.`customers` `c`"),
                ),
                ("odd", view("select `shop`.`f`(1) AS `a` from `shop`.`orders`")),
                ("hidden", view("")),
            ]
            .into_iter()
            .map(|(name, made)| (name.to_owned(), made))
            .collect(),
            written: ["orders", "Customers", "products", "people", "mails"]
                .map(Into::into)
                .into(),
            others: ["crm", "mysql", "information_schema"].map(Into::into).into(),
            functions: ["double_it", "to_char"].map(Into::into).into(),
            personal: [(
                "customers".to_owned(),
                ["email", "name"].map(Into::into).into(),
            )]
            .into(),
        }
    }

    fn judged(sql: &str, scope: AiScope, personal: Personal) -> std::result::Result<(), String> {
        let reading = Reading {
            access: AiAccess::Read,
            scope,
            limits: Limits::default(),
            personal: (personal, Marked::default()),
        };
        judge(sql, &known(), &reading).map_err(|error| error.to_string())
    }

    #[test]
    fn the_safe_functions_are_in_order() {
        assert!(SAFE.is_sorted());
        for no in [
            "sleep",
            "benchmark",
            "load_file",
            "get_lock",
            "sys_exec",
            "nextval",
        ] {
            assert!(SAFE.binary_search(&no).is_err(), "{no}");
        }
    }

    #[test]
    fn queries_that_only_read_may_run() {
        for sql in [
            "SELECT o.status, COUNT(*) AS n, SUM(o.total * 2) FROM orders o \
             JOIN customers c ON c.id = o.customer_id WHERE o.id IN (1, 2) GROUP BY 1 ORDER BY n",
            "WITH m (a, b) AS (SELECT 1, 2), k AS (SELECT a FROM m) SELECT * FROM m, k",
            "SELECT * FROM (SELECT id FROM orders) AS d (x)",
            "SELECT DATE_FORMAT(`at`, '%Y-%m'), CAST(x AS DECIMAL(10,2)) FROM shop.orders",
            "SELECT ROW_NUMBER() OVER (PARTITION BY a ORDER BY b) FROM orders",
            "SELECT 'load_file(1)', \"sleep(1)\" -- benchmark(1)\n FROM orders o WHERE o.lock = 1",
            "(SELECT 1) UNION ALL (SELECT 2)",
            "SELECT id FROM people",
        ] {
            assert_eq!(
                judged(sql, AiScope::everything(), Personal::Sent),
                Ok(()),
                "{sql}"
            );
        }
    }

    #[test]
    fn anything_else_is_refused() {
        for (sql, why) in [
            ("DELETE FROM orders", "only one SELECT"),
            ("SELECT 1; SELECT 2", "only one SELECT"),
            ("SELECT 1 INTO OUTFILE '/tmp/x'", "only one SELECT"),
            ("SELECT /*!50000 sleep(9) */ 1", "comment"),
            ("SELECT @a := 1", "variable"),
            ("SELECT sleep(9)", "sleep()"),
            ("SELECT Sleep (9)", "sleep()"),
            ("SELECT `sleep`(9)", "sleep()"),
            ("SELECT 1, load_file('/etc/passwd') AS x", "load_file()"),
            ("SELECT double_it(1)", "double_it()"),
            ("SELECT shop.double_it(1)", "double_it()"),
            // Its own of a name the server knows.
            ("SELECT to_char(1)", "to_char()"),
            ("SELECT * FROM orders FOR UPDATE", "locks"),
            ("SELECT * FROM orders LOCK IN SHARE MODE", "locks"),
            ("SELECT NEXT VALUE FOR s", "sequence"),
            ("SELECT * FROM mysql.user", "mysql.user"),
            ("SELECT * FROM `crm` . people", "crm.people"),
            (
                "SELECT * FROM information_schema.tables",
                "information_schema.tables",
            ),
            ("SELECT * FROM odd", "f()"),
            ("SELECT * FROM hidden", "can't be checked"),
        ] {
            let said = judged(sql, AiScope::everything(), Personal::Sent);
            assert!(
                said.as_ref().is_err_and(|e| e.contains(why)),
                "{sql}: {said:?}"
            );
        }
    }

    #[test]
    fn it_reads_no_table_outside_its_scope() {
        let scope = AiScope::parse("main.orders, main.people").unwrap();
        let judged = |sql| judged(sql, scope.clone(), Personal::Sent);
        assert_eq!(judged("SELECT * FROM orders"), Ok(()));
        for sql in [
            "SELECT * FROM customers",
            "SELECT * FROM shop.Customers",
            "SELECT 1 FROM orders WHERE EXISTS (SELECT 1 FROM `customers`)",
            // Through a view that is in it.
            "SELECT * FROM people",
            "SELECT * FROM .customers",
        ] {
            assert!(judged(sql).is_err_and(|e| e.contains("outside")), "{sql}");
        }
    }

    #[test]
    fn a_personal_column_is_used_in_no_way() {
        let judged = |sql| judged(sql, AiScope::everything(), Personal::Redacted);
        for sql in [
            "SELECT id, city FROM customers",
            "SELECT count(*) FROM customers",
            "SELECT p.name FROM products p JOIN customers c ON c.id = p.id",
            "SELECT o.* FROM orders o JOIN customers c ON c.id = o.customer_id",
            "SELECT total * 2 FROM orders",
            "SELECT * FROM orders",
            "SELECT id FROM people",
        ] {
            assert_eq!(judged(sql), Ok(()), "{sql}");
        }
        for sql in [
            "SELECT email FROM customers",
            "SELECT `EMAIL` FROM customers",
            "SELECT c.name FROM products p JOIN customers c ON c.id = p.id",
            "SELECT id FROM customers WHERE email = 'a'",
            "SELECT id FROM customers ORDER BY customers.name",
            "SELECT * FROM customers",
            "SELECT SQL_NO_CACHE * FROM customers",
            "SELECT c.* FROM customers c",
            "SELECT id, t.* FROM (SELECT * FROM customers) t",
            "SELECT * FROM (TABLE customers) t",
            "SELECT o.id FROM orders o NATURAL JOIN customers",
            "SELECT o.id FROM orders o JOIN customers USING (name)",
            "SELECT email FROM people",
            "SELECT * FROM people",
            "SELECT m FROM mails",
            "SELECT id FROM orders UNION SELECT name FROM customers",
        ] {
            assert!(judged(sql).is_err_and(|e| e.contains("personal")), "{sql}");
        }
    }
}
