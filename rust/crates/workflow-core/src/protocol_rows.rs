//! The row predicates of the `next-action` catalogue, by row id (step 6, slices P5a-P5f).
//!
//! Each slice ported its rows in its own module, as a table `ROWS: &[(&str, RowFn)]`, listed in
//! [`ROW_TABLES`]. Every catalogue row is ported (slice P5f ported the last); a test holds the
//! tables to the catalogue: every row is in exactly one of them.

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

/// The predicate of `row_id`. The engine asks only for catalogue rows, which are all ported; an id
/// outside the catalogue is `NotImplementedError: workflow_protocol._row_<id> is not ported (step
/// 6, slice unknown)`.
pub fn row_predicate(row_id: &str) -> Result<RowFn, Error> {
    ROW_TABLES
        .iter()
        .flat_map(|table| table.iter())
        .find_map(|(id, f)| (*id == row_id).then_some(*f))
        .ok_or_else(|| {
            Error::builtin(
                "NotImplementedError",
                format!("workflow_protocol._row_{row_id} is not ported (step 6, slice unknown)"),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol_catalogue::ROW_IDS;

    #[test]
    fn every_row_is_ported_exactly_once() {
        let ported: Vec<&str> = ROW_TABLES
            .iter()
            .flat_map(|t| t.iter().map(|(id, _)| *id))
            .collect();
        for id in ROW_IDS {
            assert_eq!(ported.iter().filter(|p| *p == id).count(), 1, "row {id}");
        }
        assert_eq!(ported.len(), ROW_IDS.len());
    }

    #[test]
    fn every_catalogue_row_is_ported() {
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
}
