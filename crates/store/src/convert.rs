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
