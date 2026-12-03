//! Fixed-capacity process lifecycle records for the early single-core kernel.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProcessId(u64);

impl ProcessId {
    pub const fn get(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProcessState {
    Ready,
    Running,
    Exited,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProcessError {
    Capacity,
    InvalidProcess,
    InvalidParent,
    InvalidState,
    NoRunningProcess,
    NoRunnableProcess,
    IdExhausted,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ProcessRecord {
    id: ProcessId,
    parent: Option<ProcessId>,
    state: ProcessState,
    exit_status: Option<i32>,
}

/// Bounded process table. Exited records remain until the parent collects them.
pub struct ProcessTable<const N: usize> {
    records: [Option<ProcessRecord>; N],
    current: Option<ProcessId>,
    next_hint: usize,
    next_id: u64,
}

impl<const N: usize> ProcessTable<N> {
    pub const fn new() -> Self {
        Self {
            records: [None; N],
            current: None,
            next_hint: 0,
            next_id: 1,
        }
    }

    pub fn create(&mut self, parent: Option<ProcessId>) -> Result<ProcessId, ProcessError> {
        if let Some(parent) = parent {
            let parent_record = self.find(parent).ok_or(ProcessError::InvalidParent)?;
            if parent_record.state == ProcessState::Exited {
                return Err(ProcessError::InvalidParent);
            }
        }
        let slot = self
            .records
            .iter_mut()
            .find(|record| record.is_none())
            .ok_or(ProcessError::Capacity)?;
        let id = ProcessId(self.next_id);
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or(ProcessError::IdExhausted)?;
        *slot = Some(ProcessRecord {
            id,
            parent,
            state: ProcessState::Ready,
            exit_status: None,
        });
        Ok(id)
    }

    pub fn mark_running(&mut self, id: ProcessId) -> Result<(), ProcessError> {
        if self.current.is_some() {
            return Err(ProcessError::InvalidState);
        }
        let record = self.find_mut(id).ok_or(ProcessError::InvalidProcess)?;
        if record.state != ProcessState::Ready {
            return Err(ProcessError::InvalidState);
        }
        record.state = ProcessState::Running;
        self.current = Some(id);
        if let Some(index) = self
            .records
            .iter()
            .position(|record| record.is_some_and(|entry| entry.id == id))
        {
            self.next_hint = (index + 1) % N.max(1);
        }
        Ok(())
    }

    pub fn exit(&mut self, id: ProcessId, status: i32) -> Result<(), ProcessError> {
        let record = self.find_mut(id).ok_or(ProcessError::InvalidProcess)?;
        if record.state != ProcessState::Running {
            return Err(ProcessError::InvalidState);
        }
        record.state = ProcessState::Exited;
        record.exit_status = Some(status);
        if self.current == Some(id) {
            self.current = None;
        }
        Ok(())
    }

    pub fn current(&self) -> Option<ProcessId> {
        self.current
    }

    /// Select the next Ready process in round-robin slot order.
    pub fn dispatch_next(&mut self) -> Result<ProcessId, ProcessError> {
        if self.current.is_some() {
            return Err(ProcessError::InvalidState);
        }
        if N == 0 {
            return Err(ProcessError::NoRunnableProcess);
        }
        for offset in 0..N {
            let index = (self.next_hint + offset) % N;
            if let Some(record) = self.records[index].as_mut()
                && record.state == ProcessState::Ready
            {
                record.state = ProcessState::Running;
                let id = record.id;
                self.current = Some(id);
                self.next_hint = (index + 1) % N;
                return Ok(id);
            }
        }
        Err(ProcessError::NoRunnableProcess)
    }

    /// Mark the current process Ready and immediately dispatch the next one.
    pub fn yield_current(&mut self) -> Result<ProcessId, ProcessError> {
        let current = self.current.ok_or(ProcessError::NoRunningProcess)?;
        let record = self.find_mut(current).ok_or(ProcessError::InvalidProcess)?;
        if record.state != ProcessState::Running {
            return Err(ProcessError::InvalidState);
        }
        record.state = ProcessState::Ready;
        self.current = None;
        self.dispatch_next()
    }

    pub fn exit_current(&mut self, status: i32) -> Result<(), ProcessError> {
        let current = self.current.ok_or(ProcessError::NoRunningProcess)?;
        self.exit(current, status)
    }

    /// Return `None` while the child is active; reap an exited child and return
    /// its status. Only the recorded parent may collect the process.
    pub fn wait(
        &mut self,
        parent: Option<ProcessId>,
        child: ProcessId,
    ) -> Result<Option<i32>, ProcessError> {
        let record = self.find(child).ok_or(ProcessError::InvalidProcess)?;
        if record.parent != parent {
            return Err(ProcessError::InvalidParent);
        }
        if record.state != ProcessState::Exited {
            return Ok(None);
        }
        let status = record.exit_status.ok_or(ProcessError::InvalidState)?;
        let slot = self
            .records
            .iter_mut()
            .find(|record| record.is_some_and(|entry| entry.id == child))
            .ok_or(ProcessError::InvalidProcess)?;
        *slot = None;
        Ok(Some(status))
    }

    pub fn state(&self, id: ProcessId) -> Result<ProcessState, ProcessError> {
        self.find(id)
            .map(|record| record.state)
            .ok_or(ProcessError::InvalidProcess)
    }

    fn find(&self, id: ProcessId) -> Option<&ProcessRecord> {
        self.records.iter().flatten().find(|record| record.id == id)
    }

    fn find_mut(&mut self, id: ProcessId) -> Option<&mut ProcessRecord> {
        self.records
            .iter_mut()
            .flatten()
            .find(|record| record.id == id)
    }
}

impl<const N: usize> Default for ProcessTable<N> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{ProcessError, ProcessState, ProcessTable};

    #[test]
    fn tracks_parent_child_exit_status_and_reaps_only_after_exit() {
        let mut table = ProcessTable::<3>::new();
        let parent = table.create(None).unwrap();
        table.mark_running(parent).unwrap();
        let child = table.create(Some(parent)).unwrap();
        assert_eq!(table.wait(Some(parent), child), Ok(None));
        assert_eq!(table.wait(None, child), Err(ProcessError::InvalidParent));
        assert_eq!(table.yield_current(), Ok(child));
        table.exit(child, 23).unwrap();
        assert_eq!(table.state(child), Ok(ProcessState::Exited));
        assert_eq!(table.wait(Some(parent), child), Ok(Some(23)));
        assert_eq!(table.state(child), Err(ProcessError::InvalidProcess));
    }

    #[test]
    fn rejects_invalid_transitions_and_exited_parent() {
        let mut table = ProcessTable::<2>::new();
        let parent = table.create(None).unwrap();
        assert_eq!(table.exit(parent, 0), Err(ProcessError::InvalidState));
        table.mark_running(parent).unwrap();
        table.exit(parent, -1).unwrap();
        assert_eq!(table.create(Some(parent)), Err(ProcessError::InvalidParent));
    }

    #[test]
    fn reaping_releases_capacity_and_ids_do_not_alias() {
        let mut table = ProcessTable::<1>::new();
        let first = table.create(None).unwrap();
        assert_eq!(table.create(None), Err(ProcessError::Capacity));
        table.mark_running(first).unwrap();
        table.exit(first, 0).unwrap();
        assert_eq!(table.wait(None, first), Ok(Some(0)));
        let next = table.create(None).unwrap();
        assert_ne!(first, next);
        assert!(next.get() > first.get());
    }

    #[test]
    fn schedules_ready_processes_round_robin_and_skips_exited_records() {
        let mut table = ProcessTable::<3>::new();
        let first = table.create(None).unwrap();
        let second = table.create(None).unwrap();
        let third = table.create(None).unwrap();
        assert_eq!(table.dispatch_next(), Ok(first));
        assert_eq!(table.yield_current(), Ok(second));
        assert_eq!(table.yield_current(), Ok(third));
        assert_eq!(table.exit_current(7), Ok(()));
        assert_eq!(table.dispatch_next(), Ok(first));
        assert_eq!(table.current(), Some(first));
        assert_eq!(table.state(second), Ok(ProcessState::Ready));
        assert_eq!(table.state(third), Ok(ProcessState::Exited));
    }

    #[test]
    fn scheduler_reports_empty_and_current_process_errors() {
        let mut table = ProcessTable::<2>::new();
        assert_eq!(table.dispatch_next(), Err(ProcessError::NoRunnableProcess));
        assert_eq!(table.yield_current(), Err(ProcessError::NoRunningProcess));
        let first = table.create(None).unwrap();
        table.mark_running(first).unwrap();
        let second = table.create(None).unwrap();
        assert_eq!(table.mark_running(second), Err(ProcessError::InvalidState));
        assert_eq!(table.dispatch_next(), Err(ProcessError::InvalidState));
    }
}
