//! Coherent three-database checkpoint for the synthetic lab. Hold all three
//! read transactions until the final copy has been verified. Never swap a live file.
use super::*;
use crate::{copy, state};
use serde::Deserialize;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    pub shelf: String,
    pub snapshots: String,
    pub schedule: String,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Image {
    id: String,
    sha256: String,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Archive {
    schema: u32,
    source: Group,
    images: [Image; 3],
}

impl Group {
    fn logs(&self) -> [SnapshotLog; 2] {
        [(&self.snapshots, SNAPSHOTS), (&self.schedule, SCHEDULE)].map(|(id, format)| SnapshotLog {
            id: id.clone(),
            shelf: self.shelf.clone(),
            format,
        })
    }
    pub fn checkpoint(
        &self,
        verify: impl FnOnce(&[SnapshotEntry], &[SnapshotEntry]) -> Result<()>,
    ) -> Result<Archive> {
        let logs = self.logs();
        access(&self.shelf, false, false, |_, shelf| {
            access(&self.snapshots, false, false, |_, snap| {
                access(&self.schedule, false, false, |_, sched| {
                    let state = state::load(shelf)?;
                    let a = logs[0].load(snap)?;
                    let b = logs[1].load(sched)?;
                    verify(&a, &b)?;
                    let s = copy(shelf, &state, true, false)?;
                    let l = copy_log(snap, &logs[0], &a, None)?;
                    let t = copy_log(sched, &logs[1], &b, None)?;
                    let image = |slot: Slot| -> Result<Image> {
                        let sha256 = slot.hash()?;
                        slot.seal()?;
                        Ok(Image {
                            id: slot.id,
                            sha256,
                        })
                    };
                    Ok(Archive {
                        schema: 1,
                        source: self.clone(),
                        images: [image(s)?, image(l)?, image(t)?],
                    })
                })
            })
        })
    }
}

fn copy_log(
    source: &Connection,
    log: &SnapshotLog,
    rows: &[SnapshotEntry],
    new_shelf: Option<&str>,
) -> Result<Slot> {
    let target = Slot::fresh(new_shelf.is_none())?;
    let mut bound = log.clone();
    {
        let mut dest = Connection::open(&target.file, true)?;
        source.copy_to(&mut dest)?;
        if let Some(shelf) = new_shelf {
            bound.id = target.id.clone();
            bound.shelf = shelf.into();
            dest.transaction(true, |db| {
                if log.load(db)? != rows {
                    return Err(Error::Corrupt);
                }
                db.exec(
                    "UPDATE head SET slot=?,shelf=?,digest=? WHERE singleton=1",
                    &[
                        Text(bound.id.clone()),
                        Text(bound.shelf.clone()),
                        Text(bound.digest(rows)),
                    ],
                )
            })?;
        }
    }
    let _pin = target.pin(false)?;
    let db = Connection::open(&target.file, false)?;
    if db.transaction(false, |db| bound.load(db))? != rows {
        return Err(Error::DigestMismatch);
    }
    Ok(target)
}

fn read_image<T>(item: &Image, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    access(&item.id, true, false, |slot, db| {
        if slot.hash()? != item.sha256 {
            return Err(Error::DigestMismatch);
        }
        f(db)
    })
}

impl Archive {
    /// Retain this digest independently. It is a consistency check, not a signature.
    pub fn digest(&self) -> String {
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&("ac02-set-v1", self)).expect("plain data"))
        )
    }
    pub fn restore(
        &self,
        expected: &str,
        verify: impl FnOnce(&[SnapshotEntry], &[SnapshotEntry]) -> Result<()>,
    ) -> Result<Group> {
        if self.schema != 1 || self.digest() != expected {
            return Err(Error::DigestMismatch);
        }
        let [s, l, t] = &self.images;
        let logs = self.source.logs();
        // No source database is required. Both logs must match the original shelf and their own role.
        read_image(s, |shelf| {
            read_image(l, |snap| {
                read_image(t, |sched| {
                    let state = state::load(shelf)?;
                    let a = logs[0].load(snap)?;
                    let b = logs[1].load(sched)?;
                    verify(&a, &b)?;
                    let dest = copy(shelf, &state, false, false)?;
                    let one = copy_log(snap, &logs[0], &a, Some(&dest.id))?;
                    let two = copy_log(sched, &logs[1], &b, Some(&dest.id))?;
                    // Make the shelf openable last. Partial sets have no usable root.
                    one.seal()?;
                    two.seal()?;
                    dest.seal()?;
                    Ok(Group {
                        shelf: dest.id,
                        snapshots: one.id,
                        schedule: two.id,
                    })
                })
            })
        })
    }
}
