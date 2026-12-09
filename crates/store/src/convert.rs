//! Conversions between domain types and SQLite columns.

use dint_core::Id;
use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ToSql, ToSqlOutput, ValueRef};
use time::OffsetDateTime;

use crate::{Error, Result};

/// Unix milliseconds, UTC.
pub fn ts(t: OffsetDateTime) -> i64 {
    (t.unix_timestamp_nanos() / 1_000_000) as i64
}

pub fn from_ts(ms: i64) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp_nanos(ms as i128 * 1_000_000).unwrap_or(OffsetDateTime::UNIX_EPOCH)
}

/// Newtype so typed ids can be bound as 16-byte blobs.
pub struct Key<T>(pub Id<T>);

impl<T> ToSql for Key<T> {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::from(self.0.uuid().as_bytes().to_vec()))
    }
}

impl<T> FromSql for Key<T> {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let bytes = value.as_blob()?;
        let uuid = uuid::Uuid::from_slice(bytes).map_err(|e| FromSqlError::Other(Box::new(e)))?;
        Ok(Key(Id::from_uuid(uuid)))
    }
}

pub fn key<T>(id: Id<T>) -> Key<T> {
    Key(id)
}

pub fn opt_key<T>(id: Option<Id<T>>) -> Option<Key<T>> {
    id.map(Key)
}

pub fn get_id<T>(row: &rusqlite::Row<'_>, idx: usize) -> rusqlite::Result<Id<T>> {
    row.get::<_, Key<T>>(idx).map(|k| k.0)
}

pub fn get_opt_id<T>(row: &rusqlite::Row<'_>, idx: usize) -> rusqlite::Result<Option<Id<T>>> {
    row.get::<_, Option<Key<T>>>(idx).map(|k| k.map(|k| k.0))
}

/// Define a fieldless enum stored as TEXT, with `ALL`, `as_str` and `parse`.
macro_rules! text_enum {
    ($(#[$m:meta])* $vis:vis enum $name:ident { $($(#[$vm:meta])* $variant:ident = $s:literal),+ $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
        #[serde(rename_all = "snake_case")]
        $vis enum $name { $($(#[$vm])* $variant),+ }

        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            pub fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $s),+ }
            }

            pub fn parse(s: &str) -> Option<Self> {
                match s { $($s => Some(Self::$variant),)+ _ => None }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}
pub(crate) use text_enum;

/// Parse an enum stored as text, turning unknown values into a typed error.
pub fn parse_enum<T>(column: &'static str, value: String, parse: fn(&str) -> Option<T>) -> Result<T> {
    parse(&value).ok_or(Error::InvalidValue { column, value })
}

/// Same as [`parse_enum`] but usable inside a rusqlite row closure.
pub fn row_enum<T>(
    row: &rusqlite::Row<'_>,
    idx: usize,
    column: &'static str,
    parse: fn(&str) -> Option<T>,
) -> rusqlite::Result<T> {
    let value: String = row.get(idx)?;
    parse_enum(column, value, parse)
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(idx, rusqlite::types::Type::Text, Box::new(e)))
}
