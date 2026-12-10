//! The row predicates of the `next-action` catalogue, by row id (step 6, slices P5a-P5f).
//!
//! Each slice ports its rows in its own module, as a table `ROWS: &[(&str, RowFn)]`, and adds
//! that table to [`ROW_TABLES`] and removes its rows from [`PENDING_ROWS`]: those are the only
//! two edits a later slice makes here, and it edits nothing in the engine
//! ([`crate::protocol_next`]) or in an earlier slice's module. A test holds the two tables to the
//! catalogue: every row is in exactly one of them.

use crate::protocol_next::{Context, Match, Stop};
use crate::wferr::Error;

/// A row predicate (`_row_<id>(ctx)`): `None` when the row does not match, else its match; a
/// condition call that refuses or raises stops it.
pub type RowFn = for<'c, 'a> fn(&'c mut Context<'a>) -> Result<Option<Match>, Stop>;

/// The ported rows, one table per slice, in the order the slices landed.
pub const ROW_TABLES: &[&[(&str, RowFn)]] = &[
    crate::protocol_rows_p5a::ROWS,
    crate::protocol_rows_p5c::ROWS,
    crate::protocol_rows_p5e::ROWS,
    crate::protocol_rows_p5b2::ROWS,
    crate::protocol_rows_p5d::ROWS,
    crate::protocol_rows_p5f::ROWS,
];

/// The rows not ported yet and the slice that ports each (D-023 as amended on 2026-12-08). A
/// covering row in this table stops `next-action` with `NotImplementedError` naming the slice.
/// Every catalogue row is ported since P5f, so the table is empty.
pub const PENDING_ROWS: &[(&str, &str)] = &[];

/// The predicate of `row_id`; a row not ported yet is `NotImplementedError: workflow_protocol.
/// _row_<id> is not ported (step 6, slice <slice>)`.
pub fn row_predicate(row_id: &str) -> Result<RowFn, Error> {
    if let Some(f) = ROW_TABLES
        .iter()
        .flat_map(|table| table.iter())
        .find_map(|(id, f)| (*id == row_id).then_some(*f))
    {
        return Ok(f);
    }
    let slice = PENDING_ROWS
        .iter()
        .find_map(|(id, slice)| (*id == row_id).then_some(*slice))
        .unwrap_or("unknown");
    Err(Error::builtin(
        "NotImplementedError",
        format!("workflow_protocol._row_{row_id} is not ported (step 6, slice {slice})"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol_catalogue::ROW_IDS;

    #[test]
    fn every_row_is_ported_or_pending_exactly_once() {
        let ported: Vec<&str> = ROW_TABLES
            .iter()
            .flat_map(|t| t.iter().map(|(id, _)| *id))
            .collect();
        let pending: Vec<&str> = PENDING_ROWS.iter().map(|(id, _)| *id).collect();
        for id in ROW_IDS {
            let n = ported.iter().filter(|p| *p == id).count()
                + pending.iter().filter(|p| *p == id).count();
            assert_eq!(n, 1, "row {id}");
        }
        assert_eq!(ported.len() + pending.len(), ROW_IDS.len());
    }

    #[test]
    fn every_catalogue_row_is_ported() {
        assert!(PENDING_ROWS.is_empty(), "{PENDING_ROWS:?}");
        for id in ROW_IDS {
            assert!(row_predicate(id).is_ok(), "row {id}");
        }
    }

    #[test]
    fn a_row_outside_the_catalogue_names_no_slice() {
        let Err(e) = row_predicate("99") else {
            panic!("row 99 is not in the catalogue")
        };
        assert_eq!(e.class_name(), "NotImplementedError");
        assert_eq!(
            e.message(),
            "workflow_protocol._row_99 is not ported (step 6, slice unknown)"
        );
    }

    /// The slice of a row by D-023 (`docs/rust-port/DECISIONS.md`): P5b-2 is 7a-9, P5c 10-16, P5d
    /// 16a-21 and 30a-36, P5e 22-30, P5f 37-40.
    fn d023_slice(row_id: &str) -> &'static str {
        let digits = row_id.trim_end_matches(|c: char| c.is_ascii_lowercase());
        let n: u32 = digits.parse().unwrap();
        let suffixed = digits.len() != row_id.len();
        match (n, suffixed) {
            (7, true) | (8..=9, _) => "P5b-2",
            (10..=15, _) | (16, false) => "P5c",
            (16, true) | (17..=21, _) | (30, true) | (31..=36, _) => "P5d",
            (22..=29, _) | (30, false) => "P5e",
            (37..=40, _) => "P5f",
            _ => panic!("row {row_id} belongs to no later slice"),
        }
    }

    #[test]
    fn every_pending_row_names_its_slice() {
        for (id, slice) in PENDING_ROWS {
            assert_eq!(*slice, d023_slice(id), "row {id}");
            let Err(e) = row_predicate(id) else {
                panic!("row {id} is pending")
            };
            assert_eq!(e.class_name(), "NotImplementedError");
            assert_eq!(
                e.message(),
                format!("workflow_protocol._row_{id} is not ported (step 6, slice {slice})")
            );
        }
    }
}
