//! Offline checkpoints must pass both storage and application checks before publication.
use crate::{AppError, MemoryHistory, scheduler::StateLog};
use anime_storage::{Archive, Error, Group, SnapshotEntry};
fn check(observations: &[SnapshotEntry], schedule: &[SnapshotEntry]) -> anime_storage::Result<()> {
    MemoryHistory::restore(observations).map_err(|_| Error::Corrupt)?;
    StateLog::restore(schedule).map_err(|_| Error::Corrupt)?;
    Ok(())
}
pub fn checkpoint(group: &Group) -> Result<Archive, AppError> {
    Ok(group.checkpoint(check)?)
}
pub fn restore(archive: &Archive, expected: &str) -> Result<Group, AppError> {
    Ok(archive.restore(expected, check)?)
}

#[cfg(test)]
mod tests;
