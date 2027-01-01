//! Tables in the output of commands: finding them, and sorting and filtering their rows.
//!
//! Programs like `docker ps`, `df -h` or `kubectl get` print a header and rows whose columns line up.
//! [`find`] recognises that from the text alone, whatever the program is, and says where the cells
//! are. It never changes or interprets text beyond that: a [`Cell`] is a range of a [`Line`].
//!
//! There are three ways a table can be written, see [`Layout`]. The rules are strict, as it is better
//! to miss a table than to see one in prose. All of them need a header with at least two columns, and
//! two rows. The header has to look like one: either it is all in upper case, or below it there is
//! a column of numbers, sizes, times or the like. At least nine of ten lines have to fit.
//!
//! [`arrange`] sorts and filters. What the values of a column are is found out from the values, see
//! [`Kind`].

mod arrange;
mod detect;
mod filter;
mod line;
mod value;

#[cfg(test)]
mod tests;

pub use arrange::{SortKey, arrange};
pub use detect::{Cell, Column, Layout, Row, Table, find};
pub use filter::Filter;
pub use line::Line;
pub use value::{Date, Kind, natural_cmp};
