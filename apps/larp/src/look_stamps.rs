//! The mouse's turn of the camera by viewport record: each tick of the title stamps the record it filled with the
//! turn given so far, and the frame drawn from a record reads its stamp back (`crate::hooks`), so that a frame
//! knows how much of the mouse's turn is in its camera (`larp_gpu::reproject`).

use std::sync::Mutex;

use larp_hle::reproject::Turn;

/// The title's viewport records.
pub const RECORDS: usize = 16;

/// One stamp to each viewport record.
pub struct LookStamps {
    stamps: Mutex<[Option<Turn>; RECORDS]>,
}

impl LookStamps {
    pub const fn new() -> LookStamps {
        LookStamps {
            stamps: Mutex::new([None; RECORDS]),
        }
    }

    /// Stamps the record `index` with `turned`; nothing for an index that is none of the records'.
    pub fn stamp(&self, index: usize, turned: Turn) {
        let mut stamps = self.stamps.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(stamp) = stamps.get_mut(index) {
            *stamp = Some(turned);
        }
    }

    /// The stamp of the record `index`; `None` for one never stamped.
    pub fn of(&self, index: usize) -> Option<Turn> {
        let stamps = self.stamps.lock().unwrap_or_else(|e| e.into_inner());
        stamps.get(index).copied().flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::{LookStamps, RECORDS};

    #[test]
    fn a_record_reads_back_its_own_stamp() {
        let stamps = LookStamps::new();
        stamps.stamp(3, [0.25, -0.5]);
        stamps.stamp(4, [9.0, 9.0]);
        assert_eq!(stamps.of(3), Some([0.25, -0.5]));
        assert_eq!(stamps.of(4), Some([9.0, 9.0]));
    }

    #[test]
    fn a_record_never_stamped_and_an_index_past_the_records_have_none() {
        let stamps = LookStamps::new();
        stamps.stamp(3, [0.25, -0.5]);
        stamps.stamp(RECORDS, [9.0, 9.0]);
        assert_eq!(stamps.of(2), None);
        assert_eq!(stamps.of(RECORDS), None);
        for record in (0..RECORDS).filter(|record| *record != 3) {
            assert_eq!(
                stamps.of(record),
                None,
                "the stamp past the records landed on record {record}"
            );
        }
    }

    #[test]
    fn a_later_tick_replaces_a_records_stamp() {
        let stamps = LookStamps::new();
        stamps.stamp(3, [0.25, -0.5]);
        stamps.stamp(3, [0.75, 0.125]);
        assert_eq!(stamps.of(3), Some([0.75, 0.125]));
    }
}
