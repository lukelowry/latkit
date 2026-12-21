//! Text dictionaries. Each text field's distinct texts get codes in the order they are first seen.
//! Codes are never reassigned, so a page's codes never change. A page's texts are coded as the
//! page uploads, within the frame's upload budget, and a page written over another uploads, and so
//! codes, only the rows written. A text the scene names takes its code when the scene is read, so
//! a row that holds it draws as that text whenever its page arrives.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, Mutex, PoisonError};

use rustc_hash::FxBuildHasher;

use crate::Name;
use crate::data::{Column, Keyed, Values};
use crate::gpu::arena::{CODED, Content};
use crate::shader::{MISSING, PAGE_ROWS};

#[derive(Default)]
pub(crate) struct Dictionaries {
    fields: Keyed<(Name, Name, Name), Coding>,
}

#[derive(Default)]
pub(crate) struct Dictionary {
    codes: HashMap<Arc<str>, u32, FxBuildHasher>,
    /// Each code's text.
    texts: Vec<Arc<str>>,
}

/// A text field's dictionary, shared with the pages that code its rows as they upload.
#[derive(Clone, Default)]
pub(crate) struct Coding(Arc<Mutex<Dictionary>>);

impl Dictionaries {
    /// The dictionary of field `field` of `table` in dataset `data`.
    pub(crate) fn field(&mut self, data: &Name, table: &Name, field: &Name) -> Coding {
        self.fields.entry((data.clone(), table.clone(), field.clone())).or_default().clone()
    }
}

impl Coding {
    /// Reads or adds to the dictionary.
    pub(crate) fn with<T>(&self, read: impl FnOnce(&mut Dictionary) -> T) -> T {
        read(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl Dictionary {
    /// The code of `text` as an `f32` word, adding the text if new.
    pub(crate) fn code(&mut self, text: &str) -> u32 {
        let code = if let Some(&code) = self.codes.get(text) {
            code
        } else {
            let code = self.codes.len() as u32;
            let text: Arc<str> = text.into();
            self.codes.insert(text.clone(), code);
            self.texts.push(text);
            code
        };
        (code as f32).to_bits()
    }

    /// The code of value `i` of `values` as an `f32` word, `MISSING` where it has no text.
    fn code_at(&mut self, values: &Values, i: usize) -> u32 {
        match values.text().filter(|_| values.is_valid(i)) {
            Some(text) => self.code(text.get(i)),
            None => MISSING,
        }
    }

    /// Number of codes assigned so far.
    pub(crate) fn len(&self) -> usize {
        self.texts.len()
    }

    /// The text of `code`.
    pub(crate) fn text(&self, code: u32) -> Option<&Arc<str>> {
        self.texts.get(code as usize)
    }
}

/// A page of a text field's codes, coded in `coding` as it uploads.
pub(crate) fn page(coding: Coding, values: Values) -> Content {
    let len = values.len() as u32;
    let pack = move |range: Range<usize>, out: &mut Vec<u32>| {
        coding.with(|dictionary| out.extend(range.map(|i| dictionary.code_at(&values, i))));
    };
    Content::Packed { len, cost: CODED, pack: Box::new(pack) }
}

/// A page of the codes of `column`'s rows `rows`, in that order, padded with missing values past
/// the rows. It fills a page of a paged table, and is coded in `coding` as it uploads.
pub(crate) fn rows(coding: Coding, column: &Column, rows: Arc<[u32]>) -> Content {
    let column = column.clone();
    let pack = move |range: Range<usize>, out: &mut Vec<u32>| {
        let held = range.start.min(rows.len())..range.end.min(rows.len());
        let padded = out.len() + range.len();
        coding.with(|dictionary| {
            out.extend(
                rows[held]
                    .iter()
                    .map(|&row| column.at(row as usize).map_or(MISSING, |(values, i)| dictionary.code_at(values, i))),
            );
        });
        out.resize(padded, MISSING);
    };
    Content::Packed { len: PAGE_ROWS, cost: CODED, pack: Box::new(pack) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_coded_as_it_uploads_and_a_text_named_first_keeps_its_code() {
        let coding = Coding::default();
        let named = coding.with(|dictionary| dictionary.code("c"));
        let Content::Packed { pack, .. } = page(coding.clone(), Values::from(vec!["a", "b", "c"])) else {
            panic!("a page coded as it uploads")
        };
        let mut words = Vec::new();
        pack(1..3, &mut words);
        coding.with(|dictionary| {
            assert_eq!(dictionary.len(), 2, "only the rows uploaded are coded");
            assert_eq!(words[1], named, "a row draws as the text named before it arrived");
            assert_eq!(dictionary.text(f32::from_bits(words[0]) as u32).map(|text| &**text), Some("b"));
        });
        let column = Column::new(&Values::from(vec!["a", "b", "c"]));
        let Content::Packed { len, pack, .. } = rows(coding.clone(), &column, vec![2, 0].into()) else {
            panic!("a page coded as it uploads")
        };
        let mut words = Vec::new();
        pack(0..len as usize, &mut words);
        assert_eq!((words[0], words[2], words.len()), (named, MISSING, PAGE_ROWS as usize));
        assert_eq!(coding.with(|dictionary| dictionary.len()), 3, "then the rows of a paged table's page");
    }
}
